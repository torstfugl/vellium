// SPDX-License-Identifier: MIT

// Timelines that go by how far something is scrolled. Each keeps its time from
// one frame to the next, so that everything in a frame sees the same.

import { connectedNode, Document, Element, hasLayout, implementsNode, nativeRead } from "../document.js";
import { CSSNumericValue, CSSUnitValue } from "../typed-values.js";
import type { Animation } from "./animation.js";
import { shownTime, WHOLE } from "./effect.js";
import { AnimationTimeline, clock, internal } from "./timeline.js";

const SCROLL_PROGRESS = 33;

type Axis = "block" | "inline" | "x" | "y";
/** The offset, how far it can go, the size of the scrollport, and where the subject starts and how large it is. */
type AxisProgress = [offset: number, range: number, port: number, start: number, size: number];
type Bounds = readonly [from: number, to: number];
type Snapshot = {
  /** The time, or null while there is nothing to scroll. */
  time: number | null;
  /** The scroll offsets that the whole timeline and its named ranges go between. */
  whole: Bounds;
  ranges: Readonly<Record<string, Bounds>>;
  source: Element | null;
};

const inactive: Snapshot = { time: null, whole: [0, 0], ranges: {}, source: null };
const measure = Symbol("measure");

/** Takes the time again, and tells whether anything about the timeline changed. */
export let refresh: (timeline: ScrollTimeline) => boolean;
export let snapshotOf: (timeline: ScrollTimeline) => Snapshot;

function axisOf(value: unknown, type: string): Axis {
  if (value === undefined) return "block";
  const axis = String(value) as Axis;
  if (!["block", "inline", "x", "y"].includes(axis)) {
    throw new TypeError(`Failed to construct '${type}': The provided value '${axis}' is not a valid enum value of type ScrollAxis.`);
  }
  return axis;
}

let currentDocument: Document;

/** The scroller, or that around the subject, with its progress along an axis. Only horizontal writing is laid out. */
function progress(node: Element, axis: Axis, isSubject: boolean): { source: Element | null; values: AxisProgress } | null {
  const document = node.ownerDocument;
  if (!hasLayout(node)) return null;
  const isPage = !isSubject && node === document.scrollingElement;
  const read = nativeRead(isPage ? document : node, SCROLL_PROGRESS, isSubject) as [number, AxisProgress, AxisProgress] | undefined;
  if (read === undefined) return null;
  const owner = isSubject ? connectedNode(document, read[0]) : node;
  return {
    source: implementsNode(owner, Element) ? owner : document.scrollingElement,
    values: read[axis === "x" || axis === "inline" ? 1 : 2],
  };
}

export class ScrollTimeline extends AnimationTimeline {
  readonly #source: Element | null;
  readonly #axis: Axis;
  #snapshot = inactive;
  #frame = -1;

  static {
    refresh = timeline => timeline.#refresh();
    snapshotOf = timeline => timeline.#current;
  }

  constructor(options: { source?: Element | null; axis?: string } = {}) {
    super(internal);
    const { source, axis } = options ?? {};
    if (source != null && !implementsNode(source, Element)) {
      throw new TypeError("Failed to construct 'ScrollTimeline': Failed to read the 'source' property from 'ScrollTimelineOptions': Failed to convert value to 'Element'.");
    }
    this.#axis = axisOf(axis, new.target.name);
    this.#source = source === undefined ? currentDocument.scrollingElement : source;
  }

  get source(): Element | null { return this.#source; }
  get axis(): Axis { return this.#axis; }
  override get currentTime(): CSSUnitValue | null {
    const { time } = this.#current;
    return time === null ? null : shownTime(time, true) as CSSUnitValue;
  }
  override get duration(): CSSUnitValue { return new CSSUnitValue(100, "percent"); }
  override get [Symbol.toStringTag](): string { return "ScrollTimeline"; }

  get #current(): Snapshot {
    if (this.#frame !== clock.frames) this.#refresh();
    return this.#snapshot;
  }
  #refresh(): boolean {
    this.#frame = clock.frames;
    const old = this.#snapshot, next = this.#snapshot = this[measure]();
    return JSON.stringify([old.time, old.whole, old.ranges]) !== JSON.stringify([next.time, next.whole, next.ranges]);
  }
  [measure](): Snapshot {
    const read = this.#source === null ? null : progress(this.#source, this.#axis, false);
    if (read === null || read.values[1] <= 0) return inactive;
    return taken(read.source, read.values, [0, read.values[1]], {});
  }
}

function taken(source: Element | null, [offset]: AxisProgress, whole: Bounds, ranges: Record<string, Bounds>): Snapshot {
  const [from, to] = whole;
  if (from === to) return { ...inactive, source };
  return { time: (offset - from) / (to - from) * WHOLE, whole, ranges, source };
}

type Inset = CSSUnitValue | "auto";

export class ViewTimeline extends ScrollTimeline {
  readonly #subject: Element;
  readonly #insets: readonly [start: Inset, end: Inset];

  constructor(options: { subject: Element; axis?: string; inset?: string | readonly (string | CSSNumericValue)[] }) {
    if (arguments.length === 0) throw new TypeError("Failed to construct 'ViewTimeline': 1 argument required, but only 0 present.");
    const { subject, axis, inset = "auto" } = options ?? {};
    if (subject === undefined) throw new TypeError("Failed to construct 'ViewTimeline': Missing subject in ViewTimelineOptions");
    if (!implementsNode(subject, Element)) {
      throw new TypeError("Failed to construct 'ViewTimeline': Failed to read the 'subject' property from 'ViewTimelineOptions': Failed to convert value to 'Element'.");
    }
    super({ source: null, axis });
    this.#subject = subject;
    const parts = typeof inset === "string" ? inset.trim().split(/\s+/) : [...inset];
    const read = parts.map(part => String(part).toLowerCase() === "auto" ? "auto" : lengthOf(part));
    if (read.length < 1 || read.length > 2 || read.includes(null)) throw new TypeError("Failed to construct 'ViewTimeline': Invalid inset");
    this.#insets = [read[0]!, read[1] ?? read[0]!];
  }

  get subject(): Element { return this.#subject; }
  override get source(): Element | null { return snapshotOf(this).source; }
  get startOffset(): CSSUnitValue | null { return this.#end(0); }
  get endOffset(): CSSUnitValue | null { return this.#end(1); }
  override get [Symbol.toStringTag](): string { return "ViewTimeline"; }

  #end(index: 0 | 1): CSSUnitValue | null {
    const { time, whole } = snapshotOf(this);
    return time === null ? null : new CSSUnitValue(whole[index], "px");
  }
  override [measure](): Snapshot {
    const read = progress(this.#subject, this.axis, true);
    if (read === null) return inactive;
    const [, range, port, start, size] = read.values;
    // `auto` stands for the scroll padding, which is not supported.
    const [inStart, inEnd] = this.#insets.map(inset => inset === "auto" ? 0 : pixels(inset, port, this.#subject));
    // Where the subject's edges meet those of the view.
    const comes = start - port + inEnd, isIn = comes + size, goes = start - inStart, isOut = goes + size;
    const contained = [Math.min(isIn, goes), Math.max(isIn, goes)] as const;
    return taken(read.source, read.values, [comes, isOut], {
      cover: [comes, isOut], contain: contained, entry: [comes, contained[0]], exit: [contained[1], isOut],
      "entry-crossing": [comes, isIn], "exit-crossing": [goes, isOut], scroll: [0, range],
    });
  }
}

/** A length or percentage, or null for what is none. */
function lengthOf(value: unknown): CSSUnitValue | null {
  if (value instanceof CSSUnitValue) return value;
  const [, number, unit] = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(%|[a-z]+)?$/i.exec(String(value).trim()) ?? [];
  if (number === undefined || unit === undefined && Number(number) !== 0) return null;
  try {
    return new CSSUnitValue(Number(number), unit === "%" ? "percent" : unit ?? "px");
  } catch {
    return null;
  }
}

type View = { getComputedStyle(element: Element): { getPropertyValue(name: string): string }; innerWidth: number; innerHeight: number };

/** Chromium counts in whole 64ths of a pixel. */
function pixels(value: CSSUnitValue, whole: number, element: Element | null): number {
  return Math.trunc(unrounded(value, whole, element) * 64) / 64;
}
function unrounded(value: CSSUnitValue, whole: number, element: Element | null): number {
  const { unit } = value, view = (element?.ownerDocument ?? currentDocument).defaultView as unknown as View;
  if (unit === "percent") return value.value / 100 * whole;
  const fontSize = (from: Element) => parseFloat(view.getComputedStyle(from).getPropertyValue("font-size"));
  if (unit === "em" && element !== null) return value.value * fontSize(element);
  if (unit === "rem") return value.value * fontSize(currentDocument.documentElement!);
  if (unit === "vw") return value.value / 100 * view.innerWidth;
  if (unit === "vh") return value.value / 100 * view.innerHeight;
  return value.to("px").value;
}

/** One end of an animation's range. */
export type RangeEnd = "normal" | { rangeName: string; offset: CSSUnitValue };

const rangeNames = ["cover", "contain", "entry", "exit", "entry-crossing", "exit-crossing", "scroll"];

export function rangeEnd(value: unknown, isStart: boolean): RangeEnd {
  // As in Chromium a CSSUnitValue is an object without either member.
  const parts = typeof value === "object" && value !== null ? value as { rangeName?: string; offset?: CSSUnitValue } : undefined;
  let name = parts?.rangeName, offset: unknown = parts?.offset;
  if (parts === undefined) {
    const text = String(value).trim().toLowerCase();
    if (text === "normal") return "normal";
    const [, named, rest] = /^(?:([a-z][a-z-]*)(?:\s+|$))?(.*)$/.exec(text)!;
    [name, offset] = [named, rest === "" ? undefined : rest];
    if (name === undefined && offset === undefined) name = "";
  }
  const read = offset === undefined ? new CSSUnitValue(isStart ? 0 : 100, "percent") : lengthOf(offset);
  if (read === null || !isLength(read) || name !== undefined && name !== "none" && !rangeNames.includes(name)) {
    throw new TypeError("Animation range must be a name <length-percent> pair");
  }
  return { rangeName: name ?? "none", offset: read };
}

function isLength({ unit }: CSSUnitValue): boolean {
  if (["percent", "em", "rem", "vw", "vh"].includes(unit)) return true;
  try {
    return Boolean(new CSSUnitValue(1, unit).to("px"));
  } catch {
    return false;
  }
}

/** Where an animation's range starts and ends on the timeline, in its time. */
export function rangeOn(timeline: ScrollTimeline, ends: readonly [RangeEnd, RangeEnd], target: Element | null): Bounds {
  const { whole, ranges, time } = snapshotOf(timeline);
  if (ends[0] === "normal" && ends[1] === "normal") return [0, WHOLE];
  if (time === null) return [0, 0];
  const at = (end: RangeEnd, index: 0 | 1) => {
    if (end === "normal") return index * WHOLE;
    const [from, to] = ranges[end.rangeName] ?? whole;
    // Only a named range counts its percentages in 64ths of a pixel.
    const length = end.rangeName === "none" && end.offset.unit === "percent" ? unrounded : pixels;
    return (from + length(end.offset, to - from, target) - whole[0]) / (whole[1] - whole[0]) * WHOLE;
  };
  return [at(ends[0], 0), at(ends[1], 1)];
}

/** Moves the animations on scroll timelines, in frames where their timeline or their range did. */
class Follower {
  /** Weak, because an animation lives as long as its target. */
  readonly #followed = new Set<WeakRef<Animation>>();
  readonly #references = new WeakMap<Animation, WeakRef<Animation>>();
  /** Set while an animation waits for its first frame. */
  active = false;

  add(animation: Animation): void {
    let reference = this.#references.get(animation);
    if (reference === undefined) this.#references.set(animation, reference = new WeakRef(animation));
    this.#followed.add(reference);
  }
  delete(animation: Animation): void {
    const reference = this.#references.get(animation);
    if (reference !== undefined) this.#followed.delete(reference);
  }
  follow(advance: (animation: Animation) => void): void {
    if (this.#followed.size === 0) return;
    this.active = false;
    const moved = new Map<ScrollTimeline, boolean>();
    for (const reference of [...this.#followed]) {
      const animation = reference.deref(), timeline = animation?.timeline;
      if (animation === undefined || !(timeline instanceof ScrollTimeline)) {
        this.#followed.delete(reference);
        continue;
      }
      if (!moved.has(timeline)) moved.set(timeline, refresh(timeline));
      if (moved.get(timeline) || animation.pending) advance(animation);
    }
  }
}

export const follower = new Follower();
clock.scrolled = follower;

export function installScrollTimelines(document: Document): void { currentDocument = document; }
