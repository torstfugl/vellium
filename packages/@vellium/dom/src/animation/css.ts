// SPDX-License-Identifier: MIT

import { connectedNode, Element, nativeRead } from "../document.js";
import type { Document } from "../document.js";
import { advance, advanced, Animation, boundsOf, orderOf, place, setRangeEnd, showAgain, timelineOf } from "./animation.js";
import { effectState, isRelevant, KeyframeEffect, placeOf, setKeyframeSource, WHOLE } from "./effect.js";
import type { EffectTiming, Phase } from "./effect.js";
import { CssRenderer } from "./engine.js";
import type { CssIdentity, TimelineState } from "./engine.js";
import type { Keyframe } from "./keyframes.js";
import { follower, isSameEnd, keyframeOffset, rangeEndOfStyle, ScrollTimeline, snapshotOf, timelineOfStyle } from "./scroll-timeline.js";
import type { RangeEnd, StyleRangeEnd, StyleTimeline } from "./scroll-timeline.js";
import { clock, documentTimeline } from "./timeline.js";
import type { AnimationTimeline } from "./timeline.js";
import { CSSUnitValue } from "../typed-values.js";

const ANIMATIONS = 23, TIMELINES = 34;
const internal = Symbol("internal CSS animation");

/** A CSS transition or animation as the engine reports it. Times are in milliseconds on the timeline. */
type Running = CssIdentity & {
  /** Whether script gave it another timing. */
  steered: boolean;
  target: number; start: number | null; hold: number | null;
  timing: Omit<EffectTiming, "iterations"> & { iterations: number | null };
  keyframes: (Record<string, unknown> & { offset: number; easing: string; rangeName?: string })[];
  goesByTimeline: boolean;
  /** The range of an animation, which only counts once script gives it a scroll timeline. */
  range: [StyleRangeEnd, StyleRangeEnd] | null;
};

/** A CSS animation with a timeline that is not the clock, or was not before. */
type OnTimeline = CssIdentity & {
  target: number;
  /** Whether script has it, or else the engine started it just now. */
  known: boolean;
  /** Whether it shows what script said last, and not nothing as with a new timeline. */
  steered: boolean;
  /** Whether it started before it got the timeline. */
  started: boolean;
  paused: boolean;
  timeline: "clock" | "waiting" | null | { element: number; axis: string; scroller?: string; inset?: [string, string]; ofPseudo?: boolean };
  range: [StyleRangeEnd, StyleRangeEnd];
  /** The places of the keyframes that are in ranges. */
  offsets: [name: string, part: number][];
  timing: Running["timing"];
};
type Gone = CssIdentity & { target: number };

export class CSSTransition extends Animation {
  readonly #property: string;
  constructor(token: symbol, effect: KeyframeEffect, property: string, renderer: CssRenderer) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    super(effect, undefined, renderer);
    this.#property = property;
  }
  get transitionProperty(): string { return this.#property; }
  override get [Symbol.toStringTag](): string { return "CSSTransition"; }
}

/** The keyframes of a rule, with the places in the animation of those that are in ranges. */
function keyframesOfStyle(keyframes: Running["keyframes"], offsets: number[]): Keyframe[] {
  const places = offsets.values();
  const frames = keyframes.map(({ offset, easing, rangeName, ...values }) => ({
    offset: rangeName === undefined ? offset : { rangeName, offset: new CSSUnitValue(offset * 100, "percent") },
    computedOffset: rangeName === undefined ? offset : places.next().value ?? null,
    easing, composite: "auto" as const, values: new Map(Object.entries(values) as [string, string][]),
  }));
  // Those in ranges come last, by where they are.
  const order = ({ offset, computedOffset }: Keyframe) => typeof offset === "number" ? -Infinity : computedOffset ?? Infinity;
  return frames.sort((a, b) => order(a) < order(b) ? -1 : Number(order(a) > order(b)));
}

/** What of an animation the style no longer decides, once script did. */
type Part = "timeline" | "start" | "end" | "play";
type Place = { phase: Phase | "idle"; iteration: number };

/** Sends an event of a CSS animation. The module of the events has the class for them. */
let sendAnimationEvent: (target: Element, type: string, init: { animationName: string; elapsedTime: number; pseudoElement: string }, order: number) => void = () => {};
export function setAnimationEvents(send: typeof sendAnimationEvent): void { sendAnimationEvent = send; }

let followStyle: (animation: CSSAnimation, renderer: CssRenderer, style: OnTimeline) => void;
/** Whether the animation goes by what a style says about timelines. */
let followsStyle: (animation: CSSAnimation) => boolean;
/** Tells of the end of one that the style took away. */
let expire: (animation: CSSAnimation) => void;
/** Notes that the engine told of the end. */
let endedOnClock: (animation: CSSAnimation) => void;

export class CSSAnimation extends Animation {
  readonly #name: string;
  readonly #target: Element;
  readonly #taken = new Set<Part>();
  /** Set while a change comes from the style. */
  #styling = false;
  #style: OnTimeline | undefined;
  #ends: [RangeEnd, RangeEnd] = ["normal", "normal"];
  #place: Place = { phase: "idle", iteration: 0 };
  #wasPaused = false;
  /** Whether the timeline is one that scripts do not see, as no or several elements have its name. */
  #waits = false;

  static {
    followStyle = (animation, renderer, style) => animation.#follow(renderer, style);
    followsStyle = animation => animation.#style !== undefined;
    expire = animation => animation.#move(true);
    endedOnClock = animation => { animation.#place = { ...animation.#place, phase: "after" }; };
  }

  constructor(token: symbol, effect: KeyframeEffect, name: string, renderer: CssRenderer, timeline?: AnimationTimeline | null) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    super(effect, timeline, renderer);
    this.#name = name;
    this.#target = effect.target!;
  }
  get animationName(): string { return this.#name; }

  #take(part: Part): void { if (!this.#styling) this.#taken.add(part); }
  override get timeline(): AnimationTimeline | null { return this.#waits ? null : super.timeline; }
  override set timeline(timeline: AnimationTimeline | null) {
    super.timeline = timeline;
    this.#waits = false;
    this.#take("timeline");
  }
  override get rangeStart(): RangeEnd { return super.rangeStart; }
  override set rangeStart(value: unknown) { super.rangeStart = value; this.#take("start"); }
  override get rangeEnd(): RangeEnd { return super.rangeEnd; }
  override set rangeEnd(value: unknown) { super.rangeEnd = value; this.#take("end"); }
  override play(): void { super.play(); this.#take("play"); }
  override pause(): void { super.pause(); this.#take("play"); }
  override reverse(): void { super.reverse(); this.#take("play"); }
  override finish(): void { super.finish(); this.#take("play"); }
  override get startTime() { return super.startTime; }
  override set startTime(value: number | CSSUnitValue | null) { super.startTime = value; this.#take("play"); }

  /** Takes over what the style says now and did not before, where script did not say something else. */
  #follow(renderer: CssRenderer, style: OnTimeline): void {
    const old = this.#style, effect = this.effect;
    this.#style = style;
    renderer.goByTimeline(this.#state, !style.steered);
    if (effect === null) return;
    this.#styling = true;
    const given = { ...style.timing, iterations: style.timing.iterations ?? Infinity };
    if (old === undefined) {
      if (style.started) this.#place = { phase: "active", iteration: placeOf(effect).currentIteration ?? 0 };
      effectState(effect).ofStyle = true;
      if (effect instanceof KeyframeEffect) setKeyframeSource(effect, () => this.#keyframes());
    }
    // Script can have given it another timing.
    const isOwn = old === undefined || JSON.stringify(effect.getTiming()) === JSON.stringify({ ...effect.getTiming(), ...old.timing, iterations: old.timing.iterations ?? Infinity });
    if (isOwn && JSON.stringify(old?.timing) !== JSON.stringify(style.timing)) effect.updateTiming(given);
    for (const [index, part] of (["start", "end"] as const).entries()) {
      const end = rangeEndOfStyle(style.range[index]);
      if (!this.#taken.has(part) && !isSameEnd(end, this.#ends[index])) setRangeEnd(this, index as 0 | 1, end);
      this.#ends[index] = end;
    }
    const turns = !this.#taken.has("play") && (old?.paused ?? false) !== style.paused;
    // Before the clock could take it any further.
    const stops = turns && style.paused && style.timeline === "clock";
    if (stops) this.pause();
    if (!this.#taken.has("timeline") && JSON.stringify(old?.timeline) !== JSON.stringify(style.timeline)) {
      const timeline = this.#timelineOf(style, old);
      if (timeline !== undefined) this.timeline = timeline;
      this.#waits = style.timeline === "waiting";
    }
    if (old === undefined && this.playState === "idle") this.play();
    if (turns && !stops) {
      if (style.paused) this.pause();
      else this.play();
    }
    this.#styling = false;
    if (!style.steered) showAgain(this);
    // After this the engine sends the events on the clock.
    if (!(this.timeline instanceof ScrollTimeline)) this.#move();
  }
  /** The timeline that a style asks for, or undefined for the one that it has. */
  #timelineOf({ timeline, pseudo }: OnTimeline, old: OnTimeline | undefined): AnimationTimeline | null | undefined {
    if (timeline === null) return null;
    if (timeline === "clock") return documentTimeline;
    const target = this.#target;
    if (timeline === "waiting") return new ScrollTimeline({ source: null });
    const from = { ...timeline, element: connectedNode(target.ownerDocument, timeline.element), pseudo: timeline.inset && !timeline.ofPseudo ? null : pseudo } as StyleTimeline;
    // Chromium takes the timeline of a view() for the one of a scroll() along the same axis.
    const was = old?.timeline;
    if (timeline.scroller === "nearest" && typeof was === "object" && was?.inset !== undefined && was.element === timeline.element && was.axis === timeline.axis) return undefined;
    return timelineOfStyle(from);
  }
  #keyframes(): Keyframe[] {
    const style = this.#style!, offsets = this.#offsets();
    const running = listed(this.#target.ownerDocument).find(item => item.target === style.target && keyOf(item) === keyOf(style));
    return keyframesOfStyle(running?.keyframes ?? [], offsets);
  }
  #offsets(): number[] {
    const timeline = timelineOf(this), [starts, ends] = boundsOf(this);
    // As in Chromium those do not count in a paused animation, or one whose range has no length.
    if (!(timeline instanceof ScrollTimeline) || this.playState === "paused" || starts === ends) return [];
    return this.#style!.offsets.map(([name, part]) => keyframeOffset(timeline, boundsOf(this), name, part));
  }
  readonly #state: TimelineState = {
    offsets: () => this.#offsets(),
    started: () => this.#place.phase === "active" || this.#place.phase === "after",
    endsOnClock: () => this.timeline !== null && this.#style!.timing.duration !== "auto" && this.#style!.timing.duration > 0,
  };

  override [advanced](): void {
    // On the clock the engine sends the events.
    if (this.#style === undefined || this.timeline !== null && !(this.timeline instanceof ScrollTimeline)) return;
    this.#move();
  }
  /** Sends the events for where the animation went since the last time. */
  #move(isGone = false): void {
    const effect = this.effect, was = this.#place, wasPaused = this.#wasPaused;
    this.#wasPaused = this.playState === "paused";
    // As in Chromium one that is paused only loses its timeline.
    if (effect === null || !isGone && wasPaused && this.#wasPaused && this.timeline === null) return;
    const timeline = timelineOf(this), isIdle = isGone || this.timeline === null;
    const { phase = "idle", currentIteration } = isIdle ? {} as Partial<ReturnType<typeof placeOf>> : placeOf(effect);
    const next = this.#place = { phase, iteration: currentIteration ?? was.iteration };
    const send = (type: string, time: number) => {
      // Chromium counts a pixel of the scroll as 16 microseconds.
      const [from, to] = timeline instanceof ScrollTimeline ? snapshotOf(timeline).whole : [0, WHOLE * 1e-3 / 16e-6];
      const pseudoElement = effect instanceof KeyframeEffect ? effect.pseudoElement ?? "" : "";
      sendAnimationEvent(this.#target, `animation${type}`, { animationName: this.#name, elapsedTime: time / WHOLE * (to - from) * 16e-6, pseudoElement }, orderOf(this));
    };
    const { delay, duration, activeDuration } = effectState(effect).resolved;
    const first = Math.min(Math.max(-delay, 0), activeDuration), isBefore = (phase: Place["phase"]) => phase === "idle" || phase === "before";
    if (next.phase === "idle") {
      if (was.phase === "before" || was.phase === "active") send("cancel", isGone ? effectState(effect).owner?.localTime ?? 0 : 0);
    } else if (was.phase === "active" && next.phase === "active") {
      if (was.iteration !== next.iteration) send("iteration", duration * (next.iteration + Number(next.iteration < was.iteration)));
    } else if (was.phase !== next.phase && !(was.phase === "idle" && next.phase === "before")) {
      if (was.phase !== "active") send("start", was.phase === "after" ? activeDuration : first);
      if (next.phase !== "active") send("end", isBefore(next.phase) ? first : activeDuration);
    }
  }
  override get [Symbol.toStringTag](): string { return "CSSAnimation"; }
}

type Wrapper = { animation: CSSTransition | CSSAnimation; renderer: CssRenderer; start: number | null; timing: string };
const wrappers = new WeakMap<Element, Map<string, Wrapper>>();

function keyOf({ kind, name, pseudo }: CssIdentity): string { return `${kind} ${pseudo ?? ""} ${name}`; }

/** Whether what the engine runs under a name is still the one that script knows. */
function continues({ renderer, start }: Wrapper, running: Running): boolean {
  if (renderer.steered) return running.steered || renderer.finished;
  return start === null || running.start === null || start === running.start;
}

function wrap(target: Element, running: Running): Animation | undefined {
  let known = wrappers.get(target);
  if (known === undefined) wrappers.set(target, known = new Map());
  const key = keyOf(running);
  const { kind, name, pseudo, start, hold, timing, keyframes } = running;
  if (running.goesByTimeline) return known.get(key)?.animation;
  const given = { ...timing, iterations: timing.iterations ?? Infinity }, text = JSON.stringify(timing);
  let wrapper = known.get(key);
  // One that was reversed or started again is a new one, under the same name.
  if (wrapper !== undefined && (wrapper.renderer.steered ? !continues(wrapper, running) : kind === "transition" && wrapper.start !== start)) {
    wrapper.renderer.quiet = true;
    wrapper.animation.cancel();
    wrapper = undefined;
  }
  if (wrapper === undefined) {
    const effect = new KeyframeEffect(target, [], { ...given, pseudoElement: pseudo === null ? null : `::${pseudo}` });
    const frames = keyframesOfStyle(keyframes, []);
    setKeyframeSource(effect, () => frames);
    const renderer = new CssRenderer(target, { kind, name, pseudo });
    const animation = new (kind === "transition" ? CSSTransition : CSSAnimation)(internal, effect, name, renderer);
    known.set(key, wrapper = { animation, renderer, start: null, timing: text });
    running.range?.forEach((end, index) => setRangeEnd(animation, index as 0 | 1, rangeEndOfStyle(end)));
  }
  const { animation, renderer } = wrapper;
  if (!renderer.steered) {
    renderer.quiet = true;
    // The style can give a running one another timing.
    if (wrapper.timing !== text) animation.effect!.updateTiming(given);
    wrapper.timing = text;
    if (hold !== null || animation.startTime !== start) place(animation, start, hold);
    wrapper.start = start;
    renderer.quiet = false;
  }
  return animation;
}

function listed(document: Document): Running[] {
  return JSON.parse(nativeRead(document, ANIMATIONS) as string) as Running[];
}

/** The document's running CSS transitions, then its CSS animations. */
export function runningCssAnimations(document: Document): Animation[] {
  followStyles(document);
  return listed(document).flatMap(item => {
    const target = connectedNode(document, item.target);
    const animation = target instanceof Element ? wrap(target, item) : undefined;
    if (animation === undefined || item.goesByTimeline && !isListed(animation)) return [];
    return [animation];
  });
}
function isListed(animation: Animation): boolean {
  if (timelineOf(animation) instanceof ScrollTimeline) return animation.playState !== "idle";
  const effect = animation.effect;
  return effect !== null && isRelevant(effect);
}

/** Brings the animations that go by timelines up to date with what the styles say about them. */
function followStyles(document: Document): void {
  const { gone, changed } = JSON.parse(nativeRead(document, TIMELINES) as string) as { gone: Gone[]; changed: OnTimeline[] };
  const drop = (target: Element, key: string) => {
    const wrapper = wrappers.get(target)?.get(key);
    if (wrapper === undefined) return;
    wrappers.get(target)!.delete(key);
    if (!(wrapper.animation instanceof CSSAnimation)) return;
    expire(wrapper.animation);
    wrapper.renderer.drop();
    wrapper.animation.cancel();
  };
  for (const item of gone) {
    const target = connectedNode(document, item.target);
    if (target instanceof Element) drop(target, keyOf(item));
  }
  for (const item of changed) {
    const target = connectedNode(document, item.target);
    if (!(target instanceof Element)) continue;
    let known = wrappers.get(target);
    if (known === undefined) wrappers.set(target, known = new Map());
    const { name, pseudo } = item, key = keyOf(item);
    let wrapper = known.get(key);
    // It was taken away while it was not in the document, and started again.
    if (wrapper?.animation instanceof CSSAnimation && followsStyle(wrapper.animation) && !item.known) {
      drop(target, key);
      wrapper = undefined;
    }
    if (wrapper === undefined) {
      const effect = new KeyframeEffect(target, [], { pseudoElement: pseudo === null ? null : `::${pseudo}` });
      const renderer = new CssRenderer(target, { kind: "animation", name, pseudo });
      known.set(key, wrapper = { animation: new CSSAnimation(internal, effect, name, renderer, null), renderer, start: null, timing: "" });
    }
    followStyle(wrapper.animation as CSSAnimation, wrapper.renderer, item);
  }
}

/** After a layout, moves the animations whose timelines it made or changed. */
export function settleTimelines(document: Document): void {
  followStyles(document);
  follower.follow(advance);
}

/** Follows the engine's end and cancel events, after which a name belongs to a new animation. */
export function cssAnimationEvent(target: Element, type: string, name: string, pseudo: string | null): void {
  const [, kind, what] = /^(transition|animation)(end|cancel)$/.exec(type) ?? [];
  if (kind === undefined) return;
  const known = wrappers.get(target);
  const key = keyOf({ kind: kind as CssIdentity["kind"], name, pseudo: pseudo?.replace(/^::/, "") ?? null });
  const wrapper = known?.get(key);
  if (wrapper === undefined) return;
  // The event can be about one that ended before script asked for the one it knows.
  if (what === "cancel" && listed(target.ownerDocument).some(running =>
    connectedNode(target.ownerDocument, running.target) === target && keyOf(running) === key && continues(wrapper, running))) return;
  wrapper.renderer.quiet = true;
  if (what === "cancel") wrapper.animation.cancel();
  else if (wrapper.animation instanceof CSSAnimation) endedOnClock(wrapper.animation);
  // A filling animation stays the same one after its end.
  if (what === "cancel" || kind === "transition") known!.delete(key);
}
