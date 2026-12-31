// SPDX-License-Identifier: MIT
// What the keys do to a select without layout. Its list and Chromium are in
// tests/compat/src/select-list.test.mjs.

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installDOM, installInput } from "@vellium/dom";
import { Journal } from "@vellium/dom/journal";
import { nodeId } from "../dist/document.js";

/** `!` disables an option, `/` starts a group and ends it, and `-` is a rule. A label comes after `=`. */
function setup(options, attributes = {}) {
  const document = installDOM({}, undefined, { url: "https://app.test/" });
  const make = (name, attributes, text = "") => {
    const element = document.createElement(name);
    for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
    element.append(text);
    return element;
  };
  const select = document.body.appendChild(make("select", attributes));
  let parent = select;
  for (const each of options) {
    const [text, label] = each.replace("!", "").split("=");
    const own = { ...each.startsWith("!") && { disabled: "" }, ...label !== undefined && { label } };
    if (text === "-") parent.append(make("hr", {}));
    else if (text === "/") parent = parent === select ? select.appendChild(make("optgroup", own)) : select;
    else parent.append(make("option", own, text));
  }
  const send = installInput(document, { os: "linux", inputResult() {} });
  const events = [];
  for (const type of ["input", "change"]) document.addEventListener(type, event => events.push(`${type} ${select.value}`));
  let id = 0, time = 0;
  const press = (key, after = 10, modifiers = {}) => {
    send({ id: ++id, target: 0, related: 0, time: time += after, cancelable: true, type: "keydown",
      fields: { key, code: key, location: 0, repeat: false, isComposing: false, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, ...modifiers } });
    return select.selectedIndex;
  };
  select.focus();
  return { document, select, events, press };
}

test("the options are those in the tree, and the selected one stays while others come and go", () => {
  const { document, select } = setup(["a", "b", "c"]);
  const { options } = select;
  const texts = () => [...options].map(option => option.text).join("");
  const option = text => Object.assign(document.createElement("option"), { textContent: text });
  select.selectedIndex = 1;
  select.insertBefore(option("0"), select.firstChild);
  assert.deepEqual([texts(), select.selectedIndex], ["0abc", 2]);
  const group = select.appendChild(document.createElement("optgroup"));
  group.append(option("d"), option("e"));
  options[0].remove();
  assert.deepEqual([texts(), select.selectedIndex], ["abcde", 1]);
  group.insertBefore(options[1], group.firstChild);
  assert.deepEqual([texts(), select.value], ["acbde", "b"]);
  const chosen = option("f");
  chosen.selected = true;
  select.append(chosen);
  assert.deepEqual([texts(), select.value], ["acbdef", "f"]);
  chosen.remove();
  assert.equal(select.selectedIndex, 0);
});

test("arrows, pages and edges go to the options that can be chosen", () => {
  const { events, press } = setup(["a", "!b", "!/=g", "c", "/", "d", "-", "e", "f", "g", "!h"]);
  assert.deepEqual(["ArrowDown", "ArrowRight", "ArrowLeft", "PageDown", "PageDown", "ArrowDown", "Home", "End", "PageUp"].map(key => press(key)), [3, 4, 3, 5, 6, 6, 0, 6, 3]);
  assert.deepEqual(events.slice(0, 2), ["input d", "change d"]);
  // Keys that change nothing say nothing.
  assert.equal(events.length, 2 * 8);
  assert.equal(press("ArrowDown", 10, { ctrlKey: true }), 3);
});

test("typing finds options by how they start", () => {
  const { events, press } = setup(["One", "New York", "new age", "Äpfel", "x=neon", "!Two"]);
  assert.equal(press("n"), 1);
  assert.equal(press("e"), 1);
  assert.equal(press("w"), 1);
  assert.equal(press(" "), 1);
  assert.equal(press("a"), 2);
  // After a second it starts again, and the same character goes on to the next.
  assert.deepEqual([press("n", 1500), press("n"), press("n")], [4, 1, 2]);
  assert.equal(press("a", 1500), 3);
  assert.equal(press("t", 1500), 3);
  assert.equal(events.at(-1), "change Äpfel");
});

test("keys do nothing to a disabled select", () => {
  for (const attributes of [{ disabled: "" }, { disabled: "", multiple: "" }]) {
    const { select, events, press } = setup(["a", "b"], attributes);
    select.selectedIndex = 0;
    assert.equal(press("ArrowDown"), 0, JSON.stringify(attributes));
    assert.deepEqual(events, []);
  }
});

test("an option that comes to a list box has the others looked at no more than once", () => {
  const document = installDOM({}, undefined, { url: "https://app.test/" });
  const HTMLOptionElement = document.createElement("option").constructor;
  const { get, ...rest } = Object.getOwnPropertyDescriptor(HTMLOptionElement.prototype, "selected");
  let looks = 0;
  Object.defineProperty(HTMLOptionElement.prototype, "selected", { ...rest, get() { looks++; return get.call(this); } });
  try {
    const select = document.createElement("select");
    select.size = 5;
    for (let i = 0; i < 500; i++) select.append(document.createElement("option"));
    assert.ok(looks < 5000, `${looks} looks`);
    assert.equal(select.selectedIndex, -1);
    select.size = 1;
    assert.equal(select.selectedIndex, 0);
  } finally {
    Object.defineProperty(HTMLOptionElement.prototype, "selected", { ...rest, get });
  }
});

test("keys select in a list box, from an anchor on and apart from the selection", () => {
  const { select, events, press } = setup(["a", "!b", "c", "d", "e"], { multiple: "" });
  const steps = [["ArrowDown", {}, "a"], ["ArrowDown", { shiftKey: true }, "ac"], ["ArrowDown", { ctrlKey: true }, "ac"], ["ArrowDown", { ctrlKey: true }, "ac"], [" ", { ctrlKey: true }, "ace"],
    ["ArrowUp", {}, "d"], ["Home", { shiftKey: true }, "acd"], ["End", {}, "e"], ["a", { ctrlKey: true }, "acde"], ["c", {}, "c"]];
  for (const [key, modifiers, expected] of steps) {
    press(key, 2000, modifiers);
    assert.equal([...select.selectedOptions].map(option => option.value).join(""), expected, `${key} ${JSON.stringify(modifiers)}`);
  }
  // The keys that only move the end tell the page nothing.
  assert.equal(events.length, 2 * (steps.length - 2));
});

test("showPicker says why it can not open the list", () => {
  const { document, select } = setup(["a"]);
  const refused = (element, name) => assert.throws(() => element.showPicker(), { name });
  refused(select, "NotAllowedError");
  refused(document.createElement("select"), "NotSupportedError");
  select.disabled = true;
  refused(select, "InvalidStateError");
});

test("a list over the page is out of the reach of script", async () => {
  const { overlayShadow } = await import("../dist/document.js");
  const { document, select } = setup(["a"]);
  const before = document.documentElement.outerHTML;
  const { root, remove } = overlayShadow(select);
  const box = root.appendChild(document.createElement("div"));
  assert.equal(document.documentElement.outerHTML, before);
  assert.equal(document.getElementsByTagName("vellium-overlay").length, 0);
  assert.equal(select.shadowRoot, null);
  assert.equal(box.isConnected, true);
  remove();
  assert.equal(box.isConnected, false);
});

test("a screen reader chooses an option of a closed select", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const select = body.appendChild(document.createElement("select"));
  const options = ["a", "b", "c"].map(text => Object.assign(document.createElement("option"), { textContent: text }));
  select.append(...options);
  options[2].disabled = true;
  const events = [];
  for (const type of ["pointerdown", "input", "change", "click"]) select.addEventListener(type, event => events.push([type, event.isTrusted, select.value]));
  const { performAccessibility } = installInput(document, { inputResult() {} });
  performAccessibility(nodeId(options[1]), "click", 1);
  assert.deepEqual(events, [["input", true, "b"], ["change", true, "b"]]);
  performAccessibility(nodeId(options[1]), "click", 2);
  performAccessibility(nodeId(options[2]), "click", 3);
  assert.equal(select.value, "b");
  assert.equal(events.length, 2);
});
