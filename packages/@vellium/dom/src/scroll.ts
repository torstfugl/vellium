// SPDX-License-Identifier: MIT

import { shared } from "./related-realms.js";
import { connectedInputTarget, dispatchSelect, Document, Element, embeddingFrame, implementsNode, nativeRead, readScrollOffset, recordScroll } from "./document.js";
import { dispatchTrustedEvent, Event, runDispatchTask } from "./events.js";
import type { CSSStyleDeclaration } from "./style.js";

type Offset = { left: number; top: number };
type Owner = Document | Element;
type Sample = { target: number; x: number; y: number };
type Position = { left?: number; top?: number; behavior?: "auto" | "instant" | "smooth" };
type Alignment = "start" | "center" | "end" | "nearest";
type IntoView = {
  block?: Alignment; inline?: Alignment; behavior?: Position["behavior"]; container?: "all" | "nearest";
};
type Edges = { left: number; top: number; right: number; bottom: number };
type ScrollElement = Element & {
  getClientRects(): ArrayLike<Edges>;
  getBoundingClientRect(): Edges;
};
type View = { getComputedStyle(element: Element): CSSStyleDeclaration };
type ScrollState = {
  reveal: typeof scrollIntoView;
  offsets: WeakMap<Owner, Offset>;
  requested: Map<Owner, Offset>;
  events: Set<Owner>;
};
const states = shared("scroll.states", () => new WeakMap<Document, ScrollState>());
const zero = Object.freeze({ left: 0, top: 0 });

function documentOf(owner: Owner): Document {
  return implementsNode(owner, Document) ? owner : owner.ownerDocument;
}

function scrollOwner(element: Element): Owner {
  return element === element.ownerDocument.scrollingElement ? element.ownerDocument : element;
}

function offset(owner: Owner): Offset {
  const state = states.get(documentOf(owner));
  if (state === undefined) return zero;
  // A box can stop scrolling, and read 0, through a style change.
  cache(state, owner, readScrollOffset(owner));
  return state.offsets.get(owner) ?? zero;
}

function cache(state: ScrollState, owner: Owner, next: Offset): void {
  const old = state.offsets.get(owner) ?? zero;
  state.requested.delete(owner);
  if (old.left === next.left && old.top === next.top) return;
  state.offsets.set(owner, next);
  state.events.add(owner);
}

/** A caret reveal can scroll more than one ancestor before the next frame delivery. */
export function syncCaretScroll(document: Document, leaf: Element | null): void {
  const state = states.get(document);
  if (!state) return;
  for (let element = leaf; element; element = element.parentElement) {
    const owner = scrollOwner(element);
    if (owner !== document) cache(state, owner, readScrollOffset(owner));
  }
  cache(state, document, readScrollOffset(document));
}

function coordinate(value: unknown): number {
  const number = Number(value);
  if (!Number.isFinite(number) || number === 0) return 0;
  const limit = 3.4028234663852886e38;
  return Math.fround(Math.max(-limit, Math.min(limit, number)));
}

function validateBehavior(value: unknown): void {
  if (value !== undefined && value !== "auto" && value !== "instant" && value !== "smooth") {
    throw new TypeError("Invalid scroll behavior");
  }
}

function write(owner: Owner, options: Position): void {
  if (!owner.isConnected || options.left === undefined && options.top === undefined) return;
  const state = states.get(documentOf(owner));
  if (state === undefined) return;
  const basis = state.requested.get(owner) ?? offset(owner);
  const left = options.left === undefined ? basis.left : coordinate(options.left);
  const top = options.top === undefined ? basis.top : coordinate(options.top);
  if (left === basis.left && top === basis.top) return;
  // A script that scrolls away and back still gets an event.
  const shown = state.offsets.get(owner) ?? zero;
  if (state.requested.has(owner) && left === shown.left && top === shown.top) offset(owner);
  recordScroll(owner, left, top);
  // Keep both requested axes until a read flushes and gets the clamped offset.
  state.requested.set(owner, { left, top });
}

type ScrollArguments = [first?: Position | number | null, y?: number];

/** The position that scrollTo's or scrollBy's arguments name, if any. */
function position(name: string, args: ScrollArguments): Position | null | undefined {
  const [first, y] = args;
  if (args.length >= 2) return { left: Number(first), top: Number(y) };
  if (first != null && typeof first !== "object" && typeof first !== "function") {
    throw new TypeError(`${name} requires both coordinates or an options object`);
  }
  validateBehavior(first?.behavior);
  return first;
}

function scrollTo(owner: Owner, args: ScrollArguments): void {
  const target = position("scrollTo", args);
  if (target != null) write(owner, { left: target.left, top: target.top });
}

function scrollBy(owner: Owner, args: ScrollArguments): void {
  const by = position("scrollBy", args);
  if (by == null) return;
  // Through the engine, because a delta needs the clamped offset.
  const { left, top } = offset(owner);
  write(owner, { left: left + coordinate(by.left ?? 0), top: top + coordinate(by.top ?? 0) });
}

function alignment(value: unknown, fallback: Alignment): Alignment {
  if (value === undefined) return fallback;
  if (value === "start" || value === "center" || value === "end" || value === "nearest") return value;
  throw new TypeError("Invalid scrollIntoView alignment");
}

function delta(start: number, end: number, portStart: number, portEnd: number, align: Alignment, point?: number): number {
  if (point !== undefined) return start - Math.max(portStart, Math.min(portEnd, point));
  const leading = start - portStart;
  const trailing = end - portEnd;
  if (align === "start") return leading;
  if (align === "end") return trailing;
  if (align === "center") return (leading + trailing) / 2;
  if (leading < 0 && trailing > 0 || leading >= 0 && trailing <= 0) return 0;
  const fits = end - start <= portEnd - portStart;
  return (leading < 0) === fits ? leading : trailing;
}

function programmaticallyScrollable(overflow: string): boolean {
  return overflow === "auto" || overflow === "scroll" || overflow === "hidden";
}

function scrollIntoView(target: Element, arg: boolean | IntoView = true,
                        native?: { hint: unknown; point?: readonly number[] }): void {
  const options: IntoView = typeof arg === "boolean" ? { block: arg ? "start" : "end" } : arg;
  const block = alignment(options?.block, "start");
  const inline = alignment(options?.inline, "nearest");
  validateBehavior(options?.behavior);
  if (options?.container !== undefined && options.container !== "all" && options.container !== "nearest") {
    throw new TypeError("Invalid scrollIntoView container");
  }
  if (!target.isConnected) return;

  const element = target as ScrollElement;
  const document = element.ownerDocument;
  const scroller = document.scrollingElement as ScrollElement | null;
  const view = document.defaultView as unknown as View | null;
  if (scroller === null || view === null || element.getClientRects().length === 0) return;
  const targetBox = element.getBoundingClientRect();
  let movedX = 0, movedY = 0;

  for (let node = element.parentElement as ScrollElement | null; node !== null;
       node = node.parentElement as ScrollElement | null) {
    const owner = scrollOwner(node);
    const viewport = owner === document;
    const style = view.getComputedStyle(node);
    const axisX = native?.hint !== "top" && native?.hint !== "bottom" &&
      (viewport || programmaticallyScrollable(style.getPropertyValue("overflow-x")));
    const axisY = native?.hint !== "left" && native?.hint !== "right" &&
      (viewport || programmaticallyScrollable(style.getPropertyValue("overflow-y")));
    if (!axisX && !axisY) continue;
    const port = nativeRead(owner, 16) as { x: number; y: number; width: number; height: number } | undefined;
    if (port === undefined) continue;
    const rtl = style.getPropertyValue("direction") === "rtl";
    const horizontal = !native && rtl && inline === "start" ? "end" : !native && rtl && inline === "end" ? "start" : inline;
    const current = offset(owner);
    const dx = axisX ? delta(targetBox.left - movedX, targetBox.right - movedX, port.x, port.x + port.width, horizontal, native?.point?.[0]) : 0;
    const dy = axisY ? delta(targetBox.top - movedY, targetBox.bottom - movedY, port.y, port.y + port.height, block, native?.point?.[1]) : 0;
    if (dx !== 0 || dy !== 0) {
      write(owner, { left: current.left + dx, top: current.top + dy });
      // Enclosing scrollports see the distance the inner one actually moved.
      const actual = offset(owner);
      movedX += actual.left - current.left;
      movedY += actual.top - current.top;
    }
    if (viewport || options?.container === "nearest") break;
  }
}

/** Programmatic native scrolling shares the CSSOM offset cache and scroll-event queue. */
export function scrollAccessibility(target: Element | Document, action: string, data: unknown): void {
  const document = documentOf(target);
  const owner = implementsNode(target, Document) ? document : scrollOwner(target);
  if (action === "scrollIntoView" || action === "scrollToPoint") {
    const element = implementsNode(target, Document) ? document.scrollingElement : target;
    if (!element) return;
    const point = action === "scrollToPoint" && Array.isArray(data) ? data : undefined;
    const block = point || data === "top" || data === "topLeft" ? "start" :
      data === "bottom" || data === "bottomRight" ? "end" : "nearest";
    const inline = point || data === "left" || data === "topLeft" ? "start" :
      data === "right" || data === "bottomRight" ? "end" : "nearest";
    scrollIntoView(element, { block, inline }, { hint: data, point });
    // Each outer frame owns its own scroll state and installed CSSOM methods.
    for (let frame = embeddingFrame(document); frame?.isConnected; frame = embeddingFrame(frame.ownerDocument)) {
      states.get(frame.ownerDocument)?.reveal(frame, { block: "nearest", inline: "nearest" }, { hint: data });
    }
    return;
  }
  if (action === "setScrollOffset") {
    if (Array.isArray(data) && data.length === 2 && data.every(Number.isFinite)) write(owner, { left: data[0], top: data[1] });
    return;
  }
  const horizontal = action === "scrollLeft" || action === "scrollRight";
  if (!horizontal && action !== "scrollUp" && action !== "scrollDown") return;
  const port = nativeRead(owner, 16) as { width: number; height: number } | undefined;
  if (!port) return;
  const size = horizontal ? port.width : port.height;
  if (size <= 0) return;
  let step = Math.max(1, Math.round(size * 4 / 5));
  if (data === "item") {
    const element = implementsNode(target, Document) ? target.scrollingElement : target;
    const style = element && (document.defaultView as unknown as View)?.getComputedStyle(element);
    const font = parseFloat(style?.getPropertyValue("font-size") ?? "") || 16;
    step = horizontal ? font / 2 : parseFloat(style?.getPropertyValue("line-height") ?? "") || font * 1.2;
  }
  const change = action === "scrollLeft" || action === "scrollUp" ? -step : step;
  const current = offset(owner);
  write(owner, horizontal ? { left: current.left + change } : { top: current.top + change });
}

export function installScroll(global: Record<PropertyKey, unknown>, document: Document) {
  const state: ScrollState = { reveal: scrollIntoView, offsets: new WeakMap(), requested: new Map(), events: new Set() };
  states.set(document, state);
  const elementScroll = function(this: Element, ...args: ScrollArguments) { scrollTo(scrollOwner(this), args); };
  Object.defineProperties(Element.prototype, {
    scrollLeft: {
      get(this: Element) { return offset(scrollOwner(this)).left; },
      set(this: Element, value: number) { write(scrollOwner(this), { left: value }); },
      configurable: true,
    },
    scrollTop: {
      get(this: Element) { return offset(scrollOwner(this)).top; },
      set(this: Element, value: number) { write(scrollOwner(this), { top: value }); },
      configurable: true,
    },
    scrollTo: { value: elementScroll, configurable: true, writable: true },
    scroll: { value: elementScroll, configurable: true, writable: true },
    scrollBy: {
      value: function(this: Element, ...args: ScrollArguments) { scrollBy(scrollOwner(this), args); },
      configurable: true, writable: true,
    },
    scrollIntoView: {
      value: function(this: Element, options?: boolean | IntoView) {
        scrollIntoView(this, options);
      }, configurable: true, writable: true,
    },
  });
  const scrollWindow = (...args: ScrollArguments) => scrollTo(document, args);
  Object.defineProperties(global, {
    scrollTo: { value: scrollWindow, configurable: true, writable: true },
    scroll: { value: scrollWindow, configurable: true, writable: true },
    scrollBy: { value: (...args: ScrollArguments) => scrollBy(document, args), configurable: true, writable: true },
    scrollX: { get: () => offset(document).left, configurable: true },
    scrollY: { get: () => offset(document).top, configurable: true },
    pageXOffset: { get: () => offset(document).left, configurable: true },
    pageYOffset: { get: () => offset(document).top, configurable: true },
  });
  return {
    sync(entries: Sample[]): void {
      for (const entry of entries) {
        const target = connectedInputTarget(document, entry.target);
        if (!implementsNode(target, Element) && target !== document) continue;
        const owner = implementsNode(target, Element) ? scrollOwner(target) : document;
        // What a script asked for since is newer than the sample.
        if (state.requested.has(owner)) continue;
        cache(state, owner, { left: entry.x, top: entry.y });
      }
    },
    dispatch(): void {
      // What a script scrolled moves now, so that its event comes in this frame.
      for (const owner of [...state.requested.keys()]) offset(owner);
      const owners = [...state.events];
      state.events.clear();
      runDispatchTask(() => {
        for (const owner of owners) {
          if (owner.isConnected) dispatchTrustedEvent(owner, new Event("scroll", { bubbles: owner === document }));
        }
        dispatchSelect(document);
      });
    },
  };
}
