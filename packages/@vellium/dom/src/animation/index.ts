// SPDX-License-Identifier: MIT

// Web Animations. The timing model runs here and the engine samples and draws
// the effects, with the same code that runs CSS transitions and animations.

import { Document, Element, ShadowRoot } from "../document.js";
import { advance, Animation, orderOf, replaceCovered, setRenderer } from "./animation.js";
import { CSSAnimation, CSSTransition, runningCssAnimations, settleTimelines } from "./css.js";
import { AnimationEffect, KeyframeEffect, pseudoSelector } from "./effect.js";
import { ScriptRenderer } from "./engine.js";
import { setSupports } from "./keyframes.js";
import { installScrollTimelines, ScrollTimeline, ViewTimeline } from "./scroll-timeline.js";
import { AnimationPlaybackEvent, AnimationTimeline, clock, DocumentTimeline, documentTimeline } from "./timeline.js";

/** The part of installTiming's result that runs the frame's animation update. */
type Frames = { setFrameClock(clock: { readonly active: boolean; frame(time: number): void; rendered(): void }): void };

function targetOf(animation: Animation): KeyframeEffect | null {
  return animation.effect instanceof KeyframeEffect ? animation.effect : null;
}

function animationsIn(document: Document): Animation[] {
  const css = runningCssAnimations(document);
  // The engine lists each transition and animation from CSS that still counts.
  const fromCss = (animation: Animation) => animation instanceof CSSTransition || animation instanceof CSSAnimation;
  const scripted = [...clock.all()].filter(animation => !fromCss(animation) && targetOf(animation)!.target!.isConnected);
  return [...css, ...scripted.sort((a, b) => orderOf(a) - orderOf(b))];
}

/** Returns what the runtime calls once a layout gave animations another timeline or moved one. */
export function installAnimations(global: Record<PropertyKey, unknown>, document: Document, frames: Frames): () => void {
  frames.setFrameClock({ get active() { return clock.active; }, frame: time => clock.frame(time, advance, replaceCovered), rendered: () => clock.rendered(advance) });
  setRenderer(() => new ScriptRenderer());
  installScrollTimelines(document);
  // The CSS namespace is installed after this.
  setSupports((property, value) => (global.CSS as { supports(property: string, value: string): boolean } | undefined)?.supports(property, value) ?? true);

  const define = (prototype: object, name: string, value: unknown) =>
    Object.defineProperty(prototype, name, { value, configurable: true, writable: true });
  define(Element.prototype, "animate", function animate(this: Element, keyframes: unknown, options?: unknown) {
    const settings = typeof options === "object" && options !== null ? options as { id?: string; timeline?: AnimationTimeline | null; rangeStart?: unknown; rangeEnd?: unknown } : {};
    const effect = new KeyframeEffect(this, keyframes, options as number);
    const animation = new Animation(effect, settings.timeline === undefined ? documentTimeline : settings.timeline);
    if (settings.rangeStart !== undefined) animation.rangeStart = settings.rangeStart;
    if (settings.rangeEnd !== undefined) animation.rangeEnd = settings.rangeEnd;
    if (settings.id !== undefined) animation.id = settings.id;
    animation.play();
    return animation;
  });
  define(Element.prototype, "getAnimations", function getAnimations(this: Element, options?: { subtree?: boolean; pseudoElement?: string | null }) {
    const subtree = Boolean(options?.subtree);
    const pseudo = options?.pseudoElement == null ? null : pseudoSelector(options.pseudoElement);
    if (!this.isConnected) return [];
    return animationsIn(this.ownerDocument).filter(animation => {
      const { target, pseudoElement } = targetOf(animation)!;
      return subtree && pseudo === null ? this.contains(target) : target === this && pseudoElement === pseudo;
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
    Animation, AnimationEffect, KeyframeEffect, AnimationTimeline, DocumentTimeline, ScrollTimeline, ViewTimeline, AnimationPlaybackEvent, CSSTransition, CSSAnimation,
  });
  return () => settleTimelines(document);
}
