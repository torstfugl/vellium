// SPDX-License-Identifier: MIT

import { Element, implementsNode } from "../document.js";
import { DOMException } from "../events.js";
import { CSSNumericValue, CSSUnitValue } from "../typed-values.js";
import { easing } from "./easing.js";
import type { Easing } from "./easing.js";
import { compositeValue, describeKeyframes, normalizeKeyframes } from "./keyframes.js";
import type { Composite, Keyframe } from "./keyframes.js";

/** The length of a whole scroll timeline, in the unit that stands for a time here. */
export const WHOLE = 100_000;
/** What sums of times on a scroll timeline can be off by. */
export const TINY = 1e-6;

/** A time as scripts see it. */
export function shownTime(value: number, isProgress: boolean): number | CSSUnitValue {
  return isProgress ? new CSSUnitValue(value / WHOLE * 100, "percent") : value;
}

type Fill = "none" | "forwards" | "backwards" | "both" | "auto";
type Direction = "normal" | "reverse" | "alternate" | "alternate-reverse";
export type EffectTiming = {
  delay: number; endDelay: number; fill: Fill; iterationStart: number; iterations: number;
  duration: number | "auto"; direction: Direction; easing: string;
};
export type ResolvedTiming = Omit<EffectTiming, "duration"> & { duration: number; activeDuration: number; endTime: number; /** Whether it has a duration of its own. */ timed: boolean };

/** The animation an effect belongs to, as far as the effect can see it. */
export type EffectOwner = {
  readonly localTime: number | null; readonly playbackRate: number;
  /** Whether a scroll timeline is where it is without a limit, as at its own end. What ends right there still applies. */
  readonly atEdge: boolean;
  effectChanged(): void;
};

function finite(value: unknown, name: string): number {
  const number = Number(value);
  if (!Number.isFinite(number)) throw new TypeError(`${name} must be a finite number`);
  return number;
}

function atLeastZero(value: unknown, name: string): number {
  const number = Number(value);
  if (!(number >= 0)) throw new TypeError(`${name} must not be negative`);
  return number;
}

function oneOf<T extends string>(value: unknown, name: string, choices: readonly T[]): T {
  if (!choices.includes(String(value) as T)) throw new TypeError(`'${String(value)}' is not a valid ${name}`);
  return String(value) as T;
}

const convert: { [K in keyof EffectTiming]: (value: unknown) => EffectTiming[K] } = {
  delay: value => finite(value, "delay"),
  endDelay: value => finite(value, "endDelay"),
  fill: value => oneOf(value, "fill", ["none", "forwards", "backwards", "both", "auto"]),
  iterationStart: value => finite(atLeastZero(value, "iterationStart"), "iterationStart"),
  iterations: value => atLeastZero(value, "iterations"),
  duration: value => {
    if (value instanceof CSSNumericValue) throw new TypeError("Setting duration using CSSNumericValue is not supported.");
    if (typeof value === "string" && value !== "auto") throw new TypeError("duration must be a number or 'auto'");
    return value === "auto" ? value : atLeastZero(value, "duration");
  },
  direction: value => oneOf(value, "direction", ["normal", "reverse", "alternate", "alternate-reverse"]),
  easing: value => easing(value).text,
};

const initial: EffectTiming = {
  delay: 0, endDelay: 0, fill: "auto", iterationStart: 0, iterations: 1, duration: "auto", direction: "normal", easing: "linear",
};

function updated(timing: EffectTiming, changes: Record<string, unknown>): EffectTiming {
  const result = { ...timing } as Record<string, unknown>;
  for (const [name, read] of Object.entries(convert)) {
    if (changes[name] !== undefined) result[name] = read(changes[name]);
  }
  return result as EffectTiming;
}

/**
 * On a scroll timeline the whole effect takes the length of the animation's range, and its times only say how that is
 * divided. As in Chromium an effect without a duration still ends with the timeline when its range is empty.
 * What script may not ask for, a style can, and then the effect has no length or no delay.
 */
function scaled(timing: EffectTiming, range: number, ofStyle: boolean): ResolvedTiming {
  const { duration, iterations } = timing, auto = duration === "auto";
  let { delay, endDelay } = timing;
  if (ofStyle) {
    if (auto) delay = endDelay = 0;
  } else if (iterations === Infinity) {
    throw new TypeError("Effect iterations cannot be Infinity when used with Scroll Timelines");
  } else if (auto && (delay !== 0 || endDelay !== 0)) {
    throw new DOMException('Effect duration "auto" with time-based delays is not yet implemented when used with Scroll Timelines', "NotSupportedError");
  }
  const nothing = (endTime: number) => ({ ...timing, timed: !auto, delay: 0, endDelay: 0, duration: 0, activeDuration: 0, endTime });
  if (range <= 0) return nothing(auto ? WHOLE : 0);
  if (iterations === Infinity) return nothing(auto ? range : 0);
  const active = auto ? Number(iterations !== 0) : duration * iterations, total = delay + active + endDelay;
  if (!auto && total === 0) return nothing(0);
  const by = total > 0 && total !== Infinity ? range / total : 0;
  return {
    ...timing, timed: !auto, delay: delay * by, endDelay: endDelay * by, activeDuration: active * by,
    duration: iterations === 0 ? 0 : active * by / iterations, endTime: range,
  };
}

function resolve(timing: EffectTiming, range: number | null, ofStyle = false): ResolvedTiming {
  if (range !== null) return scaled(timing, range, ofStyle);
  const duration = timing.duration === "auto" ? 0 : timing.duration;
  const activeDuration = duration === 0 || timing.iterations === 0 ? 0 : duration * timing.iterations;
  return { ...timing, timed: timing.duration !== "auto", duration, activeDuration, endTime: Math.max(0, timing.delay + activeDuration + timing.endDelay) };
}

/** The times that an effect can show something else between. A delay below zero has it start before its range does. */
export function reach({ delay, endDelay, duration, iterations }: Pick<ResolvedTiming, "delay" | "endDelay" | "duration" | "iterations">): readonly [first: number, last: number] {
  const ends = delay + (duration === 0 || iterations === 0 ? 0 : duration * iterations);
  return [Math.min(delay, 0), Math.max(ends, ends + endDelay, 0)];
}

export type Phase = "before" | "active" | "after";

/** Web Animations' timing model at a local time: the phase, the iteration and the eased progress in it. */
function compute(timing: ResolvedTiming, ease: Easing, time: number | null, rate: number, atEdge: boolean) {
  const none = { phase: undefined, progress: null, currentIteration: null };
  if (time === null) return none;
  const { delay, duration, iterations, iterationStart, activeDuration, endTime, direction } = timing;
  const fill = timing.fill === "auto" ? "none" : timing.fill;
  const starts = Math.min(Math.max(delay, 0), endTime), ends = Math.min(Math.max(delay + activeDuration, 0), endTime);
  if (Math.abs(time - ends) < TINY) time = ends;
  const phase: Phase = time < starts || rate < 0 && time === starts && !atEdge ? "before"
    : time > ends || rate >= 0 && time === ends && !atEdge ? "after" : "active";
  if (phase === "before" && fill !== "backwards" && fill !== "both") return { ...none, phase };
  if (phase === "after" && fill !== "forwards" && fill !== "both") return { ...none, phase };
  const past = time - delay;
  const active = Math.abs(past - activeDuration) < TINY ? activeDuration : Math.min(Math.max(past, 0), activeDuration);
  const overall = iterationStart + (duration === 0 ? phase === "after" || phase === "active" && timing.timed ? iterations : 0 : active / duration);
  let simple = (overall === Infinity ? iterationStart : overall) % 1;
  if (simple === 0 && phase !== "before" && active === activeDuration && iterations !== 0) simple = 1;
  const currentIteration = phase === "after" && iterations === Infinity ? Infinity
    : simple === 1 ? Math.floor(overall) - 1 : Math.floor(overall);
  const odd = currentIteration !== Infinity && currentIteration % 2 === 1;
  const reversed = direction === "reverse" || direction === "alternate" && odd || direction === "alternate-reverse" && !odd;
  const before = phase === "before" && !reversed || phase === "after" && reversed;
  return { phase, progress: ease(reversed ? 1 - simple : simple, before), currentIteration };
}

type EffectState = {
  timing: EffectTiming; resolved: ResolvedTiming; ease: Easing; owner: EffectOwner | undefined;
  /** The length of the animation's range on a scroll timeline, or null for one that goes by the clock. */
  range: number | null;
  /** Whether the timing is that of a style. */
  ofStyle: boolean;
};
const states = new WeakMap<AnimationEffect, EffectState>();

export function effectState(effect: AnimationEffect): EffectState { return states.get(effect)!; }

/** Fits an effect to its animation's range, and tells whether that changed it. */
export function fit(effect: AnimationEffect, range: number | null): boolean {
  const state = states.get(effect)!;
  if (state.range === range) return false;
  state.resolved = resolve(state.timing, range, state.ofStyle);
  state.range = range;
  return true;
}

export class AnimationEffect {
  constructor() {
    if (new.target === AnimationEffect) throw new TypeError("Illegal constructor");
    states.set(this, { timing: initial, resolved: resolve(initial, null), range: null, ofStyle: false, ease: easing("linear").run, owner: undefined });
  }
  getTiming(): EffectTiming { return { ...states.get(this)!.timing }; }
  getComputedTiming() {
    const { timing, resolved: { timed: _, ...resolved }, range, ease, owner } = states.get(this)!;
    const localTime = owner?.localTime ?? null;
    const { progress, currentIteration } = compute(states.get(this)!.resolved, ease, localTime, owner?.playbackRate ?? 1, owner?.atEdge ?? false);
    const time = (value: number) => shownTime(value, range !== null);
    return {
      ...resolved, delay: range !== null && timing.duration === "auto" ? 0 : timing.delay, endDelay: timing.endDelay, fill: resolved.fill === "auto" ? "none" : resolved.fill,
      duration: time(resolved.duration), activeDuration: time(resolved.activeDuration), endTime: time(resolved.endTime),
      localTime: localTime === null ? null : time(localTime), progress, currentIteration,
    };
  }
  updateTiming(changes: object | null = {}): void {
    const state = states.get(this)!;
    const timing = updated(state.timing, { ...changes });
    state.resolved = resolve(timing, state.range, state.ofStyle);
    state.timing = timing;
    state.ease = easing(state.timing.easing).run;
    state.owner?.effectChanged();
  }
  get [Symbol.toStringTag](): string { return "AnimationEffect"; }
}

/** Where an effect is in Web Animations' timing model, for the events of CSS animations. */
export function placeOf(effect: AnimationEffect): { phase: Phase | undefined; currentIteration: number | null } {
  const { resolved, ease, owner } = states.get(effect)!;
  return compute(resolved, ease, owner?.localTime ?? null, owner?.playbackRate ?? 1, owner?.atEdge ?? false);
}

/** Whether the effect is applied now, or will be without a seek: what getAnimations() lists. */
export function isRelevant(effect: AnimationEffect): boolean {
  const { resolved, ease, owner } = states.get(effect)!;
  if (owner === undefined) return false;
  const { phase, progress } = compute(resolved, ease, owner.localTime, owner.playbackRate, owner.atEdge);
  return progress !== null ||
    phase === "before" && owner.playbackRate > 0 || phase === "after" && owner.playbackRate < 0;
}

const pseudoElements = /^::?(before|after|first-line|first-letter)$|^::(marker|backdrop|selection|placeholder|file-selector-button|details-content)$/;

/** A pseudo-element selector in its canonical form. */
export function pseudoSelector(value: unknown): string {
  const text = String(value).toLowerCase(), [, legacy, name] = pseudoElements.exec(text) ?? [];
  if (legacy ?? name) return `::${legacy ?? name}`;
  if (/^::(highlight|view-transition(-[a-z-]+)?)(\([^()]+\))?$/.test(text)) return String(value);
  throw new DOMException(`'${String(value)}' is not a pseudo-element`, "SyntaxError");
}

type EffectOptions = Partial<EffectTiming> & { composite?: string; pseudoElement?: string | null };

export let keyframesOf: (effect: KeyframeEffect) => readonly Keyframe[];
/** Has an effect ask for its keyframes each time, until script sets others. */
export let setKeyframeSource: (effect: KeyframeEffect, source: () => Keyframe[]) => void;

export class KeyframeEffect extends AnimationEffect {
  #target: Element | null;
  #pseudo: string | null = null;
  #composite: Composite = "replace";
  #frames: Keyframe[] = [];
  #source: (() => Keyframe[]) | undefined;

  static {
    keyframesOf = effect => effect.#source?.() ?? effect.#frames;
    setKeyframeSource = (effect, source) => { effect.#source = source; };
  }

  constructor(target: Element | KeyframeEffect | null, keyframes?: unknown, options: number | EffectOptions | null = {}) {
    super();
    if (target instanceof KeyframeEffect) {
      this.#target = target.#target;
      this.#pseudo = target.#pseudo;
      this.#composite = target.#composite;
      this.#frames = keyframesOf(target).map(frame => ({ ...frame }));
      this.updateTiming(target.getTiming());
      return;
    }
    if (target !== null && !implementsNode(target, Element)) throw new TypeError("The target must be an Element or null");
    this.#target = target;
    const settings: EffectOptions = typeof options === "object" || options === undefined ? options ?? {} : { duration: Number(options) };
    this.updateTiming(settings);
    if (settings.composite !== undefined) this.#composite = compositeValue(settings.composite);
    this.pseudoElement = settings.pseudoElement ?? null;
    this.#frames = normalizeKeyframes(keyframes);
  }

  get target(): Element | null { return this.#target; }
  set target(value: Element | null) {
    if (value !== null && !implementsNode(value, Element)) throw new TypeError("The target must be an Element or null");
    this.#target = value;
    effectState(this).owner?.effectChanged();
  }
  get pseudoElement(): string | null { return this.#pseudo; }
  set pseudoElement(value: string | null) {
    this.#pseudo = value === null ? null : pseudoSelector(value);
    effectState(this).owner?.effectChanged();
  }
  get composite(): Composite { return this.#composite; }
  set composite(value: string) {
    this.#composite = compositeValue(value);
    effectState(this).owner?.effectChanged();
  }
  getKeyframes(): Record<string, unknown>[] { return describeKeyframes(keyframesOf(this)); }
  setKeyframes(keyframes: unknown): void {
    this.#frames = normalizeKeyframes(keyframes);
    this.#source = undefined;
    effectState(this).owner?.effectChanged();
  }
  override get [Symbol.toStringTag](): string { return "KeyframeEffect"; }
}

export function propertiesOf(effect: KeyframeEffect): Set<string> {
  return new Set(keyframesOf(effect).flatMap(frame => [...frame.values.keys()]));
}
