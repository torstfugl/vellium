// SPDX-License-Identifier: MIT

import type { Element } from "../document.js";
import { dispatchTrustedEvent, Event } from "../events.js";
import type { CSSUnitValue } from "../typed-values.js";
import type { Animation } from "./animation.js";

export const internal = Symbol("internal timeline");

export class AnimationTimeline {
  constructor(token?: symbol) { if (token !== internal) throw new TypeError("Illegal constructor"); }
  get currentTime(): number | CSSUnitValue | null { return clock.time; }
  get duration(): CSSUnitValue | null { return null; }
  get [Symbol.toStringTag](): string { return "AnimationTimeline"; }
}

export class DocumentTimeline extends AnimationTimeline {
  #origin: number;
  constructor(options: { originTime?: number } = {}) {
    super(internal);
    this.#origin = Number(options.originTime ?? 0);
    if (!Number.isFinite(this.#origin)) throw new TypeError("originTime must be a finite number");
  }
  override get currentTime(): number { return clock.time - this.#origin; }
  override get [Symbol.toStringTag](): string { return "DocumentTimeline"; }
}

type Shown = number | CSSUnitValue | null;
type PlaybackInit = { bubbles?: boolean; cancelable?: boolean; currentTime?: Shown; timelineTime?: Shown };

export class AnimationPlaybackEvent extends Event {
  readonly currentTime: Shown;
  readonly timelineTime: Shown;
  constructor(type: string, init: PlaybackInit = {}) {
    super(type, init);
    this.currentTime = init.currentTime ?? null;
    this.timelineTime = init.timelineTime ?? null;
  }
}

type Queued = { target: Animation | Element; event: Event; due: number; order: number };
type Advance = (animation: Animation) => void;

/** The frame clock of the realm, with the animations that a frame has to update. */
class Clock {
  time = 0;
  /** Animations that are pending, or that will finish without another call. */
  readonly moving = new Set<Animation>();
  /** Elements where a finished animation may now cover an older one. */
  readonly covering = new Set<Element>();
  /** Counts the frames, for which a scroll timeline keeps its time. */
  frames = 0;
  /** Follows the scroll timelines that animations are on. */
  scrolled: { readonly active: boolean; follow(advance: Advance, ofStyles?: boolean): void } | undefined;
  #events: Queued[] = [];
  #byElement = new WeakMap<Element, Set<Animation>>();
  #targets = new Set<WeakRef<Element>>();

  get active(): boolean { return this.moving.size !== 0 || this.covering.size !== 0 || this.#events.length !== 0 || this.scrolled?.active === true; }

  /** `due` is the timeline time the event belongs to, and `order` the animation's place in composite order. */
  queue(target: Animation, type: string, currentTime: Shown, due: number, order: number): void {
    this.send(target, new AnimationPlaybackEvent(type, { currentTime, timelineTime: target.timeline?.currentTime ?? null }), due, order);
  }
  send(target: Animation | Element, event: Event, due: number, order: number): void { this.#events.push({ target, event, due, order }); }
  /** Web Animations' "update animations and send events". */
  frame(time: number, advance: Advance, replaceCovered: (target: Element) => void): void {
    this.time = time;
    this.frames++;
    this.scrolled?.follow(advance);
    for (const animation of [...this.moving]) advance(animation);
    for (const target of this.covering) replaceCovered(target);
    this.covering.clear();
    // Reactions to the promises settled above run before the events.
    queueMicrotask(() => {
      const events = this.#events.splice(0).sort((a, b) => a.due === b.due ? a.order - b.order : a.due - b.due);
      for (const { target, event } of events) dispatchTrustedEvent(target, event);
    });
  }

  /** Starts what a requestAnimationFrame callback played, so that it runs from this frame. */
  rendered(advance: Advance): void {
    for (const animation of [...this.moving]) if (animation.pending) advance(animation);
    // What the callbacks changed can have moved the scrollers and what they show.
    this.scrolled?.follow(advance, false);
  }

  attach(target: Element, animation: Animation): void {
    let animations = this.#byElement.get(target);
    if (animations === undefined) {
      this.#byElement.set(target, animations = new Set());
      this.#targets.add(new WeakRef(target));
    }
    animations.add(animation);
  }
  detach(target: Element, animation: Animation): void { this.#byElement.get(target)?.delete(animation); }
  animationsOf(target: Element): Iterable<Animation> { return this.#byElement.get(target) ?? []; }
  *all(): IterableIterator<Animation> {
    for (const reference of this.#targets) {
      const animations = this.#byElement.get(reference.deref() as Element);
      if (animations === undefined || animations.size === 0) {
        this.#targets.delete(reference);
        const target = reference.deref();
        if (target !== undefined) this.#byElement.delete(target);
      } else {
        yield* animations;
      }
    }
  }
}

declare const queueMicrotask: (callback: () => void) => void;

export const clock = new Clock();
export const documentTimeline = new DocumentTimeline();
