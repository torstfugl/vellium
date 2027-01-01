// SPDX-License-Identifier: MIT

import { Element } from "../document.js";
import { DOMException, EventTarget } from "../events.js";
import { reflectedEvent } from "../handlers.js";
import { Settler } from "../streams/common.js";
import { CSSNumericValue, CSSUnitValue } from "../typed-values.js";
import { AnimationEffect, effectState, fit, isRelevant, KeyframeEffect, propertiesOf, shownTime, TINY, WHOLE } from "./effect.js";
import { follower, isSameEnd, rangeEnd, rangeOn, ScrollTimeline, shownEnd, snapshotOf } from "./scroll-timeline.js";
import type { RangeEnd } from "./scroll-timeline.js";
import { AnimationTimeline, clock, documentTimeline } from "./timeline.js";

export type Time = {
  start: number | null; hold: number | null; rate: number;
  /** Whether an effect that ends at this time still applies. */
  atEdge?: boolean;
};

/** Shows an animation's effect in the engine. `natural` tells the passing of time from a change by script. */
export type Renderer = {
  /** The effect's keyframes or target changed since the last `show`. */
  stale(): void;
  show(effect: KeyframeEffect, target: Element, time: Time, natural: boolean, finished: boolean): void;
  hide(natural: boolean, finished: boolean): void;
  /** Shows nothing while the timeline has no time. */
  wait(): void;
  /** The CSS values of the effect's properties at `time`, for commitStyles. */
  commit(effect: KeyframeEffect, target: Element, time: Time): Record<string, string>;
};

declare const queueMicrotask: (callback: () => void) => void;

/** A time from script. A scroll timeline takes percentages, and the clock what is none. */
function time(value: unknown, what: string, isProgress: boolean): number | null {
  if (value === null) return null;
  if (isProgress) {
    if (value instanceof CSSUnitValue && value.unit === "percent") return value.value / 100 * WHOLE;
    throw new TypeError(`Invalid ${what}. Setting ${what} using absolute time values is not supported for progress based animations.`);
  }
  if (value instanceof CSSNumericValue) {
    if (!(value instanceof CSSUnitValue) || !["number", "ms", "s"].includes(value.unit)) {
      throw new TypeError(`Invalid ${what}. CSSNumericValue must be either a number or a time value for time based animations.`);
    }
    return value.unit === "number" ? value.value : value.to("ms").value;
  }
  const number = Number(value);
  if (!Number.isFinite(number)) throw new TypeError(`${what} must be a finite number or null`);
  return number;
}

let sequence = 0;
let makeRenderer: () => Renderer | undefined = () => undefined;
export function setRenderer(make: () => Renderer): void { makeRenderer = make; }

export let advance: (animation: Animation) => void;
/** Called for each animation that a frame moved on. */
export const advanced = Symbol("advanced");
/** The timeline that an animation goes by, also if scripts do not see it. */
export let timelineOf: (animation: Animation) => AnimationTimeline | null;
/** The range on a scroll timeline, in its time. */
export let boundsOf: (animation: Animation) => readonly [from: number, to: number];
/** The same for one that goes through its range from the start to the end as the timeline does, and else null. */
export let alignedBounds: (animation: Animation) => readonly [from: number, to: number] | null;
export let setRangeEnd: (animation: Animation, index: 0 | 1, end: RangeEnd) => void;
/** Shows it again after the engine dropped what it was told. */
export let showAgain: (animation: Animation) => void;
/** Puts it where the engine has it: started on the clock, or held at a time. */
export let place: (animation: Animation, start: number | null, hold: number | null) => void;
/** The order animations apply in, oldest first. */
export let orderOf: (animation: Animation) => number;
/** Drops filling animations that newer ones cover, so that they do not pile up on an element. */
export let replaceCovered: (target: Element) => void;

export class Animation extends EventTarget {
  #effect: AnimationEffect | null = null;
  #timeline: AnimationTimeline | null;
  readonly #range: [RangeEnd, RangeEnd] = ["normal", "normal"];
  /** The range on a scroll timeline, in its time. */
  #bounds: readonly [from: number, to: number] = [0, WHOLE];
  /** The scroll offsets of the timeline that the times go by. */
  #whole: readonly [number, number] = [0, 0];
  /** Whether the start time follows the range, until script sets a time. */
  #aligned = false;
  #start: number | null = null;
  #hold: number | null = null;
  #rate = 1;
  /** A rate from updatePlaybackRate() or reverse(), which applies with the pending play or pause. */
  #nextRate: number | null = null;
  #pending: "play" | "pause" | null = null;
  #previous: number | null = null;
  #ready = new Settler<Animation>();
  #finished = new Settler<Animation>();
  #notified = false;
  #replaceState: "active" | "removed" | "persisted" = "active";
  #target: Element | null = null;
  #renderer: Renderer | undefined;
  readonly #order = sequence++;
  #id = "";

  declare onfinish: ((event: unknown) => unknown) | null;
  declare oncancel: ((event: unknown) => unknown) | null;
  declare onremove: ((event: unknown) => unknown) | null;

  static {
    advance = animation => {
      animation.#advance();
      animation[advanced]?.();
    };
    timelineOf = animation => animation.#timeline;
    boundsOf = animation => animation.#bounds;
    alignedBounds = animation => animation.#aligned && animation.#rate === 1 && animation.#start === animation.#bounds[0] ? animation.#bounds : null;
    setRangeEnd = (animation, index, end) => animation.#setRange(index, end);
    showAgain = animation => animation.#render();
    place = (animation, start, hold) => animation.#placeAt(start, hold);
    orderOf = animation => animation.#order;
    replaceCovered = target => Animation.#replaceCovered(target);
  }

  constructor(effect: AnimationEffect | null = null, timeline: AnimationTimeline | null = documentTimeline, renderer = makeRenderer()) {
    super();
    this.#timeline = timeline;
    this.#renderer = renderer;
    this.#ready.resolve(this);
    this.effect = effect;
  }

  [advanced]?(): void;

  get id(): string { return this.#id; }
  set id(value: string) { this.#id = String(value); }
  get timeline(): AnimationTimeline | null { return this.#timeline; }
  set timeline(timeline: AnimationTimeline | null) {
    if (timeline !== null && !(timeline instanceof AnimationTimeline)) throw new TypeError("timeline must be an AnimationTimeline or null");
    if (timeline === this.#timeline) return;
    const state = this.playState, current = this.#time, was = this.#isProgress, end = this.#end;
    const part = current === null ? null : end === 0 || end === Infinity ? 0 : current / end;
    this.#timeline = timeline;
    this.#fitRange();
    if (this.#isProgress) {
      follower.delete(this);
      clock.moving.delete(this);
      if (state !== "idle") {
        this.#start = null;
        this.#hold = part === null ? null : part * this.#end;
        this.#aligned = true;
        if (state !== "paused") {
          this.#wait("play");
          return;
        }
      }
    } else if (was) {
      this.#aligned = false;
      if (part !== null) {
        this.#hold = part * this.#end;
        const now = this.#now;
        if (state !== "paused" && this.#pending === null && now !== null && this.#rate !== 0) {
          this.#start = now - this.#hold / this.#rate;
          this.#hold = null;
        } else if (now === null) {
          this.#start = null;
        }
      }
    } else if (this.#start !== null) {
      this.#hold = null;
    }
    this.#update(false);
  }
  get rangeStart(): RangeEnd { return shownEnd(this.#range[0]); }
  set rangeStart(value: unknown) { this.#setRange(0, rangeEnd(value, true)); }
  get rangeEnd(): RangeEnd { return shownEnd(this.#range[1]); }
  set rangeEnd(value: unknown) { this.#setRange(1, rangeEnd(value, false)); }
  #setRange(index: 0 | 1, next: RangeEnd): void {
    const same = isSameEnd(next, this.#range[index]);
    this.#range[index] = next;
    if (!this.#isProgress || same) return;
    this.#aligned = true;
    const starts = this.#start !== null;
    if (starts) this.#play(true);
    this.#fitRange();
    if (!starts) this.#update(false);
  }
  get ready(): Promise<Animation> { return this.#ready.promise; }
  get finished(): Promise<Animation> { return this.#finished.promise; }
  /** How far the animation is through all its iterations, from 0 to 1. */
  get overallProgress(): number | null {
    const current = this.#time, end = this.#end;
    if (this.#effect === null || current === null) return null;
    if (end === 0) return current < 0 ? 0 : 1;
    return end === Infinity ? 0 : Math.min(Math.max(current / end, 0), 1);
  }
  get pending(): boolean { return this.#pending !== null; }
  get replaceState(): string { return this.#replaceState; }

  get effect(): AnimationEffect | null { return this.#effect; }
  set effect(effect: AnimationEffect | null) {
    if (effect !== null && !(effect instanceof AnimationEffect)) throw new TypeError("effect must be an AnimationEffect or null");
    if (effect === this.#effect) return;
    if (effect === null) this.#applyRate();
    if (this.#effect !== null) {
      effectState(this.#effect).owner = undefined;
      fit(this.#effect, null);
    }
    const previous = effect === null ? undefined : effectState(effect).owner as Owner | undefined;
    if (previous !== undefined) previous.animation.effect = null;
    this.#effect = effect;
    if (effect !== null) effectState(effect).owner = new Owner(this, () => this.#time, () => this.#atEdge, () => this.#effectChanged());
    this.#fitRange();
    this.#effectChanged();
  }

  get playState(): "idle" | "running" | "paused" | "finished" {
    const current = this.#time;
    if (current === null && this.#start === null && this.#pending === null) return "idle";
    if (this.#pending === "pause" || this.#start === null && this.#pending === null) return "paused";
    const rate = this.#nextRate ?? this.#rate;
    if (current !== null && (rate > 0 && current >= this.#end - this.#slack || rate < 0 && current <= this.#slack)) return "finished";
    return "running";
  }

  get #time(): number | null { return this.#hold ?? this.#unheld(); }
  get #slack(): number { return this.#isProgress ? TINY : 0; }
  get #isProgress(): boolean { return this.#timeline instanceof ScrollTimeline; }
  #shown(value: number | null): number | CSSUnitValue | null { return value === null ? null : shownTime(value, this.#isProgress); }
  get currentTime(): number | CSSUnitValue | null { return this.#shown(this.#time); }
  set currentTime(given: number | CSSUnitValue | null) {
    const value = time(given, "currentTime", this.#isProgress);
    if (value === null) {
      if (this.#time !== null) throw new TypeError("currentTime cannot be cleared");
      return;
    }
    this.#aligned = false;
    this.#fitRange();
    this.#seek(value);
    if (this.#pending === "pause") {
      this.#hold = value;
      this.#applyRate();
      this.#start = null;
      this.#settlePending();
    }
    this.#update(true);
  }

  get startTime(): number | CSSUnitValue | null { return this.#shown(this.#start); }
  set startTime(given: number | CSSUnitValue | null) {
    const value = time(given, "startTime", this.#isProgress);
    this.#aligned = false;
    this.#fitRange();
    const current = this.#time;
    this.#applyRate();
    this.#start = value;
    if (value === null) this.#hold = current;
    else if (this.#rate !== 0) this.#hold = null;
    this.#settlePending();
    this.#update(true);
  }

  #placeAt(start: number | null, hold: number | null): void {
    this.#start = start;
    this.#hold = hold;
    this.#previous = null;
    this.#settlePending();
    this.#update(false);
  }

  get playbackRate(): number { return this.#rate; }
  set playbackRate(value: number) {
    const rate = Number(value);
    if (!Number.isFinite(rate)) throw new TypeError("playbackRate must be a finite number");
    this.#nextRate = null;
    const current = this.#time, turns = rate < 0 !== this.#rate < 0;
    this.#rate = rate;
    if (this.#isProgress && this.#start !== null) {
      // The place on the timeline stays, which only another direction swaps for the other end.
      if (this.#aligned) this.#start = this.#alignment;
      else if (turns) this.#start = this.#end - this.#start;
      this.#update(false);
    } else if (current !== null) {
      this.currentTime = this.#shown(current);
    }
  }
  updatePlaybackRate(value: number): void {
    const rate = Number(value), state = this.playState;
    if (!Number.isFinite(rate)) throw new TypeError("playbackRate must be a finite number");
    this.#nextRate = rate;
    if (this.#pending !== null) return;
    if (state === "running") {
      this.#play(false);
      return;
    }
    const current = this.#unheld();
    this.#applyRate();
    if (state === "finished") {
      this.#start = this.#now === null || current === null ? null : rate === 0 ? this.#now : this.#now - current / rate;
      this.#update(false);
    }
  }

  play(): void { this.#play(true); }
  #play(rewind: boolean): void {
    if (this.#isProgress && rewind) {
      this.#hold = this.#time;
      this.#start = null;
      this.#aligned = true;
      this.#wait("play");
      return;
    }
    this.#aligned = false;
    const current = this.#time, end = this.#end, rate = this.#nextRate ?? this.#rate;
    let seek: number | null = null;
    if (rewind && rate >= 0 && (current === null || current < 0 || current >= end)) {
      seek = 0;
    } else if (rewind && rate < 0 && (current === null || current <= 0 || current > end)) {
      if (end === Infinity) throw new DOMException("Cannot play an infinite animation backwards from its end", "InvalidStateError");
      seek = end;
    }
    if (seek !== null) this.#hold = seek;
    const resumed = this.#pending === "pause";
    if (this.#hold === null && !resumed && this.#nextRate === null) return;
    if (this.#hold !== null) this.#start = null;
    this.#wait("play");
  }

  pause(): void {
    if (this.#pending === "pause" || this.playState === "paused") return;
    if (this.#time === null) {
      if (this.#rate < 0 && this.#end === Infinity) {
        throw new DOMException("Cannot pause an infinite animation at its end", "InvalidStateError");
      }
      if (this.#isProgress) this.#aligned = true;
      else this.#hold = this.#rate >= 0 ? 0 : this.#end;
    }
    this.#wait("pause");
  }

  finish(): void {
    const end = this.#end;
    this.#applyRate();
    if (this.#rate === 0 || this.#rate > 0 && end === Infinity) {
      throw new DOMException("Cannot finish an animation that never ends", "InvalidStateError");
    }
    const limit = this.#rate > 0 ? end : 0;
    this.#aligned = false;
    this.#seek(limit);
    if (this.#timeline !== null) this.#start ??= this.#now! - limit / this.#rate;
    if (this.#pending === "pause") this.#hold = null;
    this.#settlePending();
    this.#update(true, true);
  }

  cancel(): void {
    if (this.playState !== "idle") {
      const aborted = () => new DOMException("The animation was canceled", "AbortError");
      if (this.#pending !== null) {
        this.#pending = null;
        this.#ready.rejectHandled(aborted());
        this.#ready = new Settler();
        this.#ready.resolve(this);
      }
      // A finished promise that already settled stays with whoever read it.
      if (this.#finished.pending) this.#finished.rejectHandled(aborted());
      this.#finished = new Settler();
      this.#notified = false;
      clock.queue(this, "cancel", null, -Infinity, this.#order);
    }
    this.#applyRate();
    this.#hold = this.#start = this.#previous = null;
    this.#render();
  }

  reverse(): void {
    if (this.#now === null) throw new DOMException("Cannot reverse an animation without an active timeline", "InvalidStateError");
    const previous = this.#nextRate;
    this.#nextRate = 0 - (previous ?? this.#rate);
    try {
      this.#play(true);
    } catch (error) {
      this.#nextRate = previous;
      throw error;
    }
  }

  persist(): void {
    if (this.#replaceState === "removed") {
      this.#replaceState = "persisted";
      this.#render();
    }
    this.#replaceState = "persisted";
  }

  commitStyles(): void {
    const effect = this.#effect, target = this.#target;
    if (!(effect instanceof KeyframeEffect) || target === null || effect.pseudoElement !== null ||
        ![HTML, SVG, MATHML].includes(target.namespaceURI!)) {
      throw new DOMException("The animation has no element with a style attribute", "NoModificationAllowedError");
    }
    if (!isRendered(target)) throw new DOMException("The target element is not rendered", "InvalidStateError");
    const values = this.#renderer?.commit(effect, target, { start: null, hold: this.#time, rate: this.#rate }) ?? {};
    this.#render();
    for (const [name, value] of Object.entries(values)) (target as unknown as Styled).style.setProperty(name, value);
  }

  get [Symbol.toStringTag](): string { return "Animation"; }

  get #now(): number | null {
    const timeline = this.#timeline;
    return timeline instanceof ScrollTimeline ? snapshotOf(timeline).time : timeline?.currentTime as number | undefined ?? null;
  }
  get #end(): number { return this.#effect === null ? 0 : effectState(this.#effect).resolved.endTime; }
  #unheld(): number | null {
    const now = this.#now;
    return now === null || this.#start === null ? null : (now - this.#start) * this.#rate + 0;
  }
  #seek(value: number): void {
    if (this.#hold !== null || this.#start === null || this.#now === null || this.#rate === 0) this.#hold = value;
    else this.#start = this.#now - value / this.#rate;
    if (this.#now === null) this.#start = null;
    this.#previous = null;
  }

  /** Starts a play or pause, which takes effect at the next frame. */
  #wait(pending: "play" | "pause"): void {
    if (this.#pending === null) this.#ready = new Settler();
    this.#pending = pending;
    if (this.#isProgress) follower.active = true;
    this.#update(false);
  }
  #applyRate(): void {
    this.#rate = this.#nextRate ?? this.#rate;
    this.#nextRate = null;
  }
  #settlePending(): void {
    if (this.#pending === null) return;
    this.#pending = null;
    this.#ready.resolve(this);
  }
  /** Takes the range of the timeline as it is now, with the effect's times and the start that follow from it. */
  #fitRange(): void {
    const timeline = this.#timeline, isProgress = timeline instanceof ScrollTimeline;
    const end = this.#end, current = this.#previous;
    if (isProgress) this.#bounds = rangeOn(timeline, this.#range, this.#target);
    if (this.#effect !== null) fit(this.#effect, isProgress ? this.#bounds[1] - this.#bounds[0] : null);
    if (!isProgress) return;
    const { time, whole } = snapshotOf(timeline), was = this.#whole;
    this.#whole = whole;
    // As in Chromium one without a place to start says so with 0.
    if (time === null && this.#aligned && this.playState !== "idle") this.#start = 0;
    if (this.#start === null || time === null || end === this.#end && was[0] === whole[0] && was[1] === whole[1]) return;
    if (this.#aligned) {
      this.#start = this.#alignment;
      this.#previous = null;
    } else if (current !== null && this.#rate !== 0 && end > 0) {
      // A time that script gave stays the same part of the effect in another layout.
      this.#previous = current / end * this.#end;
      this.#start = time - this.#previous / this.#rate;
      this.#hold = null;
    }
  }
  get #atEdge(): boolean {
    const time = this.#time, unheld = this.#unheld();
    if (!(this.#timeline instanceof ScrollTimeline) || !snapshotOf(this.#timeline).atLimit || time === null || unheld === null) return false;
    // Backwards Chromium goes by where the range starts.
    return this.#rate < 0 ? this.#now! <= WHOLE && Math.abs(this.#bounds[0] + time) < TINY : Math.abs(unheld - time) < TINY;
  }
  get #alignment(): number { return this.#bounds[this.#rate >= 0 ? 0 : 1]; }
  #advance(): void {
    if (this.#isProgress) this.#fitRange();
    const now = this.#now;
    // One that waits for a timeline to have a time has none until then.
    if (this.#isProgress && now === null && this.#pending === "play" && this.#aligned) this.#hold = this.#previous = null;
    if (this.#pending !== null && now !== null) {
      const current = this.#time;
      this.#applyRate();
      if (this.#pending === "pause") {
        this.#hold = current ?? (now - this.#alignment) * this.#rate;
        this.#start = null;
      } else if (this.#aligned) {
        this.#start = this.#alignment;
        this.#hold = this.#previous = null;
      } else if (current !== null) {
        this.#start = this.#rate === 0 ? now : now - current / this.#rate;
        this.#hold = this.#rate === 0 ? current : null;
      }
      this.#settlePending();
    }
    this.#update(false, false, true);
  }

  /** Web Animations' "update an animation's finished state". */
  #update(seeked: boolean, sync = false, natural = false): void {
    const current = seeked ? this.#time : this.#unheld();
    if (current !== null && this.#start !== null && this.#pending === null) {
      const end = this.#end;
      if (this.#rate > 0 && current >= end - this.#slack) {
        this.#hold = seeked ? current : Math.max(this.#previous ?? end, end);
      } else if (this.#rate < 0 && current <= this.#slack) {
        this.#hold = seeked ? current : Math.min(this.#previous ?? (this.#isProgress ? current : 0), 0);
      } else if (this.#rate !== 0) {
        if (seeked && this.#hold !== null) this.#start = this.#now! - this.#hold / this.#rate;
        this.#hold = null;
      }
    }
    this.#previous = this.#time;
    if (this.playState !== "finished") {
      if (this.#notified) {
        this.#finished = new Settler();
        this.#notified = false;
      }
    } else if (!this.#notified) {
      if (sync || natural) this.#notify();
      else queueMicrotask(() => this.#notify());
    }
    this.#render(natural);
  }
  #notify(): void {
    if (this.#notified || this.playState !== "finished") return;
    this.#notified = true;
    this.#finished.resolve(this);
    const limit = this.#rate > 0 ? this.#end : 0;
    clock.queue(this, "finish", this.currentTime, this.#start === null ? -Infinity : this.#start + limit / this.#rate, this.#order);
  }

  #effectChanged(): void {
    this.#renderer?.stale();
    const target = this.#effect instanceof KeyframeEffect ? this.#effect.target : null;
    if (target !== this.#target) {
      if (this.#target !== null) clock.detach(this.#target, this);
      this.#target = target;
    }
    this.#update(false);
  }
  /** Brings the frame clock and the engine up to date with the animation's state. */
  #render(natural = false): void {
    const state = this.playState;
    const isProgress = this.#isProgress;
    if (isProgress) {
      if (state === "idle") follower.delete(this);
      else follower.add(this);
    } else if (this.#pending !== null || state === "running" && this.#end !== Infinity && this.#rate !== 0) clock.moving.add(this);
    else clock.moving.delete(this);
    const effect = this.#effect, target = this.#target;
    if (target === null || !(effect instanceof KeyframeEffect)) {
      this.#renderer?.hide(natural, false);
    } else if (isProgress && state !== "idle") {
      // It applies again when the timeline goes back.
      clock.attach(target, this);
      const hold = this.#time;
      if (hold === null) this.#renderer?.wait();
      else this.#renderer?.show(effect, target, { start: null, hold, rate: this.#rate, atEdge: this.#atEdge }, natural, false);
    } else if (this.#replaceState === "removed" || !isRelevant(effect)) {
      clock.detach(target, this);
      this.#renderer?.hide(natural, state === "finished");
    } else {
      clock.attach(target, this);
      if (state === "finished") clock.covering.add(target);
      this.#renderer?.show(effect, target, { start: this.#start, hold: this.#hold, rate: this.#rate }, natural, state === "finished");
    }
  }

  static #replaceCovered(target: Element): void {
    const covered = new Map<string, Set<string>>();
    const ordered = [...clock.animationsOf(target)].sort((a, b) => b.#order - a.#order);
    for (const animation of ordered) {
      const effect = animation.#effect;
      if (animation.playState !== "finished" || animation.#replaceState === "removed" || !(effect instanceof KeyframeEffect) || animation.#isProgress) continue;
      const names = propertiesOf(effect), pseudo = effect.pseudoElement ?? "", later = covered.get(pseudo) ?? new Set();
      if (animation.#replaceState === "active" && later.size !== 0 &&
          Object.getPrototypeOf(animation) === Animation.prototype && [...names].every(name => later.has(name))) {
        animation.#replaceState = "removed";
        clock.queue(animation, "remove", animation.currentTime, clock.time, animation.#order);
        animation.#render();
      }
      covered.set(pseudo, new Set([...later, ...names]));
    }
  }
}
for (const type of ["finish", "cancel", "remove"]) reflectedEvent(Animation.prototype, type);

type Styled = { style: { setProperty(name: string, value: string): void } };
type Window = { getComputedStyle(element: Element): { display: string } };

const HTML = "http://www.w3.org/1999/xhtml", SVG = "http://www.w3.org/2000/svg", MATHML = "http://www.w3.org/1998/Math/MathML";

function isRendered(target: Element): boolean {
  const view = target.ownerDocument.defaultView as unknown as Window | null;
  if (view === null || !target.isConnected) return false;
  for (let element: Element | null = target; element !== null; element = element.parentElement) {
    if (view.getComputedStyle(element).display === "none") return false;
  }
  return true;
}

class Owner {
  constructor(readonly animation: Animation, readonly time: () => number | null, readonly edge: () => boolean, readonly effectChanged: () => void) {}
  get localTime(): number | null { return this.time(); }
  get atEdge(): boolean { return this.edge(); }
  get playbackRate(): number { return this.animation.playbackRate; }
}
