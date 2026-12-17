// SPDX-License-Identifier: MIT
// Dragging selected text in editing hosts. The expected events and markup are
// what the pinned Chromium produces, but for its smart spacing around words.

import assert from "node:assert/strict";
import test from "node:test";
import { DragController } from "../dist/drag.js";
import { editor, record } from "./fixtures/editing.js";

/** Drag the selected text from a press on `source` to a caret position. */
function dragged(edit, source, drop, { init = {}, html = false } = {}) {
  const { document, selection, host } = edit;
  document.caretPositionFromPoint = () => ({ offsetNode: drop[0], offset: drop[1] });
  const controller = new DragController(document, { postTask() {}, os: "windows" });
  const range = selection.getRangeAt(0).cloneRange();
  controller.arm(source, 10, 10, 1, { markup: "<i>two</i>", text: range.toString(), range, host });
  // Markup goes in through the engine's parser, which is not here.
  if (!html) document.addEventListener("dragstart", event => event.dataTransfer.clearData("text/html"), { once: true });
  const target = drop[0].parentElement;
  const at = { clientX: 60, clientY: 20, ...init };
  assert.equal(controller.move(target, at, 1, () => {}), true);
  controller.release(at);
}

test("selected text moves to where it is dropped, and stays selected", () => {
  const edit = editor("<p>one[two]</p><p>four</p>");
  const [from, to] = [...edit.host.children].map(paragraph => paragraph.firstChild);
  const events = record(edit);
  edit.document.addEventListener("dragend", event => events.push(`dragend ${event.dataTransfer.dropEffect}`));
  dragged(edit, edit.host.firstChild, [to, 2]);
  assert.equal(edit.host.innerHTML, "<p>one</p><p>fotwour</p>");
  assert.equal(edit.selection.toString(), "two");
  assert.equal(from.data, "one");
  assert.deepEqual(events.filter(event => event !== "selectionchange"), [
    "beforeinput deleteByDrag null", "input deleteByDrag null",
    "beforeinput insertFromDrop null", "input insertFromDrop null", "dragend move",
  ]);
});

test("Control copies, a plaintext-only host takes the text, and its own range takes no drop", () => {
  const copy = editor("<p>one[two]</p><p>four</p>");
  dragged(copy, copy.host.firstChild, [copy.host.lastChild.firstChild, 4], { init: { ctrlKey: true } });
  assert.equal(copy.host.innerHTML, "<p>onetwo</p><p>fourtwo</p>");

  const plain = editor("one[two] three", { state: "plaintext-only" });
  dragged(plain, plain.host, [plain.host.firstChild, 12]);
  assert.equal(plain.host.innerHTML, "one threetwo");

  const same = editor("one[two]three");
  const events = record(same);
  dragged(same, same.host, [same.host.firstChild, 4]);
  assert.equal(same.host.innerHTML, "onetwothree");
  assert.deepEqual(events, []);
});

test("a page that handles the drop keeps the host as it left it", () => {
  const edit = editor("<p>one[two]</p><p>four</p>");
  edit.host.addEventListener("drop", event => {
    assert.deepEqual([event.dataTransfer.getData("text/plain"), event.dataTransfer.getData("text/html")], ["two", "<i>two</i>"]);
    event.preventDefault();
  });
  dragged(edit, edit.host.firstChild, [edit.host.lastChild.firstChild, 2], { html: true });
  assert.equal(edit.host.innerHTML, "<p>onetwo</p><p>four</p>");
});
