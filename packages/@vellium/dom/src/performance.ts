// SPDX-License-Identifier: MIT

// The Performance interface with the User Timing marks and measures of the
// Performance Timeline, and PerformanceObserver for them and for long tasks.
// Vellium records no navigation, resource, paint or event timing, so
// supportedEntryTypes leaves those out and performance.timing is not defined.

import { cleanUpAfterCallback, DOMException, EventTarget } from "./events.js";
import { webInterfaces } from "./interfaces.js";

type PerformanceHost = {
  now(): number;
  cloneMessage(data: unknown): unknown;
  postTask(callback: () => void): void;
};
type MarkOptions = { detail?: unknown; startTime?: number };
type MeasureOptions = { detail?: unknown; start?: string | number; duration?: number; end?: string | number };

const token = Symbol("Performance constructor");

// The read-only attributes of PerformanceTiming, which a Window's marks may not be named after.
const timingAttributes = new Set(`navigationStart unloadEventStart unloadEventEnd redirectStart redirectEnd fetchStart
  domainLookupStart domainLookupEnd connectStart connectEnd secureConnectionStart requestStart responseStart responseEnd
  domLoading domInteractive domContentLoadedEventStart domContentLoadedEventEnd domComplete loadEventStart loadEventEnd`
  .split(/\s+/));

type EntryState = { name: string; entryType: string; startTime: number; duration: number; detail?: unknown };
const entries = new WeakMap<object, EntryState>();

export class PerformanceEntry {
  constructor(check: symbol, state?: EntryState) {
    if (check !== token || state === undefined) throw new TypeError("Illegal constructor");
    entries.set(this, state);
  }
  get name(): string { return entries.get(this)!.name; }
  get entryType(): string { return entries.get(this)!.entryType; }
  get startTime(): number { return entries.get(this)!.startTime; }
  get duration(): number { return entries.get(this)!.duration; }
  toJSON(): object {
    const { name, entryType, startTime, duration } = entries.get(this)!;
    return { name, entryType, startTime, duration };
  }
}

function timestamp(value: unknown, name: string): number {
  const number = Number(value);
  if (!Number.isFinite(number)) throw new TypeError(`${name} is not a finite number`);
  if (number < 0) throw new TypeError(`${name} cannot be negative`);
  return number;
}

/** What a long task came from. Like Chromium, it only tells that this was the window. */
class TaskAttributionTiming extends PerformanceEntry {
  get containerType(): string { return "window"; }
  get containerSrc(): string { return ""; }
  get containerId(): string { return ""; }
  get containerName(): string { return ""; }
  override toJSON(): object {
    const { containerType, containerSrc, containerId, containerName } = this;
    return { ...super.toJSON(), containerType, containerSrc, containerId, containerName };
  }
}

class PerformanceLongTaskTiming extends PerformanceEntry {
  readonly #attribution = Object.freeze([
    new TaskAttributionTiming(token, { name: "unknown", entryType: "taskattribution", startTime: 0, duration: 0 }),
  ]);
  get attribution(): readonly TaskAttributionTiming[] { return this.#attribution; }
  override toJSON(): object { return { ...super.toJSON(), attribution: this.attribution }; }
}

/** Entries for `buffered` observers, as many as Chromium keeps. */
const LONG_TASKS_KEPT = 200;

type ObserverInit = { entryTypes?: Iterable<string>; type?: string; buffered?: boolean };

/** Returns what adds a long task, by its start and duration in ms and where it ran. */
export function installPerformance(global: Record<PropertyKey, unknown>, host: PerformanceHost, measuresTasks: boolean) {
  const timeOrigin = Date.now() - host.now();
  const marks: PerformanceMark[] = [];
  const measures: PerformanceMeasure[] = [];

  function cloneDetail(detail: unknown): unknown {
    if (detail === undefined || detail === null) return null;
    try {
      return host.cloneMessage(detail);
    } catch (error) {
      if ((error as Error).name === "DataCloneError") throw new DOMException((error as Error).message, "DataCloneError");
      throw error;
    }
  }

  class PerformanceMark extends PerformanceEntry {
    constructor(markName: string, markOptions?: MarkOptions | null) {
      if (arguments.length === 0) throw new TypeError("PerformanceMark requires a name");
      const name = String(markName);
      if (timingAttributes.has(name)) throw new DOMException(`"${name}" is a PerformanceTiming attribute`, "SyntaxError");
      const startTime = markOptions?.startTime === undefined ? host.now() : timestamp(markOptions.startTime, "startTime");
      super(token, { name, entryType: "mark", startTime, duration: 0, detail: cloneDetail(markOptions?.detail) });
    }
    get detail(): unknown { return entries.get(this)!.detail; }
    override toJSON(): object { return { ...super.toJSON(), detail: this.detail }; }
  }

  class PerformanceMeasure extends PerformanceEntry {
    get detail(): unknown { return entries.get(this)!.detail; }
    override toJSON(): object { return { ...super.toJSON(), detail: this.detail }; }
  }

  function markTime(mark: string | number): number {
    if (typeof mark === "number") return timestamp(mark, "The timestamp");
    const name = String(mark);
    for (let index = marks.length - 1; index >= 0; index--) if (marks[index].name === name) return marks[index].startTime;
    if (name === "navigationStart") return 0;
    throw new DOMException(`The mark "${name}" does not exist`, "SyntaxError");
  }

  const longTasks: PerformanceLongTaskTiming[] = [];
  const supported = Object.freeze([...(measuresTasks ? ["longtask"] : []), "mark", "measure"]);
  const observers = new Set<PerformanceObserver>();
  let deliver: (observer: PerformanceObserver) => void;
  let offer: (observer: PerformanceObserver, entry: PerformanceEntry) => boolean;
  let delivering = false;

  function queueDelivery(): void {
    if (delivering) return;
    delivering = true;
    host.postTask(() => {
      delivering = false;
      for (const observer of [...observers]) deliver(observer);
    });
  }

  function publish(entry: PerformanceEntry): void {
    let wanted = false;
    for (const observer of observers) wanted = offer(observer, entry) || wanted;
    if (wanted) queueDelivery();
  }

  class PerformanceObserverEntryList {
    readonly #entries: PerformanceEntry[];
    constructor(check: symbol, list: PerformanceEntry[]) {
      if (check !== token) throw new TypeError("Illegal constructor");
      this.#entries = sorted(list);
    }
    getEntries(): PerformanceEntry[] { return [...this.#entries]; }
    getEntriesByType(type: string): PerformanceEntry[] {
      if (arguments.length === 0) throw new TypeError("getEntriesByType requires a type");
      return this.#entries.filter(entry => entry.entryType === String(type));
    }
    getEntriesByName(name: string, type?: string): PerformanceEntry[] {
      if (arguments.length === 0) throw new TypeError("getEntriesByName requires a name");
      return this.#entries.filter(entry => entry.name === String(name) && (type === undefined || entry.entryType === String(type)));
    }
  }

  type ObserverCallback = (list: PerformanceObserverEntryList, observer: PerformanceObserver, options: { droppedEntriesCount?: number }) => void;

  class PerformanceObserver {
    readonly #callback: ObserverCallback;
    /** The member of observe() that the first call used, which the later ones must use too. */
    #kind: "entryTypes" | "type" | null = null;
    #types = new Set<string>();
    #queue: PerformanceEntry[] = [];
    #tellDropped = false;

    constructor(callback: ObserverCallback) {
      if (typeof callback !== "function") throw new TypeError("Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'.");
      this.#callback = callback;
    }

    static get supportedEntryTypes(): readonly string[] { return supported; }

    observe(init?: ObserverInit | null): void {
      const type = init?.type === undefined ? undefined : String(init.type);
      const given: unknown = init?.entryTypes;
      if (given === undefined && type === undefined) {
        throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type arguments.");
      }
      if (given !== undefined && type !== undefined) {
        throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': An observe() call must not include both entryTypes and type arguments.");
      }
      if (given !== undefined && (typeof given !== "object" || given === null || !(Symbol.iterator in given))) {
        throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': The provided value cannot be converted to a sequence.");
      }
      const kind = type === undefined ? "entryTypes" : "type";
      if (this.#kind !== null && this.#kind !== kind) {
        throw new DOMException(`This PerformanceObserver has performed observe({${this.#kind}:...}, therefore it cannot perform observe({${kind}:...})`, "InvalidModificationError");
      }
      this.#kind = kind;
      const types = (type === undefined ? [...given as Iterable<unknown>].map(String) : [type]).filter(name => supported.includes(name));
      // As in Chromium, a call that names nothing it could observe changes nothing.
      if (types.length === 0) return;
      if (type === undefined) this.#types.clear();
      for (const name of types) this.#types.add(name);
      this.#tellDropped = true;
      observers.add(this);
      if (type !== undefined && init!.buffered) {
        this.#queue.push(...sorted(type === "mark" ? marks : type === "measure" ? measures : longTasks));
        if (this.#queue.length !== 0) queueDelivery();
      }
    }

    disconnect(): void {
      observers.delete(this);
      this.#types.clear();
      this.#queue = [];
    }

    takeRecords(): PerformanceEntry[] {
      const records = this.#queue;
      this.#queue = [];
      return records;
    }

    static {
      offer = (observer, entry) => {
        const wanted = observer.#types.has(entry.entryType);
        if (wanted) observer.#queue.push(entry);
        return wanted;
      };
      deliver = observer => {
        if (observer.#queue.length === 0) return;
        const options = observer.#tellDropped ? { droppedEntriesCount: 0 } : {};
        observer.#tellDropped = false;
        try { observer.#callback.call(observer, new PerformanceObserverEntryList(token, observer.takeRecords()), observer, options); }
        catch (error) { (global.reportError as ((error: unknown) => void) | undefined)?.(error); }
        cleanUpAfterCallback();
      };
    }
  }

  function sorted(list: readonly PerformanceEntry[]): PerformanceEntry[] {
    return [...list].sort((left, right) => left.startTime - right.startTime);
  }

  class Performance extends EventTarget {
    constructor(check: symbol) {
      if (check !== token) throw new TypeError("Illegal constructor");
      super();
    }

    get timeOrigin(): number { return timeOrigin; }
    now(): number { return host.now(); }
    toJSON(): object { return { timeOrigin }; }

    mark(markName: string, markOptions?: MarkOptions | null): PerformanceMark {
      if (arguments.length === 0) throw new TypeError("performance.mark requires a name");
      const mark = new PerformanceMark(markName, markOptions);
      marks.push(mark);
      publish(mark);
      return mark;
    }

    measure(measureName: string, startOrOptions?: string | MeasureOptions | null, endMark?: string): PerformanceMeasure {
      if (arguments.length === 0) throw new TypeError("performance.measure requires a name");
      const name = String(measureName);
      const options = typeof startOrOptions === "object" && startOrOptions !== null ? startOrOptions : null;
      const given = (key: keyof MeasureOptions) => options !== null && options[key] !== undefined;
      const dictionary = options !== null && (given("start") || given("end") || given("duration") || given("detail"));
      if (dictionary) {
        if (endMark !== undefined) throw new TypeError("performance.measure takes an end mark or measure options, not both");
        if (!given("start") && !given("end")) throw new TypeError("Measure options need a start or an end");
        if (given("start") && given("end") && given("duration")) throw new TypeError("Measure options cannot set start, end and duration");
      }
      const duration = () => {
        const value = Number(options!.duration);
        if (!Number.isFinite(value)) throw new TypeError("duration is not a finite number");
        return value;
      };
      let end: number;
      if (endMark !== undefined) end = markTime(String(endMark));
      else if (dictionary && given("end")) end = markTime(options!.end!);
      else if (dictionary && given("start") && given("duration")) end = markTime(options!.start!) + duration();
      else end = host.now();
      let start: number;
      if (dictionary && given("start")) start = markTime(options!.start!);
      else if (dictionary && given("duration") && given("end")) start = end - duration();
      else if (startOrOptions != null && options === null) start = markTime(String(startOrOptions));
      else start = 0;
      const detail = dictionary ? cloneDetail(options!.detail) : null;
      const measure = new PerformanceMeasure(token, { name, entryType: "measure", startTime: start, duration: end - start, detail });
      measures.push(measure);
      publish(measure);
      return measure;
    }

    clearMarks(markName?: string): void { remove(marks, markName); }
    clearMeasures(measureName?: string): void { remove(measures, measureName); }

    getEntries(): PerformanceEntry[] { return sorted([...marks, ...measures]); }
    getEntriesByType(type: string): PerformanceEntry[] {
      type = String(type);
      return type === "mark" ? sorted(marks) : type === "measure" ? sorted(measures) : [];
    }
    getEntriesByName(name: string, type?: string): PerformanceEntry[] {
      name = String(name);
      const list = type === undefined ? [...marks, ...measures] : this.getEntriesByType(type);
      return sorted(list.filter(entry => entry.name === name));
    }
  }

  function remove(list: PerformanceEntry[], name: string | undefined): void {
    const kept = name === undefined ? [] : list.filter(entry => entry.name !== String(name));
    list.splice(0, list.length, ...kept);
  }

  webInterfaces(PerformanceEntry, PerformanceMark, PerformanceMeasure, Performance, PerformanceObserver, PerformanceObserverEntryList,
    PerformanceLongTaskTiming, TaskAttributionTiming);
  Object.assign(global, {
    performance: new Performance(token), Performance, PerformanceEntry, PerformanceMark, PerformanceMeasure,
    PerformanceObserver, PerformanceObserverEntryList, ...(measuresTasks && { PerformanceLongTaskTiming, TaskAttributionTiming }),
  });
  return (startTime: number, duration: number, name: string) => {
    const entry = new PerformanceLongTaskTiming(token, { name, entryType: "longtask", startTime, duration: Math.round(duration) });
    if (longTasks.length < LONG_TASKS_KEPT) longTasks.push(entry);
    publish(entry);
  };
}
