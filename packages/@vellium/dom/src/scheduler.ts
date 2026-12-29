// SPDX-License-Identifier: MIT
// Prioritized Task Scheduling: scheduler.postTask() and scheduler.yield(),
// with TaskController and TaskSignal. The engine's one task queue keeps the
// tasks, so they take turns with timers, messages and the tasks of frames.

import { AbortController, AbortSignal, constructSignal, followSignals, whenAborted } from "./abort.js";
import { dispatchTrustedEvent, DOMException, Event } from "./events.js";
import { reflectedEvent } from "./handlers.js";
import { webInterfaces } from "./interfaces.js";

export type SchedulerHost = {
  /** Adds a task to those of a rank, from 0, and returns its number. */
  scheduleTask(callback: () => void, rank: number, delay: number): number;
  moveTasks(ids: number[], rank: number): void;
  cancelTasks(ids: number[]): void;
  /** Reads, and with an argument sets, what the running task and its promises carry. */
  taskState(...state: unknown[]): unknown;
};

const priorities = ["user-blocking", "user-visible", "background"] as const;
type Priority = typeof priorities[number];

type PriorityState = {
  priority: Priority;
  changing: boolean;
  dependents: Set<WeakRef<TaskSignal>>;
  /** The tasks that move when the priority changes, by their number, with how each finds its rank. */
  tasks: Map<number, boolean>;
  host: SchedulerHost | null;
};
const states = new WeakMap<AbortSignal, PriorityState>();
/** Signals whose tasks end with them. */
const abortable = new WeakMap<AbortSignal, Map<number, (reason: unknown) => void>>();

function priorityOf(value: unknown): Priority {
  const text = String(value) as Priority;
  if (!priorities.includes(text)) throw new TypeError(`The provided value '${text}' is not a valid enum value of type TaskPriority.`);
  return text;
}

/** Rank 0 goes first. The continuations of a priority go before its other tasks. */
const rankOf = (priority: Priority, continuation: boolean) => priorities.indexOf(priority) * 2 + (continuation ? 0 : 1);

function newSignal(priority: Priority): TaskSignal {
  const signal = new TaskSignal(constructSignal);
  states.set(signal, { priority, changing: false, dependents: new Set(), tasks: new Map(), host: null });
  return signal;
}

function changePriority(signal: TaskSignal, priority: Priority): void {
  const state = states.get(signal)!;
  if (state.changing) throw new DOMException("Cannot change priority when a prioritychange event is in progress.", "NotAllowedError");
  if (state.priority === priority) return;
  state.changing = true;
  try {
    const previousPriority = state.priority;
    state.priority = priority;
    for (const continuation of [true, false]) {
      const ids = [...state.tasks].filter(([, kind]) => kind === continuation).map(([id]) => id);
      if (ids.length !== 0) state.host!.moveTasks(ids, rankOf(priority, continuation));
    }
    dispatchTrustedEvent(signal, new TaskPriorityChangeEvent("prioritychange", { previousPriority }));
    for (const dependent of state.dependents) {
      const target = dependent.deref();
      if (target === undefined) state.dependents.delete(dependent);
      else changePriority(target, priority);
    }
  } finally {
    state.changing = false;
  }
}

export class TaskPriorityChangeEvent extends Event {
  readonly #previousPriority: Priority;
  constructor(type: string, init: ConstructorParameters<typeof Event>[1] & { previousPriority: Priority }) {
    if (arguments.length < 2) throw new TypeError("TaskPriorityChangeEvent requires a type and an init");
    if (init?.previousPriority === undefined) throw new TypeError("required member previousPriority is undefined.");
    super(type, init);
    this.#previousPriority = priorityOf(init.previousPriority);
  }
  get previousPriority(): Priority { return this.#previousPriority; }
}

export class TaskSignal extends AbortSignal {
  get priority(): Priority { return states.get(this)!.priority; }

  static override any(signals: Iterable<AbortSignal>, init?: { priority?: Priority | TaskSignal } | null): TaskSignal {
    if (arguments.length === 0) throw new TypeError("TaskSignal.any requires signals");
    const given = init?.priority;
    const source = given instanceof TaskSignal ? states.get(given)! : null;
    const signal = newSignal(source === null ? given === undefined ? "user-visible" : priorityOf(given) : source.priority);
    followSignals(signal, signals);
    source?.dependents.add(new WeakRef(signal));
    return signal;
  }
}
export interface TaskSignal { onprioritychange: ((event: Event) => unknown) | null }
reflectedEvent(TaskSignal.prototype, "prioritychange");

export class TaskController extends AbortController {
  constructor(init?: { priority?: Priority } | null) {
    super(constructSignal, newSignal(init?.priority === undefined ? "user-visible" : priorityOf(init.priority)));
  }
  setPriority(priority: Priority): void {
    if (arguments.length === 0) throw new TypeError("setPriority requires a priority");
    changePriority(this.signal as TaskSignal, priorityOf(priority));
  }
}

webInterfaces(TaskController, TaskPriorityChangeEvent, TaskSignal);

/** Where a task takes its priority from, and what aborts it. */
class TaskState {
  readonly priority: Priority | TaskSignal;
  readonly signal: AbortSignal | null;
  constructor(priority: Priority | TaskSignal, signal: AbortSignal | null) {
    this.priority = priority;
    this.signal = signal;
  }
}
const idleState = new TaskState("background", null);

/** Runs an idle callback, whose scheduler.yield() goes on in the background. */
export function runIdleCallback(host: Partial<SchedulerHost>, callback: () => void): void {
  host.taskState?.(idleState);
  try { callback(); } finally { host.taskState?.(undefined); }
}

function delayOf(value: unknown): number {
  const delay = Math.trunc(Number(value));
  if (!Number.isFinite(delay) || delay < 0 || delay > Number.MAX_SAFE_INTEGER) {
    throw new TypeError("Failed to read the 'delay' property from 'SchedulerPostTaskOptions': Value is outside the 'unsigned long long' value range.");
  }
  return delay;
}

const token = Symbol("Scheduler constructor");

export function installScheduler(global: Record<PropertyKey, unknown>, host: SchedulerHost): void {
  /** Queues the task, and forgets it on its signals once it ran. */
  function schedule(state: TaskState, continuation: boolean, delay: number, run: () => void, fail: (reason: unknown) => void): void {
    const source = typeof state.priority === "string" ? null : states.get(state.priority)!;
    const tasks = state.signal === null ? null : abortableTasks(state.signal);
    const id = host.scheduleTask(() => {
      source?.tasks.delete(id);
      // A task that aborts its own signal while it runs has failed.
      run();
      tasks?.delete(id);
    }, rankOf(source === null ? state.priority as Priority : source.priority, continuation), delay);
    if (source !== null) {
      source.host = host;
      source.tasks.set(id, continuation);
    }
    tasks?.set(id, reason => {
      source?.tasks.delete(id);
      fail(reason);
    });
  }

  function abortableTasks(signal: AbortSignal): Map<number, (reason: unknown) => void> {
    let tasks = abortable.get(signal);
    if (tasks === undefined) {
      const own: Map<number, (reason: unknown) => void> = tasks = new Map();
      abortable.set(signal, own);
      whenAborted(signal, () => {
        host.cancelTasks([...own.keys()]);
        for (const fail of own.values()) fail(signal.reason);
        own.clear();
      });
    }
    return tasks;
  }

  class Scheduler {
    constructor(check: symbol) { if (check !== token) throw new TypeError("Illegal constructor"); }

    // One promise each, since a second one inside it would settle some microtasks later.
    postTask<T>(callback: () => T, options?: { signal?: AbortSignal; priority?: Priority; delay?: number } | null): Promise<Awaited<T>> {
      return new Promise<Awaited<T>>((resolve, reject) => {
        if (typeof callback !== "function") throw new TypeError("parameter 1 is not of type 'Function'.");
        if (options !== undefined && options !== null && typeof options !== "object" && typeof options !== "function") {
          throw new TypeError("The provided value is not of type 'SchedulerPostTaskOptions'.");
        }
        const delay = options?.delay === undefined ? 0 : delayOf(options.delay);
        const priority = options?.priority === undefined ? undefined : priorityOf(options.priority);
        const signal = options?.signal ?? null;
        if (signal !== null && !(signal instanceof AbortSignal)) throw new TypeError("member signal is not of type 'AbortSignal'.");
        signal?.throwIfAborted();
        const state = new TaskState(priority ?? (signal instanceof TaskSignal ? signal : "user-visible"), signal);
        schedule(state, false, delay, () => {
          host.taskState(state);
          try { resolve(callback() as Awaited<T>); }
          catch (error) { reject(error); }
          finally { host.taskState(undefined); }
        }, reject);
      });
    }

    yield(): Promise<void> {
      return new Promise<void>((resolve, reject) => {
        const current = host.taskState();
        const state = current instanceof TaskState ? current : new TaskState("user-visible", null);
        state.signal?.throwIfAborted();
        schedule(state, true, 0, resolve, reject);
      });
    }
  }
  webInterfaces(Scheduler);
  Object.assign(global, { scheduler: new Scheduler(token), Scheduler, TaskController, TaskPriorityChangeEvent, TaskSignal });
}
