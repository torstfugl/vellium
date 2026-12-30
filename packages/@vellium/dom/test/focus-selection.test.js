// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installDOM, installInput, NodeFilter, runFocusFixup, Selection } from "@vellium/dom";
import { Journal } from "@vellium/dom/journal";
import { nodeId } from "../dist/document.js";

test("focus handlers can redirect a pending focus change", () => {
  const document = installDOM({});
  const first = document.body.appendChild(document.createElement("button"));
  const outside = document.body.appendChild(document.createElement("button"));
  const redirected = document.body.appendChild(document.createElement("button"));
  const seen = [];
  document.addEventListener("focusin", e => seen.push([e.type, e.target, e.relatedTarget]));
  document.addEventListener("focusout", e => seen.push([e.type, e.target, e.relatedTarget]), true);
  first.focus();
  first.addEventListener("focusout", () => redirected.focus(), { once: true });

  outside.focus();
  assert.equal(document.activeElement, redirected);
  assert.deepEqual(seen, [
    ["focusin", first, null], ["focusout", first, outside], ["focusin", redirected, null],
  ]);
  redirected.addEventListener("blur", () => first.focus(), { once: true });
  outside.focus();
  assert.equal(document.activeElement, first);
  assert.deepEqual(seen.slice(-2), [["focusin", first, null], ["focusout", redirected, null]]);
  assert.equal(seen.some(([, target]) => target === outside), false);
});

test("text controls select UTF-16 ranges and expose the focused text through getSelection", async () => {
  const window = {};
  const document = installDOM(window);
  const input = document.body.appendChild(document.createElement("input"));
  const area = document.body.appendChild(document.createElement("textarea"));
  input.value = "A💡BC";
  input.setSelectionRange(1, 3, "backward");
  assert.equal(window.getSelection().toString(), "");
  assert(window.getSelection() instanceof Selection);
  assert.equal(window.getSelection(), document.getSelection());
  input.focus();
  assert.equal(window.getSelection().toString(), "💡");
  input.selectionStart = 2;
  assert.equal(input.selectionDirection, "backward");
  input.selectionEnd = 1;
  assert.deepEqual([input.selectionStart, input.selectionEnd, input.selectionDirection], [1, 1, "backward"]);
  input.selectionStart = -1;
  assert.deepEqual([input.selectionStart, input.selectionEnd], [5, 5]);
  assert.throws(() => input.setSelectionRange(1), TypeError);

  area.value = "one\ntwo";
  const selected = new Promise(resolve => area.addEventListener("select", resolve, { once: true }));
  area.select();
  assert.equal(document.activeElement, area);
  assert.deepEqual([area.selectionStart, area.selectionEnd], [0, 7]);
  assert.equal(window.getSelection().toString(), "one\ntwo");
  assert.equal((await selected).isTrusted, true);

  input.type = "number";
  assert.equal(input.selectionStart, null);
  assert.throws(() => input.setSelectionRange(0, 1), { name: "InvalidStateError" });
  input.type = "password";
  input.value = "secret";
  input.select();
  assert.equal(window.getSelection().toString(), "••••••");
});

test("TreeWalker distinguishes accepting, skipping and pruning live branches", () => {
  const document = installDOM({});
  const root = document.body.appendChild(document.createElement("section"));
  const skip = root.appendChild(document.createElement("div"));
  const first = skip.appendChild(document.createElement("button"));
  const reject = root.appendChild(document.createElement("p"));
  reject.appendChild(document.createElement("button"));
  const last = root.appendChild(document.createElement("button"));
  last.append("ignored text");
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, { acceptNode(node) {
    if (node === reject) return NodeFilter.FILTER_REJECT;
    return node === skip ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
  } });
  assert.equal(walker.currentNode, root);
  assert.equal(walker.nextNode(), first);
  assert.equal(walker.nextNode(), last);
  assert.equal(walker.nextNode(), null);
  assert.equal(walker.previousNode(), first);
  assert.equal(walker.parentNode(), root);
  assert.equal(walker.lastChild(), last);
  assert.equal(walker.previousSibling(), first);
  const appended = root.appendChild(document.createElement("input"));
  assert.equal(walker.nextSibling(), last);
  assert.equal(walker.nextNode(), appended);
});

test("an element that leaves its place gets blur and focusout while it is still there", () => {
  const document = installDOM({});
  const place = document.body.appendChild(document.createElement("p"));
  const other = document.body.appendChild(document.createElement("p"));
  for (const leave of [
    button => button.remove(), () => place.remove(), () => place.replaceChildren("x"),
    () => { place.textContent = ""; }, button => button.replaceWith("x"), button => other.append(button), button => document.adoptNode(button),
  ]) {
    document.body.prepend(place);
    const button = place.appendChild(document.createElement("button"));
    const seen = [];
    for (const type of ["blur", "focusout", "focus", "focusin"]) {
      button.addEventListener(type, e => seen.push([e.type, e.relatedTarget, place.contains(button) && place.isConnected, document.activeElement]));
    }
    button.focus();
    seen.length = 0;
    leave(button);
    assert.deepEqual(seen, [["blur", null, true, document.body], ["focusout", null, true, document.body]], String(leave));
  }

  // A listener can move the element, or add to what is being replaced.
  const moved = place.appendChild(document.createElement("button"));
  moved.focus();
  moved.addEventListener("blur", () => other.append(moved), { once: true });
  assert.throws(() => place.removeChild(moved), { name: "NotFoundError" });
  assert.equal(moved.parentNode, other);
  place.replaceChildren(moved);
  moved.focus();
  moved.addEventListener("blur", () => place.append("late"), { once: true });
  place.replaceChildren("x");
  assert.equal(place.innerHTML, "x");

  // Or take the focus back each time, which ends with the element's place.
  for (const leave of [field => other.append(field), field => place.insertBefore(field, place.firstChild), () => place.replaceChildren(),
    () => { place.textContent = ""; }, field => field.replaceWith("x"), () => { place.innerHTML = ""; }]) {
    place.replaceChildren("y");
    const field = place.appendChild(document.createElement("input"));
    let blurs = 0;
    field.onblur = () => { blurs++; field.focus(); };
    field.focus();
    leave(field);
    assert.equal(blurs, 1, String(leave));
  }
});

test("the focus fixup blurs a focused element that stopped being focusable", () => {
  const document = installDOM({});
  const seen = [];
  for (const type of ["blur", "focusout", "focus", "focusin"]) {
    document.addEventListener(type, e => seen.push([e.type, e.target.localName, e.relatedTarget, e.isTrusted]), true);
  }
  const button = document.body.appendChild(document.createElement("button"));
  button.focus();
  assert.equal(runFocusFixup(document), false, "a focusable element keeps focus");

  // As in Chromium, disabling does not blur at once: the next rendering update does.
  button.disabled = true;
  assert.equal(document.activeElement, button);
  seen.length = 0;
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);
  assert.deepEqual(seen, [["blur", "button", null, true], ["focusout", "button", null, true]]);
  assert.equal(runFocusFixup(document), false, "the viewport stays focused");

  const fieldset = document.body.appendChild(document.createElement("fieldset"));
  const input = fieldset.appendChild(document.createElement("input"));
  input.focus();
  fieldset.setAttribute("disabled", "");
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);

  const panel = document.body.appendChild(document.createElement("div"));
  const field = panel.appendChild(document.createElement("textarea"));
  field.focus();
  panel.style.display = "none";
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);

  const item = document.body.appendChild(document.createElement("div"));
  item.tabIndex = 0;
  item.focus();
  item.removeAttribute("tabindex");
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);
});

test("a script that selects inside an editing host focuses it", () => {
  const window = {};
  const document = installDOM(window);
  const outside = document.body.appendChild(document.createElement("p")).appendChild(document.createTextNode("outside"));
  const host = document.body.appendChild(document.createElement("div"));
  host.setAttribute("contenteditable", "");
  const text = host.appendChild(document.createTextNode("editable"));
  const selection = window.getSelection();
  const seen = [];
  host.addEventListener("focus", () => seen.push([selection.anchorNode, selection.anchorOffset]));

  selection.setBaseAndExtent(outside, 1, text, 2);
  assert.equal(document.activeElement, document.body, "a selection that starts outside");
  selection.collapse(text, 3);
  assert.equal(document.activeElement, host);
  assert.deepEqual(seen, [[text, 3]], "the selection is set before the host takes focus");
  host.blur();
  selection.collapse(text, 3);
  selection.getRangeAt(0).setEnd(text, 5);
  assert.equal(document.activeElement, document.body, "an unchanged selection and a moved Range leave focus alone");
  selection.setBaseAndExtent(text, 4, outside, 1);
  assert.equal(document.activeElement, host, "the anchor is in the host");
  selection.collapse(outside, 1);
  selection.removeAllRanges();
  assert.equal(document.activeElement, host);
});

test("nested modal dialogs confine focus and restore it on close", () => {
  const document = installDOM({});
  const append = tag => document.body.appendChild(document.createElement(tag));
  const outside = append("button");
  const first = append("dialog");
  const second = append("dialog");
  const field = first.appendChild(document.createElement("input"));
  assert.throws(() => document.createElement("dialog").showModal(), { name: "InvalidStateError" });
  outside.focus();
  first.showModal();
  assert.equal(document.activeElement, field);
  outside.focus();
  assert.equal(document.activeElement, field);
  second.showModal();
  assert.equal(document.activeElement, second);
  second.close("accepted");
  assert.equal(second.returnValue, "accepted");
  assert.equal(document.activeElement, field);
  first.close();
  assert.equal(document.activeElement, outside);
  first.show();
  assert.throws(() => first.showModal(), { name: "InvalidStateError" });
});

test("Tab goes on from what was pressed or had the focus last, and a press on a disabled control takes the focus away", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const add = (name, parent = body) => parent.appendChild(document.createElement(name));
  const [one, text, two] = [add("button"), add("p"), add("button")];
  const row = add("div");
  row.tabIndex = -1;
  const off = add("button", row);
  off.disabled = true;
  const three = add("button");
  const dispatch = installInput(document, { inputResult() {} });
  const modifiers = { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false };
  const press = target => {
    for (const [type, buttons] of [["pointerdown", 1], ["pointerup", 0]]) {
      dispatch({ id: 1, type, target: nodeId(target), related: 0, time: 1, cancelable: true, fields: {
        pointerType: "mouse", pointerId: 1, button: 0, buttons, isPrimary: true, boundaryUpdate: false, x: 5, y: 5, pressure: 0, samples: [],
        clickCount: 1, ...modifiers } });
    }
  };
  const tab = shiftKey => dispatch({ id: 1, type: "keydown", target: 0, related: 0, time: 1, cancelable: true, fields: {
    key: "Tab", code: "Tab", repeat: false, location: 0, isComposing: false, ...modifiers, shiftKey } });

  press(text);
  assert.equal(document.activeElement, body);
  tab(false);
  assert.equal(document.activeElement, two);
  press(text);
  tab(true);
  assert.equal(document.activeElement, one);

  two.focus();
  two.blur();
  tab(false);
  assert.equal(document.activeElement, three);

  // Without what had the focus, Tab goes on from its place.
  two.focus();
  two.remove();
  assert.equal(document.activeElement, body);
  tab(false);
  assert.equal(document.activeElement, three);

  press(off);
  assert.equal(document.activeElement, row, "the box around a disabled control can take the focus");
  row.removeAttribute("tabindex");
  one.focus();
  press(off);
  assert.equal(document.activeElement, body);
});

test("elements of an SVG take the focus when they have a tabindex or are links", () => {
  const document = installDOM({});
  const svg = document.body.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "svg"));
  const add = (name, attribute) => {
    const element = svg.appendChild(document.createElementNS("http://www.w3.org/2000/svg", name));
    if (attribute) element.setAttribute(...attribute);
    return element;
  };
  const plain = add("rect"), bar = add("rect", ["tabindex", "0"]), link = add("a", ["href", "#x"]);
  assert.deepEqual([plain.tabIndex, bar.tabIndex, link.tabIndex], [-1, 0, 0]);
  const seen = [];
  svg.addEventListener("focusin", event => seen.push(event.target));
  plain.focus();
  assert.equal(document.activeElement, document.body);
  bar.focus();
  assert.equal(document.activeElement, bar);
  link.focus();
  link.blur();
  assert.equal(document.activeElement, document.body);
  assert.deepEqual(seen, [bar, link]);
});
