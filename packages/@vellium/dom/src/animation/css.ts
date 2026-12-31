// SPDX-License-Identifier: MIT

import { connectedNode, Element, nativeRead } from "../document.js";
import type { Document } from "../document.js";
import { Animation } from "./animation.js";
import { KeyframeEffect } from "./effect.js";
import type { EffectTiming } from "./effect.js";
import { CssRenderer } from "./engine.js";
import type { CssIdentity } from "./engine.js";
import { attributeName } from "./keyframes.js";

const ANIMATIONS = 23;
const internal = Symbol("internal CSS animation");

/** A CSS transition or animation as the engine reports it. Times are in milliseconds on the timeline. */
type Running = CssIdentity & {
  /** Whether script gave it another timing. */
  steered: boolean;
  target: number; start: number | null; hold: number | null;
  timing: Omit<EffectTiming, "iterations"> & { iterations: number | null };
  keyframes: (Record<string, unknown> & { offset?: number; easing?: string })[];
};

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

export class CSSAnimation extends Animation {
  readonly #name: string;
  constructor(token: symbol, effect: KeyframeEffect, name: string, renderer: CssRenderer) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    super(effect, undefined, renderer);
    this.#name = name;
  }
  get animationName(): string { return this.#name; }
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

function wrap(target: Element, running: Running): Animation {
  let known = wrappers.get(target);
  if (known === undefined) wrappers.set(target, known = new Map());
  const key = keyOf(running);
  const { kind, name, pseudo, start, hold, timing, keyframes } = running;
  const given = { ...timing, iterations: timing.iterations ?? Infinity }, text = JSON.stringify(timing);
  let wrapper = known.get(key);
  // One that was reversed or started again is a new one, under the same name.
  if (wrapper !== undefined && (wrapper.renderer.steered ? !continues(wrapper, running) : kind === "transition" && wrapper.start !== start)) {
    wrapper.renderer.quiet = true;
    wrapper.animation.cancel();
    wrapper = undefined;
  }
  if (wrapper === undefined) {
    const frames = keyframes.map(({ offset, easing, ...values }) => ({
      offset, easing, ...Object.fromEntries(Object.entries(values).map(([name, value]) => [attributeName(name), value])),
    }));
    const effect = new KeyframeEffect(target, frames, { ...given, pseudoElement: pseudo === null ? null : `::${pseudo}` });
    const renderer = new CssRenderer(target, { kind, name, pseudo });
    const animation = new (kind === "transition" ? CSSTransition : CSSAnimation)(internal, effect, name, renderer);
    known.set(key, wrapper = { animation, renderer, start: null, timing: text });
  }
  const { animation, renderer } = wrapper;
  if (!renderer.steered) {
    renderer.quiet = true;
    // The style can give a running one another timing.
    if (wrapper.timing !== text) animation.effect!.updateTiming(given);
    wrapper.timing = text;
    if (hold !== null) {
      animation.startTime = null;
      animation.currentTime = hold;
    } else if (animation.startTime !== start) {
      animation.startTime = start;
    }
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
  return listed(document).flatMap(item => {
    const target = connectedNode(document, item.target);
    return target instanceof Element ? [wrap(target, item)] : [];
  });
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
  // A filling animation stays the same one after its end.
  if (what === "cancel" || kind === "transition") known!.delete(key);
}
