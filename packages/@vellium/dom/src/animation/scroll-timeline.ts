// SPDX-License-Identifier: MIT

// Timelines that go by how far something is scrolled. Each keeps its time from
// one frame to the next, so that everything in a frame sees the same.

import { connectedNode, Document, Element, hasLayout, implementsNode, nativeRead, nodeId } from "../document.js";
import { CSSNumericValue, CSSUnitValue, internalValue } from "../typed-values.js";
import type { Animation } from "./animation.js";
import { alignedBounds, timelineOf } from "./animation.js";
import { effectState, reach, shownTime, TINY, WHOLE } from "./effect.js";
import { AnimationTimeline, clock, internal } from "./timeline.js";

const SCROLL_PROGRESS = 33, LENGTH = 35, LAYOUT_MOMENT = 36;

type Axis = "block" | "inline" | "x" | "y";
type Bounds = readonly [from: number, to: number];
type Snapshot = {
  /** The time, or null while there is nothing to scroll. */
  time: number | null;
  /** The scroll offsets that the whole timeline and its named ranges go between. */
  whole: Bounds;
  ranges: Readonly<Record<string, Bounds>>;
  source: Element | null;
  /** Whether it is scrolled as far as it goes. */
  atLimit: boolean;
};

const inactive: Snapshot = { time: null, whole: [0, 0], ranges: {}, source: null, atLimit: false };
const asks = Symbol("asks"), measure = Symbol("measure"), dependsOnFonts = Symbol("depends on fonts");

/** Takes the time again, and tells what changed. */
let refresh: (timeline: ScrollTimeline, scrolled: Scrolled, answer?: Answer) => void;
/** What changed about it in a round, and the time that it had before. */
let changeIn: (timeline: ScrollTimeline, scrolled: Scrolled) => readonly [change: Change, before: number | null] | undefined;
/** Whether only the offset of its scroller can be another one. */
let isMeasured: (timeline: ScrollTimeline, scrolled: Scrolled) => boolean;
export let snapshotOf: (timeline: ScrollTimeline) => Snapshot;
let isOfStyle: (timeline: ScrollTimeline) => boolean;
/** The time as it was taken last. */
let timeTaken: (timeline: ScrollTimeline) => number | null;

function axisOf(value: unknown, type: string): Axis {
  if (value === undefined) return "block";
  const axis = String(value) as Axis;
  if (!["block", "inline", "x", "y"].includes(axis)) {
    throw new TypeError(`Failed to construct '${type}': The provided value '${axis}' is not a valid enum value of type ScrollAxis.`);
  }
  return axis;
}

let currentDocument: Document;

/**
 * What of an element a timeline goes by, or of its `::before` or `::after`: how far it is scrolled, where it is in the scroller around it,
 * or how far that is scrolled. Only horizontal writing is laid out.
 */
type Asked = { element: Element; of: "scroller" | "subject" | "around"; pseudo?: string | null; axis: Axis };
/**
 * The scroller, with ten numbers from `at` on: how far it is scrolled and can be, the size of the scrollport, and where the subject starts
 * and how large it is. For a subject that sticks or is in something that does, the insets that it sticks to or NaN, the size of what
 * sticks, and how far that can go back and forth.
 */
type Answer = { source: Element | null; numbers: Float64Array; at: number } | null;
const parts = { scroller: 0, subject: 1, around: 2 }, pseudos = { before: 4, after: 8 };

/** Asks for several at once, which takes little more than one. */
function ask(document: Document, asked: readonly (Asked | null)[]): Answer[] {
  const words = new Uint32Array(asked.length * 2);
  for (const [index, request] of asked.entries()) {
    if (request === null || request.element.ownerDocument !== document) continue;
    const { element, of, pseudo, axis } = request;
    words[index * 2] = nodeId(of === "scroller" && element === document.scrollingElement ? document : element);
    words[index * 2 + 1] = parts[of] + (pseudos[pseudo as keyof typeof pseudos] ?? 0) + (axis === "x" || axis === "inline" ? 16 : 0);
  }
  const numbers = nativeRead(document, SCROLL_PROGRESS, words) as Float64Array;
  // Many mostly have the same scroller.
  let last = -1, around: Element | null = null;
  return asked.map((request, index) => {
    const at = index * 11 + 1, scroller = numbers[at - 1];
    if (request === null || scroller < 0) return null;
    if (scroller !== last) {
      const owner = connectedNode(document, last = scroller);
      around = implementsNode(owner, Element) ? owner : document.scrollingElement;
    }
    return { source: request.of === "scroller" ? request.element : around, numbers, at };
  });
}
function progress(asked: Asked | null): Answer {
  return asked !== null && hasLayout(asked.element) ? ask(asked.element.ownerDocument, [asked])[0] : null;
}

/** A timeline as a style describes it. */
export type StyleTimeline =
  | { element: Element; scroller: "nearest" | "root" | "self"; axis: Axis; pseudo: string | null }
  | { element: Element; axis: Axis; inset: [string, string]; pseudo: string | null };

/** Makes the timeline of an animation from a style. It has no time before the next frame or layout. */
export let timelineOfStyle: (from: StyleTimeline) => ScrollTimeline;

export class ScrollTimeline extends AnimationTimeline {
  #source: Element | null;
  readonly #axis: Axis;
  /** What the scroller is looked for around. */
  #around: { element: Element; pseudo: string | null } | undefined;
  #snapshot = inactive;
  #frame = -1;
  #isOfStyle = false;
  /** The layout that it was measured in, if that is known. */
  #layout: number | undefined;
  /** The one that its animations were moved for last. */
  #followed = inactive;
  #change: { scrolled: Scrolled; what: readonly [change: Change, before: number | null] } | undefined;
  /** What the engine said last, if that gave it its snapshot. */
  #answer: NonNullable<Answer> | undefined;

  static {
    refresh = (timeline, scrolled, answer) => {
      const old = timeline.#followed;
      timeline.#refresh(scrolled, answer);
      const next = timeline.#followed = timeline.#snapshot;
      timeline.#change = { scrolled, what: [changeOf(old, next), old.time] };
    };
    changeIn = (timeline, scrolled) => timeline.#change?.scrolled === scrolled ? timeline.#change.what : undefined;
    isMeasured = (timeline, scrolled) => timeline.#isMeasured(scrolled);
    snapshotOf = timeline => timeline.#current;
    isOfStyle = timeline => timeline.#isOfStyle;
    timeTaken = timeline => timeline.#snapshot.time;
    timelineOfStyle = from => {
      const { element, axis, pseudo } = from;
      let timeline: ScrollTimeline;
      if ("inset" in from) {
        timeline = new ViewTimeline({ subject: element, axis, inset: from.inset.map(length => length === "auto" ? length : lengthOfStyle(length)) });
        subjectPart(timeline as ViewTimeline, pseudo);
      } else {
        timeline = new ScrollTimeline({ source: from.scroller === "self" ? element : null, axis });
        if (from.scroller === "root") timeline.#source = element.ownerDocument.scrollingElement;
        else if (from.scroller === "nearest") timeline.#around = { element, pseudo };
      }
      timeline.#frame = clock.frames;
      timeline.#isOfStyle = true;
      return timeline;
    };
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

  get source(): Element | null {
    if (this.#around === undefined) return this.#source;
    return progress(this[asks]())?.source ?? null;
  }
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
  /** Takes the time again. With what the scrollers of this layout are scrolled by, one that was measured in it only looks there. */
  #refresh(scrolled?: Scrolled, answer?: Answer): void {
    this.#frame = clock.frames;
    const old = this.#snapshot, known = this.#answer;
    const offset = scrolled === undefined ? undefined : answer === undefined ? this.#isMeasured(scrolled) ? scrolled.offset(old.source!, this.#axis) : undefined
      // The insets of a style are in pixels or go by the scroller.
      : answer !== null && this.#isOfStyle && known !== undefined && isSamePlace(known, answer) ? answer : undefined;
    if (offset !== undefined) {
      this.#layout = scrolled!.layout;
      if (old.whole[0] < old.whole[1]) this.#snapshot = taken(old.source, offset, old.whole, old.ranges);
      return;
    }
    this.#snapshot = this[measure](answer === undefined ? progress(this[asks]()) : answer);
    this.#layout = scrolled?.layout;
    this.#answer = answer ?? undefined;
  }
  #isMeasured({ layout }: Scrolled): boolean { return this.#layout === layout && this.#snapshot.source !== null && !this[dependsOnFonts]; }
  get [dependsOnFonts](): boolean { return false; }
  [asks](): Asked | null {
    if (this.#around !== undefined) return { ...this.#around, of: "around", axis: this.#axis };
    return this.#source && { element: this.#source, of: "scroller", axis: this.#axis };
  }
  [measure](read: Answer): Snapshot {
    const range = read === null ? 0 : read.numbers[read.at + 1];
    return read === null || range <= 0 ? inactive : taken(read.source, read, [0, range], {});
  }
}

/** Whether two answers only differ in how far the scroller is scrolled. */
function isSamePlace(a: NonNullable<Answer>, b: NonNullable<Answer>): boolean {
  if (a.source !== b.source) return false;
  for (let index = 1; index < 10; index++) if (!Object.is(a.numbers[a.at + index], b.numbers[b.at + index])) return false;
  return true;
}

function taken(source: Element | null, { numbers, at }: NonNullable<Answer>, whole: Bounds, ranges: Record<string, Bounds>): Snapshot {
  const [from, to] = whole, offset = numbers[at], range = numbers[at + 1];
  if (from >= to) return { ...inactive, whole, ranges, source };
  return { time: (offset - from) / (to - from) * WHOLE, whole, ranges, source, atLimit: offset >= range };
}

/** What changed about a timeline: nothing, its time alone, or also where it starts and ends. */
type Change = "none" | "time" | "all";
function changeOf(old: Snapshot, next: Snapshot): Change {
  const isSame = old.whole === next.whole && old.ranges === next.ranges || JSON.stringify([old.whole, old.ranges]) === JSON.stringify([next.whole, next.ranges]);
  if (!isSame || old.time === null !== (next.time === null)) return "all";
  return old.time === next.time ? "none" : "time";
}

/** How far the scrollers of one layout are scrolled. */
class Scrolled {
  readonly #offsets = new Map<Element, Partial<Record<Axis, NonNullable<Answer>>>>();
  constructor(readonly layout: number) {}
  offset(source: Element, axis: Axis): NonNullable<Answer> {
    let known = this.#offsets.get(source);
    if (known === undefined) this.#offsets.set(source, known = {});
    return known[axis] ??= progress({ element: source, of: "scroller", axis })?? { source, numbers: new Float64Array(10), at: 0 };
  }
}

type Inset = Length | "auto";

/** Has a timeline go by the `::before` or `::after` of its subject. */
let subjectPart: (timeline: ViewTimeline, pseudo: string | null) => void;

export class ViewTimeline extends ScrollTimeline {
  readonly #subject: Element;
  readonly #insets: readonly [start: Inset, end: Inset];
  #pseudo: string | null = null;

  static { subjectPart = (timeline, pseudo) => { timeline.#pseudo = pseudo; }; }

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
  override get source(): Element | null { return progress(this[asks]())?.source ?? null; }
  get startOffset(): CSSUnitValue | null { return this.#end(0); }
  get endOffset(): CSSUnitValue | null { return this.#end(1); }
  override get [Symbol.toStringTag](): string { return "ViewTimeline"; }

  #end(index: 0 | 1): CSSUnitValue | null {
    const { time, whole } = snapshotOf(this);
    return time === null && whole[0] === whole[1] ? null : new CSSUnitValue(whole[index], "px");
  }
  /** The size of a font can change where nothing moves. */
  override get [dependsOnFonts](): boolean { return this.#insets.some(inset => inset instanceof CSSUnitValue && (inset.unit === "em" || inset.unit === "rem")); }
  override [asks](): Asked { return { element: this.#subject, of: "subject", pseudo: this.#pseudo, axis: this.axis }; }
  override [measure](read: Answer): Snapshot {
    if (read === null) return inactive;
    const [, range, port, start, size, top, bottom, sticky, back, forth] = read.numbers.subarray(read.at, read.at + 10);
    // `auto` stands for the scroll padding, which is not supported.
    const [inStart, inEnd] = this.#insets.map(inset => inset === "auto" ? 0 : pixels(inset, port, this.#subject));
    // How far it is scrolled when the subject is at a place in the view, with an inset. As in Chromium one that sticks there is at the
    // end of the time that it sticks to the start, or at the start of the time that it does to the end, whatever the inset.
    // One that fills the view comes in before it sticks and goes after.
    const at = (place: number, inset: number, isComing: boolean) => {
      const end = port - bottom - sticky, sticksToStart = place < top || place === top && !isComing, sticksToEnd = place > end || place === end && isComing;
      return start - place - inset + (sticksToStart ? forth : 0) - (sticksToEnd ? back : 0);
    };
    // Where the subject's edges meet those of the view.
    const comes = at(port, -inEnd, true), isIn = at(port - size, -inEnd, true), goes = at(0, inStart, false), isOut = at(-size, inStart, false);
    const contained = [Math.min(isIn, goes), Math.max(isIn, goes)] as const;
    const cover = [comes, isOut] as const, scroll = [0, range] as const;
    // One without a size is never on its way in or out.
    return taken(read.source, read, cover, size === 0 ? { cover, contain: cover, entry: cover, exit: cover, "entry-crossing": cover, "exit-crossing": cover, scroll } : {
      cover, contain: contained, entry: [comes, contained[0]], exit: [contained[1], isOut], "entry-crossing": [comes, isIn], "exit-crossing": [goes, isOut], scroll,
    });
  }
}

/** A computed `calc()` or the like, as styles have it. */
class Calculation extends CSSNumericValue {
  readonly #css: string;
  constructor(css: string) {
    super(internalValue);
    this.#css = css;
  }
  toString(): string { return this.#css; }
}
type Length = CSSUnitValue | Calculation;

function lengthOfStyle(css: string): Length { return lengthOf(css) ?? new Calculation(css); }

/** A length or percentage, or null for what is none. */
function lengthOf(value: unknown): Length | null {
  if (value instanceof CSSUnitValue || value instanceof Calculation) return value;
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
function pixels(value: Length, whole: number, element: Element | null): number {
  return Math.trunc(unrounded(value, whole, element) * 64) / 64;
}
function unrounded(value: Length, whole: number, element: Element | null): number {
  if (value instanceof Calculation) return nativeRead(currentDocument, LENGTH, [String(value), whole]) as number;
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
export type RangeEnd = "normal" | { rangeName: string; offset: Length };

/** One end of the range that a style gives an animation. */
export type StyleRangeEnd = { name: string | null; offset: string } | null;
export function rangeEndOfStyle(end: StyleRangeEnd): RangeEnd {
  return end === null ? "normal" : { rangeName: end.name ?? "none", offset: lengthOfStyle(end.offset) };
}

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

export function isSameEnd(a: RangeEnd, b: RangeEnd): boolean {
  if (a === "normal" || b === "normal") return a === b;
  return a.rangeName === b.rangeName && a.offset.toString() === b.offset.toString();
}
/** As scripts see it, which can change what they get. */
export function shownEnd(end: RangeEnd): RangeEnd {
  if (end === "normal") return end;
  const { rangeName, offset } = end;
  return { rangeName, offset: offset instanceof CSSUnitValue ? new CSSUnitValue(offset.value, offset.unit) : offset };
}

function isLength(length: Length): boolean {
  if (length instanceof Calculation) return true;
  const { unit } = length;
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
    const isPart = end.rangeName === "none" && end.offset instanceof CSSUnitValue && end.offset.unit === "percent";
    const length = isPart ? unrounded : pixels;
    return (from + length(end.offset, to - from, target) - whole[0]) / (whole[1] - whole[0]) * WHOLE;
  };
  return [at(ends[0], 0), at(ends[1], 1)];
}

/** Where a place of a range, as `entry 20%` in `@keyframes`, is in an animation with these bounds, which are apart. */
export function keyframeOffset(timeline: ScrollTimeline, [starts, ends]: Bounds, name: string, part: number): number {
  const { whole, ranges, time } = snapshotOf(timeline), [from, to] = ranges[name] ?? whole;
  if (time === null) return part;
  const place = from + Math.trunc(part * (to - from) * 64) / 64;
  return ((place - whole[0]) / (whole[1] - whole[0]) * WHOLE - starts) / (ends - starts);
}

/** Whether an animation that goes with its range was past the same end of it, so that it shows the same. */
function staysOutside(animation: Animation, before: number, now: number): boolean {
  const bounds = alignedBounds(animation), { effect } = animation;
  // One with an empty range can still end with the timeline.
  if (bounds === null || effect === null || bounds[0] >= bounds[1]) return false;
  const [first, last] = reach(effectState(effect).resolved), from = bounds[0] + first - TINY, to = Math.max(bounds[0] + last, bounds[1]) + TINY;
  return before < from && now < from || before > to && now > to;
}

/** Moves the animations on scroll timelines, in frames where their timeline or their range did. */
class Follower {
  /** Those of scripts and those of styles. Weak, because an animation lives as long as its target. */
  readonly #scripted = new Set<WeakRef<Animation>>();
  readonly #styled = new Set<WeakRef<Animation>>();
  readonly #references = new WeakMap<Animation, WeakRef<Animation>>();
  /** The layout and the scroll offsets that the animations of styles were moved for. */
  #moment = -1;
  /** Whether the style gave an animation another timeline since then. */
  #hasOthers = false;
  /** Set while an animation waits for its first frame. */
  active = false;

  add(animation: Animation): void {
    let reference = this.#references.get(animation);
    if (reference === undefined) this.#references.set(animation, reference = new WeakRef(animation));
    const timeline = timelineOf(animation), isStyled = timeline instanceof ScrollTimeline && isOfStyle(timeline);
    (isStyled ? this.#scripted : this.#styled).delete(reference);
    this.#hasOthers ||= isStyled && !this.#styled.has(reference);
    (isStyled ? this.#styled : this.#scripted).add(reference);
  }
  delete(animation: Animation): void {
    const reference = this.#references.get(animation);
    if (reference === undefined) return;
    this.#scripted.delete(reference);
    this.#styled.delete(reference);
  }
  /** Without `ofStyles` only those from scripts. The others wait for the layout once a frame runs. */
  follow(advance: (animation: Animation) => void, ofStyles = true): void {
    if (this.#scripted.size === 0 && (!ofStyles || this.#styled.size === 0)) return;
    const moment = nativeRead(currentDocument, LAYOUT_MOMENT) as number, scrolled = new Scrolled(Math.floor(moment / 2 ** 32));
    if (ofStyles) {
      // Nothing moved those that do not wait.
      if (this.active || this.#hasOthers || moment !== this.#moment) this.#follow(this.#styled, scrolled, advance);
      this.#moment = moment;
      this.#hasOthers = false;
    }
    this.active = false;
    this.#follow(this.#scripted, scrolled, advance);
  }
  #follow(references: Set<WeakRef<Animation>>, scrolled: Scrolled, advance: (animation: Animation) => void): void {
    const animations: Animation[] = [], unmeasured = new Set<ScrollTimeline>();
    for (const reference of references) {
      const animation = reference.deref(), timeline = animation && timelineOf(animation);
      if (animation === undefined || !(timeline instanceof ScrollTimeline)) {
        references.delete(reference);
        continue;
      }
      animations.push(animation);
      if (isMeasured(timeline, scrolled)) {
        if (changeIn(timeline, scrolled) === undefined) refresh(timeline, scrolled);
      } else {
        unmeasured.add(timeline);
      }
    }
    if (unmeasured.size > 0) {
      const timelines = [...unmeasured], answers = ask(currentDocument, timelines.map(timeline => timeline[asks]()));
      for (let index = 0; index < timelines.length; index++) refresh(timelines[index], scrolled, answers[index]);
    }
    for (const animation of animations) {
      const timeline = timelineOf(animation);
      const [what, before] = timeline instanceof ScrollTimeline && changeIn(timeline, scrolled) || ["all", null];
      if (animation.pending || what === "all" || what === "time" && !staysOutside(animation, before!, timeTaken(timeline as ScrollTimeline)!)) advance(animation);
    }
  }
}

export const follower = new Follower();
clock.scrolled = follower;

export function installScrollTimelines(document: Document): void { currentDocument = document; }
