// SPDX-License-Identifier: MIT
// The <datalist> of a text field: its options that go with what is typed are
// shown below the field, for the arrows or the pointer to choose from.

import { closePopup, look, make, move, openPopup, popupIn, rectOf, toggleLook } from "./control-popup.js";
import type { PopupContent, PopupView } from "./control-popup.js";
import { chooseSuggestion, disabledControl, focusedElement, hasBoxes, hasLayout, HTMLElement, HTMLInputElement, HTMLOptionElement, implementsNode, queueDocumentTask, stateOn, textControl, textOf } from "./document.js";
import type { HTMLDataListElement } from "./html-elements.js";
import { ElementState } from "./journal.js";

/** More than these are not shown, however many go with the text. */
const MOST = 512;

const lists = new Set(["checkbox", "radio", "file", "hidden", "password", "button", "submit", "reset", "image"]);
/** The datalist that an input names, if its type takes one. */
export function dataListOf(input: HTMLInputElement): HTMLDataListElement | null {
  const id = input.getAttribute("list");
  if (!id || lists.has(input.type)) return null;
  const root = input.getRootNode() as unknown as { getElementById?(id: string): unknown };
  const list = root.getElementById?.(id) ?? null;
  return implementsNode(list, HTMLElement) && list.localName === "datalist" ? list as HTMLDataListElement : null;
}

type Suggestion = { value: string; label: string };
/** The options that have the text of a field in their value or label. */
function suggestionsFor(input: HTMLInputElement, list: HTMLDataListElement): Suggestion[] {
  const text = textOf(input).toLowerCase();
  const all: Suggestion[] = [];
  for (const option of list.options as Iterable<HTMLOptionElement>) {
    const { value } = option;
    const label = option.getAttribute("label") || option.text;
    if (value === "" || option.disabled || input.type === "number" && !Number.isFinite(Number(value))) continue;
    if (!value.toLowerCase().includes(text) && !label.toLowerCase().includes(text)) continue;
    if (all.push({ value, label: label === value ? "" : label }) === MOST) break;
  }
  return all;
}

const refreshes = new WeakMap<HTMLInputElement, () => void>();
/** Shows the suggestions for a focused field, and marks the first or the last for a key. False if there are none. */
export function openSuggestions(input: HTMLInputElement, time?: number, key?: string): boolean {
  const list = textControl(input) ? dataListOf(input) : null;
  if (list === null || input.readOnly || disabledControl(input) || !hasLayout(input) || !hasBoxes(input) || suggestionsFor(input, list).length === 0) return false;
  let shown: Suggestion[] = [];
  let rows: HTMLElement[] = [];
  let at = -1;
  let popup: HTMLElement & { scrollTop: number; clientHeight: number };
  const mark = (next: number, reveal = true) => {
    for (const [index, on] of [[at, false], [next, true]] as const) {
      if (rows[index] === undefined) continue;
      toggleLook(rows[index], "marked", on);
      stateOn(rows[index], ElementState.Open, on);
    }
    // A screen reader hears of it from the field.
    if (next !== at) stateOn(input, ElementState.Open, true);
    at = next;
    if (!reveal || rows[at] === undefined) return;
    const [row, box] = [rectOf(rows[at]), rectOf(popup)];
    if (row.top < box.top + 5) popup.scrollTop -= box.top + 5 - row.top;
    else if (row.bottom > box.bottom - 5) popup.scrollTop += row.bottom - box.bottom + 5;
  };
  const fill = () => {
    popup.textContent = "";
    shown = suggestionsFor(input, list);
    at = -1;
    rows = shown.map(({ value, label }) => {
      const row = make(popup, "suggestion", "", { role: "option", "aria-label": label === "" ? value : `${value} ${label}` });
      make(row, "suggested", value);
      if (label !== "") make(row, "label", label);
      return row;
    });
  };
  const place = (box: HTMLElement, view: PopupView): boolean => {
    const { left, top, right, bottom } = rectOf(input);
    if (bottom <= 0 || top >= view.innerHeight || right <= 0 || left >= view.innerWidth) return false;
    box.style.setProperty("max-height", "none");
    const { width, height } = rectOf(box);
    const above = top - 2, below = view.innerHeight - bottom - 2;
    const up = height > below && below < above;
    const high = Math.min(height, Math.max(up ? above : below, 60));
    box.style.setProperty("max-height", high + "px");
    move(box, Math.max(0, Math.min(left, view.innerWidth - width)), Math.max(0, up ? top - 2 - high : bottom + 2));
    return true;
  };
  const choose = (index: number, time: number) => {
    const { value } = shown[index];
    closePopup(input, time);
    chooseSuggestion(input, value, time);
  };
  const content: PopupContent = {
    build(box) {
      popup = box as typeof popup;
      look(box, "popup suggestions");
      box.setAttribute("role", "listbox");
      fill();
    },
    key({ key, altKey, ctrlKey, shiftKey }, time) {
      if (altKey || ctrlKey) return false;
      const last = rows.length - 1;
      const next = ({ ArrowDown: at === last ? 0 : at + 1, ArrowUp: at <= 0 ? last : at - 1, PageDown: last, PageUp: 0 } as Record<string, number>)[key];
      if (next !== undefined && !shiftKey) mark(next);
      else if (key === "Escape") closePopup(input, time);
      else if (key === "Enter" && at >= 0) choose(at, time);
      else {
        if (key === "Tab" && at >= 0) choose(at, time);
        else if (key === "Tab" || key === "Enter") closePopup(input, time);
        return false;
      }
    },
    list: {
      takesAll: false,
      place,
      point(chain) { mark(rows.findIndex(row => chain.includes(row)), false); },
      release(chain, time) {
        const index = rows.findIndex(row => chain.includes(row));
        if (index >= 0) choose(index, time);
      },
      closed() {
        refreshes.delete(input);
        return false;
      },
    },
  };
  openPopup(input, content, time);
  refreshes.set(input, () => {
    fill();
    if (rows.length === 0) closePopup(input);
    else place(popup, input.ownerDocument.defaultView as unknown as PopupView);
  });
  if (key !== undefined) mark(key === "ArrowUp" ? rows.length - 1 : 0);
  return true;
}

const watched = new WeakSet<HTMLInputElement>();
/** Has the suggestions of a field that got the focus follow what the user types. */
export function watchSuggestions(input: HTMLInputElement): void {
  if (watched.has(input) || !input.hasAttribute("list")) return;
  watched.add(input);
  let queued = false;
  input.addEventListener("input", event => {
    // A choice sends an event of another kind than typing.
    if (!event.isTrusted || queued || (event as { inputType?: string }).inputType === undefined) return;
    queued = true;
    queueDocumentTask(input.ownerDocument, () => {
      queued = false;
      if (focusedElement(input.ownerDocument, false) !== input) return;
      if (popupIn(input.ownerDocument)?.owner === input) refreshes.get(input)?.();
      else openSuggestions(input);
    });
  });
}
