// SPDX-License-Identifier: MIT

// Apps may patch Promise.prototype.then, which stream internals must not see.
const then = Promise.prototype.then;

export function react<T, R = T, E = never>(
  promise: Promise<T>, done?: (value: T) => R | PromiseLike<R>, failed?: (reason: unknown) => E | PromiseLike<E>,
): Promise<R | E> {
  return Reflect.apply(then, promise, [done, failed]) as Promise<R | E>;
}

/** Runs `action` so that a throw becomes a rejection, as for WebIDL operations that return a promise. */
export function attempt<T>(action: () => T | PromiseLike<T>): Promise<T> {
  try {
    return Promise.resolve(action());
  } catch (error) {
    return Promise.reject(error);
  }
}

/** A promise that the stream owning it settles, and whose state it can read. */
export class Settler<T = undefined> {
  readonly promise: Promise<T>;
  pending = true;
  #resolve!: (value: T | PromiseLike<T>) => void;
  #reject!: (reason: unknown) => void;

  constructor() {
    this.promise = new Promise<T>((resolve, reject) => {
      this.#resolve = resolve;
      this.#reject = reject;
    });
  }
  resolve(value: T | PromiseLike<T>): void {
    this.pending = false;
    this.#resolve(value);
  }
  reject(reason: unknown): void {
    this.pending = false;
    this.#reject(reason);
  }
  /** Rejects without an unhandled rejection report, for promises an app may never look at. */
  rejectHandled(reason: unknown): void {
    this.reject(reason);
    react(this.promise, undefined, () => {});
  }
}

type Dictionary = Readonly<Record<string, unknown>>;
/** An absent dictionary, which does not see properties that a page adds to Object.prototype. */
export const empty: Dictionary = Object.freeze(Object.create(null));

export function dictionary(value: unknown, what: string): Dictionary {
  if (value === undefined || value === null) return empty;
  if (typeof value !== "object" && typeof value !== "function") throw new TypeError(`${what} must be an object`);
  return value as Dictionary;
}

type Callback = (...args: unknown[]) => unknown;

/** The callback `name` of an underlying source, sink or transformer, bound to it. */
export function callback(owner: Dictionary, name: string): Callback | undefined {
  const value = owner[name];
  if (value === undefined) return undefined;
  if (typeof value !== "function") throw new TypeError(`${name} must be a function`);
  return (...args) => Reflect.apply(value, owner, args);
}

/** As `callback`, for one that returns a promise. WebIDL wraps even a promise in a new one. */
export function promiseCallback(owner: Dictionary, name: string): Callback | undefined {
  const run = callback(owner, name);
  return run && ((...args) => new Promise(resolve => resolve(run(...args))));
}
