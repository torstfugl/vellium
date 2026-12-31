// SPDX-License-Identifier: MIT
// What the keys do to a select, and the list that it opens. The list is a popup
// over the page (control-popup.ts), and has only the rows that are in sight.

import { closePopup, look, make, move, openPopup, popupIn, rectOf, toggleLook } from "./control-popup.js";
import type { ListContent, PopupContent, PopupKey, PopupPoint, PopupView } from "./control-popup.js";
import { childrenOf, chooseOption, disabledControl, Element, hasBoxes, HTMLElement, HTMLOptionElement, HTMLSelectElement, implementsNode, stateOn } from "./document.js";
import { computed } from "./editing/copy.js";
import { dispatchTrustedEvent, MouseEvent, PointerEvent } from "./events.js";
import type { KeyboardEvent } from "./events.js";
import { ElementState } from "./journal.js";
import { chooseInListBox, listBoxKey, listBoxStops } from "./list-box.js";
import { MutationObserver } from "./mutation.js";

/** How many rows a list shows at most, as in Chromium. */
const VISIBLE = 20;
/** A list with more rows makes only those near what shows. */
const ALL = 100;

type Kind = "option" | "nested" | "group" | "rule";
export type Item = { element: Element; option: HTMLOptionElement | null; kind: Kind };

/** The options, groups and rules of a select, in the order of their rows. */
export function itemsOf(select: HTMLSelectElement): Item[] {
  const items: Item[] = [];
  const add = (parent: Element, nested: boolean) => {
    for (const element of childrenOf(parent)) {
      if (!implementsNode(element, Element)) continue;
      if (implementsNode(element, HTMLOptionElement)) items.push({ element, option: element, kind: nested ? "nested" : "option" });
      else if (element.localName === "hr") items.push({ element, option: null, kind: "rule" });
      else if (element.localName === "optgroup" && !nested) {
        items.push({ element, option: null, kind: "group" });
        add(element, true);
      }
    }
  };
  add(select, false);
  return items;
}

const isShown = ({ element, kind }: Item) => computed(element, "display") !== "none" && (kind !== "nested" || computed(element.parentElement!, "display") !== "none");
export const isDisabled = ({ element }: Item) => disabledRow(element);
export const disabledRow = (element: Element) =>
  (implementsNode(element, HTMLOptionElement) || element.localName === "optgroup") && (element.hasAttribute("disabled") ||
    element.parentElement?.localName === "optgroup" && element.parentElement.hasAttribute("disabled"));
/** What a row says. An empty label counts as none. */
const labelOf = ({ element, option }: Item) => (element.getAttribute("label") || option?.text || "").replace(/[\t\n\f\r ]+/g, " ").trim();

/** The next option that can be chosen, `skip` rows on, or the last one before there are no more. */
export function nextOption(items: readonly Item[], from: number, direction: 1 | -1, skip = 1): number {
  let last = -1;
  for (let at = from + direction; at >= 0 && at < items.length; at += direction) {
    skip--;
    if (items[at].option === null || isDisabled(items[at]) || !isShown(items[at])) continue;
    last = at;
    if (skip <= 0) break;
  }
  return last;
}

/** Chromium finds options without regard to case and accents. */
const plainly = (text: string) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

/** Finds options by the first characters of their labels, which can be typed one after another. */
export class TypeAhead {
  #last = -Infinity;
  #typed = "";
  #repeated = "";

  /** Whether a space goes on with what was typed. */
  goesOn(time: number): boolean { return time - this.#last <= 1000; }

  find(items: readonly Item[], selected: number, char: string, time: number): number {
    const goesOn = this.goesOn(time);
    this.#last = time;
    this.#typed = goesOn ? this.#typed + char : char;
    // The same character again goes to the next option that starts with it.
    const cycles = !goesOn || char === this.#repeated;
    this.#repeated = cycles || this.#typed.length === 1 ? char : "";
    const prefix = plainly(cycles ? char : this.#typed);
    const from = Math.max(0, selected) + (cycles ? 1 : 0);
    for (let count = 0; count < items.length; count++) {
      const at = (from + count) % items.length;
      if (items[at].option !== null && !isDisabled(items[at]) && plainly(labelOf(items[at])).startsWith(prefix)) return at;
    }
    return -1;
  }
}
const typeAheads = new WeakMap<HTMLSelectElement, TypeAhead>();
/** What the user types into a select without an open list. */
export function typeAheadOf(select: HTMLSelectElement): TypeAhead {
  let typeAhead = typeAheads.get(select);
  if (typeAhead === undefined) typeAheads.set(select, typeAhead = new TypeAhead());
  return typeAhead;
}

/** What was typed does not go on once the focus went. */
export function selectBlurred(select: HTMLSelectElement): void {
  typeAheads.delete(select);
  listBoxStops(select);
}

/** Whether a select shows its options in the page. */
export const isListBox = (select: HTMLSelectElement) => select.multiple || select.size > 1;

/** What a key does to a focused select whose list is not open. */
export function selectKey(select: HTMLSelectElement, event: KeyboardEvent, time: number, text: string | null, mac: boolean): boolean {
  if (event.type !== "keydown" || !hasBoxes(select)) return false;
  if (isListBox(select)) return listBoxKey(select, event, time, text, mac);
  const { key, altKey, ctrlKey, metaKey, shiftKey } = event;
  if (altKey ? !ctrlKey && !metaKey && (key === "ArrowDown" || key === "ArrowUp") : key === "F4" && !ctrlKey) {
    openList(select, time);
    return true;
  }
  const typeAhead = typeAheadOf(select);
  if (key === "Enter" && !altKey && !ctrlKey && !metaKey || text === " " && !typeAhead.goesOn(time)) {
    openList(select, time);
    return true;
  }
  const moves = !altKey && !ctrlKey && !metaKey && !shiftKey && /^(Arrow(Up|Down|Left|Right)|Page(Up|Down)|Home|End)$/.test(key);
  if (!moves && text === null) return false;
  const items = itemsOf(select);
  const now = items.findIndex(item => item.option?.selected === true);
  let next: number;
  if (moves) {
    const forwards = key === "ArrowDown" || key === "ArrowRight" || key === "PageDown" || key === "Home";
    const from = key === "Home" ? -1 : key === "End" ? items.length : now;
    next = nextOption(items, from, forwards ? 1 : -1, key.startsWith("Page") ? 3 : 1);
  } else next = typeAhead.find(items, now, text!, time);
  if (next >= 0) select[chooseOption](items[next].option!, time);
  return true;
}

/** Opens the list of a select, if it has one and it is not open. */
export function openList(select: HTMLSelectElement, time?: number): void {
  const { ownerDocument: document } = select;
  if (isListBox(select) || disabledControl(select) || popupIn(document)?.owner === select || !hasBoxes(select)) return;
  openPopup(select, listOf(select), time);
}

/** Chooses an option for a screen reader, whether the list is open or not. False if it is not in a select. */
export function chooseInList(option: HTMLOptionElement, time: number): boolean {
  let select: Element | null = option.parentElement;
  if (select?.localName === "optgroup") select = select.parentElement;
  if (!implementsNode(select, HTMLSelectElement)) return false;
  const item = itemsOf(select).find(item => item.option === option);
  if (item !== undefined && !isDisabled(item) && !disabledControl(select)) {
    if (isListBox(select)) chooseInListBox(select, option, time);
    else {
      closePopup(select, time);
      select[chooseOption](option, time);
    }
  }
  return true;
}

const styles = ["font-size", "font-family", "font-style", "font-variant", "text-transform", "text-align", "color"] as const;
/** What a row takes from its option besides. The weight is the option's own, as the list has none. */
const rowStyles = [...styles, "font-weight", "direction", "visibility", "background-color"] as const;

function listOf(select: HTMLSelectElement): PopupContent {
  const { ownerDocument: document } = select;
  const typeAhead = new TypeAhead();
  let items: Item[] = [];
  let list: HTMLElement & { scrollTop: number; clientHeight: number; clientWidth: number };
  let holder: HTMLElement;
  /** The rows that are made, by their place among the items. */
  let rows = new Map<number, HTMLElement>();
  /** Where each row starts, and at last where they end. Rows that were never made count as high as others of their kind. */
  let tops: number[] = [];
  let heights: (number | undefined)[] = [];
  let measured = new Set<Kind>();
  const usual: Record<Kind, number> = { option: 24, nested: 24, group: 21, rule: 1 };
  let base: Record<string, string> = {};
  let indent = 4;
  /** The option that is marked, and the one that the keys went to, which closing the list chooses. */
  let at = -1;
  let byKey: HTMLOptionElement | null = null;
  /** Where the pointer marked it. */
  let pointer: PopupPoint | null = null;

  const mark = (next: number) => {
    if (next === at && next < 0) return;
    for (const [index, on] of [[at, false], [next, true]] as const) {
      const row = rows.get(index);
      if (row !== undefined) toggleLook(row, "chosen", on);
      const option = items[index]?.option;
      if (option?.isConnected) stateOn(option, ElementState.Open, on);
    }
    // A screen reader hears of it from the select.
    if (next >= 0) stateOn(select, ElementState.Open, true);
    at = next;
  };
  /** Makes rows at the end of the list. All styles are read first, as each read after a change has the page styled again. */
  const makeRows = (indexes: readonly number[]): HTMLElement[] => {
    const looks = indexes.map(index => {
      const item = items[index];
      return item.kind !== "rule" && isShown(item) ? rowStyles.map(name => computed(item.element, name)) : null;
    });
    return indexes.map((index, place) => {
      const item = items[index], { kind } = item, look = looks[place];
      const row = make(holder, kind === "rule" ? "rule" : kind === "group" ? "item group" : "item");
      if (kind === "rule") return row;
      if (look === null) {
        row.style.setProperty("display", "none");
        return row;
      }
      (kind === "group" ? make(row, "") : row).textContent = labelOf(item);
      row.style.setProperty("padding-inline-start", indent + (kind === "nested" ? 20 : 0) + "px");
      for (const [at, name] of rowStyles.entries()) if (look[at] !== base[name]) row.style.setProperty(name, look[at]);
      if (isDisabled(item)) toggleLook(row, "off", true);
      if (index === at) toggleLook(row, "chosen", true);
      return row;
    });
  };
  const lay = () => {
    let top = 0;
    tops = items.map(({ kind }, index) => {
      const start = top;
      top += heights[index] ?? usual[kind];
      return start;
    });
    tops.push(top);
  };
  /** The row at a height in the list. */
  const rowAt = (y: number) => {
    let [low, high] = [0, items.length];
    while (low < high) {
      const middle = (low + high) >> 1;
      if (tops[middle + 1] <= y) low = middle + 1;
      else high = middle;
    }
    return low;
  };
  /** Makes the rows from one place to another, and takes away the others. */
  const show = (from: number, to: number) => {
    for (const [index, row] of rows) {
      if (index >= from && index < to) continue;
      row.remove();
      rows.delete(index);
    }
    const [first] = rows.keys();
    const next = first === undefined ? null : rows.get(first)!;
    const all = Array.from({ length: to - from }, (_, count) => from + count);
    const missing = all.filter(index => !rows.has(index));
    const made = new Map(makeRows(missing).map((row, count) => [missing[count], row] as const));
    if (next !== null) for (const [index, row] of made) if (index < first) holder.insertBefore(row, next);
    rows = new Map(all.map(index => [index, made.get(index) ?? rows.get(index)!]));
  };
  /** Takes the heights that the rows have, now that they are laid out. */
  const measure = () => {
    let changed = false;
    for (const [index, row] of rows) {
      const { height } = rectOf(row), { kind } = items[index];
      if (heights[index] === height) continue;
      if (height > 0 && !measured.has(kind)) {
        usual[kind] = height;
        measured.add(kind);
      }
      heights[index] = height;
      changed = true;
    }
    if (changed) lay();
    return changed;
  };
  const pad = () => {
    const [first = 0] = rows.keys();
    holder.style.setProperty("padding-top", tops[first] + "px");
    holder.style.setProperty("padding-bottom", tops[items.length] - tops[first + rows.size] + "px");
  };
  /** Has the rows that are in sight, with some above and below so that a scroll finds them. */
  const draw = () => {
    if (items.length <= ALL) return;
    for (let tries = 0; tries < 20; tries++) {
      const { scrollTop, clientHeight } = list;
      const from = Math.max(0, rowAt(scrollTop - clientHeight)), to = Math.min(items.length, rowAt(scrollTop + 2 * clientHeight) + 1);
      const [first = 0] = rows.keys();
      if (from >= first && to <= first + rows.size && tries > 0) return;
      const kept = rowAt(scrollTop), offset = scrollTop - tops[kept];
      show(from, to);
      pad();
      if (!measure()) return;
      pad();
      if (tops[kept] + offset !== scrollTop) list.scrollTop = tops[kept] + offset;
    }
  };
  const reveal = (index: number, atEnd = false) => {
    if (index < 0) return;
    const { scrollTop, clientHeight } = list;
    const [top, bottom] = [tops[index], tops[index + 1]];
    if (atEnd) list.scrollTop = Math.max(0, bottom - clientHeight);
    else if (top < scrollTop) list.scrollTop = top;
    else if (bottom > scrollTop + clientHeight) list.scrollTop = bottom - clientHeight;
    draw();
  };
  /** Makes all rows of a short list, and of a long one those around the marked one and the widest. */
  const fill = () => {
    holder.textContent = "";
    rows = new Map();
    heights = [];
    measured = new Set();
    lay();
    if (items.length <= ALL) show(0, items.length);
    else show(Math.max(0, at - 2 * VISIBLE), Math.min(items.length, Math.max(0, at) + 2 * VISIBLE));
    const wide = items.length <= ALL ? [] : items.map((item, index) => ({ index, length: labelOf(item).length })).sort((a, b) => b.length - a.length).slice(0, VISIBLE);
    const widest = makeRows(wide.map(({ index }) => index).filter(index => !rows.has(index)));
    list.style.setProperty("width", "max-content");
    list.style.setProperty("height", "auto");
    const { width } = rectOf(holder);
    measure();
    for (const row of widest) row.remove();
    return width;
  };
  let content = 0;
  let height = 0;
  const size = () => {
    content = fill();
    const labels = [...rows].map(([index, row]) => items[index].kind === "group" && row.firstElementChild !== null ? rectOf(row.firstElementChild).height : heights[index]!);
    height = items.length === 0 ? 6 : Math.min(tops[items.length], VISIBLE * Math.max(1, ...labels));
  };

  const choose = (index: number, time: number | undefined): boolean => {
    const option = items[index]?.option;
    byKey = null;
    if (option?.isConnected && !isDisabled(items[index])) select[chooseOption](option, time);
    closePopup(select, time);
    return select.isConnected;
  };
  /** The events that Chromium sends the select once an option was chosen in its list. */
  const clicked = (pressed: boolean, time: number) => {
    const { left: clientX, top: clientY } = rectOf(select);
    const init = { bubbles: true, cancelable: true, composed: true, clientX, clientY, screenX: 0, screenY: 0, view: document.defaultView };
    if (pressed) {
      dispatchTrustedEvent(select, new PointerEvent("pointerup", { ...init, button: -1, pointerId: 1, pointerType: "mouse", isPrimary: true }), time);
      if (select.isConnected) dispatchTrustedEvent(select, new MouseEvent("mouseup", init), time);
    }
    if (select.isConnected) dispatchTrustedEvent(select, new PointerEvent("click", { ...init, button: -1, pointerId: 0 }), time);
  };
  /** Marks the option under the pointer. */
  const pointAt = ({ y }: PopupPoint) => {
    const index = rowAt(y - rectOf(list).top - 1 + list.scrollTop);
    if (index !== at && items[index]?.option && !isDisabled(items[index])) mark(index);
  };
  const observer = new MutationObserver(() => {
    if (popupIn(document)?.owner !== select) return;
    if (isListBox(select)) {
      byKey = null;
      closePopup(select);
      return;
    }
    const { scrollTop } = list, index = at;
    mark(-1);
    items = itemsOf(select);
    // As in Chromium the same place stays marked, whatever option is there now.
    at = items[index]?.option ? index : -1;
    size();
    place(list, document.defaultView as unknown as PopupView);
    mark(at);
    list.scrollTop = scrollTop;
    draw();
  });

  const place = (box: HTMLElement, view: PopupView): boolean => {
    const { left, top, right, bottom, width: least } = rectOf(select);
    if (bottom <= 0 || top >= view.innerHeight || right <= 0 || left >= view.innerWidth) return false;
    const above = Math.max(0, top), below = Math.max(0, view.innerHeight - bottom);
    const up = height + 2 > below && below < above;
    // Where there is no room beside the select for a few rows, the list goes over it.
    const room = Math.max(up ? above : below, Math.min(view.innerHeight, 3 * usual.option));
    const high = Math.min(height + 2, room);
    const scrolls = tops[items.length] + 2 > high && items.length > 0;
    box.style.setProperty("height", high + "px");
    box.style.setProperty("width", Math.ceil(Math.max(content + 2, scrolls ? 0 : least)) + "px");
    const bar = scrolls ? rectOf(box).width - 2 - list.clientWidth : 0;
    const wide = Math.min(view.innerWidth, Math.ceil(Math.max(content + 2 + bar, least)));
    if (scrolls) box.style.setProperty("width", wide + "px");
    const rtl = base.direction === "rtl";
    const x = left + least - wide >= 0 && (rtl || left + wide > view.innerWidth) ? left + least - wide : left;
    move(box, Math.max(0, Math.min(x, view.innerWidth - wide)), Math.max(0, Math.min(up ? top - high : bottom, view.innerHeight - high)));
    return true;
  };

  const listContent: ListContent = {
    takesAll: true,
    place,
    point(_chain, at) {
      pointer = at;
      pointAt(at);
    },
    release(chain, time) {
      const index = [...rows].find(([, row]) => chain.includes(row))?.[0];
      if (index === undefined || !items[index].option || isDisabled(items[index])) return;
      mark(index);
      if (choose(index, time)) clicked(true, time);
    },
    closed(time) {
      observer.disconnect();
      mark(-1);
      return byKey?.isConnected === true && select.contains(byKey) && hasBoxes(select) && select[chooseOption](byKey, time);
    },
  };
  return {
    list: listContent,
    build(box) {
      list = box as typeof list;
      look(box, "popup list");
      box.setAttribute("aria-hidden", "true");
      base = Object.fromEntries(styles.map(name => [name, computed(select, name)]));
      for (const name of styles) box.style.setProperty(name, base[name]);
      // Of the parts of a list only its scrollbar does not go by the color scheme.
      if (computed(box, "border-top-color") === "rgb(133, 133, 133)") box.style.setProperty("scrollbar-color", "#9f9f9f #2c2c2c");
      const color = computed(select, "background-color");
      box.style.setProperty("background-image", `linear-gradient(${color}, ${color})`);
      base["font-weight"] = "400";
      base.visibility = "visible";
      base["background-color"] = "rgba(0, 0, 0, 0)";
      base.direction = computed(select, "direction");
      box.style.setProperty("direction", base.direction);
      indent = 4 + (parseFloat(computed(select, base.direction === "rtl" ? "padding-right" : "padding-left")) || 0);
      holder = make(box, "");
      items = itemsOf(select);
      at = items.findIndex(({ option }) => option?.selected === true);
      size();
      place(box, document.defaultView as unknown as PopupView);
      mark(at);
      pad();
      reveal(at, true);
      box.addEventListener("scroll", () => {
        draw();
        // What the wheel brings under the pointer is marked.
        if (pointer !== null) pointAt(pointer);
      });
      observer.observe(select, { subtree: true, childList: true, characterData: true, attributes: true });
    },
    key({ key, altKey, ctrlKey }: PopupKey, time) {
      if (key === "Escape") { closePopup(select, time); return; }
      if (key === "Tab" || key === "Enter") {
        if (choose(at, time)) clicked(false, time);
        return;
      }
      if (altKey) {
        if (key === "ArrowDown" || key === "ArrowUp") closePopup(select, time);
        return;
      }
      const forwards = key === "ArrowDown" || key === "PageDown" || key === "Home";
      let next: number;
      if (/^(Arrow(Up|Down)|Home|End)$/.test(key)) next = nextOption(items, key === "Home" ? -1 : key === "End" ? items.length : at, forwards ? 1 : -1);
      else if (key.startsWith("Page")) {
        const edge = forwards ? 0 : items.length - 1;
        next = nextOption(items, edge, forwards ? 1 : -1, VISIBLE - 1 + (forwards ? at : edge - at));
      } else if (!ctrlKey && /^[^\p{Cc}]$/u.test(key)) next = typeAhead.find(items, at, key, time);
      else return;
      if (next < 0) return;
      pointer = null;
      if (next !== at) byKey = items[next].option;
      mark(next);
      reveal(next);
    },
  };
}
