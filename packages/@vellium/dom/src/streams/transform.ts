// SPDX-License-Identifier: MIT

import { attempt, callback, dictionary, promiseCallback, react, Settler } from "./common.js";
import { strategy } from "./queue.js";
import type { Strategy } from "./queue.js";
import { Readable } from "./readable-core.js";
import { wrapReadable } from "./readable.js";
import type { ReadableStream } from "./readable.js";
import { Writable } from "./writable-core.js";
import { wrapWritable } from "./writable.js";
import type { WritableStream } from "./writable.js";

const internal = Symbol("internal stream");

type Transformer<I> = {
  start?: () => unknown;
  transform: (chunk: I) => unknown;
  flush?: () => unknown;
  cancel?: (reason: unknown) => unknown;
};

class Transform<I, O> {
  readonly readable: Readable<O>;
  readonly writable: Writable<I>;
  #transformer: Transformer<I> | undefined;
  #backpressure = true;
  #change = new Settler();
  #finish: Settler | undefined;

  constructor(transformer: Transformer<I>, writableStrategy: Strategy, readableStrategy: Strategy) {
    this.#transformer = transformer;
    const started = new Settler<unknown>();
    const start = () => started.promise;
    this.writable = new Writable<I>({
      start,
      write: chunk => this.#write(chunk),
      close: () => this.#end(() => this.#transformer?.flush?.(), this.readable, () => this.readable.close()),
      abort: reason => this.#end(() => this.#transformer?.cancel?.(reason), this.readable, () => this.readable.error(reason)),
    }, writableStrategy).start();
    this.readable = new Readable<O>({
      start,
      pull: () => {
        this.#setBackpressure(false);
        return this.#change.promise;
      },
      cancel: reason => this.#end(() => this.#transformer?.cancel?.(reason), this.writable, () => this.#failWritable(reason)),
    }, readableStrategy).start();
    this.start = () => started.resolve(transformer.start?.());
  }
  /** Runs the transformer's start, whose exceptions reach the caller. */
  readonly start: () => void;

  enqueue(chunk: O): void {
    if (!this.readable.open) throw new TypeError("The readable side is closed or errored");
    try {
      this.readable.enqueue(chunk);
    } catch (error) {
      this.#failWritable(error);
      throw this.readable.stored;
    }
    if (!this.readable.wantsChunk && !this.#backpressure) this.#setBackpressure(true);
  }
  error(reason: unknown): void {
    this.readable.error(reason);
    this.#failWritable(reason);
  }
  terminate(): void {
    this.readable.close();
    this.#failWritable(new TypeError("The transform was terminated"));
  }

  #setBackpressure(backpressure: boolean): void {
    this.#change.resolve(undefined);
    this.#change = new Settler();
    this.#backpressure = backpressure;
  }
  #failWritable(reason: unknown): void {
    this.#transformer = undefined;
    this.writable.error(reason);
    if (this.#backpressure) this.#setBackpressure(false);
  }
  #write(chunk: I): Promise<unknown> {
    const run = () => react(attempt(() => this.#transformer?.transform(chunk)), undefined, reason => {
      this.error(reason);
      throw reason;
    });
    if (!this.#backpressure) return run();
    return react(this.#change.promise, () => {
      if (this.writable.state === "erroring") throw this.writable.stored;
      return run();
    });
  }
  /** Runs flush or cancel once, and then ends the other side with `settle`. */
  #end(last: () => unknown, other: Readable<O> | Writable<I>, settle: () => void): Promise<undefined> {
    if (this.#finish !== undefined) return this.#finish.promise;
    const finish = this.#finish = new Settler();
    const result = attempt(last);
    this.#transformer = undefined;
    react(result, () => {
      if (other.state === "errored") {
        finish.reject(other.stored);
      } else {
        settle();
        finish.resolve(undefined);
      }
    }, reason => {
      if (other === this.readable) other.error(reason);
      else this.#failWritable(reason);
      finish.reject(reason);
    });
    return finish.promise;
  }
}

export class TransformStreamDefaultController<O = unknown> {
  #transform: Transform<never, O>;
  constructor(token: typeof internal, transform: object) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    this.#transform = transform as Transform<never, O>;
  }
  get desiredSize(): number | null { return this.#transform.readable.desiredSize; }
  enqueue(chunk?: O): void { this.#transform.enqueue(chunk as O); }
  error(reason?: unknown): void { this.#transform.error(reason); }
  terminate(): void { this.#transform.terminate(); }
  get [Symbol.toStringTag](): string { return "TransformStreamDefaultController"; }
}

export class TransformStream<I = unknown, O = unknown> {
  #readable: ReadableStream<O>;
  #writable: WritableStream<I>;

  constructor(transformer?: object, writableStrategy?: object, readableStrategy?: object) {
    if (transformer === null) throw new TypeError("The transformer must be an object");
    const writable = strategy(writableStrategy, 1), readable = strategy(readableStrategy, 0);
    const owner = dictionary(transformer, "The transformer");
    const cancel = promiseCallback(owner, "cancel"), flush = promiseCallback(owner, "flush");
    const { readableType } = owner;
    const start = callback(owner, "start"), transform = promiseCallback(owner, "transform");
    const { writableType } = owner;
    if (readableType !== undefined || writableType !== undefined) throw new RangeError("A transformer cannot have a stream type");
    const core: Transform<I, O> = new Transform<I, O>({
      start: () => start?.(controller),
      transform: chunk => transform === undefined ? core.enqueue(chunk as unknown as O) : transform(chunk, controller),
      flush: () => flush?.(controller),
      cancel,
    }, writable, readable);
    const controller: TransformStreamDefaultController<O> = new TransformStreamDefaultController<O>(internal, core);
    this.#readable = wrapReadable(core.readable);
    this.#writable = wrapWritable(core.writable);
    core.start();
  }
  get readable(): ReadableStream<O> { return this.#readable; }
  get writable(): WritableStream<I> { return this.#writable; }
  get [Symbol.toStringTag](): string { return "TransformStream"; }
}
