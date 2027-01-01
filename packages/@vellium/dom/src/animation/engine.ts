// SPDX-License-Identifier: MIT

import { nativeRead } from "../document.js";
import type { Element } from "../document.js";
import type { Renderer, Time } from "./animation.js";
import { effectState, keyframesOf, propertiesOf, TINY, reach } from "./effect.js";
import type { KeyframeEffect } from "./effect.js";
import { engineKeyframes } from "./keyframes.js";

const ANIMATE = 22, COMMIT = 25;


/** The timing part of a command. Infinity becomes null in JSON. */
function timing(effect: KeyframeEffect, { atEdge, ...time }: Time) {
  const { delay, endDelay, fill, iterationStart, iterations, duration, activeDuration, direction, easing, timed } = effectState(effect).resolved;
  const applies = atEdge && [delay, delay + activeDuration].some(end => Math.abs(time.hold! - end) < TINY);
  // One without a length is at its start there, if it has no duration of its own.
  const isAtStart = applies && duration === 0 && !timed;
  if (isAtStart) time.hold = Math.min(delay, 0) - 1;
  return { ...time, atEdge: applies && !isAtStart, delay, endDelay, fill: isAtStart ? "both" : fill, iterationStart, iterations, duration, direction, easing };
}

/** Takes together all times that are outside of an effect on the same side, as they show the same. */
function steady(given: ReturnType<typeof timing>): typeof given {
  const { start, hold } = given;
  if (start !== null || hold === null) return given;
  const [first, last] = reach(given);
  if (hold < first - TINY) return { ...given, hold: first - 1 };
  return hold > last + TINY ? { ...given, hold: last + 1 } : given;
}

/** The pseudo-element name the engine takes, or undefined for one that it does not animate. */
function pseudoName(effect: KeyframeEffect): string | null | undefined {
  const { pseudoElement } = effect;
  return pseudoElement === null ? null : /^::(before|after)$/.exec(pseudoElement)?.[1];
}

let nextId = 0;

/** Draws a script animation through the engine's own animation machinery. */
export class ScriptRenderer implements Renderer {
  readonly #id = ++nextId;
  #shown: Element | undefined;
  #fresh = false;
  /** The timing that the engine has. */
  #sent = "";

  stale(): void { this.#fresh = false; }
  show(effect: KeyframeEffect, target: Element, time: Time): void { this.#show(effect, target, steady(timing(effect, time))); }
  wait(): void { this.hide(); }
  #show(effect: KeyframeEffect, target: Element, timing: object): void {
    const pseudo = pseudoName(effect);
    if (pseudo === undefined) return;
    if (this.#shown !== undefined && this.#shown !== target) this.hide();
    const sent = JSON.stringify(timing);
    if (this.#fresh && sent === this.#sent) return;
    this.#sent = sent;
    const keyframes = this.#fresh ? null : engineKeyframes(keyframesOf(effect));
    nativeRead(target, ANIMATE, JSON.stringify({
      op: "show", id: this.#id, pseudo, keyframes, composite: effect.composite, timing,
    }));
    this.#shown = target;
    this.#fresh = true;
  }
  commit(effect: KeyframeEffect, target: Element, time: Time): Record<string, string> {
    const values = timing(effect, time), { activeDuration } = effectState(effect).resolved;
    // Both ends of the active interval count as in effect, even without a fill.
    const atEnd = time.hold === values.delay || time.hold === values.delay + activeDuration;
    this.#show(effect, target, atEnd ? { ...values, fill: "both" } : values);
    return JSON.parse(nativeRead(target, COMMIT, this.#id) as string) as Record<string, string>;
  }
  hide(): void {
    if (this.#shown === undefined) return;
    nativeRead(this.#shown, ANIMATE, JSON.stringify({ op: "hide", id: this.#id }));
    this.#shown = undefined;
    this.#fresh = false;
  }
}

export type CssIdentity = { kind: "transition" | "animation"; name: string; pseudo: string | null };

/** What the engine has to know of a CSS animation on a timeline besides its timing. */
export type TimelineState = {
  /** Where the keyframes are that the rule puts in ranges. */
  offsets(): number[];
  /** Whether the event of its start was sent. */
  started(): boolean;
  /** Whether the engine can take it to its end by the clock. */
  endsOnClock(): boolean;
};
const nothing = {
  start: null, hold: null, rate: 1, atEdge: false, delay: 0, endDelay: 0, fill: "none", iterationStart: 0, iterations: 1, duration: 0, direction: "normal", easing: "linear",
};

/** Steers a CSS transition or animation that the engine started, from the first time script changes it. */
export class CssRenderer implements Renderer {
  /** Set while the animation is only being brought up to date with the engine. */
  quiet = true;
  steered = false;
  /** Set once script finished the animation and left the rest to the engine. */
  finished = false;
  readonly #target: Element;
  readonly #identity: CssIdentity;
  #timeline: TimelineState | undefined;
  /** The timing that the engine has for one on a timeline. */
  #sent = "";

  constructor(target: Element, identity: CssIdentity) {
    this.#target = target;
    this.#identity = identity;
  }
  /** Has script say how far the animation is all the time. `isFresh` tells that the engine started it, and does not know yet. */
  goByTimeline(state: TimelineState, isFresh: boolean): void {
    this.#timeline = state;
    this.quiet = false;
    this.steered = true;
    this.finished = false;
    if (isFresh) this.#sent = "";
  }
  /** The engine has no such animation any more. */
  drop(): void {
    this.#timeline = undefined;
    this.quiet = true;
  }
  wait(): void {
    if (this.#timeline === undefined) this.hide(false, false);
    else this.#hold(nothing);
  }
  #hold(timing: object): void {
    const { offsets, started } = this.#timeline!, command = { timing, offsets: offsets(), started: started() }, sent = JSON.stringify(command);
    if (sent !== this.#sent) this.#send("steer", command);
    this.#sent = sent;
  }
  stale(): void {}
  show(effect: KeyframeEffect, _target: Element, time: Time, natural: boolean, finished: boolean): void {
    if (this.#timeline !== undefined && !(finished && this.#timeline.endsOnClock())) this.#hold(steady(timing(effect, time)));
    else if (finished) this.hide(natural, true);
    else if (!this.quiet && (this.steered || !natural)) {
      this.steered = true;
      this.#send("steer", { timing: timing(effect, time) });
    }
  }
  commit(effect: KeyframeEffect, target: Element): Record<string, string> {
    const view = target.ownerDocument.defaultView as unknown as { getComputedStyle(element: Element): { getPropertyValue(name: string): string } };
    const computed = view.getComputedStyle(target);
    return Object.fromEntries([...propertiesOf(effect)].map(name => [name, computed.getPropertyValue(name)]));
  }
  hide(natural: boolean, finished: boolean): void {
    if (this.#timeline !== undefined && !(finished && this.#timeline.endsOnClock())) {
      this.#hold(nothing);
      return;
    }
    if (this.quiet || natural && !this.steered) return;
    // The engine ends the animation itself, with its events and its fill.
    this.#send(finished ? "finish" : "cancel");
    this.quiet = true;
    this.finished = finished;
  }
  #send(op: string, command?: object): void {
    nativeRead(this.#target, ANIMATE, JSON.stringify({ op, ...this.#identity, ...command }));
  }
}
