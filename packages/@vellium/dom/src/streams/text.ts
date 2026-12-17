// SPDX-License-Identifier: MIT

import { TransformStream } from "./transform.js";
import type { TransformStreamDefaultController } from "./transform.js";

type Decoder = {
  readonly encoding: string; readonly fatal: boolean; readonly ignoreBOM: boolean;
  decode(input?: ArrayBuffer | ArrayBufferView, options?: { stream?: boolean }): string;
};
export type DecoderConstructor = new (label?: string, options?: { fatal?: boolean; ignoreBOM?: boolean }) => Decoder;
export type EncoderConstructor = new () => { encode(input: string): Uint8Array<ArrayBuffer> };

export function createTextStreams(TextDecoder: DecoderConstructor, TextEncoder: EncoderConstructor): Record<string, unknown> {
  class TextDecoderStream {
    readonly #decoder: Decoder;
    readonly #transform: TransformStream<ArrayBuffer | ArrayBufferView, string>;
    constructor(label?: string, options?: { fatal?: boolean; ignoreBOM?: boolean }) {
      const decoder = this.#decoder = new TextDecoder(label, options);
      const enqueue = (text: string, controller: TransformStreamDefaultController<string>) => {
        if (text !== "") controller.enqueue(text);
      };
      this.#transform = new TransformStream({
        transform(chunk: ArrayBuffer | undefined, controller: TransformStreamDefaultController<string>) {
          if (chunk === undefined) throw new TypeError("Expected an ArrayBuffer or ArrayBufferView");
          enqueue(decoder.decode(chunk, { stream: true }), controller);
        },
        flush: (controller: TransformStreamDefaultController<string>) => enqueue(decoder.decode(), controller),
      });
    }
    get encoding(): string { return this.#decoder.encoding; }
    get fatal(): boolean { return this.#decoder.fatal; }
    get ignoreBOM(): boolean { return this.#decoder.ignoreBOM; }
    get readable() { return this.#transform.readable; }
    get writable() { return this.#transform.writable; }
    get [Symbol.toStringTag](): string { return "TextDecoderStream"; }
  }

  class TextEncoderStream {
    readonly #transform: TransformStream<string, Uint8Array<ArrayBuffer>>;
    constructor() {
      const encoder = new TextEncoder();
      // A chunk may end between the halves of a surrogate pair.
      let pending = "";
      this.#transform = new TransformStream({
        transform(chunk: unknown, controller: TransformStreamDefaultController<Uint8Array>) {
          const text = pending + String(chunk);
          pending = /[\ud800-\udbff]$/.test(text) ? text.slice(-1) : "";
          if (text.length > pending.length) controller.enqueue(encoder.encode(text.slice(0, text.length - pending.length)));
        },
        flush(controller: TransformStreamDefaultController<Uint8Array>) {
          if (pending !== "") controller.enqueue(encoder.encode("�"));
        },
      });
    }
    get encoding(): string { return "utf-8"; }
    get readable() { return this.#transform.readable; }
    get writable() { return this.#transform.writable; }
    get [Symbol.toStringTag](): string { return "TextEncoderStream"; }
  }
  return { TextDecoderStream, TextEncoderStream };
}
