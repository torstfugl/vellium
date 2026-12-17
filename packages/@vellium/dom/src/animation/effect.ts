// SPDX-License-Identifier: MIT

import { Element, implementsNode } from "../document.js";
import { DOMException } from "../events.js";
import { easing } from "./easing.js";
import type { Easing } from "./easing.js";
import { compositeValue, describeKeyframes, normalizeKeyframes } from "./keyframes.js";
import type { Composite, Keyframe } from "./keyframes.js";

type Fill = "none" | "forwards" | "backwards" | "both" | "auto";
type Direction = "normal" | "reverse" | "alternate" | "alternate-reverse";
export type EffectTiming = {
  delay: number; endDelay: number; fill: Fill; iterationStart: number; iterations: number;
  duration: number | "auto"; direction: Direction; easing: string;
};
export type ResolvedTiming = Omit<EffectTiming, "duration"> & { duration: number; activeDuration: number; endTime: number };

/** The animation an effect belongs to, as far as the effect can see it. */
export type EffectOwner = { readonly localTime: number | null; readonly playbackRate: number; effectChanged(): void };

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

function resolve(timing: EffectTiming): ResolvedTiming {
  const duration = timing.duration === "auto" ? 0 : timing.duration;
  const activeDuration = duration === 0 || timing.iterations === 0 ? 0 : duration * timing.iterations;
  return { ...timing, duration, activeDuration, endTime: Math.max(0, timing.delay + activeDuration + timing.endDelay) };
}

type Phase = "before" | "active" | "after";

/** Web Animations' timing model at a local time: the phase, the iteration and the eased progress in it. */
function compute(timing: ResolvedTiming, ease: Easing, time: number | null, rate: number) {
  const none = { phase: undefined, progress: null, currentIteration: null };
  if (time === null) return none;
  const { delay, duration, iterations, iterationStart, activeDuration, endTime, direction } = timing;
  const fill = timing.fill === "auto" ? "none" : timing.fill;
  const starts = Math.min(Math.max(delay, 0), endTime), ends = Math.min(Math.max(delay + activeDuration, 0), endTime);
  const phase: Phase = time < starts || rate < 0 && time === starts ? "before"
    : time > ends || rate >= 0 && time === ends ? "after" : "active";
  if (phase === "before" && fill !== "backwards" && fill !== "both") return { ...none, phase };
  if (phase === "after" && fill !== "forwards" && fill !== "both") return { ...none, phase };
  const active = Math.min(Math.max(time - delay, 0), activeDuration);
  const overall = iterationStart + (duration === 0 ? phase === "before" ? 0 : iterations : active / duration);
  let simple = (overall === Infinity ? iterationStart : overall) % 1;
  if (simple === 0 && phase !== "before" && active === activeDuration && iterations !== 0) simple = 1;
  const currentIteration = phase === "after" && iterations === Infinity ? Infinity
    : simple === 1 ? Math.floor(overall) - 1 : Math.floor(overall);
  const odd = currentIteration !== Infinity && currentIteration % 2 === 1;
  const reversed = direction === "reverse" || direction === "alternate" && odd || direction === "alternate-reverse" && !odd;
  const before = phase === "before" && !reversed || phase === "after" && reversed;
  return { phase, progress: ease(reversed ? 1 - simple : simple, before), currentIteration };
}

type EffectState = { timing: EffectTiming; resolved: ResolvedTiming; ease: Easing; owner: EffectOwner | undefined };
const states = new WeakMap<AnimationEffect, EffectState>();

export function effectState(effect: AnimationEffect): EffectState { return states.get(effect)!; }

export class AnimationEffect {
  constructor() {
    if (new.target === AnimationEffect) throw new TypeError("Illegal constructor");
    states.set(this, { timing: initial, resolved: resolve(initial), ease: easing("linear").run, owner: undefined });
  }
  getTiming(): EffectTiming { return { ...states.get(this)!.timing }; }
  getComputedTiming() {
    const { resolved, ease, owner } = states.get(this)!;
    const localTime = owner?.localTime ?? null;
    const { progress, currentIteration } = compute(resolved, ease, localTime, owner?.playbackRate ?? 1);
    return { ...resolved, fill: resolved.fill === "auto" ? "none" : resolved.fill, localTime, progress, currentIteration };
  }
  updateTiming(changes: object | null = {}): void {
    const state = states.get(this)!;
    state.timing = updated(state.timing, { ...changes });
    state.resolved = resolve(state.timing);
    state.ease = easing(state.timing.easing).run;
    state.owner?.effectChanged();
  }
  get [Symbol.toStringTag](): string { return "AnimationEffect"; }
}

/** Whether the effect is applied now, or will be without a seek: what getAnimations() lists. */
export function isRelevant(effect: AnimationEffect): boolean {
  const { resolved, ease, owner } = states.get(effect)!;
  if (owner === undefined) return false;
  const { phase, progress } = compute(resolved, ease, owner.localTime, owner.playbackRate);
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

export class KeyframeEffect extends AnimationEffect {
  #target: Element | null;
  #pseudo: string | null = null;
  #composite: Composite = "replace";
  #frames: Keyframe[] = [];

  static { keyframesOf = effect => effect.#frames; }

  constructor(target: Element | KeyframeEffect | null, keyframes?: unknown, options: number | EffectOptions | null = {}) {
    super();
    if (target instanceof KeyframeEffect) {
      this.#target = target.#target;
      this.#pseudo = target.#pseudo;
      this.#composite = target.#composite;
      this.#frames = target.#frames.map(frame => ({ ...frame }));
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
  getKeyframes(): Record<string, unknown>[] { return describeKeyframes(this.#frames); }
  setKeyframes(keyframes: unknown): void {
    this.#frames = normalizeKeyframes(keyframes);
    effectState(this).owner?.effectChanged();
  }
  override get [Symbol.toStringTag](): string { return "KeyframeEffect"; }
}

export function propertiesOf(effect: KeyframeEffect): Set<string> {
  return new Set(keyframesOf(effect).flatMap(frame => [...frame.values.keys()]));
}
