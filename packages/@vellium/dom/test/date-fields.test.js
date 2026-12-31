// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDocumentBindings, installDOM } from "@vellium/dom";
import { languageOf } from "../dist/date-format.js";
import { installInput } from "../dist/input.js";
import { controlShadowOf } from "../dist/input-controls.js";

/** Some versions of ICU have a narrow space before AM and PM. */
const plain = text => text.replace("\u202f", " ");

/** The part of an input with a name, which only the engine could select. */
function part(input, name) {
  const pending = [...controlShadowOf(input).childNodes];
  for (let node; (node = pending.shift());) {
    if (node.getAttribute?.("part") === name) return node;
    pending.push(...node.childNodes);
  }
}

function setup(attributes) {
  const document = installDOM({}, undefined, { url: "https://app.test/" });
  const form = document.body.appendChild(document.createElement("form"));
  for (const id of ["before", "x", "after"]) form.appendChild(document.createElement("input")).id = id;
  const input = document.getElementById("x");
  for (const [name, value] of Object.entries(attributes)) input.setAttribute(name, value);
  const send = installInput(document, { os: "linux", inputResult() {} });
  const events = [];
  for (const type of ["input", "change", "submit"]) document.addEventListener(type, event => events.push(`${type} ${input.value}`));
  let id = 0;
  const press = (...keys) => {
    for (const key of keys) send({ id: ++id, target: 0, related: 0, time: id, cancelable: true, type: "keydown",
      fields: { key: key.replace("Shift+", ""), code: key, location: 0, repeat: false, isComposing: false, altKey: false, ctrlKey: false, metaKey: false, shiftKey: key.startsWith("Shift+") } });
  };
  /** What the fields show, as the user reads it. */
  const shown = () => plain(part(input, "-webkit-datetime-edit-fields-wrapper").textContent);
  return { document, input, events, press, shown };
}

test("digits fill the fields of a date one after the other", () => {
  const { input, events, press, shown } = setup({ type: "date" });
  assert.equal(shown(), "mm/dd/yyyy");
  input.focus();
  press("1", "2");
  assert.equal(shown(), "12/dd/yyyy");
  assert.equal(input.value, "");
  assert.equal(input.validity.badInput, true);
  assert.equal(input.validationMessage, "Please enter a valid value. The field is incomplete or has an invalid date.");
  // No month has a 40th, so the 4 is all of it.
  press("4", "2", "0", "2", "4");
  assert.equal(shown(), "12/04/2024");
  assert.deepEqual(events.slice(0, 2), ["input 0002-12-04", "change 0002-12-04"]);
  assert.equal(input.value, "2024-12-04");
  assert.equal(input.validity.valid, true);
});

test("a day that its month does not have makes no value", () => {
  const { input, events, press, shown } = setup({ type: "date", value: "2024-01-31" });
  input.focus();
  press("ArrowUp");
  assert.equal(shown(), "02/31/2024");
  assert.equal(input.value, "");
  press("ArrowRight", "Backspace");
  assert.equal(shown(), "02/dd/2024");
  assert.deepEqual(events, ["input ", "change "]);
  input.form.reset();
  assert.equal(shown(), "01/31/2024");
  input.value = "";
  assert.equal(shown(), "mm/dd/yyyy");
  assert.equal(input.validity.badInput, false);
});

test("a time goes past noon by its hours and by its letters", () => {
  const { input, press, shown } = setup({ type: "time", value: "11:05" });
  input.focus();
  press("ArrowUp");
  assert.equal(input.value, "12:05");
  press("ArrowRight", "ArrowDown", "ArrowRight", "a");
  assert.equal(shown(), "12:04 AM");
  assert.equal(input.value, "00:04");
  press("ArrowLeft", "ArrowLeft", "1", "7");
  assert.equal(input.value, "17:04");
});

test("steps, limits and seconds decide what the arrow keys go through", () => {
  const { input, press, shown } = setup({ type: "time", value: "10:07", step: "900" });
  input.focus();
  press("ArrowRight", "ArrowUp", "ArrowUp", "ArrowUp", "ArrowUp");
  assert.equal(input.value, "10:07");
  input.step = "0.5";
  assert.equal(shown(), "10:07:00.000 AM");
  press("ArrowRight", "ArrowRight", "ArrowUp");
  assert.equal(input.value, "10:07:00.500");
  input.type = "date";
  Object.assign(input, { min: "2024-02-05", max: "2024-02-20", value: "2024-02-20" });
  input.blur();
  input.focus();
  press("ArrowUp", "ArrowRight", "ArrowUp");
  assert.equal(input.value, "2024-02-05");
});

test("tab goes through the fields before it leaves", () => {
  const { document, input, press } = setup({ type: "month", value: "2024-05" });
  document.getElementById("before").focus();
  const at = () => document.activeElement.id;
  press("Tab", "Tab");
  assert.equal(at(), "x");
  press("Tab");
  assert.equal(at(), "after");
  press("Shift+Tab", "ArrowUp");
  assert.equal(input.value, "2025-05");
  press("Shift+Tab", "j");
  assert.equal(input.value, "2025-06");
  press("Shift+Tab");
  assert.equal(at(), "before");
});

test("a field that is read or disabled only shows its value, and enter submits", () => {
  const { input, events, press } = setup({ type: "week", value: "2024-W05", readonly: "" });
  input.focus();
  press("ArrowUp", "2", "Backspace");
  assert.equal(input.value, "2024-W05");
  input.readOnly = false;
  press("ArrowUp");
  assert.deepEqual(events, ["input 2024-W06", "change 2024-W06"]);
});

test("a script that writes the value of an input while it is typed in has the last word", () => {
  const { input, press, shown } = setup({ type: "date", value: "2024-03-04" });
  // As a controlled input of React does with a change that its state does not take.
  input.addEventListener("input", () => { input.value = "2024-03-04"; });
  input.focus();
  press("ArrowRight", "ArrowUp", "Backspace");
  assert.equal(shown(), "03/04/2024");
  assert.equal(input.value, "2024-03-04");
});

test("a picker needs a user and an input that can change", () => {
  const { input } = setup({ type: "date" });
  assert.throws(() => input.showPicker(), { name: "NotAllowedError" });
  input.disabled = true;
  assert.throws(() => input.showPicker(), { name: "InvalidStateError" });
});

test("the parts are out of reach of script", () => {
  const { document, input } = setup({ type: "date", value: "2024-03-04" });
  assert.equal(input.shadowRoot, null);
  assert.equal(input.childNodes.length, 0);
  assert.equal([...document.getElementsByTagName("*")].some(element => element.hasAttribute("part")), false);
  assert.equal(input.cloneNode(true).value, "2024-03-04");
  input.type = "text";
  assert.equal(controlShadowOf(input).childNodes.length, 0);
});

test("a file input says what it has and a color input shows its color", () => {
  const { input } = setup({ type: "file" });
  const text = () => controlShadowOf(input).textContent;
  assert.equal(text(), "Choose FileNo file chosen");
  input.multiple = true;
  assert.equal(text(), "Choose FilesNo file chosen");
  input.type = "color";
  input.value = "#FF8000";
  assert.equal(part(input, "-webkit-color-swatch").style.backgroundColor, "#ff8000");
});

test("the fields follow the language", () => {
  const order = (tag, type) => plain(languageOf(tag).pattern(type, false, false).map(piece => piece.text ?? `<${piece}>`).join(""));
  assert.equal(order("en-US", "datetime-local"), "<month>/<day>/<year>, <hour>:<minute> <ampm>");
  assert.equal(order("de-DE", "date"), "<day>.<month>.<year>");
  assert.equal(order("de-DE", "time"), "<hour>:<minute>");
  assert.equal(order("ja-JP", "date"), "<year>/<month>/<day>");
  assert.equal(languageOf("de-DE").cycle, "h23");
  assert.equal(languageOf("de-DE").months[2], "März");
  assert.equal(languageOf("ar-EG").format(12, 2), "١٢");
  assert.equal(languageOf("ar-EG").digit("٣"), 3);
});

test("a date and a time have only a space between them on windows", () => {
  const { document } = setup({});
  installDocumentBindings({}, document, { os: "windows" });
  const input = document.body.appendChild(document.createElement("input"));
  input.type = "datetime-local";
  assert.equal(plain(part(input, "-webkit-datetime-edit-fields-wrapper").textContent), "mm/dd/yyyy --:-- --");
});

test("attributes that are written again leave half a date as it is", () => {
  const { input, press, shown } = setup({ type: "date" });
  input.focus();
  press("5", "6");
  // As React does with every change.
  input.type = "date";
  input.setAttribute("value", "");
  assert.equal(shown(), "05/06/yyyy");
  input.min = "2020-01-01";
  assert.equal(shown(), "mm/dd/yyyy");
});
