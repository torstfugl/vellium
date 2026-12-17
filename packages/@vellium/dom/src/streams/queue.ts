// SPDX-License-Identifier: MIT

import { dictionary } from "./common.js";

/** A queue that tracks the total size of its chunks, the Streams standard's queue-with-sizes. */
export class SizedQueue<T> {
  #items: ({ value: T; size: number } | undefined)[] = [];
  #head = 0;
  #total = 0;

  get total(): number { return this.#total; }
  get empty(): boolean { return this.#head === this.#items.length; }

  push(value: T, size: number): void {
    if (!(size >= 0) || size === Infinity) throw new RangeError("A chunk's size must be a finite, non-negative number");
    this.#items.push({ value, size });
    this.#total += size;
  }
  peek(): T { return this.#items[this.#head]!.value; }
  shift(): T {
    const { value, size } = this.#items[this.#head]!;
    this.#items[this.#head++] = undefined;
    if (this.#head > 32 && this.#head * 2 > this.#items.length) {
      this.#items = this.#items.slice(this.#head);
      this.#head = 0;
    }
    this.#total = Math.max(0, this.#total - size);
    return value;
  }
  clear(): void {
    this.#items = [];
    this.#head = this.#total = 0;
  }
}

export type Strategy = { limit: number; size: (chunk: unknown) => number };

export function strategy(value: unknown, defaultLimit: number): Strategy {
  const { highWaterMark, size } = dictionary(value, "A queuing strategy");
  const limit = highWaterMark === undefined ? defaultLimit : Number(highWaterMark);
  if (size !== undefined && typeof size !== "function") throw new TypeError("A strategy's size must be a function");
  if (!(limit >= 0)) throw new RangeError("Invalid highWaterMark");
  return { limit, size: size === undefined ? () => 1 : chunk => Number(size(chunk)) };
}

function requiredHighWaterMark(init: unknown): number {
  const { highWaterMark } = dictionary(init, "The argument");
  if (highWaterMark === undefined) throw new TypeError("highWaterMark is required");
  return Number(highWaterMark);
}

// Method shorthand, because the standard's size functions are not constructors.
const { size: countSize } = { size(): number { return 1; } };
const { size: byteSize } = { size(chunk: { byteLength: number }): number { return chunk.byteLength; } };

export class CountQueuingStrategy {
  readonly #highWaterMark: number;
  constructor(init: { highWaterMark: number }) { this.#highWaterMark = requiredHighWaterMark(init); }
  get highWaterMark(): number { return this.#highWaterMark; }
  get size() { return countSize; }
  get [Symbol.toStringTag](): string { return "CountQueuingStrategy"; }
}

export class ByteLengthQueuingStrategy {
  readonly #highWaterMark: number;
  constructor(init: { highWaterMark: number }) { this.#highWaterMark = requiredHighWaterMark(init); }
  get highWaterMark(): number { return this.#highWaterMark; }
  get size() { return byteSize; }
  get [Symbol.toStringTag](): string { return "ByteLengthQueuingStrategy"; }
}
