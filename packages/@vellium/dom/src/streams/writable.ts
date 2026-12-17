// SPDX-License-Identifier: MIT

import type { AbortSignal } from "../abort.js";
import { attempt, callback, dictionary, promiseCallback } from "./common.js";
import { strategy } from "./queue.js";
import { Writable, Writer } from "./writable-core.js";
import type { Sink } from "./writable-core.js";

const internal = Symbol("internal stream");

export class WritableStreamDefaultController {
  #stream: Writable<never>;
  constructor(token: typeof internal, stream: Writable<never>) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    this.#stream = stream;
  }
  get signal(): AbortSignal { return this.#stream.aborter.signal; }
  error(reason?: unknown): void { this.#stream.error(reason); }
  get [Symbol.toStringTag](): string { return "WritableStreamDefaultController"; }
}

export class WritableStreamDefaultWriter<W = unknown> {
  #writer: Writer<W>;
  constructor(stream: WritableStream<W>) { this.#writer = new Writer(writableCore(stream)); }
  get closed(): Promise<undefined> { return this.#writer.closed.promise; }
  get ready(): Promise<undefined> { return this.#writer.ready.promise; }
  get desiredSize(): number | null { return this.#writer.desiredSize; }
  write(chunk?: W): Promise<undefined> { return attempt(() => this.#writer.write(chunk as W)); }
  close(): Promise<undefined> { return attempt(() => this.#writer.attached().close()); }
  abort(reason?: unknown): Promise<undefined> { return attempt(() => this.#writer.attached().abort(reason)); }
  releaseLock(): void { this.#writer.release(); }
  get [Symbol.toStringTag](): string { return "WritableStreamDefaultWriter"; }
}

export let writableCore: <W>(stream: WritableStream<W>) => Writable<W>;
export let wrapWritable: <W>(core: Writable<W>) => WritableStream<W>;

export class WritableStream<W = unknown> {
  #core: Writable<W>;

  static {
    writableCore = stream => {
      if (typeof stream !== "object" || stream === null || !(#core in stream)) throw new TypeError("Expected a WritableStream");
      return stream.#core;
    };
    wrapWritable = <W>(core: Writable<W>) => new WritableStream<W>(internal as never, core);
  }

  constructor(underlyingSink?: object, queuingStrategy?: object) {
    if (underlyingSink as unknown === internal) {
      this.#core = queuingStrategy as Writable<W>;
      return;
    }
    if (underlyingSink === null) throw new TypeError("The underlying sink must be an object");
    const queuing = strategy(queuingStrategy, 1);
    const owner = dictionary(underlyingSink, "The underlying sink");
    const abort = promiseCallback(owner, "abort"), close = promiseCallback(owner, "close");
    const start = callback(owner, "start");
    const { type } = owner;
    const write = promiseCallback(owner, "write");
    if (type !== undefined) throw new RangeError("An underlying sink cannot have a type");
    const sink: Sink<W> = {
      start: () => start?.(controller),
      write: chunk => write?.(chunk, controller),
      close: () => close?.(),
      abort: reason => abort?.(reason),
    };
    this.#core = new Writable<W>(sink, queuing);
    const controller = new WritableStreamDefaultController(internal, this.#core as Writable<never>);
    this.#core.start();
  }

  get locked(): boolean { return this.#core.writer !== undefined; }
  #unlocked(): Writable<W> {
    if (this.locked) throw new TypeError("The stream is locked to a writer");
    return this.#core;
  }
  abort(reason?: unknown): Promise<undefined> { return attempt(() => this.#unlocked().abort(reason)); }
  close(): Promise<undefined> { return attempt(() => this.#unlocked().close()); }
  getWriter(): WritableStreamDefaultWriter<W> { return new WritableStreamDefaultWriter<W>(this); }
  get [Symbol.toStringTag](): string { return "WritableStream"; }
}
