// SPDX-License-Identifier: MIT
// What presses and keys do to a select that shows its options in the page. As
// in Chromium, a selection goes from an anchor to an end. The state here is
// Chromium's own, as what the page hears depends on it.

import { clickSubmitter, disabledControl, dispatchChange, engineAttribute, hasBoxes, HTMLOptionElement, HTMLSelectElement, implementsNode, queueDocumentTask, selectionState, stateOn } from "./document.js";
import type { Element } from "./document.js";
import type { KeyboardEvent } from "./events.js";
import { ElementState } from "./journal.js";
import { revealIn } from "./scroll.js";
import { isDisabled, isListBox, itemsOf, nextOption, typeAheadOf } from "./select-list.js";
import type { Item } from "./select-list.js";

/** What a press does: it selects one option, all from the anchor on, or turns one on or off. */
type Mode = "one" | "range" | "toggle";
type Held = { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean };

const boxes = new WeakMap<HTMLSelectElement, ListBox>();
const boxOf = (select: HTMLSelectElement): ListBox => {
  let box = boxes.get(select);
  if (box === undefined) boxes.set(select, box = new ListBox(select));
  return box;
};
const selected = ({ option }: Item) => option?.selected === true;
const canChange = (item: Item) => item.option !== null && !isDisabled(item) && hasBoxes(item.element);

class ListBox {
  #anchor: HTMLOptionElement | null = null;
  #end: HTMLOptionElement | null = null;
  /** What was selected when the anchor came, which a selection that shrinks brings back. */
  #before: boolean[] = [];
  /** What was selected when a press or a key began, or when the page last heard. */
  #heard: boolean[] | null = null;
  /** Whether the options between the anchor and the end become selected or not. */
  #selects = false;
  /** Control and an arrow moved the end alone. */
  #apart = false;
  #marked: HTMLOptionElement | null = null;
  #outlined: HTMLOptionElement | null = null;
  #reveals = false;

  constructor(readonly select: HTMLSelectElement) {
    // Options that come selected are there before anything else happens.
    const items = this.#items, first = items.find(selected)?.option ?? null;
    if (first === null) return;
    this.#setAnchor(items, first);
    this.#setEnd(first);
  }

  /** Leaves no marks on a select that is a list box no more. */
  end(): void { this.#setEnd(null); }

  get #items(): Item[] { return itemsOf(this.select); }

  /** Forgets options that are gone. */
  #check(items: readonly Item[]): void {
    const has = (option: HTMLOptionElement | null) => option !== null && items.some(item => item.option === option);
    if (!has(this.#anchor)) this.#anchor = null;
    if (!has(this.#end)) this.#setEnd(null);
  }
  #setAnchor(items: readonly Item[], option: HTMLOptionElement | null): void {
    this.#anchor = option;
    this.#before = items.map(selected);
  }
  #setEnd(option: HTMLOptionElement | null): void {
    this.#end = option;
    this.#outline(null);
    // A screen reader hears of it.
    if (this.#marked === option) return;
    if (this.#marked !== null) stateOn(this.#marked, ElementState.Open, false);
    if (option !== null) stateOn(option, ElementState.Open, true);
    this.#marked = option;
  }
  #outline(option: HTMLOptionElement | null): void {
    if (this.#outlined === option) return;
    if (this.#outlined !== null) engineAttribute(this.#outlined, "-vellium-states", null);
    if (option !== null) engineAttribute(option, "-vellium-states", "-vellium-active");
    this.#outlined = option;
  }
  #set(item: Item, on: boolean): void {
    if (item.option!.selected !== on) item.option![selectionState](on, true);
  }

  /** Selects from the anchor to the end, and what was selected before or nothing around. */
  #apply(items: readonly Item[], alone: boolean): void {
    const [anchor, end] = [this.#anchor, this.#end].map(option => items.findIndex(item => option !== null && item.option === option));
    const from = Math.min(anchor, end), to = Math.max(anchor, end);
    items.forEach((item, index) => {
      const on = index >= from && index <= to ? this.#selects : !alone && this.#before[index] === true;
      if (item.option !== null && item.option.selected !== on && canChange(item)) this.#set(item, on);
    });
    this.#show();
  }
  #show(): void {
    if (this.select.multiple) this.#outline(this.#apart && this.#end !== null && !this.#end.disabled ? this.#end : null);
    this.reveal();
  }

  /** Scrolls to the end once the task is over, and only the list box itself. */
  reveal(): void {
    if (this.#reveals) return;
    this.#reveals = true;
    queueDocumentTask(this.select.ownerDocument, () => {
      this.#reveals = false;
      const to = this.#end ?? this.#items.findLast(selected)?.option;
      if (to?.isConnected && this.select.contains(to) && isListBox(this.select)) revealIn(this.select, to);
    });
  }

  #choose(item: Item, mode: Mode): void {
    const items = this.#items, option = item.option!;
    this.#check(items);
    this.#heard = items.map(selected);
    this.#selects = true;
    if (!this.select.multiple) mode = "one";
    if (mode === "toggle" && option.selected) {
      this.#selects = false;
      this.#set(item, false);
    }
    if (mode === "one") for (const other of items) if (other.option !== null && other.option !== option) this.#set(other, false);
    if (this.#anchor === null && mode === "range") this.#setAnchor(items, items.find(selected)?.option ?? null);
    if (!isDisabled(item)) this.#set(item, true);
    if (this.#anchor === null || mode !== "range") this.#setAnchor(items, option);
    this.#setEnd(option);
    this.#apply(items, mode !== "toggle");
  }

  /** Tells the page if other options are selected than when it last heard. */
  #tell(time: number): void {
    const now = this.#items.map(selected);
    if (this.#heard === null || this.#heard.length === 0 || this.#heard.length !== now.length) {
      dispatchChange(this.select, false, time);
      return;
    }
    const changed = now.some((on, index) => on !== this.#heard![index]);
    this.#heard = now;
    if (changed) dispatchChange(this.select, true, time);
  }

  /** A script selected an option, or several changed. */
  selectedByScript(option: HTMLOptionElement | null, alone: boolean): void {
    if (option !== null) {
      if (this.#anchor === null || alone) this.#setAnchor(this.#items, option);
      if (this.#end === null || alone) this.#setEnd(option);
    }
    this.reveal();
  }
  /** Forgets what the page heard, so a drag that goes on after that does nothing. */
  forget(): void { this.#heard = null; }

  press(option: HTMLOptionElement, mode: Mode): void {
    const item = this.#items.find(item => item.option === option);
    if (item !== undefined && !isDisabled(item)) this.#choose(item, mode);
  }
  /** The pointer went to an option with its button down. */
  drag(option: HTMLOptionElement): void {
    // The press was not on an option.
    if (this.#heard === null || this.#heard.length === 0) return;
    const items = this.#items;
    this.#check(items);
    if (this.select.multiple) {
      if (this.#anchor === null) return;
    } else this.#setAnchor(items, option);
    this.#setEnd(option);
    this.#apply(items, !this.select.multiple);
  }
  release(time: number): void {
    if (this.#heard !== null && this.#heard.length > 0) this.#tell(time);
  }

  selectAll(time: number): void {
    if (!this.select.multiple || !hasBoxes(this.select)) return;
    const items = this.#items;
    this.#heard = items.map(selected);
    this.#selects = true;
    this.#setAnchor(items, items[nextOption(items, -1, 1)]?.option ?? null);
    this.#setEnd(items[nextOption(items, items.length, -1)]?.option ?? null);
    this.#apply(items, false);
    this.#tell(time);
  }

  #toggle(time: number): void {
    const item = this.#items.find(item => item.option === this.#end);
    if (item === undefined) return;
    this.#choose(item, "toggle");
    this.#tell(time);
  }

  key({ key, ctrlKey, metaKey, shiftKey, altKey }: KeyboardEvent, time: number, text: string | null, mac: boolean): boolean {
    const { select } = this, { multiple } = select;
    const items = this.#items;
    this.#check(items);
    const place = (option: HTMLOptionElement | null) => items.findIndex(item => option !== null && item.option === option);
    const apart = mac ? metaKey : ctrlKey;
    let next = -1;
    let moves = true;
    const forwards = key === "ArrowDown" || key === "PageDown";
    if (forwards || key === "ArrowUp" || key === "PageUp") {
      const from = this.#end !== null ? place(this.#end) : forwards ? items.findLastIndex(selected) : items.findIndex(selected);
      if (key.startsWith("Page")) {
        const edge = forwards ? 0 : items.length - 1;
        next = nextOption(items, edge, forwards ? 1 : -1, (select.size || 4) - 1 + (forwards ? from : edge - from));
      } else next = nextOption(items, from < 0 && !forwards ? items.length : from, forwards ? 1 : -1);
    } else if (key === "Home") next = nextOption(items, -1, 1);
    else if (key === "End") next = nextOption(items, items.length, -1);
    else moves = false;
    if (multiple && key === " " && apart && this.#end !== null) {
      this.#toggle(time);
      return true;
    }
    if (moves && next >= 0) {
      const option = items[next].option!;
      this.#heard = items.map(selected);
      this.#setEnd(option);
      this.#apart = multiple && apart;
      const selects = !multiple || shiftKey || !this.#apart;
      if (selects) this.#selects = true;
      const alone = !multiple || !shiftKey && selects;
      if (this.#anchor === null || alone) {
        if (alone) for (const item of items) if (item.option !== null) this.#set(item, false);
        this.#setAnchor(items, option);
      }
      if (selects) {
        this.#apply(items, alone);
        this.#tell(time);
      }
      this.#show();
      return true;
    }
    if (key === "Enter" && !altKey && !ctrlKey && !metaKey) {
      if (select.form !== null) clickSubmitter(select.form, time);
      return true;
    }
    if (text === null) return false;
    if (multiple && text === " " && this.#apart) {
      this.#toggle(time);
      return true;
    }
    const found = typeAheadOf(select).find(items, items.findIndex(selected), text, time);
    if (found >= 0) {
      const option = items[found].option!;
      for (const item of items) if (item.option !== null) this.#set(item, item.option === option);
      this.selectedByScript(option, true);
      this.#tell(time);
    }
    return true;
  }
}

/** The list box around an option that a pointer is on, if the user can change it. */
export function listBoxAround(chain: readonly Element[]): { select: HTMLSelectElement; option: HTMLOptionElement | null } | null {
  const select = chain.find(element => implementsNode(element, HTMLSelectElement));
  if (select === undefined || !isListBox(select) || disabledControl(select)) return null;
  return { select, option: implementsNode(chain[0], HTMLOptionElement) ? chain[0] : null };
}

/** A press on a list box. Returns it, if moves and the release go to it. */
export function pressListBox(chain: readonly Element[], { shiftKey, ctrlKey, metaKey }: Held, touch: boolean, mac: boolean): HTMLSelectElement | null {
  const found = listBoxAround(chain);
  if (found === null || !hasBoxes(found.select)) return null;
  const { select, option } = found;
  if (option !== null) boxOf(select).press(option, shiftKey ? "range" : touch || (mac ? metaKey : ctrlKey) ? "toggle" : "one");
  return select;
}
export function dragListBox(select: HTMLSelectElement, chain: readonly Element[]): void {
  const found = listBoxAround(chain);
  if (found?.select === select && found.option !== null) boxOf(select).drag(found.option);
}
export function releaseListBox(select: HTMLSelectElement, time: number): void {
  if (select.isConnected && hasBoxes(select)) boxOf(select).release(time);
}
export const listBoxKey = (select: HTMLSelectElement, event: KeyboardEvent, time: number, text: string | null, mac: boolean) => boxOf(select).key(event, time, text, mac);
export const selectAllIn = (select: HTMLSelectElement, time: number) => boxOf(select).selectAll(time);
/** The focus went, or an option came or went. */
export const listBoxStops = (select: HTMLSelectElement) => boxes.get(select)?.forget();
/** Chooses an option for a screen reader. */
export function chooseInListBox(select: HTMLSelectElement, option: HTMLOptionElement, time: number): void {
  boxOf(select).press(option, select.multiple ? "toggle" : "one");
  boxOf(select).release(time);
}
export function endListBox(select: HTMLSelectElement): void {
  boxes.get(select)?.end();
  boxes.delete(select);
}
export const selectedInListBox = (select: HTMLSelectElement, option: HTMLOptionElement | null, alone: boolean) => boxOf(select).selectedByScript(option, alone);
