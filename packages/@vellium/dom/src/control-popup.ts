// SPDX-License-Identifier: MIT
// The popup of a date, time or color input: a box in the top layer that is part
// of the input's own shadow tree. As in Chromium the page hears nothing of what
// happens in it, only the `input` and `change` events of the input.

import { AbortController } from "./abort.js";
import { changeStateChain, elementChain, hasLayout, HTMLElement, HTMLInputElement, stateOn } from "./document.js";
import type { Document, Element } from "./document.js";
import { dispatchTrustedEvent, Event } from "./events.js";
import { controlShadowOf } from "./input-controls.js";
import { ElementState } from "./journal.js";

export type PopupKey = { key: string; shiftKey: boolean };
export type PopupPoint = { x: number; y: number };
export type PopupContent = {
  /** Fills the box. It is in the page already. */
  build(box: HTMLElement): void;
  key(key: PopupKey, time: number): void;
  /** The primary button went down on an element, moved while it was down, or was released where it went down. */
  press?(chain: readonly Element[], at: PopupPoint, time: number): void;
  drag?(at: PopupPoint, time: number): void;
  click?(chain: readonly Element[], time: number): void;
};
type Open = {
  input: HTMLInputElement;
  box: HTMLElement;
  content: PopupContent;
  /** The value that listeners of `change` know of, and the one that Escape brings back. */
  before: string;
  hover: Element[];
  held: Element[] | null;
  over: AbortController;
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

export function openPopup(input: HTMLInputElement, content: PopupContent, time?: number): void {
  const { ownerDocument: document } = input;
  const view = document.defaultView as unknown as { innerWidth: number; innerHeight: number; addEventListener: Document["addEventListener"] } | null;
  if (view === null || !hasLayout(input)) return;
  closePopup(undefined, time, document);
  const box = document.createElement("div") as HTMLElement;
  look(box, "popup");
  box.setAttribute("popover", "manual");
  const over = new AbortController();
  // Where most stay, so that the page is laid out once.
  const { left, bottom } = rectOf(input);
  move(box, left, bottom);
  controlShadowOf(input).appendChild(box);
  stateOn(box, ElementState.PopoverOpen, true);
  content.build(box);
  popups.set(document, { input, box, content, before: input.value, hover: [], held: null, over });
  place(input, box, view);
  const close = () => closePopup(input);
  document.addEventListener("scroll", close, { capture: true, signal: over.signal });
  view.addEventListener("resize", close, { signal: over.signal });
}

function move(box: HTMLElement, left: number, top: number): void {
  box.style.setProperty("left", left + "px");
  box.style.setProperty("top", top + "px");
}
/** Below the input or above it, and always inside the window. */
function place(input: HTMLInputElement, box: HTMLElement, view: { innerWidth: number; innerHeight: number }): void {
  const at = rectOf(input), { width, height } = rectOf(box);
  const left = at.left + width <= view.innerWidth ? at.left : at.right - width;
  const top = at.bottom + height <= view.innerHeight || at.top < height ? at.bottom : at.top - height;
  const within = (start: number, size: number, room: number) => Math.max(0, Math.min(start, room - size));
  move(box, within(left, width, view.innerWidth), within(top, height, view.innerHeight));
}
/** Places an open popup again after its content got another size. */
export function placeAgain(input: HTMLInputElement): void {
  const popup = popups.get(input.ownerDocument);
  if (popup?.input === input) place(input, popup.box, input.ownerDocument.defaultView as unknown as { innerWidth: number; innerHeight: number });
}

/** Closes the popup of an input, or any in the document. What it changed is final then. */
export function closePopup(input: HTMLInputElement | undefined, time?: number, document = input!.ownerDocument): void {
  const popup = popups.get(document);
  if (popup === undefined || input !== undefined && popup.input !== input) return;
  popups.delete(document);
  popup.over.abort();
  popup.box.remove();
  if (popup.input.value !== popup.before && popup.input.isConnected) dispatchTrustedEvent(popup.input, new Event("change", { bubbles: true }), time);
}

/** Escape first takes back what changed, and then closes. Returns the value to bring back. */
export function valueBefore(input: HTMLInputElement): string | null {
  const popup = popups.get(input.ownerDocument);
  return popup?.input === input && popup.before !== input.value ? popup.before : null;
}

/** Hands a pointer event to the popup, if it is over it or was pressed there. */
export function pointerInPopup(document: Document, type: string, hit: Element | null, at: PopupPoint, primary: boolean, time: number): boolean {
  const popup = popups.get(document);
  if (popup === undefined) return false;
  const chain = elementChain(hit);
  const inside = chain.includes(popup.box);
  if (!inside && popup.held === null) {
    hover(popup, []);
    if (type === "pointerdown") closePopup(undefined, time, document);
    return false;
  }
  const own = inside ? chain.slice(0, chain.indexOf(popup.box)) : [];
  hover(popup, own);
  const { content, held } = popup;
  if (type === "pointerdown" && primary) {
    popup.held = own;
    content.press?.(own, at, time);
  } else if (type === "pointermove" && held !== null) content.drag?.(at, time);
  else if (type === "pointerup" && held !== null && primary) {
    popup.held = null;
    if (own[0] !== undefined && own[0] === held[0]) content.click?.(own, time);
  } else if (type === "pointercancel") popup.held = null;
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
  return true;
}

function hover(popup: Open, chain: Element[]): void {
  if (popup.hover[0] === chain[0]) return;
  changeStateChain(popup.hover.filter(element => element.isConnected), chain, ElementState.Hover);
  popup.hover = chain;
}
