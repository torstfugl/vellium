// SPDX-License-Identifier: MIT
// Undo and redo in editing hosts.

import assert from "node:assert/strict";
import test from "node:test";
import { editor, record } from "./fixtures/editing.js";

const undo = edit => edit.key("z", { ctrlKey: true });
const redo = edit => edit.key("y", { ctrlKey: true });
const state = edit => [edit.host.innerHTML, edit.caret()];

test("undo takes back a run of typing at once and redo types it again", () => {
  for (const option of ["true", "plaintext-only"]) {
    const edit = editor("a|b", { state: option });
    for (const key of "xyz") edit.key(key);
    undo(edit);
    assert.deepEqual(state(edit), ["ab", "#0:1"]);
    undo(edit);
    redo(edit);
    assert.deepEqual(state(edit), ["axyzb", "#0:4"]);
    redo(edit);
    edit.key("z", { ctrlKey: true, shiftKey: true });
    assert.equal(edit.host.innerHTML, "axyzb");
  }
});

test("moving the caret and deleting typed text start another step", () => {
  const edit = editor("|");
  for (const key of "abc") edit.key(key);
  edit.key("Backspace");
  undo(edit);
  assert.deepEqual(state(edit), ["abc", "#0:3"]);
  edit.selection.collapse(edit.host.firstChild, 1);
  edit.key("x");
  undo(edit);
  assert.deepEqual(state(edit), ["abc", "#0:1"]);
  undo(edit);
  assert.equal(edit.host.textContent, "");
});

test("a composition is one step", () => {
  const edit = editor("a|b");
  edit.ime("start");
  edit.ime("update", "n", [1, 1]);
  edit.ime("update", "ni", [2, 2]);
  edit.ime("commit", "に");
  undo(edit);
  // Chromium selects the text after the caret here, which this leaves out.
  assert.deepEqual(state(edit), ["ab", "#0:1"]);
  redo(edit);
  assert.equal(edit.host.textContent, "aにb");
});

test("undo restores removed elements and the selection that was replaced", () => {
  const edit = editor("<p>a<b>[b]</b></p><p>c</p>");
  const bold = edit.host.getElementsByTagName("b")[0];
  edit.selection.setBaseAndExtent(bold.firstChild, 0, edit.host.lastChild.firstChild, 1);
  edit.key("x");
  undo(edit);
  assert.deepEqual(state(edit), ["<p>a<b>b</b></p><p>c</p>", "#0/1/0:0~#1/0:1"]);
  assert.equal(edit.host.getElementsByTagName("b")[0], bold);
});

test("redo brings back what an edit moved into elements it made", () => {
  // Undoing used to leave the text with the paragraph, and redoing then lost it.
  for (const [markup, ...keys] of [["<p>ab|cd</p>", "Enter"], ["<p>a <b>b|c</b> d</p>", "Enter"], ["<p>a| b</p>", "Enter"],
    ["<p>ab|cd</p>", "Enter", "x", "Enter"], ["<ul><li>a</li><li>|<br></li><li>c</li></ul>", "Enter"], ["ab|cd", "Enter", "Enter"],
    ["<p>ab[</p><p>]c<b>d</b></p>", "Backspace"], ["<ul><li>a[</li></ul><p>]c</p>", "Backspace", "Enter"], ["<p>a[b</p><p>c]d</p>", "Enter"]]) {
    const edit = editor(markup);
    const before = state(edit);
    for (const key of keys) edit.key(key);
    const after = state(edit);
    assert.notEqual(after[0], before[0]);
    for (let round = 0; round < 3; round++) {
      for (const _ of keys) undo(edit);
      assert.deepEqual(state(edit), before, markup);
      for (const _ of keys) redo(edit);
      assert.deepEqual(state(edit), after, markup);
    }
  }
});

test("undo sends cancelable beforeinput, then input", () => {
  const edit = editor("a|");
  edit.key("x");
  const events = record(edit);
  undo(edit);
  assert.deepEqual(events.filter(event => event.includes("input")), ["beforeinput historyUndo null", "input historyUndo null"]);
  redo(edit);
  edit.host.addEventListener("beforeinput", event => event.preventDefault());
  undo(edit);
  assert.equal(edit.host.textContent, "ax");
});

test("undo leaves text alone that the page changed since", () => {
  const edit = editor("a|");
  edit.key("x");
  edit.host.firstChild.data = "other";
  undo(edit);
  assert.equal(edit.host.textContent, "other");
  edit.host.textContent = "new";
  undo(edit);
  assert.equal(edit.host.textContent, "new");
});

test("undo and redo of a deletion across many paragraphs give back each one", () => {
  const edit = editor(`<p>a[b</p>${"<p>x</p>".repeat(300)}<p>c]d</p><p>e</p>`);
  const before = edit.host.innerHTML;
  edit.key("Delete");
  assert.equal(edit.host.innerHTML, "<p>ad</p><p>e</p>");
  undo(edit);
  assert.equal(edit.host.innerHTML, before);
  redo(edit);
  assert.equal(edit.host.innerHTML, "<p>ad</p><p>e</p>");
});
