// SPDX-License-Identifier: MIT

import { ByteLengthQueuingStrategy, CountQueuingStrategy } from "./queue.js";
import { ReadableStream, ReadableStreamDefaultController, ReadableStreamDefaultReader } from "./readable.js";
import { createTextStreams } from "./text.js";
import type { DecoderConstructor, EncoderConstructor } from "./text.js";
import { TransformStream, TransformStreamDefaultController } from "./transform.js";
import { WritableStream, WritableStreamDefaultController, WritableStreamDefaultWriter } from "./writable.js";

/** Installs the Streams API without byte streams, whose `type` and reader `mode` are rejected. */
export function installStreams(
  global: Record<PropertyKey, unknown>, TextDecoder: DecoderConstructor, TextEncoder: EncoderConstructor,
): void {
  Object.assign(global, {
    ReadableStream, ReadableStreamDefaultReader, ReadableStreamDefaultController,
    WritableStream, WritableStreamDefaultWriter, WritableStreamDefaultController,
    TransformStream, TransformStreamDefaultController,
    CountQueuingStrategy, ByteLengthQueuingStrategy,
    ...createTextStreams(TextDecoder, TextEncoder),
  });
}
