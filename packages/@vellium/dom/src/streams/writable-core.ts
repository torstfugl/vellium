// SPDX-License-Identifier: MIT

// The state machine behind a WritableStream, without the public classes.

import { AbortController } from "../abort.js";
import { attempt, empty, react, Settler } from "./common.js";
import { SizedQueue } from "./queue.js";
import type { Strategy } from "./queue.js";

export type Sink<W> = {
  start?(): unknown;
  write?(chunk: W): unknown;
  close?(): unknown;
  abort?(reason: unknown): unknown;
};

const closeMarker = Symbol("close");

export class Writer<W> {
  closed = new Settler();
  ready = new Settler();
  stream: Writable<W> | undefined;

  constructor(stream: Writable<W>) {
    if (stream.writer !== undefined) throw new TypeError("The stream is locked to a writer");
    this.stream = stream;
    stream.writer = this;
    const { state, stored } = stream;
    if (state === "erroring" || state === "errored") this.ready.rejectHandled(stored);
    else if (state === "closed" || stream.closing || !stream.backpressure) this.ready.resolve(undefined);
    if (state === "closed") this.closed.resolve(undefined);
    else if (state === "errored") this.closed.rejectHandled(stored);
  }

  attached(): Writable<W> {
    if (this.stream === undefined) throw new TypeError("The writer was released");
    return this.stream;
  }
  rejectReady(reason: unknown): void {
    if (!this.ready.pending) this.ready = new Settler();
    this.ready.rejectHandled(reason);
  }
  get desiredSize(): number | null {
    const stream = this.attached();
    if (stream.state === "errored" || stream.state === "erroring") return null;
    return stream.state === "closed" ? 0 : stream.desiredSize;
  }
  write(chunk: W): Promise<undefined> {
    const stream = this.attached();
    const size = stream.sizeOf(chunk);
    if (stream !== this.stream) throw new TypeError("The writer was released");
    if (stream.state === "errored") throw stream.stored;
    if (stream.closing || stream.state === "closed") throw new TypeError("The stream is closing or closed");
    if (stream.state === "erroring") throw stream.stored;
    return stream.write(chunk, size);
  }
  closeOrPropagate(): Promise<undefined> {
    const stream = this.attached();
    if (stream.closing || stream.state === "closed") return Promise.resolve(undefined);
    if (stream.state === "errored") return Promise.reject(stream.stored);
    return stream.close();
  }
  release(): void {
    if (this.stream === undefined) return;
    const error = new TypeError("The writer was released");
    this.rejectReady(error);
    if (!this.closed.pending) this.closed = new Settler();
    this.closed.rejectHandled(error);
    this.stream.writer = undefined;
    this.stream = undefined;
  }
}

export class Writable<W> {
  state: "writable" | "erroring" | "errored" | "closed" = "writable";
  stored: unknown;
  backpressure: boolean;
  writer: Writer<W> | undefined;
  readonly aborter = new AbortController();
  #queue = new SizedQueue<W | typeof closeMarker>();
  #writes: Settler[] = [];
  #writing: Settler | undefined;
  #closeRequest: Settler | undefined;
  #closeRunning: Settler | undefined;
  #abort: { done: Settler; reason: unknown; alreadyErroring: boolean } | undefined;
  #started = false;
  #sink: Sink<W>;
  #strategy: Strategy | undefined;
  readonly #limit: number;

  constructor(sink: Sink<W>, strategy: Strategy) {
    this.#sink = sink;
    this.#strategy = strategy;
    this.#limit = strategy.limit;
    this.backpressure = this.desiredSize <= 0;
  }

  /** Runs the sink's start, whose exceptions reach the caller. */
  start(): this {
    const started = this.#sink.start?.();
    // The standard makes a new promise even for a promise, and the ticks this adds are observable.
    react(new Promise(resolve => resolve(started)), () => {
      this.#started = true;
      this.#advance();
    }, reason => {
      this.#started = true;
      this.#fail(reason);
    });
    return this;
  }

  get closing(): boolean { return this.#closeRequest !== undefined || this.#closeRunning !== undefined; }
  get desiredSize(): number { return this.#limit - this.#queue.total; }

  sizeOf(chunk: W): number {
    if (this.#strategy === undefined) return 1;
    try {
      return this.#strategy.size(chunk);
    } catch (error) {
      this.error(error);
      return 1;
    }
  }
  write(chunk: W, size: number): Promise<undefined> {
    const request = new Settler();
    this.#writes.push(request);
    try {
      this.#queue.push(chunk, size);
    } catch (error) {
      this.error(error);
      return request.promise;
    }
    this.#updateBackpressure();
    this.#advance();
    return request.promise;
  }
  close(): Promise<undefined> {
    if (this.state === "closed" || this.state === "errored") throw new TypeError("The stream is closed or errored");
    if (this.closing) throw new TypeError("The stream is already closing");
    const request = this.#closeRequest = new Settler();
    if (this.backpressure && this.state === "writable") this.writer?.ready.resolve(undefined);
    this.#queue.push(closeMarker, 0);
    this.#advance();
    return request.promise;
  }
  abort(reason: unknown): Promise<undefined> {
    const ended = () => this.state === "closed" || this.state === "errored";
    if (ended()) return Promise.resolve(undefined);
    // Listeners of the signal may end the stream.
    this.aborter.abort(reason);
    if (ended()) return Promise.resolve(undefined);
    if (this.#abort !== undefined) return this.#abort.done.promise;
    const alreadyErroring = this.state === "erroring";
    const done = new Settler();
    this.#abort = { done, reason: alreadyErroring ? undefined : reason, alreadyErroring };
    if (!alreadyErroring) this.#startErroring(reason);
    return done.promise;
  }
  error(reason: unknown): void {
    if (this.state !== "writable") return;
    this.#strategy = undefined;
    this.#startErroring(reason);
  }

  #fail(reason: unknown): void {
    if (this.state === "writable") this.#startErroring(reason);
    else this.#finishErroring();
  }
  #startErroring(reason: unknown): void {
    this.state = "erroring";
    this.stored = reason;
    this.writer?.rejectReady(reason);
    if (this.#writing === undefined && this.#closeRunning === undefined && this.#started) this.#finishErroring();
  }
  #finishErroring(): void {
    this.state = "errored";
    this.#queue.clear();
    for (const request of this.#writes.splice(0)) request.reject(this.stored);
    const abort = this.#abort;
    this.#abort = undefined;
    const rejectClosed = () => {
      this.#closeRequest?.reject(this.stored);
      this.#closeRequest = undefined;
      this.writer?.closed.rejectHandled(this.stored);
    };
    const sink = this.#sink;
    this.#sink = empty;
    this.#strategy = undefined;
    if (abort === undefined || abort.alreadyErroring) {
      abort?.done.reject(this.stored);
      rejectClosed();
      return;
    }
    react(attempt(() => sink.abort?.(abort.reason)), () => {
      abort.done.resolve(undefined);
      rejectClosed();
    }, reason => {
      abort.done.reject(reason);
      rejectClosed();
    });
  }
  #updateBackpressure(): void {
    if (this.closing || this.state !== "writable") return;
    const backpressure = this.desiredSize <= 0;
    if (this.writer !== undefined && backpressure !== this.backpressure) {
      if (backpressure) this.writer.ready = new Settler();
      else this.writer.ready.resolve(undefined);
    }
    this.backpressure = backpressure;
  }
  #advance(): void {
    if (!this.#started || this.#writing !== undefined) return;
    if (this.state === "erroring") {
      this.#finishErroring();
      return;
    }
    if (this.#queue.empty) return;
    const chunk = this.#queue.peek();
    if (chunk === closeMarker) this.#runClose();
    else this.#runWrite(chunk as W);
  }
  #runWrite(chunk: W): void {
    const request = this.#writing = this.#writes.shift()!;
    react(attempt(() => this.#sink.write?.(chunk)), () => {
      request.resolve(undefined);
      this.#writing = undefined;
      this.#queue.shift();
      this.#updateBackpressure();
      this.#advance();
    }, reason => {
      request.reject(reason);
      this.#writing = undefined;
      this.#fail(reason);
    });
  }
  #runClose(): void {
    const request = this.#closeRunning = this.#closeRequest!;
    this.#closeRequest = undefined;
    this.#queue.shift();
    const closed = attempt(() => this.#sink.close?.());
    this.#sink = empty;
    this.#strategy = undefined;
    react(closed, () => {
      this.#closeRunning = undefined;
      request.resolve(undefined);
      // The close won against an abort that was waiting for it.
      this.stored = undefined;
      this.#abort?.done.resolve(undefined);
      this.#abort = undefined;
      this.state = "closed";
      this.writer?.closed.resolve(undefined);
    }, reason => {
      this.#closeRunning = undefined;
      request.reject(reason);
      this.#abort?.done.reject(reason);
      this.#abort = undefined;
      this.#fail(reason);
    });
  }
}
