// SPDX-License-Identifier: MIT

// Web Animations. The timing model runs here and the engine samples and draws
// the effects, with the same code that runs CSS transitions and animations.

import { Document, Element, ShadowRoot } from "../document.js";
import { advance, Animation, orderOf, setRenderer } from "./animation.js";
import { CSSAnimation, CSSTransition, runningCssAnimations } from "./css.js";
import { AnimationEffect, KeyframeEffect } from "./effect.js";
import { ScriptRenderer } from "./engine.js";
import { AnimationPlaybackEvent, AnimationTimeline, clock, DocumentTimeline, documentTimeline } from "./timeline.js";

/** The part of installTiming's result that runs the frame's animation update. */
type Frames = { setFrameClock(clock: { readonly active: boolean; frame(time: number): void }): void };

function targetOf(animation: Animation): KeyframeEffect | null {
  return animation.effect instanceof KeyframeEffect ? animation.effect : null;
}

function animationsIn(document: Document): Animation[] {
  const css = runningCssAnimations(document), known = new Set(css);
  const scripted = [...clock.all()].filter(animation => !known.has(animation) && targetOf(animation)!.target!.isConnected);
  return [...css, ...scripted.sort((a, b) => orderOf(a) - orderOf(b))];
}

export function installAnimations(global: Record<PropertyKey, unknown>, document: Document, frames: Frames): void {
  frames.setFrameClock({ get active() { return clock.active; }, frame: time => clock.frame(time, advance) });
  setRenderer(() => new ScriptRenderer());

  const define = (prototype: object, name: string, value: unknown) =>
    Object.defineProperty(prototype, name, { value, configurable: true, writable: true });
  define(Element.prototype, "animate", function animate(this: Element, keyframes: unknown, options?: unknown) {
    const settings = typeof options === "object" && options !== null ? options as { id?: string; timeline?: AnimationTimeline | null } : {};
    const effect = new KeyframeEffect(this, keyframes, options as number);
    const animation = new Animation(effect, settings.timeline === undefined ? documentTimeline : settings.timeline);
    if (settings.id !== undefined) animation.id = settings.id;
    animation.play();
    return animation;
  });
  define(Element.prototype, "getAnimations", function getAnimations(this: Element, options?: { subtree?: boolean }) {
    const subtree = Boolean(options?.subtree);
    if (!this.isConnected) return [];
    return animationsIn(this.ownerDocument).filter(animation => {
      const { target, pseudoElement } = targetOf(animation)!;
      return subtree ? this.contains(target) : target === this && pseudoElement === null;
    });
  });
  const inTree = function getAnimations(this: Document | ShadowRoot) {
    const owner = this instanceof Document ? this : this.ownerDocument!;
    return animationsIn(owner).filter(animation => targetOf(animation)!.target!.getRootNode() === this);
  };
  define(Document.prototype, "getAnimations", inTree);
  define(ShadowRoot.prototype, "getAnimations", inTree);
  Object.defineProperty(document, "timeline", { value: documentTimeline, configurable: true, enumerable: true });
  Object.assign(global, {
    Animation, AnimationEffect, KeyframeEffect, AnimationTimeline, DocumentTimeline, AnimationPlaybackEvent, CSSTransition, CSSAnimation,
  });
}
