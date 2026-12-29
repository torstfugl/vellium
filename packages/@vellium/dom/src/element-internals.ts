// SPDX-License-Identifier: MIT
// ElementInternals: what a custom element is in a form, the states that
// :state() matches, and what it says of itself to assistive technology.

import type { NodeList } from "./collections.js";
import { definitionOf, enqueueFormCallback, isFormAssociated } from "./custom-elements.js";
import {
  associationHooks, disabledControl, Element, engineAttribute, exposeInterface, formFor, formHooks, HTMLElement, HTMLFormElement, implementsNode, nodeId,
  noteControl, shadowIncludingContains, ShadowRoot, shadowRootOf, stateOn,
} from "./document.js";
import type { HTMLLabelElement } from "./document.js";
import { DOMException } from "./events.js";
import type { DOMFile } from "./file-list.js";
import { labelsOf } from "./form-elements.js";
import {
  checkValidity, customValidities, customValidityChanged, reportValidity, validationMessage, validityOf, willValidate,
} from "./form-validation.js";
import type { ValidityFlag, ValidityState } from "./form-validation.js";
import { webInterfaces } from "./interfaces.js";
import { ElementState } from "./journal.js";
import { shared } from "./related-realms.js";

const token = Symbol("ElementInternals constructor");
type Value = string | DOMFile | [string, string | DOMFile][] | null;
/** What a form-associated element was last told, and what it submits. */
type Association = { form: HTMLFormElement | null; disabled: boolean; value: Value };
const associations = shared("internals.associations", () => new WeakMap<Element, Association>());
/** The elements that name a form by its id. */
const attached = shared("internals.attached", () => new WeakSet<Element>());
const members = shared("internals.members", () => new WeakMap<HTMLFormElement, Set<HTMLElement>>());

function associationOf(element: Element): Association {
  let association = associations.get(element);
  if (association === undefined) associations.set(element, association = { form: null, disabled: false, value: null });
  return association;
}

function check(element: HTMLElement): void {
  const known = associations.has(element);
  const association = associationOf(element);
  if (!known) {
    stateOn(element, ElementState.FormAssociated, true);
    noteControl(element);
  }
  const form = formFor(element);
  if (form !== association.form) {
    if (association.form !== null) members.get(association.form)?.delete(element);
    if (form !== null) {
      const list = members.get(form) ?? new Set();
      members.set(form, list.add(element));
    }
    association.form = form;
    enqueueFormCallback(element, "formAssociatedCallback", [form]);
  }
  const disabled = disabledControl(element);
  if (disabled !== association.disabled) {
    association.disabled = disabled;
    stateOn(element, ElementState.Disabled, disabled);
    enqueueFormCallback(element, "formDisabledCallback", [disabled]);
  }
  if (customValidities.has(element)) customValidityChanged(element);
}

Object.assign(associationHooks, {
  check,
  formRemoved(form: HTMLFormElement): void { for (const element of [...members.get(form) ?? []]) check(element); },
  reset(element: HTMLElement): void { enqueueFormCallback(element, "formResetCallback", []); },
} satisfies typeof associationHooks);

formHooks.entries = control => {
  const value = associations.get(control)?.value ?? null;
  if (value === null) return [];
  if (Array.isArray(value)) return value;
  const name = control.getAttribute("name");
  return name ? [[name, value]] : [];
};

let addStates: (element: Element) => CustomStateSet;

export class CustomStateSet implements Iterable<string> {
  readonly #element: Element;
  readonly #states = new Set<string>();
  constructor(check: symbol, element: Element) {
    if (check !== token) throw new TypeError("Illegal constructor");
    this.#element = element;
  }
  static { addStates = element => new CustomStateSet(token, element); }

  /** Only a name can be in a selector. */
  #publish(): void {
    const names = [...this.#states].filter(state => state !== "" && !/\s/.test(state));
    engineAttribute(this.#element, "-vellium-states", names.length === 0 ? null : names.join(" "));
  }
  get size(): number { return this.#states.size; }
  /** Returns nothing, as in Chromium. */
  add(state: string): void {
    if (arguments.length === 0) throw new TypeError("add requires a state");
    state = String(state);
    if (this.#states.has(state)) return;
    this.#states.add(state);
    this.#publish();
  }
  delete(state: string): boolean {
    const removed = this.#states.delete(String(state));
    if (removed) this.#publish();
    return removed;
  }
  clear(): void {
    if (this.#states.size === 0) return;
    this.#states.clear();
    this.#publish();
  }
  has(state: string): boolean { return this.#states.has(String(state)); }
  keys(): SetIterator<string> { return this.#states.keys(); }
  values(): SetIterator<string> { return this.#states.values(); }
  entries(): SetIterator<[string, string]> { return this.#states.entries(); }
  forEach(callback: (value: string, key: string, states: CustomStateSet) => void, receiver?: unknown): void {
    this.#states.forEach(state => callback.call(receiver, state, state, this));
  }
  declare [Symbol.iterator]: () => SetIterator<string>;
}

const flags: readonly ValidityFlag[] = ["valueMissing", "typeMismatch", "patternMismatch", "tooLong", "tooShort", "rangeUnderflow", "rangeOverflow",
  "stepMismatch", "badInput", "customError"];

/** The ARIA properties that take text. Those that take elements are not there. */
const ariaNames = ["Atomic", "AutoComplete", "BrailleLabel", "BrailleRoleDescription", "Busy", "Checked", "ColCount", "ColIndex", "ColIndexText",
  "ColSpan", "Current", "Description", "Disabled", "Expanded", "HasPopup", "Hidden", "Invalid", "KeyShortcuts", "Label", "Level", "Live", "Modal",
  "MultiLine", "MultiSelectable", "Orientation", "Placeholder", "PosInSet", "Pressed", "ReadOnly", "Relevant", "Required", "RoleDescription", "RowCount",
  "RowIndex", "RowIndexText", "RowSpan", "Selected", "SetSize", "Sort", "ValueMax", "ValueMin", "ValueNow", "ValueText"];

export class ElementInternals {
  readonly #element: HTMLElement;
  #states?: CustomStateSet;
  readonly #aria = new Map<string, string>();

  constructor(check: symbol, element: HTMLElement) {
    if (check !== token) throw new TypeError("Illegal constructor");
    this.#element = element;
  }

  /** The element, if forms concern it. */
  #control(): HTMLElement {
    if (!isFormAssociated(this.#element)) throw new DOMException("The target element is not a form-associated custom element.", "NotSupportedError");
    return this.#element;
  }

  get shadowRoot(): ShadowRoot | null { return shadowRootOf(this.#element); }
  get states(): CustomStateSet { return this.#states ??= addStates(this.#element); }

  get form(): HTMLFormElement | null { return formFor(this.#control()); }
  get labels(): NodeList<HTMLLabelElement> { return labelsOf(this.#control())!; }
  // The state is for restoring a page, which does not happen here.
  setFormValue(value: unknown, _state?: unknown): void {
    const control = this.#control();
    if (arguments.length === 0) throw new TypeError("setFormValue requires a value");
    const kind = Object.prototype.toString.call(value);
    associationOf(control).value = value === null || value === undefined ? null
      : kind === "[object FormData]" ? [...value as Iterable<[string, string | DOMFile]>]
      : kind === "[object File]" ? value as DOMFile : String(value).toWellFormed();
  }

  get willValidate(): boolean { return willValidate(this.#control()); }
  get validity(): ValidityState { return validityOf(this.#control()); }
  get validationMessage(): string { return validationMessage(this.#control()); }
  checkValidity(): boolean { return checkValidity(this.#control()); }
  reportValidity(): boolean { return reportValidity(this.#control()); }
  setValidity(given?: Partial<Record<ValidityFlag, boolean>> | null, message?: string, anchor?: HTMLElement): void {
    const control = this.#control();
    if (arguments.length === 0) throw new TypeError("setValidity requires flags");
    const set = new Set(flags.filter(flag => given?.[flag]));
    const text = message === undefined ? "" : String(message);
    if (set.size !== 0 && text === "") throw new TypeError("The second argument should not be empty if one or more flags in the first argument are true.");
    if (anchor !== undefined && !implementsNode(anchor, HTMLElement)) throw new TypeError("parameter 3 is not of type 'HTMLElement'.");
    if (anchor !== undefined && (anchor === control || !shadowIncludingContains(control, anchor))) {
      throw new DOMException("The Element argument should be a shadow-including descendant of the target element.", "NotFoundError");
    }
    customValidities.set(control, { flags: set, message: set.size === 0 ? "" : text, anchor: anchor ?? null });
    customValidityChanged(control);
  }

  static {
    const reflectAria = (property: string, attribute: string) => Object.defineProperty(ElementInternals.prototype, property, {
      configurable: true, enumerable: true,
      get(this: ElementInternals): string | null { return this.#aria.get(attribute) ?? null; },
      set(this: ElementInternals, value: unknown) {
        if (value === null || value === undefined) this.#aria.delete(attribute);
        else this.#aria.set(attribute, String(value));
        engineAttribute(this.#element, "-vellium-" + attribute, this.#aria.get(attribute) ?? null);
      },
    });
    reflectAria("role", "role");
    for (const name of ariaNames) reflectAria("aria" + name, "aria-" + name.toLowerCase());
  }
}

webInterfaces(CustomStateSet, ElementInternals);
Object.defineProperty(CustomStateSet.prototype, Symbol.iterator, { value: CustomStateSet.prototype.values, configurable: true, writable: true });
exposeInterface(CustomStateSet);
exposeInterface(ElementInternals);

Object.defineProperty(HTMLElement.prototype, "attachInternals", {
  value: function attachInternals(this: HTMLElement): ElementInternals {
    const refuse = (why: string): never => { throw new DOMException(`Failed to execute 'attachInternals' on 'HTMLElement': ${why}`, "NotSupportedError"); };
    const definition = definitionOf(this);
    if (definition === null) return refuse("Unable to attach ElementInternals to non-custom elements.");
    if (definition.disableInternals) return refuse("ElementInternals is disabled by disabledFeature static field.");
    if (attached.has(this)) return refuse("ElementInternals for the specified element was already attached.");
    attached.add(this);
    if (definition.formAssociated) {
      customValidities.set(this, { flags: new Set(), message: "", anchor: null });
      if (nodeId(this) !== 0) stateOn(this, ElementState.FormAssociated, true);
    }
    return new ElementInternals(token, this);
  },
  configurable: true, enumerable: true, writable: true,
});
