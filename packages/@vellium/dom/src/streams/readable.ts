// SPDX-License-Identifier: MIT

import { attempt, callback, dictionary, promiseCallback, react } from "./common.js";
import { pipe, pipeOptions } from "./pipe.js";
import { strategy } from "./queue.js";
import { Readable, Reader, tee } from "./readable-core.js";
import type { Source } from "./readable-core.js";
import { fromIterable } from "./readable-from.js";
import { writableCore } from "./writable.js";
import type { WritableStream } from "./writable.js";

const internal = Symbol("internal stream");

export class ReadableStreamDefaultController<R = unknown> {
  #stream: Readable<R>;
  constructor(token: typeof internal, stream: Readable<R>) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    this.#stream = stream;
  }
  get desiredSize(): number | null { return this.#stream.desiredSize; }
  #open(): Readable<R> {
    if (!this.#stream.open) throw new TypeError("The stream is closed or errored");
    return this.#stream;
  }
  close(): void { this.#open().close(); }
  enqueue(chunk?: R): void { this.#open().enqueue(chunk as R); }
  error(reason?: unknown): void { this.#stream.error(reason); }
  get [Symbol.toStringTag](): string { return "ReadableStreamDefaultController"; }
}

export class ReadableStreamDefaultReader<R = unknown> {
  #reader: Reader<R>;
  constructor(stream: ReadableStream<R>) { this.#reader = new Reader(readableCore(stream)); }
  get closed(): Promise<undefined> { return this.#reader.closed.promise; }
  read(): Promise<IteratorResult<R, undefined>> { return attempt(() => this.#reader.next()); }
  cancel(reason?: unknown): Promise<undefined> { return attempt(() => this.#reader.attached().cancel(reason)); }
  releaseLock(): void { this.#reader.release(); }
  get [Symbol.toStringTag](): string { return "ReadableStreamDefaultReader"; }
}

type IteratorState = { reader: Reader<unknown>; preventCancel: boolean; last: Promise<unknown> | undefined; done: boolean };
type Result = IteratorResult<unknown, unknown>;
const iterators = new WeakMap<object, IteratorState>();

/** Runs a call of an iterator's method after the calls before it. */
function inOrder(iterator: object, run: (state: IteratorState) => Promise<Result>): Promise<Result> {
  return attempt(() => {
    const state = iterators.get(iterator);
    if (state === undefined) throw new TypeError("Expected a ReadableStream async iterator");
    const next = () => run(state);
    return state.last = state.last === undefined ? next() : react(state.last, next, next);
  });
}

// WebIDL's asynchronous iterator prototype object, which inherits from %AsyncIteratorPrototype%.
const iteratorPrototype = Object.setPrototypeOf({
  next(): Promise<Result> {
    return inOrder(this, state => {
      if (state.done) return Promise.resolve({ value: undefined, done: true });
      const finish = () => {
        state.done = true;
        state.reader.release();
      };
      return react(state.reader.next(), result => {
        if (result.done) finish();
        return result;
      }, reason => {
        finish();
        throw reason;
      });
    });
  },
  return(value?: unknown): Promise<Result> {
    return inOrder(this, state => {
      const result = { value, done: true };
      if (state.done) return Promise.resolve(result);
      state.done = true;
      const canceled = state.preventCancel ? Promise.resolve(undefined) : state.reader.attached().cancel(value);
      state.reader.release();
      return react(canceled, () => result);
    });
  },
}, Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype)));

type IteratorOptions = { preventCancel?: boolean };
type StreamPair<R, W> = { readable: ReadableStream<R>; writable: WritableStream<W> };

export let readableCore: <R>(stream: ReadableStream<R>) => Readable<R>;
/** The public stream for `core`, which the caller keeps to drive it. */
export let wrapReadable: <R>(core: Readable<R>) => ReadableStream<R>;
export let isReadableStream: (value: unknown) => value is ReadableStream;

export class ReadableStream<R = unknown> {
  #core: Readable<R>;

  static {
    isReadableStream = (value): value is ReadableStream => typeof value === "object" && value !== null && #core in value;
    readableCore = stream => {
      if (!isReadableStream(stream)) throw new TypeError("Expected a ReadableStream");
      return stream.#core;
    };
    wrapReadable = <R>(core: Readable<R>) => new ReadableStream<R>(internal as never, core);
  }

  constructor(underlyingSource?: object, queuingStrategy?: object) {
    if (underlyingSource as unknown === internal) {
      this.#core = queuingStrategy as Readable<R>;
      return;
    }
    if (underlyingSource === null) throw new TypeError("The underlying source must be an object");
    const queuing = strategy(queuingStrategy, 1);
    const owner = dictionary(underlyingSource, "The underlying source");
    const cancel = promiseCallback(owner, "cancel"), pull = promiseCallback(owner, "pull"), start = callback(owner, "start");
    const { type } = owner;
    if (type !== undefined) throw new TypeError(`Unsupported underlying source type '${String(type)}'`);
    const source: Source = {
      start: () => start?.(controller),
      pull: () => pull?.(controller),
      cancel: reason => cancel?.(reason),
    };
    this.#core = new Readable<R>(source, queuing);
    const controller = new ReadableStreamDefaultController<R>(internal, this.#core);
    this.#core.start();
  }

  static from<R>(iterable: AsyncIterable<R> | Iterable<R | PromiseLike<R>>): ReadableStream<R> {
    return wrapReadable(fromIterable(iterable));
  }

  get locked(): boolean { return this.#core.reader !== undefined; }

  cancel(reason?: unknown): Promise<undefined> {
    return attempt(() => {
      if (this.locked) throw new TypeError("Cannot cancel a locked stream");
      return this.#core.cancel(reason);
    });
  }

  getReader(options?: object): ReadableStreamDefaultReader<R> {
    const { mode } = dictionary(options, "The options") as { mode?: unknown };
    if (mode !== undefined) throw new TypeError(`Unsupported reader mode '${String(mode)}'`);
    return new ReadableStreamDefaultReader<R>(this);
  }

  pipeThrough<O>(transform: StreamPair<O, R>, options?: object): ReadableStream<O> {
    const core = this.#core;
    const pair = dictionary(transform, "The transform") as StreamPair<O, R>;
    const { readable } = pair;
    readableCore(readable);
    react(pipe(core, writableCore(pair.writable), pipeOptions(options)), undefined, () => {});
    return readable;
  }

  pipeTo(destination: WritableStream<R>, options?: object): Promise<undefined> {
    return attempt(() => pipe(this.#core, writableCore(destination), pipeOptions(options)));
  }

  tee(): [ReadableStream<R>, ReadableStream<R>] {
    const [first, second] = tee(this.#core);
    return [wrapReadable(first), wrapReadable(second)];
  }

  values(options?: IteratorOptions): AsyncIterableIterator<R> {
    const preventCancel = Boolean(dictionary(options, "The options").preventCancel);
    const iterator = Object.create(iteratorPrototype) as AsyncIterableIterator<R>;
    iterators.set(iterator, { reader: new Reader(this.#core) as Reader<unknown>, preventCancel, last: undefined, done: false });
    return iterator;
  }
  declare [Symbol.asyncIterator]: (options?: IteratorOptions) => AsyncIterableIterator<R>;

  get [Symbol.toStringTag](): string { return "ReadableStream"; }
}
Object.defineProperty(ReadableStream.prototype, Symbol.asyncIterator, {
  value: ReadableStream.prototype.values, configurable: true, writable: true,
});
