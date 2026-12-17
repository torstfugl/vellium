// SPDX-License-Identifier: MIT

// The state behind a ReadableStream, without the public classes, so fetch
// bodies, tee and transforms can drive a stream that page code cannot reach.

import { attempt, empty, react, Settler } from "./common.js";
import { SizedQueue } from "./queue.js";
import type { Strategy } from "./queue.js";

type ReadRequest<R> = { chunk(value: R): void; close(): void; error(reason: unknown): void };

export type Source = {
  __proto__?: null;
  start?(): unknown;
  pull?(): unknown;
  cancel?(reason: unknown): unknown;
};

export class Reader<R> {
  closed = new Settler();
  requests: ReadRequest<R>[] = [];
  stream: Readable<R> | undefined;

  constructor(stream: Readable<R>) {
    if (stream.reader !== undefined) throw new TypeError("The stream is locked to a reader");
    this.stream = stream;
    stream.reader = this;
    if (stream.state === "closed") this.closed.resolve(undefined);
    else if (stream.state === "errored") this.closed.rejectHandled(stream.stored);
  }

  attached(): Readable<R> {
    if (this.stream === undefined) throw new TypeError("The reader was released");
    return this.stream;
  }
  read(request: ReadRequest<R>): void {
    const stream = this.attached();
    stream.disturbed = true;
    if (stream.state === "closed") request.close();
    else if (stream.state === "errored") request.error(stream.stored);
    else stream.pullInto(request);
  }
  next(): Promise<IteratorResult<R, undefined>> {
    return new Promise((resolve, reject) => this.read({
      chunk: value => resolve({ value, done: false }),
      close: () => resolve({ value: undefined, done: true }),
      error: reject,
    }));
  }
  release(): void {
    if (this.stream === undefined) return;
    const error = new TypeError("The reader was released");
    if (!this.closed.pending) this.closed = new Settler();
    this.closed.rejectHandled(error);
    this.stream.reader = undefined;
    this.stream = undefined;
    for (const request of this.requests.splice(0)) request.error(error);
  }
}

export class Readable<R> {
  state: "readable" | "closed" | "errored" = "readable";
  stored: unknown;
  disturbed = false;
  reader: Reader<R> | undefined;
  #queue = new SizedQueue<R>();
  #started = false;
  #closing = false;
  #pulling = false;
  #pullAgain = false;
  #source: Source;
  #strategy: Strategy | undefined;
  readonly #limit: number;

  constructor(source: Source, strategy: Strategy) {
    this.#source = source;
    this.#strategy = strategy;
    this.#limit = strategy.limit;
  }

  /** Runs the source's start, whose exceptions reach the caller. */
  start(): this {
    const started = this.#source.start?.();
    // The standard makes a new promise even for a promise, and the ticks this adds are observable.
    react(new Promise(resolve => resolve(started)), () => {
      this.#started = true;
      this.#pull();
    }, error => this.error(error));
    return this;
  }

  /** Whether the source may still enqueue or close. */
  get open(): boolean { return !this.#closing && this.state === "readable"; }
  get desiredSize(): number | null {
    return this.state === "errored" ? null : this.state === "closed" ? 0 : this.#limit - this.#queue.total;
  }
  get wantsChunk(): boolean {
    return this.open && (this.reader !== undefined && this.reader.requests.length > 0 || this.desiredSize! > 0);
  }

  enqueue(chunk: R): void {
    if (!this.open) return;
    const request = this.reader?.requests.shift();
    if (request !== undefined) {
      request.chunk(chunk);
    } else {
      try {
        this.#queue.push(chunk, this.#strategy!.size(chunk));
      } catch (error) {
        this.error(error);
        throw error;
      }
    }
    this.#pull();
  }
  close(): void {
    if (!this.open) return;
    this.#closing = true;
    if (this.#queue.empty) this.#finish();
  }
  error(reason: unknown): void {
    if (this.state !== "readable") return;
    this.#drop();
    this.state = "errored";
    this.stored = reason;
    this.reader?.closed.rejectHandled(reason);
    for (const request of this.reader?.requests.splice(0) ?? []) request.error(reason);
  }
  cancel(reason: unknown): Promise<undefined> {
    this.disturbed = true;
    if (this.state === "closed") return Promise.resolve(undefined);
    if (this.state === "errored") return Promise.reject(this.stored);
    const source = this.#source;
    this.#finish();
    return react(attempt(() => source.cancel?.(reason)), () => undefined);
  }

  pullInto(request: ReadRequest<R>): void {
    if (this.#queue.empty) {
      this.reader!.requests.push(request);
      this.#pull();
      return;
    }
    const chunk = this.#queue.shift();
    if (this.#closing && this.#queue.empty) this.#finish();
    else this.#pull();
    request.chunk(chunk);
  }

  #drop(): void {
    this.#queue.clear();
    this.#source = empty;
    this.#strategy = undefined;
  }
  #finish(): void {
    this.#drop();
    this.state = "closed";
    this.reader?.closed.resolve(undefined);
    for (const request of this.reader?.requests.splice(0) ?? []) request.close();
  }
  #pull(): void {
    if (!this.#started || !this.wantsChunk) return;
    if (this.#pulling) {
      this.#pullAgain = true;
      return;
    }
    this.#pulling = true;
    react(attempt(() => this.#source.pull?.()), () => {
      this.#pulling = false;
      if (!this.#pullAgain) return;
      this.#pullAgain = false;
      this.#pull();
    }, error => this.error(error));
  }
}

/** Splits `stream` in two. `copy` makes the second branch's chunk when the branches may not share one. */
export function tee<R>(stream: Readable<R>, copy: (chunk: R) => R = chunk => chunk): [Readable<R>, Readable<R>] {
  const reader = new Reader(stream);
  const canceled = [false, false];
  const reasons: unknown[] = [undefined, undefined];
  const cancellation = new Settler();
  let reading = false, readAgain = false;

  const each = (action: (branch: Readable<R>, index: number) => void) =>
    branches.forEach((branch, index) => { if (!canceled[index]) action(branch, index); });
  const pull = (): void => {
    if (reading) {
      readAgain = true;
      return;
    }
    reading = true;
    reader.read({
      // A microtask lets an error of the stream reach the branches before the last chunk does.
      chunk: chunk => react(Promise.resolve(), () => {
        readAgain = false;
        const second = canceled[1] ? chunk : copy(chunk);
        each((branch, index) => branch.enqueue(index === 0 ? chunk : second));
        reading = false;
        if (readAgain) pull();
      }),
      close: () => {
        reading = false;
        each(branch => branch.close());
        if (canceled.includes(false)) cancellation.resolve(undefined);
      },
      error: () => { reading = false; },
    });
  };
  const branch = (index: number) => new Readable<R>({
    __proto__: null,
    pull,
    cancel(reason) {
      canceled[index] = true;
      reasons[index] = reason;
      if (!canceled.includes(false)) cancellation.resolve(stream.cancel(reasons));
      return cancellation.promise;
    },
  }, { limit: 1, size: () => 1 });
  const branches: [Readable<R>, Readable<R>] = [branch(0), branch(1)];
  for (const item of branches) item.start();
  react(reader.closed.promise, undefined, reason => {
    for (const item of branches) item.error(reason);
    if (canceled.includes(false)) cancellation.resolve(undefined);
  });
  return branches;
}
