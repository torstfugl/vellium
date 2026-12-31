// SPDX-License-Identifier: MIT
// Constraint validation: ValidityState, checkValidity(), the `invalid` event
// and what a form does before it submits. The rules and the texts are those of
// Chromium in English.
//
// The engine matches :valid, :invalid and their like. It takes a control for
// valid until it is told otherwise, so a page only pays for the controls with
// a constraint. Those are looked at again before the engine is asked for
// something, once for all that changed.

import { isFormAssociated } from "./custom-elements.js";
import {
  associationHooks, disabledControl, Document, Element, exposeInterface, focusable, formControls, formFor, formHooks, HTMLButtonElement, HTMLElement, HTMLFormElement,
  HTMLInputElement, HTMLSelectElement, HTMLTextAreaElement, implementsNode, noteControl, stateOn, textOf,
} from "./document.js";
import { dispatchTrustedEvent, Event } from "./events.js";
import { partlyFilled } from "./date-fields.js";
import { syncControl } from "./input-controls.js";
import { around, describe, isDateType, isNumeric, stepsOf, toNumber, toText } from "./input-values.js";
import { webInterfaces } from "./interfaces.js";
import { ElementState } from "./journal.js";
import { shared } from "./related-realms.js";
import { hideValidationBubble, showValidationBubble } from "./validation-bubble.js";

const flagNames = ["valueMissing", "typeMismatch", "patternMismatch", "tooLong", "tooShort", "rangeUnderflow", "rangeOverflow", "stepMismatch",
  "badInput", "customError"] as const;
export type ValidityFlag = typeof flagNames[number];
type Failures = Set<ValidityFlag>;

type ValidationState = {
  custom: string;
  /** What the user typed last, and no script has changed since, can be too long or too short. */
  edited: boolean;
  /** The user has been at the control or tried to submit, so :user-invalid can match. */
  touched: boolean;
  /** The state bits that the engine has. */
  bits: number;
  /** The form and fieldsets that count this control as invalid. */
  owners: readonly Element[];
};
const states = shared("validation.states", () => new WeakMap<Element, ValidationState>());
/** How many invalid controls a form or a fieldset has. */
const counts = shared("validation.counts", () => new WeakMap<Element, number>());
const pending = shared("validation.pending", () => new WeakMap<Document, Set<Element>>());
/** Whether some page of these realms has required radio buttons, which look at their whole group. */
const made = shared("validation.made", () => ({ requiredRadios: false }));

/** What a form-associated custom element told through its ElementInternals. */
export type CustomValidity = { flags: Failures; message: string; anchor: HTMLElement | null };
export const customValidities = shared("validation.customValidities", () => new WeakMap<Element, CustomValidity>());

const attributes = new Set(["required", "pattern", "min", "max", "step", "minlength", "maxlength"]);
const checkedTypes = new Set(["email", "url", "number", "date", "month", "week", "time", "datetime-local"]);
const patternTypes = new Set(["text", "search", "url", "tel", "email", "password"]);
const textTypes = new Set([...patternTypes, "number", "date", "month", "week", "time", "datetime-local"]);

function stateFor(control: Element): ValidationState {
  let state = states.get(control);
  if (state === undefined) states.set(control, state = { custom: "", edited: false, touched: false, bits: 0, owners: [] });
  return state;
}

/** Has the control looked at again before the engine next hears from the page. */
function recheck(control: Element): void {
  stateFor(control);
  let controls = pending.get(control.ownerDocument);
  if (controls === undefined) pending.set(control.ownerDocument, controls = new Set());
  controls.add(control);
}
function changed(control: Element): void { if (states.has(control)) recheck(control); }

function radioChanged(input: HTMLInputElement): void {
  if (!made.requiredRadios) return;
  for (const each of input.radioGroup()) recheck(each);
}

function inDataList(control: Element): boolean {
  for (let parent = control.parentElement; parent !== null; parent = parent.parentElement) if (parent.localName === "datalist") return true;
  return false;
}

export function willValidate(control: Element): boolean {
  if (implementsNode(control, HTMLInputElement)) {
    if (["hidden", "button", "reset", "image"].includes(control.type) || control.readOnly) return false;
  } else if (implementsNode(control, HTMLButtonElement)) {
    if (control.type !== "submit") return false;
  } else if (implementsNode(control, HTMLTextAreaElement)) {
    if (control.readOnly) return false;
  } else if (!implementsNode(control, HTMLSelectElement)) {
    if (!customValidities.has(control) || control.hasAttribute("readonly")) return false;
  }
  return !disabledControl(control) && !inDataList(control);
}

const emailLocal = /^[\w.!#$%&'*+\/=?^`{|}~-]+$/;
const emailDomain = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/i;
/** The domain with its letters as a browser sends them. */
function asciiDomain(domain: string): string {
  if (/^[\0-\x7f]*$/.test(domain)) return domain;
  const URL = (globalThis as { URL?: new (url: string) => { hostname: string } }).URL;
  try { return URL === undefined ? domain : new URL("http://" + domain).hostname; } catch { return domain; }
}
const emails = (input: HTMLInputElement) => input.multiple ? input.value.split(",").map(part => part.trim()) : [input.value];

/** What is wrong with an address, or null. */
function emailProblem(address: string): string | null {
  if (address === "") return "Please enter a non-empty email address.";
  const at = address.indexOf("@");
  if (at < 0) return `Please include an '@' in the email address. '${address}' is missing an '@'.`;
  const [local, domain] = [address.slice(0, at), address.slice(at + 1)];
  if (local === "") return `Please enter a part followed by '@'. '${address}' is incomplete.`;
  if (domain === "") return `Please enter a part following '@'. '${address}' is incomplete.`;
  const ascii = asciiDomain(domain);
  if (emailLocal.test(local) && emailDomain.test(ascii)) return null;
  const strange = [...local].find(character => !emailLocal.test(character));
  if (strange !== undefined) return `A part followed by '@' should not contain the symbol '${strange}'.`;
  const odd = [...ascii].find(character => !/[a-z0-9.-]/i.test(character));
  if (odd !== undefined) return `A part following '@' should not contain the symbol '${odd}'.`;
  if (/^\.|\.\.|\.$/.test(ascii)) return `'.' is used at a wrong position in '${ascii}'.`;
  return "Please enter an email address.";
}

function validURL(text: string): boolean {
  const URL = (globalThis as { URL?: new (url: string) => unknown }).URL;
  if (URL === undefined) return true;
  try { new URL(text); return true; } catch { return false; }
}

const patterns = new Map<string, RegExp | null>();
function patternOf(source: string): RegExp | null {
  let pattern = patterns.get(source);
  if (pattern === undefined) {
    try {
      // The source is a pattern by itself, so that `a)(b` is not one.
      new RegExp(source, "v");
      pattern = new RegExp(`^(?:${source})$`, "v");
    } catch { pattern = null; }
    patterns.set(source, pattern);
  }
  return pattern;
}

export function lengthLimit(control: Element, name: string): number | null {
  const digits = control.getAttribute(name)?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1];
  return digits === undefined || Number(digits) > 0x7fff_ffff ? null : Number(digits);
}

type Numeric = { value: number; min: number | null; max: number | null; steps: ReturnType<typeof stepsOf> };
function numericOf(input: HTMLInputElement): Numeric | null {
  const { type } = input;
  const value = isNumeric(type) ? toNumber(type, input.value) : null;
  if (value === null) return null;
  const [min, max, step] = ["min", "max", "step"].map(name => input.getAttribute(name));
  let [least, most] = [toNumber(type, min), toNumber(type, max)];
  if (type === "range") {
    least ??= 0;
    most = Math.max(least, most ?? 100);
  }
  if (type === "time") most ??= 86_399_999;
  return {
    value, min: least, max: most,
    steps: stepsOf(type, { step, min, value: input.getAttribute("value") }),
  };
}
/** Times can go past midnight, from a later `min` to an earlier `max`. */
const reversed = (type: string, { min, max }: Numeric) => type === "time" && min !== null && max !== null && max < min;

/** An option without a value at the start of a list says that nothing is chosen. */
function nothingChosen(select: HTMLSelectElement): boolean {
  const { selectedIndex } = select;
  if (selectedIndex !== 0 || select.multiple || select.size > 1) return selectedIndex < 0;
  const [first] = select.options;
  return first.parentElement === select && first.value === "";
}

export function failuresOf(control: Element): Failures {
  const failures: Failures = new Set(customValidities.get(control)?.flags);
  if (states.get(control)?.custom) failures.add("customError");
  const fail = (flag: ValidityFlag, failed: boolean) => { if (failed) failures.add(flag); };
  const text = implementsNode(control, HTMLTextAreaElement) || implementsNode(control, HTMLInputElement) && patternTypes.has(control.type);
  if (text) {
    const { value } = control;
    if (states.get(control)?.edited && value !== "") {
      const [least, most] = [lengthLimit(control, "minlength"), lengthLimit(control, "maxlength")];
      fail("tooLong", most !== null && value.length > most);
      fail("tooShort", least !== null && value.length < least);
    }
  }
  if (implementsNode(control, HTMLTextAreaElement)) {
    fail("valueMissing", control.hasAttribute("required") && !control.readOnly && !disabledControl(control) && control.value === "");
  } else if (implementsNode(control, HTMLSelectElement)) {
    fail("valueMissing", control.hasAttribute("required") && nothingChosen(control));
  } else if (implementsNode(control, HTMLInputElement)) {
    const { type, value } = control;
    const required = control.hasAttribute("required");
    if (textTypes.has(type)) {
      fail("valueMissing", required && value === "" && !control.readOnly && !disabledControl(control));
      fail("badInput", value === "" && (textOf(control) !== "" || partlyFilled(control)));
    } else if (type === "checkbox") fail("valueMissing", required && !control.checked);
    else if (type === "file") fail("valueMissing", required && value === "");
    else if (type === "radio") {
      const group = [control, ...control.radioGroup()];
      fail("valueMissing", control.name !== "" && group.some(each => each.hasAttribute("required")) && !group.some(each => each.checked));
    }
    if (value !== "") {
      if (type === "email") fail("typeMismatch", emails(control).some(address => emailProblem(address) !== null));
      if (type === "url") fail("typeMismatch", !validURL(value));
      const source = patternTypes.has(type) ? control.getAttribute("pattern") : null;
      const pattern = source === null ? null : patternOf(source);
      if (pattern !== null) {
        const values = type === "email" ? emails(control) : [value];
        fail("patternMismatch", values.some(each => !pattern.test(each)));
      }
    }
    const numeric = numericOf(control);
    if (numeric !== null) {
      const { min, max, steps } = numeric;
      const under = min !== null && numeric.value < min, over = max !== null && numeric.value > max;
      const outside = reversed(type, numeric);
      fail("rangeUnderflow", outside ? under && over : under);
      fail("rangeOverflow", outside ? under && over : over);
      if (steps !== null) {
        const [below, above] = around(numeric.value, steps);
        fail("stepMismatch", below !== above);
      }
    }
  }
  return failures;
}

const characters = (count: number) => `${count} character${count === 1 ? "" : "s"}`;

function messageOf(control: Element): string {
  if (!willValidate(control)) return "";
  const own = states.get(control)?.custom;
  if (own) return own;
  const failures = failuresOf(control);
  if (failures.size === 0) return "";
  const custom = customValidities.get(control);
  if (custom !== undefined) return custom.message;
  // As in Chromium, what cannot be read counts before what is missing.
  if (failures.has("badInput")) {
    return isDateType((control as HTMLInputElement).type) ? "Please enter a valid value. The field is incomplete or has an invalid date." : "Please enter a number.";
  }
  if (failures.has("valueMissing")) {
    if (implementsNode(control, HTMLSelectElement)) return "Please select an item in the list.";
    switch ((control as HTMLInputElement).type) {
      case "checkbox": return "Please check this box if you want to proceed.";
      case "radio": return "Please select one of these options.";
      case "file": return (control as HTMLInputElement).multiple ? "Please select one or more files." : "Please select a file.";
      default: return "Please fill out this field.";
    }
  }
  const { value, type } = control as HTMLInputElement;
  if (failures.has("typeMismatch")) {
    if (type === "url") return "Please enter a URL.";
    return emails(control as HTMLInputElement).map(emailProblem).find(problem => problem !== null)!;
  }
  if (failures.has("patternMismatch")) return "Please match the requested format.";
  if (failures.has("tooLong")) {
    return `Please shorten this text to ${characters(lengthLimit(control, "maxlength")!)} or less (you are currently using ${characters(value.length)}).`;
  }
  if (failures.has("tooShort")) {
    return `Please lengthen this text to ${characters(lengthLimit(control, "minlength")!)} or more (you are currently using ${characters(value.length)}).`;
  }
  const numeric = numericOf(control as HTMLInputElement)!;
  const { min, max, steps } = numeric;
  const date = isDateType(type);
  // A `min` with seconds has all of them told.
  const told = steps !== null && min !== null && min % 60_000 !== 0 ? { ...steps, step: 1000 } : steps;
  const name = (number: number) => describe(type, number, told);
  if (failures.has("rangeUnderflow") || failures.has("rangeOverflow")) {
    if (min !== null && min === max) return `Value must be ${name(min)}.`;
    if (reversed(type, numeric)) return `Value must be between ${name(min!)} and ${name(max!)}.`;
    if (min !== null && max !== null && min > max) {
      return date ? `Minimum date (${name(min)}) must come before Maximum date (${name(max)}).`
        : `Minimum value (${name(min)}) must be less than the maximum value (${name(max)}).`;
    }
    if (failures.has("rangeUnderflow")) return `Value must be ${date ? `${name(min!)} or later` : `greater than or equal to ${name(min!)}`}.`;
    return `Value must be ${date ? `${name(max!)} or earlier` : `less than or equal to ${name(max!)}`}.`;
  }
  const [below, above] = around(numeric.value, steps!);
  // Dates begin with the year 1 and end with 275760, and times are within a day.
  const none = (value: number) => date && (type === "time" && value < 0 || toNumber(type, toText(type, value)) === null);
  if (max !== null && above > max || none(above)) return `Please enter a valid value. The nearest valid value is ${name(below)}.`;
  if (none(below)) return `Please enter a valid value. The nearest valid value is ${name(above)}.`;
  return `Please enter a valid value. The two nearest valid values are ${name(below)} and ${name(above)}.`;
}

function count(owner: Element, by: 1 | -1): void {
  const before = counts.get(owner) ?? 0;
  counts.set(owner, before + by);
  if (before === 0 || before + by === 0) stateOn(owner, ElementState.Invalid, before === 0);
}

/** Tells the engine what a control is now. */
function publish(control: Element): void {
  const state = stateFor(control);
  const failures = failuresOf(control);
  const invalid = failures.size !== 0 && willValidate(control);
  const bits = (invalid ? ElementState.Invalid : 0) | (state.touched ? ElementState.Touched : 0) |
    (failures.has("rangeUnderflow") || failures.has("rangeOverflow") ? ElementState.OutOfRange : 0);
  for (const bit of [ElementState.Invalid, ElementState.OutOfRange, ElementState.Touched]) {
    if ((bits ^ state.bits) & bit) stateOn(control, bit, (bits & bit) !== 0);
  }
  state.bits = bits;
  const owners: Element[] = [];
  if (invalid) {
    const form = formFor(control as HTMLElement);
    if (form !== null) owners.push(form);
    for (let parent = control.parentElement; parent !== null; parent = parent.parentElement) if (parent.localName === "fieldset") owners.push(parent);
    // Moving it later changes whose it is.
    noteControl(control);
  }
  for (const owner of state.owners) if (!owners.includes(owner)) count(owner, -1);
  for (const owner of owners) if (!state.owners.includes(owner)) count(owner, 1);
  state.owners = owners;
}

/** Fires `invalid` at each invalid control, and returns those that no listener took care of. */
function check(controls: readonly Element[]): { valid: boolean; unhandled: Element[] } {
  const invalid = controls.filter(control => willValidate(control) && failuresOf(control).size !== 0);
  const unhandled = invalid.filter(control => dispatchTrustedEvent(control, new Event("invalid", { cancelable: true })));
  return { valid: invalid.length === 0, unhandled };
}

/** Puts the focus on the first of them, with its message. */
function show(unhandled: readonly Element[]): void {
  const at = (control: Element) => customValidities.get(control)?.anchor ?? control as HTMLElement;
  const control = unhandled.find(each => each.isConnected && focusable(at(each)));
  if (control === undefined) return;
  const anchor = at(control);
  anchor.focus({ preventScroll: true });
  (anchor as HTMLElement & { scrollIntoView?(options: object): void }).scrollIntoView?.({ block: "nearest", inline: "nearest" });
  const message = messageOf(control);
  const title = failuresOf(control).has("patternMismatch") ? control.getAttribute("title") ?? "" : "";
  if (message !== "") showValidationBubble(anchor, message, title);
}

function report(controls: readonly Element[]): boolean {
  hideValidationBubble();
  const { valid, unhandled } = check(controls);
  show(unhandled);
  return valid;
}

Object.assign(formHooks, {
  attributeChanged(control: Element, name: string): void {
    if (implementsNode(control, HTMLElement) && control.localName === "fieldset") {
      for (const each of formControls(control)) {
        changed(each);
        if (implementsNode(each, HTMLInputElement)) syncControl(each, "disabled");
        if (isFormAssociated(each)) associationHooks.check(each);
      }
      return;
    }
    if (name === "required" && implementsNode(control, HTMLInputElement) && control.type === "radio") made.requiredRadios = true;
    if (attributes.has(name) || name === "type" && checkedTypes.has((control as HTMLInputElement).type)) recheck(control);
    else changed(control);
    if (implementsNode(control, HTMLInputElement) && control.type === "radio") radioChanged(control);
  },
  changed(control: Element, edited?: boolean): void {
    if (implementsNode(control, HTMLInputElement) && control.type === "radio") radioChanged(control);
    const state = states.get(control);
    if (state === undefined) return;
    if (edited !== undefined) state.edited = edited;
    recheck(control);
  },
  moved: changed,
  parsed(control: Element): void {
    for (const name of [...attributes, "type"]) if (control.hasAttribute(name)) formHooks.attributeChanged(control, name);
  },
  touched(control: Element, touched: boolean): void {
    if (!touched && !states.has(control)) return;
    stateFor(control).touched = touched;
    recheck(control);
  },
  settle(document: Document): void {
    const controls = pending.get(document);
    if (controls === undefined) return;
    pending.delete(document);
    for (const control of controls) if (control.ownerDocument === document) publish(control);
  },
  canSubmit(form: HTMLFormElement, submitter: HTMLElement | null): boolean {
    if (form.hasAttribute("novalidate") || submitter?.hasAttribute("formnovalidate")) return true;
    const controls = formControls(form).filter(willValidate);
    for (const control of controls) formHooks.touched(control, true);
    return report(controls);
  },
} satisfies Omit<typeof formHooks, "entries">);

const token = Symbol("ValidityState constructor");
const validities = new WeakMap<object, ValidityState>();

export class ValidityState {
  readonly #control: Element;
  constructor(check: symbol, control: Element) {
    if (check !== token) throw new TypeError("Illegal constructor");
    this.#control = control;
  }
  get valueMissing(): boolean { return failuresOf(this.#control).has("valueMissing"); }
  get typeMismatch(): boolean { return failuresOf(this.#control).has("typeMismatch"); }
  get patternMismatch(): boolean { return failuresOf(this.#control).has("patternMismatch"); }
  get tooLong(): boolean { return failuresOf(this.#control).has("tooLong"); }
  get tooShort(): boolean { return failuresOf(this.#control).has("tooShort"); }
  get rangeUnderflow(): boolean { return failuresOf(this.#control).has("rangeUnderflow"); }
  get rangeOverflow(): boolean { return failuresOf(this.#control).has("rangeOverflow"); }
  get stepMismatch(): boolean { return failuresOf(this.#control).has("stepMismatch"); }
  get badInput(): boolean { return failuresOf(this.#control).has("badInput"); }
  get customError(): boolean { return failuresOf(this.#control).has("customError"); }
  get valid(): boolean { return failuresOf(this.#control).size === 0; }
}
webInterfaces(ValidityState);
exposeInterface(ValidityState);

/** The members of every control that takes part. ElementInternals gives them for a custom element. */
export function validityOf(control: Element): ValidityState {
  let validity = validities.get(control);
  if (validity === undefined) validities.set(control, validity = new ValidityState(token, control));
  return validity;
}
export const validationMessage = messageOf;
export const checkValidity = (control: Element): boolean => check([control]).valid;
export const reportValidity = (control: Element): boolean => report([control]);
export function customValidityChanged(control: Element): void { recheck(control); }

class Members extends HTMLElement {
  get willValidate(): boolean { return willValidate(this); }
  get validity(): ValidityState { return validityOf(this); }
  get validationMessage(): string { return messageOf(this); }
  checkValidity(): boolean { return checkValidity(this); }
  reportValidity(): boolean { return reportValidity(this); }
  setCustomValidity(error: string): void {
    if (arguments.length === 0) throw new TypeError("setCustomValidity requires a message");
    stateFor(this).custom = String(error);
    recheck(this);
  }
}

/** Gives an element interface the constraint validation members. */
export function constrain(...types: (typeof HTMLElement)[]): void {
  const { constructor: _, ...members } = Object.getOwnPropertyDescriptors(Members.prototype);
  for (const descriptor of Object.values(members)) (descriptor as PropertyDescriptor).enumerable = true;
  for (const type of types) Object.defineProperties(type.prototype, members);
}
constrain(HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLButtonElement);

Object.defineProperties(HTMLFormElement.prototype, {
  checkValidity: {
    value: function checkValidity(this: HTMLFormElement) { return check(formControls(this)).valid; },
    configurable: true, enumerable: true, writable: true,
  },
  reportValidity: {
    value: function reportValidity(this: HTMLFormElement) { return report(formControls(this)); },
    configurable: true, enumerable: true, writable: true,
  },
});
