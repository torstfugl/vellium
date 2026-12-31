// SPDX-License-Identifier: MIT
// The expected values are Chromium's.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";

const global = { URL };
const document = installDOM(global);
const { HTMLOptionsCollection, Option, ValidityState } = global;

function element(name, attributes = {}, ...children) {
  const node = document.createElement(name);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  node.append(...children);
  return node;
}
const input = attributes => element("input", attributes);
function failures(control) {
  const names = [];
  for (const name in control.validity) if (control.validity[name] === true) names.push(name);
  return names.join(" ");
}

test("an input names its datalist, if its type takes one", () => {
  const list = document.body.appendChild(element("datalist", { id: "words" }, element("option"), element("div", {}, element("option"))));
  const field = document.body.appendChild(input({ list: "words" }));
  assert.equal(list instanceof global.HTMLDataListElement, true);
  assert.equal(list.options.length, 2);
  assert.equal(field.list, list);
  for (const type of ["checkbox", "password", "file", "hidden", "submit"]) {
    field.type = type;
    assert.equal(field.list, null, type);
  }
  field.type = "color";
  assert.equal(field.list, list);
  field.setAttribute("list", "other");
  assert.equal(field.list, null);
  list.remove();
  field.remove();
});

test("a control tells what is wrong with it", () => {
  const cases = [
    [{ required: "" }, "valueMissing", "Please fill out this field."],
    [{ type: "checkbox", required: "" }, "valueMissing", "Please check this box if you want to proceed."],
    [{ type: "file", required: "", multiple: "" }, "valueMissing", "Please select one or more files."],
    [{ type: "color", required: "" }, "valid", ""],
    [{ type: "email", value: "a" }, "typeMismatch", "Please include an '@' in the email address. 'a' is missing an '@'."],
    [{ type: "email", value: "a@b..c" }, "typeMismatch", "'.' is used at a wrong position in 'b..c'."],
    [{ type: "email", value: "a@b_c" }, "typeMismatch", "A part following '@' should not contain the symbol '_'."],
    [{ type: "email", value: "a@b, c", multiple: "" }, "typeMismatch", "Please include an '@' in the email address. 'c' is missing an '@'."],
    [{ type: "email", value: "a@bücher.de" }, "valid", ""],
    [{ type: "url", value: "//a" }, "typeMismatch", "Please enter a URL."],
    [{ pattern: "a|b", value: "ab" }, "patternMismatch", "Please match the requested format."],
    [{ pattern: "[", value: "ab" }, "valid", ""],
    [{ type: "number", min: "3", value: "1" }, "rangeUnderflow", "Value must be greater than or equal to 3."],
    [{ type: "number", min: "5", max: "1", value: "3" }, "rangeUnderflow rangeOverflow", "Minimum value (5) must be less than the maximum value (1)."],
    [{ type: "number", min: "0", step: "0.1", value: "0.35" }, "stepMismatch", "Please enter a valid value. The two nearest valid values are 0.3 and 0.4."],
    [{ type: "number", min: "10", max: "20", step: "20", value: "15" }, "stepMismatch", "Please enter a valid value. The nearest valid value is 10."],
    [{ type: "number", step: "2", value: "3" }, "valid", ""],
    [{ type: "date", min: "2020-01-05", value: "2020-01-01" }, "rangeUnderflow", "Value must be 01/05/2020 or later."],
    [{ type: "month", step: "2", min: "2020-01", value: "2020-02" }, "stepMismatch",
      "Please enter a valid value. The two nearest valid values are January 2020 and March 2020."],
    [{ type: "time", min: "22:00", max: "02:00", value: "12:00" }, "rangeUnderflow rangeOverflow", "Value must be between 10:00\u202fPM and 2:00\u202fAM."],
    [{ type: "time", min: "22:00", max: "02:00", value: "23:00" }, "valid", ""],
    [{ maxlength: "2", value: "abc" }, "valid", ""],
  ];
  for (const [attributes, expected, message] of cases) {
    const control = input(attributes);
    assert.deepEqual([failures(control), control.validationMessage, control.willValidate], [expected, message, true], JSON.stringify(attributes));
    assert.equal(control.checkValidity(), expected === "valid");
  }
  assert(input().validity instanceof ValidityState);
  assert.throws(() => new ValidityState(), TypeError);
});

test("some controls take no part", () => {
  for (const attributes of [{ type: "hidden" }, { type: "reset" }, { type: "button" }, { disabled: "" }, { readonly: "" }]) {
    const control = input({ ...attributes, required: "" });
    control.setCustomValidity("bad");
    assert.deepEqual([control.willValidate, control.validationMessage, control.checkValidity()], [false, "", true]);
    assert(control.validity.customError);
  }
  const inside = input({ required: "" });
  const legend = element("legend");
  const fieldset = element("fieldset", { disabled: "" }, legend, inside);
  assert.equal(inside.willValidate, false);
  legend.append(inside);
  assert.equal(inside.willValidate, true);
  assert.equal(fieldset.willValidate, false);
  assert.equal(element("datalist", {}, inside) && inside.willValidate, false);
});

test("a required list and a group of radio buttons", () => {
  const first = new Option("Pick one", ""), select = element("select", { required: "" }, first, new Option("One"));
  assert.equal(select.validationMessage, "Please select an item in the list.");
  select.value = "One";
  assert(select.validity.valid);
  select.size = 2;
  select.selectedIndex = 0;
  assert(select.validity.valid, "the first option is no placeholder in an open list");

  const radio = attributes => input({ type: "radio", name: "a", ...attributes });
  const [one, two] = [radio({}), radio({ required: "" })];
  element("form", {}, one, two);
  assert.equal(one.validationMessage, "Please select one of these options.");
  one.checked = true;
  assert(two.validity.valid);
});

test("a form tells its invalid controls, and does not submit with one", () => {
  const [a, b] = [input({ required: "", name: "a" }), input({ required: "" })];
  const button = element("button");
  const form = element("form", {}, a, element("fieldset", {}, b), button);
  document.body.append(form);
  const seen = [];
  for (const type of ["invalid", "submit"]) form.addEventListener(type, event => {
    seen.push([type, event.target, event.bubbles, event.cancelable]);
    event.preventDefault();
  }, true);
  assert.equal(form.checkValidity(), false);
  assert.deepEqual(seen.splice(0), [["invalid", a, false, true], ["invalid", b, false, true]]);
  button.click();
  form.requestSubmit();
  assert.equal(seen.splice(0).length, 4);
  a.value = b.value = "x";
  button.click();
  assert.deepEqual(seen.splice(0).map(([type]) => type), ["submit"]);
  b.value = "";
  button.formNoValidate = true;
  button.click();
  form.noValidate = true;
  form.requestSubmit();
  assert.deepEqual(seen.splice(0).map(([type]) => type), ["submit", "submit"]);
  form.remove();
});

test("dates and times have numbers and steps", () => {
  const stepped = (attributes, steps = 1) => { const control = input(attributes); control.stepUp(steps); return control.value; };
  assert.equal(input({ type: "date", value: "2021-02-29" }).value, "");
  assert.equal(input({ type: "datetime-local", value: "2020-01-01 10:00:00" }).value, "2020-01-01T10:00");
  assert.equal(input({ type: "week", value: "2020-W53" }).valueAsNumber, 1609113600000);
  assert.equal(input({ type: "month", value: "2020-01" }).valueAsNumber, 600);
  assert.equal(input({ type: "month", value: "2020-01" }).valueAsDate.toISOString(), "2020-01-01T00:00:00.000Z");
  assert.equal(stepped({ type: "date", value: "2020-01-31" }), "2020-02-01");
  assert.equal(stepped({ type: "week", value: "2020-W53" }, 3), "2021-W03");
  assert.equal(stepped({ type: "time", value: "23:58" }, 3), "23:59");
  assert.equal(stepped({ type: "number", value: "0.1", step: "0.1" }, 2), "0.3");
  assert.equal(stepped({ type: "number", value: "5", min: "0", step: "3" }), "6");
  assert.throws(() => stepped({}), { name: "InvalidStateError" });
  assert.throws(() => stepped({ type: "number", step: "any" }), { name: "InvalidStateError" });
  const time = input({ type: "time", step: "1" });
  time.valueAsNumber = 3_600_000;
  assert.equal(time.value, "01:00:00");
  assert.throws(() => { input().valueAsNumber = 1; }, { name: "InvalidStateError" });
  assert(Number.isNaN(input({ value: "1" }).valueAsNumber));
});

test("the options of a list can be changed as a list", () => {
  const select = element("select", { disabled: "" });
  const { options } = select;
  assert(options instanceof HTMLOptionsCollection && options === select.options);
  options.length = 2;
  options[0] = new Option("zero", "0");
  options[3] = new Option("three", "3", true, true);
  assert.deepEqual([options.length, select.length, select.selectedIndex, options[3].index], [4, 4, 3, 3]);
  options.add(new Option("first"), 0);
  select.add(new Option("last"));
  select.remove(2);
  options[2] = null;
  assert.deepEqual([...options].map(option => option.text), ["first", "zero", "three", "last"]);
  assert.deepEqual([...select.selectedOptions].map(option => option.value), ["3"]);
  assert.equal(select.item(1), options[1]);
  assert.throws(() => options.add(element("p")), TypeError);
  const parent = element("p", {}, select);
  select.remove();
  assert.equal(parent.firstChild, null);
  assert.equal(new Option("a").outerHTML, "<option>a</option>");
});

test("labels, fieldsets, outputs and gauges", () => {
  const field = input({ id: "field" }), label = element("label", { for: "field" });
  const output = element("output", { for: "a b", name: "sum" }, "1");
  const fieldset = element("fieldset", { name: "group" }, field, output);
  const form = element("form", {}, fieldset, label);
  assert.deepEqual([...field.labels], [label]);
  assert.equal(input({ type: "hidden" }).labels, null);
  assert.deepEqual([...form.elements], [fieldset, field, output]);
  assert.deepEqual([...fieldset.elements], [field, output]);
  assert.deepEqual([fieldset.type, fieldset.form, output.htmlFor.length], ["fieldset", form, 2]);
  output.value = "2";
  assert.deepEqual([output.textContent, output.defaultValue], ["2", "1"]);
  form.reset();
  assert.equal(output.value, "1");

  const progress = element("progress");
  assert.deepEqual([progress.position, progress.max, progress.value], [-1, 1, 0]);
  progress.max = 4;
  progress.value = 9;
  assert.deepEqual([progress.value, progress.position], [4, 1]);
  assert.throws(() => { progress.value = "x"; }, TypeError);
  const meter = element("meter", { min: "10", max: "20", value: "3", low: "12", high: "11" });
  assert.deepEqual([meter.value, meter.low, meter.high, meter.optimum], [10, 12, 12, 15]);
});

test("setRangeText edits a part and keeps the selection", () => {
  const area = element("textarea", {}, "0123456789");
  area.setSelectionRange(2, 5);
  area.setRangeText("ab");
  assert.deepEqual([area.value, area.selectionStart, area.selectionEnd], ["01ab56789", 2, 4]);
  area.setRangeText("X", 0, 3, "end");
  assert.deepEqual([area.value, area.selectionStart, area.selectionEnd], ["Xb56789", 1, 1]);
  assert.throws(() => area.setRangeText("", 3, 1), { name: "IndexSizeError" });
  assert.throws(() => { area.maxLength = -1; }, { name: "IndexSizeError" });
  assert.deepEqual([area.maxLength, area.rows, area.cols], [-1, 2, 20]);
});
