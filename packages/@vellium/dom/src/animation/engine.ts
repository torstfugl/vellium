// SPDX-License-Identifier: MIT

import { nativeRead } from "../document.js";
import type { Element } from "../document.js";
import type { Renderer, Time } from "./animation.js";
import { effectState, keyframesOf, propertiesOf, TINY } from "./effect.js";
import type { KeyframeEffect } from "./effect.js";
import { engineKeyframes } from "./keyframes.js";

const ANIMATE = 22, COMMIT = 25;


/** The timing part of a command. Infinity becomes null in JSON. */
function timing(effect: KeyframeEffect, { atEdge, ...time }: Time) {
  const { delay, endDelay, fill, iterationStart, iterations, duration, activeDuration, direction, easing } = effectState(effect).resolved;
  const applies = atEdge && [delay, delay + activeDuration].some(end => Math.abs(time.hold! - end) < TINY);
  return { ...time, delay, endDelay, fill: applies ? "both" : fill, iterationStart, iterations, duration, direction, easing };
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

  stale(): void { this.#fresh = false; }
  show(effect: KeyframeEffect, target: Element, time: Time): void { this.#show(effect, target, timing(effect, time)); }
  #show(effect: KeyframeEffect, target: Element, timing: object): void {
    const pseudo = pseudoName(effect);
    if (pseudo === undefined) return;
    if (this.#shown !== undefined && this.#shown !== target) this.hide();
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

/** Steers a CSS transition or animation that the engine started, from the first time script changes it. */
export class CssRenderer implements Renderer {
  /** Set while the animation is only being brought up to date with the engine. */
  quiet = true;
  steered = false;
  /** Set once script finished the animation and left the rest to the engine. */
  finished = false;
  readonly #target: Element;
  readonly #identity: CssIdentity;

  constructor(target: Element, identity: CssIdentity) {
    this.#target = target;
    this.#identity = identity;
  }
  stale(): void {}
  show(effect: KeyframeEffect, _target: Element, time: Time, natural: boolean, finished: boolean): void {
    if (finished) this.hide(natural, true);
    else if (!this.quiet && (this.steered || !natural)) {
      this.steered = true;
      this.#send("steer", timing(effect, time));
    }
  }
  commit(effect: KeyframeEffect, target: Element): Record<string, string> {
    const view = target.ownerDocument.defaultView as unknown as { getComputedStyle(element: Element): { getPropertyValue(name: string): string } };
    const computed = view.getComputedStyle(target);
    return Object.fromEntries([...propertiesOf(effect)].map(name => [name, computed.getPropertyValue(name)]));
  }
  hide(natural: boolean, finished: boolean): void {
    if (this.quiet || natural && !this.steered) return;
    // The engine ends the animation itself, with its events and its fill.
    this.#send(finished ? "finish" : "cancel");
    this.quiet = true;
    this.finished = finished;
  }
  #send(op: string, timing?: object): void {
    nativeRead(this.#target, ANIMATE, JSON.stringify({ op, ...this.#identity, timing }));
  }
}
