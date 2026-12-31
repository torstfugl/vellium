// SPDX-License-Identifier: MIT
// The fields inside of date and time inputs, the keys that move between them and
// change them, and the button that opens the picker. Author styles reach the
// parts by Chromium's names, such as ::-webkit-datetime-edit-month-field.

import { joinDate, languageOf, languageTag, splitDate } from "./date-format.js";
import type { DateParts, Language, PartName, Pattern } from "./date-format.js";
import { openDatePicker } from "./date-picker.js";
import { closePopup } from "./control-popup.js";
import { disabledControl, hasLayout, HTMLElement, HTMLInputElement, onWindows, stateOn, Text, writeByUser } from "./document.js";
import type { Element } from "./document.js";
import type { KeyboardEvent } from "./events.js";
import { inputControl } from "./input-controls.js";
import type { PartMaker } from "./input-controls.js";
import { DAY, stepsOf, toNumber } from "./input-values.js";
import { ElementState } from "./journal.js";

type Range = readonly [least: number, most: number];
type Field = {
  name: PartName;
  element: HTMLElement;
  text: Text;
  /** The widest text of the field, which nobody sees and which gives the input its width. */
  widest: Text;
  /** What the arrow keys go through, and all that can be typed. */
  range: Range;
  bounds: Range;
  step: number;
  base: number;
  value: number | undefined;
  /** The digits or letters typed so far. */
  typed: string;
  typedAt: number;
  /** The names that stand for the values from 1. */
  choices: readonly string[] | null;
  placeholder: string;
};
type Edit = {
  container: HTMLElement;
  wrapper: HTMLElement;
  sizer: HTMLElement;
  picker: HTMLElement;
  pattern: Pattern;
  language: Language;
  fields: Field[];
  /** The field with the focus, where the one after the last is the picker's button, or -1. */
  at: number;
  /** The type and value of the input that they were last brought up to. */
  type: string;
  value: string;
  /** The fields themselves are what changed the value. */
  writing: boolean;
};

const edits = new WeakMap<Element, Edit>();
const labels: Record<PartName, string> = {
  year: "Year", month: "Month", week: "Week", day: "Day", hour: "Hours", minute: "Minutes", second: "Seconds", millisecond: "Milliseconds", ampm: "AM/PM",
};
const allValues: Record<PartName, Range> = {
  year: [1, 275_760], month: [1, 12], week: [1, 53], day: [1, 31], hour: [0, 23], minute: [0, 59], second: [0, 59], millisecond: [0, 999], ampm: [1, 2],
};
const units: Partial<Record<PartName, readonly [unit: number, of: number]>> = {
  hour: [3_600_000, DAY], minute: [60_000, 3_600_000], second: [1000, 60_000], millisecond: [1, 1000],
};
const TYPING_MS = 1000;
/** The year that an empty field starts with. */
const thisYear = () => new Date().getFullYear();

const placeholders: Partial<Record<PartName, string>> = { year: "yyyy", month: "mm", day: "dd" };
function placeholderOf(type: string, name: PartName, language: Language): string {
  if ((type === "date" || type === "datetime-local") && placeholders[name] !== undefined) return placeholders[name];
  if (name === "month") return "-".repeat(Math.max(...language.months.map(month => month.length)));
  return "-".repeat(name === "year" ? 4 : name === "millisecond" ? 3 : 2);
}

const inside = (value: number, [least, most]: Range) => value >= least && value <= most;
const digitsOf = (name: PartName) => name === "year" ? 4 : name === "millisecond" ? 3 : 2;

/** What each field can go through by `min` and `max`, which only narrow it where the fields before it are the same in both. */
function ranges(type: string, low: DateParts | null, high: DateParts | null): Partial<Record<PartName, Range>> {
  const found: Partial<Record<PartName, Range>> = {};
  if (type !== "time" && (low !== null || high !== null)) {
    const [least, most] = [low?.year ?? 1, high?.year ?? 275_760];
    found.year = [Math.min(least, most), Math.max(least, most)];
  }
  if (low === null || high === null) return found;
  const narrow = (name: PartName): boolean => {
    const [least, most] = [low[name]!, high[name]!];
    if (least <= most) found[name] = [least, most];
    return least === most;
  };
  if (type !== "time") {
    if (low.year !== high.year) return found;
    if (type === "week") { narrow("week"); return found; }
    if (!narrow("month") || type === "month" || !narrow("day") || type === "date") return found;
  }
  if (narrow("hour") && narrow("minute") && narrow("second")) narrow("millisecond");
  return found;
}

function build(input: HTMLInputElement, part: PartMaker): HTMLElement {
  const container = part("-vellium-datetime-container", null);
  const edit = part("-webkit-datetime-edit", container);
  const wrapper = part("-webkit-datetime-edit-fields-wrapper", edit);
  const sizer = part("-vellium-datetime-sizer", edit);
  const picker = part("-webkit-calendar-picker-indicator", container);
  picker.setAttribute("role", "button");
  picker.setAttribute("aria-haspopup", "menu");
  edits.set(input, { container, wrapper, sizer, picker, pattern: [], language: languageOf(languageTag(input)), fields: [], at: -1, type: "", value: "", writing: false });
  return container;
}

/** Makes the elements of the fields for a pattern. */
function fill(input: HTMLInputElement, edit: Edit, pattern: Pattern): void {
  const { ownerDocument: document, type } = input;
  const { language } = edit;
  const focused = edit.fields[edit.at]?.name;
  const onPicker = edit.at === edit.fields.length;
  edit.pattern = pattern;
  edit.fields = [];
  edit.wrapper.textContent = edit.sizer.textContent = "";
  for (const piece of pattern) {
    const make = (parent: HTMLElement, name: string) => {
      const element = document.createElement("span") as HTMLElement;
      element.setAttribute("part", name);
      return [element, element.appendChild(document.createTextNode("")), parent.appendChild(element)] as const;
    };
    if (typeof piece !== "string") {
      make(edit.wrapper, "-webkit-datetime-edit-text")[1].data = make(edit.sizer, "-vellium-datetime-text")[1].data = piece.text;
      continue;
    }
    const [element, text] = make(edit.wrapper, `-webkit-datetime-edit-${piece}-field`);
    const [, widest] = make(edit.sizer, "-vellium-datetime-field");
    const choices = piece === "ampm" ? language.halves : piece === "month" && type === "month" ? language.months : null;
    const placeholder = placeholderOf(type, piece, language);
    element.setAttribute("role", "spinbutton");
    element.setAttribute("aria-label", labels[piece]);
    element.setAttribute("aria-placeholder", placeholder);
    edit.fields.push({
      name: piece, element, text, widest, range: allValues[piece], bounds: allValues[piece], step: 1, base: 0, value: undefined, typed: "", typedAt: 0,
      choices, placeholder,
    });
  }
  if (edit.at < 0) return;
  const at = onPicker ? edit.fields.length : Math.max(0, edit.fields.findIndex(field => field.name === focused));
  edit.at = -1;
  light(edit, at);
}

/** The text of a field for one of its values. */
function textFor({ name, choices }: Field, language: Language, value: number): string {
  return choices?.[value - 1] ?? language.format(value, digitsOf(name));
}

function show(field: Field, language: Language): void {
  const { element, text, widest, name, value, typed, choices, placeholder, range } = field;
  const typing = typed !== "" && choices === null;
  const shownText = typing ? language.format(Number(typed), digitsOf(name)) : value === undefined ? placeholder : textFor(field, language, value);
  if (text.data !== shownText) text.data = shownText;
  const texts = choices ?? [textFor(field, language, range[1])];
  const wide = [...new Set([placeholder, ...texts, shownText])].join("\n");
  if (widest.data !== wide) widest.data = wide;
  const write = (attribute: string, now: string | null) => {
    if (element.getAttribute(attribute) === now) return;
    if (now === null) element.removeAttribute(attribute);
    else element.setAttribute(attribute, now);
  };
  write("aria-valuemin", String(range[0]));
  write("aria-valuemax", String(range[1]));
  write("aria-valuenow", value === undefined ? null : String(value));
  write("aria-valuetext", value === undefined ? null : shownText);
}

function sync(input: HTMLInputElement, cause: string): void {
  const edit = edits.get(input)!;
  if (edit.writing) return;
  if (cause !== "set" && cause !== "value") {
    const fixed = input.readOnly || disabledControl(input);
    edit.picker.style.setProperty("visibility", fixed ? "hidden" : "");
    if (fixed) closePopup(input);
    if (disabledControl(input)) edit.container.setAttribute("aria-disabled", "true");
    else edit.container.removeAttribute("aria-disabled");
    if (cause === "disabled" || cause === "readonly") return;
  }
  const { type } = input;
  // React writes the type and the attribute of the value again with each change, which leaves half-filled fields as they are.
  const keeps = !["set", "min", "max", "step"].includes(cause) && type === edit.type && input.value === edit.value;
  edit.type = type;
  edit.value = input.value;
  const attribute = (name: string) => input.getAttribute(name);
  const [value, low, high] = [input.value, attribute("min"), attribute("max")].map(text => toNumber(type, text));
  const steps = stepsOf(type, { step: attribute("step"), min: attribute("min"), value: attribute("value") }) ??
    stepsOf(type, { step: null, min: attribute("min"), value: attribute("value") })!;
  const clocked = type === "time" || type === "datetime-local";
  const uneven = (by: number) => clocked && [value ?? low ?? 0, low ?? 0, steps.step].some(each => each % by !== 0);
  const pattern = edit.language.pattern(type, uneven(60_000), uneven(1000), onWindows(input.ownerDocument));
  if (pattern !== edit.pattern) fill(input, edit, pattern);
  const pickerTitle = `Show ${type === "datetime-local" ? "local date and time" : type} picker`;
  if (edit.picker.getAttribute("title") !== pickerTitle) {
    edit.picker.setAttribute("title", pickerTitle);
    edit.picker.toggleAttribute("clock", type === "time");
  }

  const parts = value === null ? null : splitDate(type, value);
  const narrowed = ranges(type, low === null ? null : splitDate(type, low), high === null ? null : splitDate(type, high));
  const base = Math.abs(steps.base);
  for (const field of edit.fields) {
    const { name } = field;
    const range = narrowed[name];
    const [unit, of] = units[name] ?? [0, 0];
    field.range = range ?? allValues[name];
    field.step = 1;
    field.base = 0;
    const { value, typed } = field;
    field.value = parts?.[name];
    field.typed = "";
    if (name === "hour" && edit.language.cycle === "h12") {
      field.bounds = [1, 12];
      field.range = range === undefined || Math.floor(range[0] / 12) !== Math.floor(range[1] / 12) ? field.bounds : [range[0] % 12 || 12, range[1] % 12 || 12];
      if (field.range[0] > field.range[1]) field.range = field.bounds;
      if (field.value !== undefined) field.value = field.value % 12 || 12;
    } else if (name === "ampm" && parts !== null) field.value = parts.hour! < 12 ? 1 : 2;
    const span = name === "hour" && edit.language.cycle === "h12" ? of / 2 : of;
    // With steps of whole hours the minutes have only one value left, and so on.
    const by = steps.step % span === 0 ? span : steps.step;
    if (unit !== 0 && span % by === 0 && by % unit === 0) {
      field.step = by / unit;
      field.base = Math.floor(base % span / unit);
    }
    if (keeps) Object.assign(field, { value, typed });
    show(field, edit.language);
  }
}

/** Whether something is in the fields, though they make up no value. */
export function partlyFilled(input: HTMLInputElement): boolean {
  return edits.get(input)?.fields.some(field => field.value !== undefined) ?? false;
}

/** Whether an input has fields for the seconds and for what is smaller. */
export function hasPart(input: HTMLInputElement, name: "second" | "millisecond"): boolean { return edits.get(input)!.pattern.includes(name); }

/** Writes what the fields stand for now into the input. */
function changed(input: HTMLInputElement, edit: Edit, time: number | undefined): void {
  const parts: DateParts = {};
  for (const { name, value } of edit.fields) parts[name] = value;
  if (edit.fields.some(field => field.name === "ampm")) {
    parts.hour = parts.hour === undefined || parts.ampm === undefined ? undefined : parts.hour % 12 + (parts.ampm - 1) * 12;
  }
  edit.writing = true;
  let wrote: () => void;
  try { wrote = writeByUser(input, joinDate(input.type, parts), time); } finally { edit.writing = false; }
  edit.value = input.value;
  wrote();
}

/** Gives a field a value, which it brings into its bounds. */
function put(edit: Edit, field: Field, value: number): void {
  const [least, most] = field.bounds;
  if (field.name === "hour" && most === 12) {
    const half = edit.fields.find(each => each.name === "ampm");
    if (value > 12 && half !== undefined) {
      half.value = 2;
      show(half, edit.language);
    }
    field.value = value % 12 || 12;
  } else field.value = Math.max(least, Math.min(most, value));
}

/** Ends what was typed into a field, whose value can still be out of bounds. */
function settle(input: HTMLInputElement, edit: Edit, time: number | undefined): void {
  const field = edit.fields[edit.at];
  if (field === undefined || field.typed === "") return;
  const { typed, value } = field;
  field.typed = "";
  if (field.choices !== null) return;
  put(edit, field, Number(typed));
  show(field, edit.language);
  if (field.value !== value) changed(input, edit, time);
}

/** Shows which field has the focus. */
function light(edit: Edit, at: number): void {
  const element = (index: number) => edit.fields[index]?.element ?? (index < 0 ? undefined : edit.picker);
  const [before, after] = [element(edit.at), element(at)];
  edit.at = at;
  if (before === after) return;
  if (before !== undefined) stateOn(before, ElementState.Focus | ElementState.FocusVisible, false);
  if (after !== undefined) stateOn(after, ElementState.Focus | ElementState.FocusVisible, true);
}

function moveTo(input: HTMLInputElement, edit: Edit, at: number, time: number | undefined): void {
  if (at === edit.at) return;
  settle(input, edit, time);
  // What a listener did can have taken the focus away.
  if (edit.at >= 0 || at < 0) light(edit, Math.min(at, edit.fields.length));
}

/** An arrow key goes to the next value on the steps, and around at the ends. */
function step(edit: Edit, field: Field, up: boolean): void {
  const { base, step, range: [least, most] } = field;
  const down = (value: number) => Math.floor((value - base) / step) * step + base;
  const over = (value: number) => Math.ceil((value - base) / step) * step + base;
  let start: number;
  if (field.value !== undefined) start = field.value + (up ? 1 : -1);
  else if (field.name === "year" && (up ? least === 1 : most === 275_760)) start = thisYear();
  else start = up ? least : most;
  let next = up ? over(start) : down(start);
  if (!inside(next, field.range)) next = up ? over(least) : down(most);
  // Letters still go on after it.
  if (field.choices === null) field.typed = "";
  const half = edit.fields.find(each => each.name === "ampm");
  if (field.name === "hour" && half !== undefined && field.value !== undefined && (up ? next : field.value) === 12 && field.value !== next) {
    // Past noon and midnight.
    half.value = half.value === 1 ? 2 : 1;
    show(half, edit.language);
  }
  put(edit, field, next);
}

/** Digits add up to a number, and letters to the start of a name. Returns whether the field took the key. */
function type(input: HTMLInputElement, edit: Edit, field: Field, text: string, time: number): boolean {
  const before = edit.fields.map(each => each.value).join();
  const { value } = field;
  const digit = edit.language.digit(text);
  if (field.choices === null && digit < 0) return false;
  if (time - field.typedAt > TYPING_MS) field.typed = "";
  field.typedAt = time;
  let next = false;
  if (field.choices !== null) {
    const letter = text.toLowerCase();
    field.typed += letter;
    // The same letter again goes on to the next name with it.
    // Morning and afternoon go by the last key alone.
    if (field.name === "ampm") field.typed = letter;
    const repeated = [...field.typed].every(each => each === letter);
    const prefix = repeated ? letter : field.typed;
    const { length } = field.choices;
    const from = (value ?? 1) - 1 + (repeated ? 1 : 0);
    const order = Array.from({ length }, (_, count) => (from + count) % length);
    const index = order.find(index => field.choices![index].toLowerCase().startsWith(prefix)) ?? parseInt(field.typed) - 1;
    if (index >= 0 && index < length) field.value = index + 1;
  } else {
    const most = Math.max(digitsOf(field.name), String(field.range[1]).length);
    field.typed = (field.typed + digit).slice(-most);
    const number = Number(field.typed);
    if (number >= field.bounds[0]) put(edit, field, number);
    else field.value = undefined;
    next = field.typed.length === most || number * 10 > field.bounds[1];
  }
  show(field, edit.language);
  // An hour past noon changes two of them.
  if (edit.fields.map(each => each.value).join() !== before) changed(input, edit, time);
  if (next && edit.fields[edit.at] === field && edit.at < edit.fields.length - 1) moveTo(input, edit, edit.at + 1, time);
  return true;
}

function key(input: HTMLInputElement, event: KeyboardEvent, time: number, text: string | null): boolean | undefined {
  const edit = edits.get(input)!;
  if (event.type !== "keydown" || event.ctrlKey || event.metaKey) return undefined;
  if (edit.at < 0) {
    // An input that got its fields while it had the focus has none in them yet.
    if (event.key !== "Tab" || event.shiftKey || event.altKey) return undefined;
    light(edit, 0);
    return true;
  }
  const last = edit.fields.length;
  const pickable = !input.readOnly && hasLayout(edit.picker);
  if (event.altKey) {
    if (event.key !== "ArrowDown" || !pickable) return undefined;
    openDatePicker(input, time);
    return true;
  }
  if (event.key === "Tab") {
    const next = edit.at + (event.shiftKey ? -1 : 1);
    if (next < 0 || next > (pickable ? last : last - 1)) return undefined;
    moveTo(input, edit, next, time);
    return true;
  }
  if (pickable && (event.key === " " || event.key === "F4" || event.key === "Enter" && edit.at === last)) {
    openDatePicker(input, time);
    return true;
  }
  const field = edit.fields[edit.at];
  if (field === undefined) return undefined;
  if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    const next = edit.at + (event.key === "ArrowRight" ? 1 : -1);
    if (next < 0 || next >= last) return undefined;
    moveTo(input, edit, next, time);
    return true;
  }
  if (input.readOnly) return undefined;
  if (event.key === "ArrowUp" || event.key === "ArrowDown") {
    step(edit, field, event.key === "ArrowUp");
  } else if (event.key === "Backspace" || event.key === "Delete") {
    field.typed = "";
    field.value = undefined;
  } else return text === null || text === " " ? undefined : type(input, edit, field, text, time) || undefined;
  show(field, edit.language);
  changed(input, edit, time);
  return true;
}

inputControl(["date", "time", "month", "week", "datetime-local"], {
  watches: new Set(["min", "max", "step", "value", "type", "disabled", "readonly"]),
  build, sync, key,
  dropped(input) {
    closePopup(input);
    edits.delete(input);
  },
  focused(input, backwards) {
    const edit = edits.get(input)!;
    light(edit, backwards ? input.readOnly || !hasLayout(edit.picker) ? edit.fields.length - 1 : edit.fields.length : 0);
  },
  leaving(input, time) {
    closePopup(input);
    moveTo(input, edits.get(input)!, -1, time);
  },
  pressed(input, chain, time) {
    const edit = edits.get(input)!;
    if (disabledControl(input)) return;
    const at = edit.fields.findIndex(field => chain.includes(field.element));
    if (at >= 0) moveTo(input, edit, at, time);
    else if (chain.includes(edit.picker) && !input.readOnly) {
      moveTo(input, edit, edit.fields.length, time);
      openDatePicker(input, time);
    }
  },
  open: openDatePicker,
});
