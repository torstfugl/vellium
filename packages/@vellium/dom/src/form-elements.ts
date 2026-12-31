// SPDX-License-Identifier: MIT
// The form elements beside the controls of document.ts, and the members of
// those controls that need neither the engine nor the user's input.

import { DOMTokenList, HTMLCollection, NodeList } from "./collections.js";
import {
  defineElementInterface, disabledControl, knownDescendants, formControls, formFor, HTMLButtonElement, HTMLElement, HTMLFormElement, HTMLInputElement,
  HTMLLabelElement, HTMLOptionElement, HTMLSelectElement, HTMLTextAreaElement, implementsNode, labelable, reflect, resetControl, textControl,
  selectRange, textOf,
} from "./document.js";
import { hasTransientActivation } from "./activation.js";
import "./color-input.js";
import "./file-input.js";
import { DOMException } from "./events.js";
import { followAttributes } from "./gauges.js";
import { constrain, lengthLimit } from "./form-validation.js";
import { reflectClamped } from "./html-elements.js";
import { controlOf } from "./input-controls.js";
import type { HTMLDataListElement } from "./html-elements.js";
import { dataListOf, openSuggestions } from "./suggestions.js";
import { around, isDateType, isNumeric, plusSteps, stepsOf, toNumber, toText } from "./input-values.js";

/** Adds the members of `source`, a class that no element has, to the prototype of a type. */
function extend(type: typeof HTMLElement, source: Function): void {
  for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(source.prototype))) {
    if (name !== "constructor") Object.defineProperty(type.prototype, name, { ...descriptor, enumerable: true });
  }
}

const labelLists = new WeakMap<HTMLElement, NodeList<HTMLLabelElement>>();
class Labelled extends HTMLElement {
  get labels(): NodeList<HTMLLabelElement> | null {
    if (!labelable(this)) return null;
    let labels = labelLists.get(this);
    if (labels === undefined) {
      labelLists.set(this, labels = new NodeList(() => [...knownDescendants(this.getRootNode())].filter(
        (node): node is HTMLLabelElement => implementsNode(node, HTMLLabelElement) && node.control === this)));
    }
    return labels;
  }
}
/** The labels of a control, or null for one that can have none. */
export const labelsOf = (control: HTMLElement): NodeList<HTMLLabelElement> | null =>
  (Object.getOwnPropertyDescriptor(Labelled.prototype, "labels")!.get as () => NodeList<HTMLLabelElement> | null).call(control);

const fieldsetLists = new WeakMap<HTMLElement, HTMLCollection<HTMLElement>>();
export class HTMLFieldSetElement extends HTMLElement {
  get form(): HTMLFormElement | null { return formFor(this); }
  get type(): string { return "fieldset"; }
  get elements(): HTMLCollection<HTMLElement> {
    let list = fieldsetLists.get(this);
    if (list === undefined) fieldsetLists.set(this, list = new HTMLCollection(() => formControls(this)));
    return list;
  }
}
reflect(HTMLFieldSetElement.prototype, { name: "name" });
reflect(HTMLFieldSetElement.prototype, { disabled: "disabled" }, true);
defineElementInterface(HTMLFieldSetElement, "fieldset");

export class HTMLOutputElement extends HTMLElement {
  /** What a reset brings back, once the value was set. */
  #default: string | null = null;
  #for?: DOMTokenList;
  get htmlFor(): DOMTokenList {
    return this.#for ??= new DOMTokenList({ read: () => this.getAttribute("for"), write: value => this.setAttribute("for", value) });
  }
  // [PutForwards=value]
  set htmlFor(value: string) { this.htmlFor.value = value; }
  get form(): HTMLFormElement | null { return formFor(this); }
  get type(): string { return "output"; }
  get defaultValue(): string { return this.#default ?? this.textContent ?? ""; }
  set defaultValue(value: string) {
    if (this.#default === null) this.textContent = String(value);
    else this.#default = String(value);
  }
  get value(): string { return this.textContent ?? ""; }
  set value(value: string) {
    this.#default = this.defaultValue;
    this.textContent = String(value);
  }
  [resetControl](): void {
    this.textContent = this.defaultValue;
    this.#default = null;
  }
}
reflect(HTMLOutputElement.prototype, { name: "name" });
defineElementInterface(HTMLOutputElement, "output");

function finite(value: unknown): number {
  const number = Number(value);
  if (!Number.isFinite(number)) throw new TypeError("The provided double value is non-finite.");
  return number;
}
/** The number that an attribute starts with, by the HTML rules for floating-point numbers. */
function floatAttribute(element: HTMLElement, name: string): number | null {
  const text = element.getAttribute(name)?.match(/^[\t\n\f\r ]*([+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?)/i)?.[1];
  const number = text === undefined ? NaN : Number(text);
  return Number.isFinite(number) ? number : null;
}

export class HTMLProgressElement extends HTMLElement {
  get max(): number {
    const max = floatAttribute(this, "max");
    return max !== null && max > 0 ? max : 1;
  }
  set max(value: number) {
    value = finite(value);
    if (value > 0) this.setAttribute("max", String(value));
  }
  get value(): number { return Math.min(Math.max(floatAttribute(this, "value") ?? 0, 0), this.max); }
  set value(value: number) { this.setAttribute("value", String(finite(value))); }
  get position(): number { return this.hasAttribute("value") ? this.value / this.max : -1; }
}
defineElementInterface(HTMLProgressElement, "progress");
followAttributes(HTMLProgressElement.prototype);

export class HTMLMeterElement extends HTMLElement {
  #between(name: string, fallback: number, low: number, high: number): number {
    return Math.min(Math.max(floatAttribute(this, name) ?? fallback, low), high);
  }
  get min(): number { return floatAttribute(this, "min") ?? 0; }
  set min(value: number) { this.setAttribute("min", String(finite(value))); }
  get max(): number { return Math.max(floatAttribute(this, "max") ?? Math.max(1, this.min), this.min); }
  set max(value: number) { this.setAttribute("max", String(finite(value))); }
  get value(): number { return this.#between("value", 0, this.min, this.max); }
  set value(value: number) { this.setAttribute("value", String(finite(value))); }
  get low(): number { return this.#between("low", this.min, this.min, this.max); }
  set low(value: number) { this.setAttribute("low", String(finite(value))); }
  get high(): number { return this.#between("high", this.max, this.low, this.max); }
  set high(value: number) { this.setAttribute("high", String(finite(value))); }
  get optimum(): number { return this.#between("optimum", (this.min + this.max) / 2, this.min, this.max); }
  set optimum(value: number) { this.setAttribute("optimum", String(finite(value))); }
}
defineElementInterface(HTMLMeterElement, "meter");
followAttributes(HTMLMeterElement.prototype);

constrain(HTMLFieldSetElement, HTMLOutputElement);
for (const type of [HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLButtonElement, HTMLOutputElement, HTMLProgressElement, HTMLMeterElement]) {
  extend(type, Labelled);
}

function readLength(element: HTMLElement, name: string): number { return lengthLimit(element, name) ?? -1; }
function writeLength(element: HTMLElement, name: string, value: unknown): void {
  const length = Number(value) | 0;
  if (length < 0) throw new DOMException(`The value provided (${length}) is negative.`, "IndexSizeError");
  const other = readLength(element, name === "maxlength" ? "minlength" : "maxlength");
  if (other >= 0 && (name === "maxlength" ? length < other : length > other)) {
    throw new DOMException(`The ${name} provided (${length}) conflicts with the other limit (${other}).`, "IndexSizeError");
  }
  element.setAttribute(name, String(length));
}
class Lengths extends HTMLElement {
  get maxLength(): number { return readLength(this, "maxlength"); }
  set maxLength(value: number) { writeLength(this, "maxlength", value); }
  get minLength(): number { return readLength(this, "minlength"); }
  set minLength(value: number) { writeLength(this, "minlength", value); }
}

type TextControl = HTMLInputElement | HTMLTextAreaElement;
class RangeText extends HTMLElement {
  setRangeText(replacement: string, start?: number, end?: number, mode = "preserve"): void {
    if (arguments.length === 0) throw new TypeError("setRangeText requires a replacement");
    if (arguments.length === 2) throw new TypeError("setRangeText requires both start and end");
    const control = this as unknown as TextControl;
    let selectionStart = control.selectionStart, selectionEnd = control.selectionEnd;
    if (selectionStart === null || selectionEnd === null) throw new DOMException("The input element's type does not support selection.", "InvalidStateError");
    mode = String(mode);
    if (!["preserve", "select", "start", "end"].includes(mode)) throw new TypeError(`The provided value '${mode}' is not a valid enum value of type SelectionMode.`);
    const text = textOf(control), inserted = String(replacement);
    let from = start === undefined ? selectionStart : Number(start) >>> 0, to = end === undefined ? selectionEnd : Number(end) >>> 0;
    if (from > to) throw new DOMException("The provided start value is larger than the provided end value.", "IndexSizeError");
    from = Math.min(from, text.length);
    to = Math.min(to, text.length);
    const { selectionDirection } = control;
    control.value = text.slice(0, from) + inserted + text.slice(to);
    const newEnd = from + inserted.length;
    if (mode === "select") [selectionStart, selectionEnd] = [from, newEnd];
    else if (mode === "start") selectionStart = selectionEnd = from;
    else if (mode === "end") selectionStart = selectionEnd = newEnd;
    else {
      const delta = inserted.length - (to - from);
      selectionStart = selectionStart > to ? selectionStart + delta : selectionStart > from ? from : selectionStart;
      selectionEnd = selectionEnd > to ? selectionEnd + delta : selectionEnd > from ? newEnd : selectionEnd;
    }
    selectRange(control, selectionStart, selectionEnd, selectionDirection ?? undefined);
  }
}
for (const type of [HTMLInputElement, HTMLTextAreaElement]) {
  extend(type, Lengths);
  extend(type, RangeText);
}

class TextAreaMembers extends HTMLElement {
  get textLength(): number { return (this as unknown as HTMLTextAreaElement).value.length; }
}
extend(HTMLTextAreaElement, TextAreaMembers);

/** An unsigned long that is never 0. */
function reflectPositive(type: typeof HTMLElement, name: string, fallback: number, zeroThrows: boolean): void {
  reflectClamped(type.prototype, name, name, fallback, 1, 0x7fff_ffff);
  const descriptor = Object.getOwnPropertyDescriptor(type.prototype, name)!;
  Object.defineProperty(type.prototype, name, {
    ...descriptor,
    get(this: HTMLElement) { return Number(this.getAttribute(name)?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1]) === 0 ? fallback : descriptor.get!.call(this); },
    set(this: HTMLElement, value: unknown) {
      if (Number(value) >>> 0 === 0 && zeroThrows) throw new DOMException("The value provided is 0, which is an invalid size.", "IndexSizeError");
      descriptor.set!.call(this, Number(value) >>> 0 || fallback);
    },
  });
}
reflectPositive(HTMLTextAreaElement, "cols", 20, false);
reflectPositive(HTMLTextAreaElement, "rows", 2, false);
reflectPositive(HTMLInputElement, "size", 20, true);
reflect(HTMLFormElement.prototype, { noValidate: "novalidate" }, true);
for (const type of [HTMLInputElement, HTMLButtonElement]) reflect(type.prototype, { formNoValidate: "formnovalidate" }, true);

const invalidState = (message: string) => new DOMException(message, "InvalidStateError");

class InputMembers extends HTMLElement {
  get valueAsNumber(): number {
    const { type, value } = this as unknown as HTMLInputElement;
    return isNumeric(type) ? toNumber(type, value) ?? NaN : NaN;
  }
  set valueAsNumber(value: number) {
    const input = this as unknown as HTMLInputElement;
    value = Number(value);
    if (value === Infinity || value === -Infinity) throw new TypeError("The value provided is infinite.");
    if (!isNumeric(input.type)) throw invalidState("This input element does not support Number values.");
    input.value = Number.isNaN(value) ? "" : toText(input.type, input.type === "time" ? Math.floor(value) : isDateType(input.type) ? Math.round(value) : value, inputSteps(input));
  }

  get valueAsDate(): Date | null {
    const { type } = this as unknown as HTMLInputElement;
    if (!isDateType(type) || type === "datetime-local") return null;
    const value = this.valueAsNumber;
    return Number.isNaN(value) ? null : new Date(type === "month" ? Date.UTC(1970, value, 1) : value);
  }
  set valueAsDate(value: Date | null) {
    const input = this as unknown as HTMLInputElement;
    if (value !== null && Object.prototype.toString.call(value) !== "[object Date]") throw new TypeError("The provided value is not a Date.");
    const { type } = input;
    if (!isDateType(type) || type === "datetime-local") throw invalidState("This input element does not support Date values.");
    if (value === null || Number.isNaN(value.getTime())) { input.value = ""; return; }
    let time = value.getTime();
    if (type === "month") time = (value.getUTCFullYear() - 1970) * 12 + value.getUTCMonth();
    input.value = toText(type, time, inputSteps(input));
  }

  get list(): HTMLDataListElement | null { return dataListOf(this as unknown as HTMLInputElement); }

  showPicker(): void {
    const input = this as unknown as HTMLInputElement;
    if (input.disabled || disabledControl(input) || input.readOnly && isDateType(input.type)) {
      throw invalidState("Failed to execute 'showPicker' on 'HTMLInputElement': HTMLInputElement::showPicker() cannot be used on immutable controls.");
    }
    if (!hasTransientActivation(input.ownerDocument)) {
      throw new DOMException("Failed to execute 'showPicker' on 'HTMLInputElement': HTMLInputElement::showPicker() requires a user gesture.", "NotAllowedError");
    }
    if (!input.isConnected) return;
    if (dataListOf(input) !== null && textControl(input)) openSuggestions(input);
    else controlOf(input)?.open?.(input);
  }

  stepUp(count = 1): void { stepBy(this as unknown as HTMLInputElement, Number(count) | 0); }
  stepDown(count = 1): void { stepBy(this as unknown as HTMLInputElement, -(Number(count) | 0)); }
}
extend(HTMLInputElement, InputMembers);

function inputSteps(input: HTMLInputElement): ReturnType<typeof stepsOf> {
  const [step, min, value] = ["step", "min", "value"].map(name => input.getAttribute(name));
  return stepsOf(input.type, { step, min, value });
}

function stepBy(input: HTMLInputElement, count: number): void {
  const { type } = input;
  const attribute = (name: string) => input.getAttribute(name);
  if (!isNumeric(type)) throw invalidState("This form element is not steppable.");
  const steps = inputSteps(input);
  if (steps === null) throw invalidState("This form element does not have an allowed value step.");
  const range = type === "range";
  const min = toNumber(type, attribute("min")) ?? (range ? 0 : type === "time" ? 0 : -Infinity);
  let max = toNumber(type, attribute("max")) ?? (range ? 100 : type === "time" ? 86_399_999 : Infinity);
  if (range) max = Math.max(min, max);
  if (min > max) return;
  const before = toNumber(type, input.value) ?? 0;
  const [below, above] = around(before, steps);
  // A value between two steps goes to the next one first, which counts as a step.
  let value = before;
  if (below !== above && count !== 0) {
    value = count > 0 ? above : below;
    count -= Math.sign(count);
  }
  value = plusSteps(value, steps.step, count);
  if (value < min) value = around(min, steps)[1];
  if (value > max) value = around(max, steps)[0];
  if (input.value !== "" && (count > 0 ? value < before : count < 0 && value > before)) return;
  input.value = toText(type, value, steps);
}
