// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";
import { installInput } from "../dist/input.js";

function setup(attributes) {
  const document = installDOM({}, undefined, { url: "https://app.test/" });
  const input = document.createElement("input");
  for (const [name, value] of Object.entries({ type: "range", ...attributes })) input.setAttribute(name, value);
  document.body.appendChild(input);
  const send = installInput(document, { os: "windows", inputResult() {} });
  const events = [];
  for (const type of ["input", "change"]) input.addEventListener(type, () => events.push(`${type} ${input.value}`));
  let id = 0;
  const press = key => send({ id: ++id, target: 0, related: 0, time: id, cancelable: true, type: "keydown",
    fields: { key, code: key, location: 0, repeat: false, isComposing: false, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false } });
  return { document, input, events, press };
}

test("keys move a focused range input along its steps", () => {
  const { input, events, press } = setup({ min: "0", max: "50", step: "5", value: "20" });
  input.focus();
  for (const key of ["ArrowRight", "ArrowDown", "PageUp", "End", "ArrowUp", "Home"]) press(key);
  assert.deepEqual(events, ["input 25", "change 25", "input 20", "change 20", "input 25", "change 25", "input 50", "change 50", "input 0", "change 0"]);
  input.disabled = true;
  press("End");
  assert.equal(input.value, "0");
});

test("a range input keeps its parts out of reach of script", () => {
  const { document, input } = setup({ value: "20" });
  assert.equal(input.shadowRoot, null);
  assert.equal(input.childNodes.length, 0);
  assert.equal(document.body.innerHTML, '<input type="range" value="20">');
  assert.throws(() => input.attachShadow({ mode: "open" }), { name: "NotSupportedError" });
  assert.equal(input.cloneNode(true).value, "20");
});
