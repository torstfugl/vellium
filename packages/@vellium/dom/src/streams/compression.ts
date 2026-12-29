// SPDX-License-Identifier: MIT

import { webInterfaces } from "../interfaces.js";
import { TransformStream } from "./transform.js";
import type { ReadableStream } from "./readable.js";
import type { TransformStreamDefaultController } from "./transform.js";
import type { WritableStream } from "./writable.js";

export type CodecHost = {
  /** Opens a compressor or decompressor for a format; returns its id. */
  codecOpen(format: string, decompress: boolean): number;
  /** What comes out for more input. Throws a TypeError for bad data. A codec that ended or failed is closed. */
  codecRun(id: number, data: Uint8Array, end: boolean): Uint8Array<ArrayBuffer>;
  codecClose(id: number): void;
};

type Bytes = Uint8Array<ArrayBuffer>;

const formats = ["deflate", "deflate-raw", "gzip"];
/** The most that one chunk holds in Chromium. */
const chunkSize = 65536;

/** Installs the Compression API. */
export function installCompression(global: Record<PropertyKey, unknown>, host: CodecHost): void {
  // The host's state of a stream that is dropped before its end.
  const abandoned = new FinalizationRegistry<number>(id => host.codecClose(id));

  function codecStream(name: string, given: unknown[], decompress: boolean): TransformStream<unknown, Bytes> {
    if (given.length === 0) throw new TypeError(`Failed to construct '${name}': 1 argument required, but only 0 present.`);
    const format = String(given[0]);
    if (!formats.includes(format)) throw new TypeError(`Failed to construct '${name}': Unsupported compression format: '${format}'`);
    const id = host.codecOpen(format, decompress);
    const run = (data: Uint8Array, end: boolean, controller: TransformStreamDefaultController<Bytes>) => {
      const output = host.codecRun(id, data, end);
      if (output.length <= chunkSize) {
        if (output.length !== 0) controller.enqueue(output);
      } else for (let at = 0; at < output.length; at += chunkSize) controller.enqueue(output.slice(at, at + chunkSize));
    };
    const transform = (chunk: unknown, controller: TransformStreamDefaultController<Bytes>) => {
      const bytes = ArrayBuffer.isView(chunk) ? new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength)
        : Object.prototype.toString.call(chunk) === "[object ArrayBuffer]" ? new Uint8Array(chunk as ArrayBuffer) : undefined;
      if (bytes === undefined) throw new TypeError("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
      run(bytes, false, controller);
    };
    abandoned.register(transform, id);
    return new TransformStream({
      transform,
      flush: (controller: TransformStreamDefaultController<Bytes>) => run(new Uint8Array(0), true, controller),
      cancel: () => host.codecClose(id),
    });
  }

  class CompressionStream {
    readonly #stream: TransformStream<unknown, Bytes>;
    constructor(format: string) { this.#stream = codecStream("CompressionStream", [...arguments], false); }
    get readable(): ReadableStream<Bytes> { return this.#stream.readable; }
    get writable(): WritableStream<unknown> { return this.#stream.writable; }
  }
  class DecompressionStream {
    readonly #stream: TransformStream<unknown, Bytes>;
    constructor(format: string) { this.#stream = codecStream("DecompressionStream", [...arguments], true); }
    get readable(): ReadableStream<Bytes> { return this.#stream.readable; }
    get writable(): WritableStream<unknown> { return this.#stream.writable; }
  }
  webInterfaces(CompressionStream, DecompressionStream);
  Object.assign(global, { CompressionStream, DecompressionStream });
}
