// SPDX-License-Identifier: MIT
// The expected values are Chromium's.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM, installFormData } from "@vellium/dom";

const global = { URL };
const document = installDOM(global);
installFormData(global);
const { customElements, ElementInternals, FormData, HTMLElement } = global;

let log = [];
class Field extends HTMLElement {
  static formAssociated = true;
  static observedAttributes = ["disabled"];
  internals = this.attachInternals();
  formAssociatedCallback(form) { log.push(`form ${form && form.id}`); }
  formDisabledCallback(disabled) { log.push(`disabled ${disabled}`); }
  formResetCallback() { log.push("reset"); }
  connectedCallback() { log.push("connected"); }
  disconnectedCallback() { log.push("disconnected"); }
  attributeChangedCallback(name) { log.push(`attribute ${name}`); }
}
customElements.define("x-field", Field);
class Plain extends HTMLElement {}
customElements.define("x-plain", Plain);
customElements.define("x-closed", class extends HTMLElement { static disabledFeatures = ["internals"]; });

function setUp() {
  const form = document.createElement("form");
  form.id = "f";
  document.body.replaceChildren(form);
  const field = document.createElement("x-field");
  log = [];
  return { form, field };
}
const taken = () => log.splice(0).join(", ");
const entries = form => [...new FormData(form)].map(entry => entry.join("=")).join(" ");

test("only a custom element has internals, and only once", () => {
  assert.throws(() => new ElementInternals(), TypeError);
  const plain = document.createElement("x-plain");
  assert.equal(plain.attachInternals() instanceof ElementInternals, true);
  for (const element of [plain, document.createElement("x-closed"), document.createElement("div"), document.createElement("x-unknown")]) {
    assert.throws(() => element.attachInternals(), { name: "NotSupportedError" });
  }
});

test("an element outside forms cannot use the form members", () => {
  const internals = document.createElement("x-plain").attachInternals();
  for (const use of [() => internals.form, () => internals.labels, () => internals.validity, () => internals.setFormValue("a"),
    () => internals.setValidity({}), () => internals.checkValidity()]) assert.throws(use, { name: "NotSupportedError" });
  assert.equal(internals.shadowRoot, null);
});

test("the callbacks follow the form, its fieldsets and a reset", () => {
  const { form, field } = setUp();
  form.append(field);
  assert.equal(taken(), "connected, form f");
  assert.equal(field.internals.form, form);
  field.setAttribute("disabled", "");
  assert.equal(taken(), "attribute disabled, disabled true");
  assert.equal(field.internals.willValidate, false);
  field.removeAttribute("disabled");
  assert.equal(taken(), "attribute disabled, disabled false");
  const fieldset = document.createElement("fieldset");
  fieldset.append(field);
  assert.equal(taken(), "disconnected, form null");
  form.append(fieldset);
  assert.equal(taken(), "connected, form f");
  fieldset.disabled = true;
  assert.equal(taken(), "disabled true");
  fieldset.disabled = false;
  assert.equal(taken(), "disabled false");
  form.reset();
  assert.equal(taken(), "reset");
  assert.deepEqual([...form.elements], [fieldset, field]);
  form.remove();
  assert.equal(taken(), "disconnected");
});

test("a form sends the value an element sets", () => {
  const { form, field } = setUp();
  form.append(field);
  field.internals.setFormValue("a");
  assert.equal(entries(form), "");
  field.setAttribute("name", "n");
  assert.equal(entries(form), "n=a");
  const data = new FormData();
  data.append("p", "1");
  data.append("q", "2");
  field.internals.setFormValue(data);
  data.append("r", "3");
  assert.equal(entries(form), "p=1 q=2");
  field.internals.setFormValue(null);
  assert.equal(entries(form), "");
});

test("an invalid element stops its form", () => {
  const { form, field } = setUp();
  form.append(field);
  const { internals } = field;
  assert.throws(() => internals.setValidity({ valueMissing: true }), TypeError);
  assert.throws(() => internals.setValidity({ valueMissing: true }, "no", document.body), { name: "NotFoundError" });
  internals.setValidity({ valueMissing: true }, "no");
  assert.equal(internals.validity.valueMissing, true);
  assert.equal(internals.validationMessage, "no");
  assert.equal(form.checkValidity(), false);
  internals.setValidity({});
  assert.equal(internals.validationMessage, "");
  assert.equal(form.checkValidity(), true);
});

test("states and accessible properties stay out of the attributes", () => {
  const { form, field } = setUp();
  form.append(field);
  const { internals } = field;
  internals.states.add("on");
  internals.states.add("on");
  internals.states.add("two words");
  assert.deepEqual([...internals.states], ["on", "two words"]);
  internals.role = "button";
  internals.ariaLabel = "Go";
  assert.equal(internals.role + internals.ariaLabel, "buttonGo");
  assert.equal(field.getAttributeNames().length, 0);
  assert.equal(form.innerHTML, "<x-field></x-field>");
  assert.equal(field.cloneNode().internals.states.size, 0);
});
