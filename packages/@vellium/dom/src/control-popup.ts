// SPDX-License-Identifier: MIT
// The popup of a control: a box in the top layer that is part of the input's own
// shadow tree, or of one over the page for a control that has none. As in Chromium
// the page hears nothing of what happens in it, only what the control sends.

import { AbortController } from "./abort.js";
import { changeStateChain, elementChain, hasLayout, HTMLElement, HTMLInputElement, implementsNode, overlayShadow, stateOn } from "./document.js";
import type { Document, Element } from "./document.js";
import { computed } from "./editing/copy.js";
import { dispatchTrustedEvent, Event } from "./events.js";
import { controlOf, controlShadowOf } from "./input-controls.js";
import { ElementState } from "./journal.js";

export type PopupKey = { key: string; shiftKey: boolean; altKey: boolean; ctrlKey: boolean };
export type PopupPoint = { x: number; y: number };
export type PopupView = { innerWidth: number; innerHeight: number };
export type PopupContent = {
  /** Fills the box. It is in the page already. */
  build(box: HTMLElement): void;
  /** What a key does. False leaves it to the page. */
  key(key: PopupKey, time: number): boolean | void;
  /** The primary button went down on an element, moved while it was down, or was released where it went down. */
  press?(chain: readonly Element[], at: PopupPoint, time: number): void;
  drag?(at: PopupPoint, time: number): void;
  click?(chain: readonly Element[], time: number): void;
  list?: ListContent;
};
/** What the popup of a list has besides. */
export type ListContent = {
  /** Whether the popup takes all input, so that a press or the wheel beside it only closes it. */
  takesAll: boolean;
  /** Gives the box its size and place, at first and when the page scrolled. False if the control is out of sight. */
  place(box: HTMLElement, view: PopupView): boolean;
  /** The pointer is over an element, at first or after it moved, or a button was released there. */
  point(chain: readonly Element[], at: PopupPoint): void;
  release(chain: readonly Element[], time: number): void;
  /** The popup is gone. Returns whether the page was told of a choice. */
  closed(time?: number): boolean;
};
type Open = {
  owner: HTMLElement;
  box: HTMLElement;
  content: PopupContent;
  /** The value that listeners of `change` know of, and the one that Escape brings back. */
  before: string;
  hover: Element[];
  held: Element[] | null;
  over: AbortController;
  told: boolean;
  /** Takes away the tree over the page. */
  remove?: () => void;
};
const popups = new WeakMap<Document, Open>();

const prefixed = (names: string) => names.split(" ").filter(name => name !== "").map(name => "-vellium-" + name).join(" ");
/** Gives an element of a popup its looks, by the names that pickers.css has with a prefix. */
export function look(element: Element, names: string): void { element.className = prefixed(names); }
/** Turns one of them on or off. */
export function toggleLook(element: Element, name: string, on: boolean): void { element.classList.toggle(prefixed(name), on); }
export function make(parent: Element, names: string, text = "", attributes: Record<string, string> = {}): HTMLElement {
  const element = parent.ownerDocument.createElement("div") as HTMLElement;
  if (names !== "") look(element, names);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  if (text !== "") element.textContent = text;
  parent.appendChild(element);
  return element;
}

type Boxed = Element & { getBoundingClientRect(): { left: number; top: number; right: number; bottom: number; width: number; height: number } };
export const rectOf = (element: Element) => (element as Boxed).getBoundingClientRect();

/** The popup that is open in a document, for the keys and presses that go to it. */
export function popupIn(document: Document): Open | undefined { return popups.get(document); }

export function openPopup(owner: HTMLElement, content: PopupContent, time?: number): void {
  const { ownerDocument: document } = owner;
  const view = document.defaultView as unknown as PopupView & { addEventListener: Document["addEventListener"] } | null;
  if (view === null || !hasLayout(owner)) return;
  closePopup(undefined, time, document);
  const box = document.createElement("div") as HTMLElement;
  look(box, "popup");
  box.setAttribute("popover", "manual");
  box.style.setProperty("color-scheme", computed(owner, "color-scheme"));
  const over = new AbortController();
  // Where most stay, so that the page is laid out once.
  const { left, bottom } = rectOf(owner);
  move(box, left, bottom);
  const { list } = content;
  const overlay = list === undefined ? undefined : overlayShadow(owner);
  (overlay?.root ?? controlShadowOf(owner as HTMLInputElement)).appendChild(box);
  stateOn(box, ElementState.PopoverOpen, true);
  stateOn(owner, ElementState.Open, true);
  content.build(box);
  popups.set(document, { owner, box, content, before: valueOf(owner), hover: [], held: null, over, told: false, remove: overlay?.remove });
  const close = () => closePopup(owner);
  if (list === undefined) place(owner, box, view);
  else list.place(box, view);
  document.addEventListener("scroll", list === undefined ? close : () => { if (!list.place(box, view)) close(); }, { capture: true, signal: over.signal });
  view.addEventListener("resize", close, { signal: over.signal });
}

/** The value of an input whose parts a popup changes at once. */
const valueOf = (owner: HTMLElement) => implementsNode(owner, HTMLInputElement) && controlOf(owner) !== undefined ? owner.value : "";

export function move(box: HTMLElement, left: number, top: number): void {
  box.style.setProperty("left", left + "px");
  box.style.setProperty("top", top + "px");
}
/** Below the input or above it, and always inside the window. */
function place(input: HTMLElement, box: HTMLElement, view: PopupView): void {
  const at = rectOf(input), { width, height } = rectOf(box);
  const left = at.left + width <= view.innerWidth ? at.left : at.right - width;
  const top = at.bottom + height <= view.innerHeight || at.top < height ? at.bottom : at.top - height;
  const within = (start: number, size: number, room: number) => Math.max(0, Math.min(start, room - size));
  move(box, within(left, width, view.innerWidth), within(top, height, view.innerHeight));
}
/** Places an open popup again after its content got another size. */
export function placeAgain(input: HTMLInputElement): void {
  const popup = popups.get(input.ownerDocument);
  if (popup?.owner === input) place(input, popup.box, input.ownerDocument.defaultView as unknown as PopupView);
}

/** Closes the popup of a control, or any in the document. What it changed is final then. */
export function closePopup(owner: Element | undefined, time?: number, document = owner!.ownerDocument): void {
  const popup = popups.get(document);
  if (popup === undefined || owner !== undefined && popup.owner !== owner) return;
  popups.delete(document);
  popup.over.abort();
  popup.box.remove();
  popup.remove?.();
  stateOn(popup.owner, ElementState.Open, false);
  popup.told = popup.content.list?.closed(time) === true;
  if (valueOf(popup.owner) !== popup.before && popup.owner.isConnected) dispatchTrustedEvent(popup.owner, new Event("change", { bubbles: true }), time);
}

/** Escape first takes back what changed, and then closes. Returns the value to bring back. */
export function valueBefore(input: HTMLInputElement): string | null {
  const popup = popups.get(input.ownerDocument);
  return popup?.owner === input && popup.before !== input.value ? popup.before : null;
}

/** Hands a pointer event to the popup, if it is over it or was pressed there. */
export function pointerInPopup(document: Document, type: string, hit: Element | null, at: PopupPoint, primary: boolean, time: number): boolean {
  const popup = popups.get(document);
  if (popup === undefined) return false;
  const chain = elementChain(hit);
  const inside = chain.includes(popup.box);
  if (!inside && popup.held === null) {
    hover(popup, []);
    if (type !== "pointerdown") return false;
    closePopup(undefined, time, document);
    return popup.content.list?.takesAll === true;
  }
  const own = inside ? chain.slice(0, chain.indexOf(popup.box)) : [];
  hover(popup, own);
  const { content, held } = popup;
  if (inside && type === "pointermove") content.list?.point(own, at);
  if (type === "pointerdown" && primary) {
    popup.held = own;
    content.press?.(own, at, time);
  } else if (type === "pointermove" && held !== null) content.drag?.(at, time);
  else if (type === "pointerup" && held !== null && primary) {
    popup.held = null;
    if (own[0] !== undefined && own[0] === held[0]) content.click?.(own, time);
  } else if (type === "pointercancel") popup.held = null;
  if (inside && type === "pointerup") content.list?.release(own, time);
  return true;
}

/** Presses a part of an open popup without the pointer, for a screen reader. */
export function clickInPopup(document: Document, target: Element, time: number): boolean {
  const popup = popups.get(document);
  if (popup === undefined || !popup.box.contains(target)) return false;
  const { left, top, width, height } = rectOf(target);
  const chain = elementChain(target);
  const own = chain.slice(0, chain.indexOf(popup.box));
  popup.content.press?.(own, { x: left + width / 2, y: top + height / 2 }, time);
  popup.content.click?.(own, time);
  popup.content.list?.release(own, time);
  return true;
}

function hover(popup: Open, chain: Element[]): void {
  if (popup.hover[0] === chain[0]) return;
  changeStateChain(popup.hover.filter(element => element.isConnected), chain, ElementState.Hover);
  popup.hover = chain;
}
