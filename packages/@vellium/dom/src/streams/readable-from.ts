// SPDX-License-Identifier: MIT

import { Readable } from "./readable-core.js";

function object<T>(value: T, what: string): T & object {
  if (typeof value !== "object" && typeof value !== "function" || value === null) throw new TypeError(`${what} is not an object`);
  return value;
}

/** The stream behind ReadableStream.from. */
export function fromIterable<R>(iterable: AsyncIterable<R> | Iterable<R | PromiseLike<R>>): Readable<R> {
  object(iterable, "The value");
  const asyncMethod = (iterable as AsyncIterable<R>)[Symbol.asyncIterator] ?? undefined;
  const method = asyncMethod ?? (iterable as Iterable<R>)[Symbol.iterator];
  if (typeof method !== "function") throw new TypeError("The value is not iterable");
  const iterator = object(Reflect.apply(method, iterable, []) as AsyncIterator<R>, "The iterator");
  const { next } = iterator;
  const core: Readable<R> = new Readable<R>({
    async pull() {
      const result = object(await Reflect.apply(next, iterator, []) as IteratorResult<R>, "The iterator result");
      if (result.done) {
        core.close();
        return;
      }
      // A sync iterator's values are awaited, as for await does.
      core.enqueue(asyncMethod === undefined ? await result.value : result.value);
    },
    async cancel(reason) {
      const stop = iterator.return as ((value: unknown) => unknown) | null | undefined;
      if (stop === undefined || stop === null) return;
      object(await Reflect.apply(stop, iterator, [reason]), "The iterator result");
    },
  }, { limit: 0, size: () => 1 });
  return core.start();
}
