// SPDX-License-Identifier: MIT
// IME composition in editing hosts. The expected events and markup are what
// the pinned Chromium produces for the same composition.

import assert from "node:assert/strict";
import test from "node:test";
import { editor, record } from "./fixtures/editing.js";

test("a composition replaces its own text and commits in one Text node", () => {
  const edit = editor("a|b");
  const text = edit.host.firstChild;
  const events = record(edit);
  const ranges = [];
  edit.host.addEventListener("beforeinput", event => {
    assert.equal(event.cancelable, false);
    assert.equal(event.isComposing, true);
    const [range] = event.getTargetRanges();
    ranges.push([range.startOffset, range.endOffset]);
  });
  edit.ime("update", "に");
  edit.ime("update", "にほ", [1, 1]);
  assert.deepEqual([text.data, edit.caret()], ["aにほb", "#0:2"]);
  edit.ime("commit", "日本");
  assert.equal(edit.host.firstChild, text);
  assert.deepEqual([text.data, edit.caret()], ["a日本b", "#0:3"]);
  assert.deepEqual(ranges, [[1, 1], [1, 2], [1, 3]]);
  assert.deepEqual(events.filter(event => event !== "selectionchange"), [
    "compositionstart ",
    "compositionupdate に", "beforeinput insertCompositionText に", "input insertCompositionText に",
    "compositionupdate にほ", "beforeinput insertCompositionText にほ", "input insertCompositionText にほ",
    "compositionupdate 日本", "beforeinput insertCompositionText 日本", "input insertCompositionText 日本",
    "compositionend 日本",
  ]);
});

test("a composition starts from the selected text and takes its place", () => {
  const edit = editor("a[x]b");
  const events = record(edit);
  edit.ime("update", "に");
  edit.ime("commit", "に");
  assert.equal(events[0], "compositionstart x");
  assert.equal(edit.host.innerHTML, "aにb");
});

test("a canceled composition puts an empty line back as it was", () => {
  for (const cancel of [edit => edit.ime("update", ""), edit => edit.ime("end"), edit => edit.ime("commit", "")]) {
    const edit = editor("<p>|<br></p>");
    edit.ime("update", "n");
    assert.equal(edit.host.innerHTML, "<p>n</p>");
    const events = record(edit);
    cancel(edit);
    assert.deepEqual([edit.host.innerHTML, edit.caret()], ["<p><br></p>", "0:0"]);
    assert.deepEqual(events.filter(event => event !== "selectionchange"),
      ["compositionupdate ", "beforeinput insertCompositionText ", "input insertCompositionText null", "compositionend "]);
  }
});

test("a commit without a composition is typed text", () => {
  const edit = editor("a|b");
  const events = record(edit);
  edit.ime("commit", "\u{1f468}‍\u{1f469}");
  assert.equal(edit.host.innerHTML, "a\u{1f468}‍\u{1f469}b");
  assert.deepEqual(events.slice(0, 2), ["beforeinput insertText \u{1f468}‍\u{1f469}", "input insertText \u{1f468}‍\u{1f469}"]);
});

test("losing the focus ends a composition and keeps its text", () => {
  const edit = editor("a|b");
  edit.ime("update", "に");
  const events = record(edit);
  edit.host.blur();
  assert.equal(edit.host.innerHTML, "aにb");
  assert.deepEqual(events.filter(event => event.startsWith("composition")), ["compositionend に"]);
});

test("text the page replaced is left alone, and the composition begins anew", () => {
  const edit = editor("<p>a|</p>");
  edit.ime("update", "に");
  edit.host.firstChild.replaceChildren("new");
  edit.selection.collapse(edit.host.firstChild.firstChild, 3);
  const events = record(edit);
  edit.ime("update", "ほ");
  assert.equal(edit.host.innerHTML, "<p>newほ</p>");
  assert.deepEqual(events.filter(event => event.startsWith("composition")), ["compositionend に", "compositionstart ", "compositionupdate ほ"]);
});

test("a composition goes where a compositionstart listener left the selection", () => {
  const edit = editor("<p>a<b>b</b>|c</p>");
  edit.host.addEventListener("compositionstart", () => edit.selection.collapse(edit.host.firstChild.lastChild, 1));
  edit.ime("update", "に");
  edit.ime("commit", "に");
  assert.equal(edit.host.innerHTML, "<p>a<b>b</b>cに</p>");
});

test("keys during a composition report it and do not edit", () => {
  const edit = editor("a|b");
  edit.ime("update", "に");
  const keys = [];
  edit.host.addEventListener("keydown", event => keys.push([event.isComposing, event.keyCode]));
  edit.key("Backspace");
  edit.key("x");
  assert.deepEqual(keys, [[true, 229], [true, 229]]);
  assert.equal(edit.host.innerHTML, "aにb");
});

test("the engine hears which text is composed, within the text it has", async () => {
  const { Journal } = await import("@vellium/dom/journal");
  const published = [];
  const write = Journal.prototype.documentSelection;
  const lengths = [];
  Journal.prototype.documentSelection = function (value) {
    published.push(value?.composition ?? null);
    if (value?.composition) lengths.push(edit.host.textContent.length - value.composition[1]);
    write.call(this, value);
  };
  let edit;
  try {
    edit = editor("ab|", { journal: true });
    edit.ime("update", "nihon");
    edit.ime("update", "日");
    assert.deepEqual(published.at(-1), [2, 3]);
    edit.ime("commit", "日本");
    assert.equal(published.at(-1), null);
    assert.ok(lengths.length > 1 && lengths.every(left => left >= 0));
  } finally {
    Journal.prototype.documentSelection = write;
  }
});

test("a number field keeps only the numeric part of a composition", () => {
  const { document, key, ime } = editor("|");
  for (const [commit, value] of [["\u5b57", "12"], ["4a", "142"]]) {
    const field = document.body.appendChild(document.createElement("input"));
    field.type = "number";
    field.focus();
    key("1");
    ime("start");
    ime("update", "\u5b57", [1, 1]);
    ime("commit", commit);
    key("2");
    assert.equal(field.value, value);
  }
  // The field loses the focus in the middle of one.
  const field = document.body.appendChild(document.createElement("input"));
  field.type = "number";
  field.focus();
  key("1");
  ime("update", "\u5b57", [1, 1]);
  field.blur();
  assert.equal(field.value, "1");
});
