// SPDX-License-Identifier: MIT
// The Web Locks API. The host keeps the queues, which all windows and workers
// of an origin share. Workers have it too, so it needs no document.

import { AbortSignal } from "./abort.js";
import { DOMException } from "./events.js";
import { webInterfaces } from "./interfaces.js";

type Mode = "exclusive" | "shared";
type Options = { mode?: Mode; ifAvailable?: boolean; steal?: boolean; signal?: AbortSignal };
type Callback = (lock: Lock | null) => unknown;
export type LockHost = {
  lockWatch(heard: (kind: "grant" | "stolen", name: string, number: number) => void): void;
  /** False when the lock is not available, and only then. */
  lockRequest(number: number, name: string, exclusive: boolean, how: "wait" | "ifAvailable" | "steal"): boolean;
  lockRelease(number: number, name: string): void;
  lockQuery(): [name: string, exclusive: boolean, held: boolean, client: number][];
};

const token = Symbol("lock constructor");

export class Lock {
  readonly #name: string;
  readonly #mode: Mode;
  constructor(given: symbol, name: string, mode: Mode) {
    if (given !== token) throw new TypeError("Illegal constructor");
    this.#name = name;
    this.#mode = mode;
  }
  get name(): string { return this.#name; }
  get mode(): Mode { return this.#mode; }
}

export class LockManager {
  readonly #host: LockHost;
  readonly #requests = new Map<number, { granted: () => void; stolen: () => void }>();
  #last = 0;
  constructor(given: symbol, host: LockHost) {
    if (given !== token) throw new TypeError("Illegal constructor");
    this.#host = host;
    host.lockWatch((kind, _, number) => {
      const request = this.#requests.get(number);
      if (kind === "grant") request?.granted();
      else request?.stolen();
    });
  }

  async request(name: string, ...rest: unknown[]): Promise<unknown> {
    const callback = rest[rest.length === 1 ? 0 : 1] as Callback, options = (rest.length > 1 ? rest[0] as Options : null) ?? {};
    const refuse = (message: string, name: string) => new DOMException(`Failed to execute 'request' on 'LockManager': ${message}`, name);
    if (rest.length === 0) throw new TypeError("Failed to execute 'request' on 'LockManager': 2 arguments required, but only 1 present.");
    if (typeof callback !== "function") throw new TypeError("Failed to execute 'request' on 'LockManager': The callback provided as parameter is not a function.");
    name = String(name);
    const { mode = "exclusive", ifAvailable = false, steal = false, signal } = options;
    if (mode !== "exclusive" && mode !== "shared") {
      throw new TypeError(`Failed to execute 'request' on 'LockManager': Failed to read the 'mode' property from 'LockOptions': The provided value '${mode}' is not a valid enum value of type LockMode.`);
    }
    if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError("Failed to execute 'request' on 'LockManager': member signal is not of type AbortSignal.");
    if (name.startsWith("-")) throw refuse("Names cannot start with '-'.", "NotSupportedError");
    if (steal && ifAvailable) throw refuse("The 'steal' and 'ifAvailable' options cannot be used together.", "NotSupportedError");
    if (steal && mode !== "exclusive") throw refuse("The 'steal' option may only be used with 'exclusive' locks.", "NotSupportedError");
    if (signal !== undefined && (steal || ifAvailable)) {
      throw refuse(`The 'signal' and '${steal ? "steal" : "ifAvailable"}' options cannot be used together.`, "NotSupportedError");
    }
    signal?.throwIfAborted();

    const number = ++this.#last;
    const { promise, resolve, reject } = Promise.withResolvers<unknown>();
    const release = () => {
      this.#requests.delete(number);
      this.#host.lockRelease(number, name);
    };
    const abort = () => {
      release();
      reject(signal!.reason);
    };
    this.#requests.set(number, {
      granted: () => {
        signal?.removeEventListener("abort", abort);
        const result = new Promise(resolve => resolve(callback(new Lock(token, name, mode))));
        result.then(release, release);
        result.then(resolve, reject);
      },
      stolen: () => {
        this.#requests.delete(number);
        reject(new DOMException("Lock broken by another request with the 'steal' option.", "AbortError"));
      },
    });
    signal?.addEventListener("abort", abort, { once: true });
    if (!this.#host.lockRequest(number, name, mode === "exclusive", steal ? "steal" : ifAvailable ? "ifAvailable" : "wait")) {
      this.#requests.delete(number);
      return callback(null);
    }
    return promise;
  }

  async query(): Promise<{ held: object[]; pending: object[] }> {
    const found = { held: [] as object[], pending: [] as object[] };
    for (const [name, exclusive, held, client] of this.#host.lockQuery()) {
      found[held ? "held" : "pending"].push({ clientId: String(client), mode: exclusive ? "exclusive" : "shared", name });
    }
    return found;
  }
}
webInterfaces(Lock, LockManager);

export const makeLocks = (host: LockHost): LockManager => new LockManager(token, host);
