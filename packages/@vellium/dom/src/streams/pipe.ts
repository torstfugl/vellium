// SPDX-License-Identifier: MIT

import { AbortSignal } from "../abort.js";
import { attempt, dictionary, react } from "./common.js";
import { Reader } from "./readable-core.js";
import type { Readable } from "./readable-core.js";
import { Writer } from "./writable-core.js";
import type { Writable } from "./writable-core.js";

type PipeOptions = { preventAbort: boolean; preventCancel: boolean; preventClose: boolean; signal: AbortSignal | undefined };
type Failure = { reason: unknown };

export function pipeOptions(value: unknown): PipeOptions {
  const options = dictionary(value, "The options");
  const preventAbort = Boolean(options.preventAbort);
  const preventCancel = Boolean(options.preventCancel);
  const preventClose = Boolean(options.preventClose);
  const { signal } = options;
  if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError("signal must be an AbortSignal");
  return { preventAbort, preventCancel, preventClose, signal };
}

/** The Streams standard's ReadableStreamPipeTo. */
export function pipe<T>(source: Readable<T>, target: Writable<T>, options: PipeOptions): Promise<undefined> {
  if (source.reader !== undefined || target.writer !== undefined) throw new TypeError("Cannot pipe a locked stream");
  const { preventAbort, preventCancel, preventClose, signal } = options;
  const reader = new Reader(source), writer = new Writer(target);
  source.disturbed = true;
  const { promise, resolve, reject } = Promise.withResolvers<undefined>();
  let stopping = false;
  let write: Promise<unknown> = Promise.resolve();

  const finalize = (failure?: Failure): void => {
    writer.release();
    reader.release();
    signal?.removeEventListener("abort", abort);
    if (failure === undefined) resolve(undefined);
    else reject(failure.reason);
  };
  /** Waits for the last write, including any that started while waiting. */
  const written = (): Promise<void> => {
    const last = write;
    return react(last, () => last === write ? undefined : written());
  };
  const stop = (action?: () => Promise<unknown>, failure?: Failure): void => {
    if (stopping) return;
    stopping = true;
    const finish = () => {
      if (action === undefined) finalize(failure);
      else react(action(), () => finalize(failure), reason => finalize({ reason }));
    };
    if (target.state === "writable" && !target.closing) react(written(), finish);
    else finish();
  };
  const abort = (): void => {
    const { reason } = signal!;
    stop(() => Promise.all([
      !preventAbort && target.state === "writable" ? target.abort(reason) : undefined,
      !preventCancel && source.state === "readable" ? source.cancel(reason) : undefined,
    ]), { reason });
  };
  if (signal?.aborted) {
    abort();
    return promise;
  }
  signal?.addEventListener("abort", abort);

  const sourceFailed = (reason: unknown) => stop(preventAbort ? undefined : () => target.abort(reason), { reason });
  const targetFailed = (reason: unknown) => stop(preventCancel ? undefined : () => source.cancel(reason), { reason });
  const sourceClosed = () => stop(preventClose ? undefined : () => writer.closeOrPropagate());
  // A stream that has already ended stops the pipe now, and errors come first.
  if (source.state === "errored") sourceFailed(source.stored);
  if (target.state === "errored") targetFailed(target.stored);
  if (source.state === "closed") sourceClosed();
  if (target.closing || target.state === "closed") targetFailed(new TypeError("The destination is closed"));
  react(reader.closed.promise, sourceClosed, sourceFailed);
  react(writer.closed.promise, undefined, targetFailed);

  const next = (): void => {
    if (stopping) return;
    react(writer.ready.promise, () => {
      if (stopping) return;
      reader.read({
        chunk(value) {
          // The write waits a microtask so that enqueue() never calls a sink's write.
          write = react(Promise.resolve(), () => {
            const result = react(attempt(() => writer.write(value)), undefined, () => {});
            next();
            return result;
          });
        },
        close() {},
        error() {},
      });
    }, () => {});
  };
  next();
  return promise;
}
