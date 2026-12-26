// SPDX-License-Identifier: MIT
// Typing, deletion and Enter in editing hosts. The expected markup, carets and
// events are what the pinned Chromium produces for the same keys.

import assert from "node:assert/strict";
import test from "node:test";
import { editor, record } from "./fixtures/editing.js";
import { liveRangeCount } from "../dist/range.js";

/** Press the keys on marked markup: the markup that follows, and the caret. */
function pressed(markup, keys, options) {
  const edit = editor(markup, options);
  for (const key of keys) {
    const parts = key === "+" ? [key] : key.split("+");
    const name = parts.pop();
    edit.key(name, { ctrlKey: parts.includes("Control"), shiftKey: parts.includes("Shift"), altKey: parts.includes("Alt"), metaKey: parts.includes("Meta") });
  }
  return [edit.host.innerHTML, edit.caret()];
}
const island = '<span contenteditable="false">@m</span>';
const pre = { state: "plaintext-only" };

function check(cases) {
  for (const [markup, keys, html, caret, options] of cases) {
    assert.deepEqual(pressed(markup, keys, options), [html, caret], `${markup} ${keys.join(" ")}`);
  }
}

test("typed text continues the Text node beside the caret", () => {
  check([
    ["ab|cd", ["x"], "abxcd", "#0:3"],
    ["|", ["x"], "x", "#0:1"],
    ["a[b]c", ["x"], "axc", "#0:2"],
    ["<p>|<br></p>", ["x"], "<p>x</p>", "#0/0:1"],
    ["<p>a<b>|bo</b></p>", ["x"], "<p>ax<b>bo</b></p>", "#0/0:2"],
    ["<p><b>bo</b>|</p>", ["x"], "<p><b>box</b></p>", "#0/0/0:3"],
    ["<p>a<b>b</b>|c</p>", ["x"], "<p>a<b>bx</b>c</p>", "#0/1/0:2"],
    ["<p>a<b>|</b></p>", ["x"], "<p>ax<b></b></p>", "#0/0:2"],
    ["<p>a<b>[b]</b>c</p>", ["x"], "<p>a<b>x</b>c</p>", "#0/1/0:1"],
    ["<p>a[<b>b]</b></p>", ["x"], "<p>a<b>x</b></p>", "#0/1/0:1"],
    ["<p>[a<b>b]</b>c</p>", ["x"], "<p>xc</p>", "#0/0:1"],
    ["<p>a[b</p><p>c]d</p>", ["x"], "<p>axd</p>", "#0/0:2"],
    ["<p>[ab]</p><p>c</p>", ["x"], "<p>x</p><p>c</p>", "#0/0:1"],
    ["<div><br></div>|", ["x"], "<div>x</div>", "#0/0:1"],
  ]);
});

test("typed text stays out of islands, replaced content and the edges of links", () => {
  check([
    [`<p>a${island}|b</p>`, ["x"], `<p>a${island}xb</p>`, "#0/2:1"],
    [`<p>${island}|</p>`, ["x"], `<p>${island}x</p>`, "#0/1:1"],
    [`<p>|${island}</p>`, ["x"], `<p>x${island}</p>`, "#0/0:1"],
    [`<p>${island}|<br></p>`, ["x"], `<p>${island}x</p>`, "#0/1:1"],
    ["<p>a<img>|<b>b</b></p>", ["x"], "<p>a<img>x<b>b</b></p>", "#0/2:1"],
    ["<p>a<b><img>|</b><img><br></p>", ["x"], "<p>a<b><img>x</b><img><br></p>", "#0/1/1:1"],
    ["<p>a<br>|<br></p>", ["x"], "<p>a<br>x</p>", "#0/2:1"],
    ['<p><a href="x">b|</a></p>', ["x"], '<p><a href="x">b</a>x</p>', "#0/1:1"],
    ['<p><a href="x">b</a>|c</p>', ["x"], '<p><a href="x">b</a>xc</p>', "#0/1:1"],
    ['<p><a href="x">|b</a></p>', ["x"], '<p>x<a href="x">b</a></p>', "#0/0:1"],
  ]);
});

test("typed spaces stay visible, and settle once text follows", () => {
  check([
    ["ab|", [" "], "ab&nbsp;", "#0:3"],
    ["ab|", [" ", "c"], "ab c", "#0:4"],
    ["|b", [" ", " ", " ", " "], "&nbsp; &nbsp; b", "#0:4"],
    ["a|", [" ", " ", " ", " "], "a&nbsp; &nbsp;&nbsp;", "#0:5"],
    ["ab |cd", [" "], "ab&nbsp; cd", "#0:4"],
    ["<p>a<br>|b</p>", [" "], "<p>a<br>&nbsp;b</p>", "#0/2:1"],
    ["ab  |cd", ["x"], "ab xcd", "#0:4"],
    ["ab |", ["x"], "abx", "#0:3"],
    ["a [b] c", ["Backspace"], "a&nbsp; c", "#0:2"],
  ]);
});

test("Backspace and Delete take a cluster, a mark or an island at a time", () => {
  const family = "\u{1f468}‍\u{1f469}‍\u{1f467}";
  check([
    ["ab|cd", ["Backspace"], "acd", "#0:1"],
    ["ab|cd", ["Shift+Backspace"], "acd", "#0:1"],
    ["ab|cd", ["Delete"], "abd", "#0:2"],
    ["a|", ["Backspace"], "<br>", ":0"],
    ["<p>a|</p><p>b</p>", ["Backspace"], "<p><br></p><p>b</p>", "0:0"],
    ["<p>a<br>b|</p>", ["Backspace"], "<p>a<br><br></p>", "0:2"],
    ["<p>a<br>b|</p>", ["Backspace", "Backspace"], "<p>a<br></p>", "#0/0:1"],
    ["<p>a<br>|b</p>", ["Backspace"], "<p>ab</p>", "#0/0:1"],
    ["<p>a|<br>b</p>", ["Delete"], "<p>ab</p>", "#0/0:1"],
    ["<p><code>b</code>|c</p>", ["Backspace"], "<p>c</p>", "#0/0:0"],
    ["<p>a<code>|bc</code></p>", ["Backspace"], "<p><code>bc</code></p>", "#0/0/0:0"],
    ["<p><code>b|</code>c</p>", ["Delete"], "<p><code>b</code></p>", "#0/0/0:1"],
    [`<p>a${island}|b</p>`, ["Backspace"], "<p>ab</p>", "#0/0:1"],
    [`<p>a|${island}b</p>`, ["Delete"], "<p>ab</p>", "#0/0:1"],
    ["<p>a[b</p><p>c]d</p>", ["Backspace"], "<p>ad</p>", "#0/0:1"],
    ["<p>[ab</p><p>cd]</p>", ["Backspace"], "<p><br></p>", "0:0"],
    [`a${family}|b`, ["Backspace"], "ab", "#0:1"],
    [`a|${family}b`, ["Delete"], "ab", "#0:1"],
    ["aé̂|b", ["Backspace"], "aéb", "#0:3"],
    ["a|éb", ["Delete"], "ab", "#0:1"],
    ["\u{1f1f3}\u{1f1f4}\u{1f1f3}\u{1f1f4}|", ["Backspace"], "\u{1f1f3}\u{1f1f4}", "#0:4"],
    ["a\u{1f44d}\u{1f3fd}|", ["Backspace"], "a", "#0:1"],
    ["a1️⃣|", ["Backspace"], "a", "#0:1"],
    ["a❤️|", ["Backspace"], "a", "#0:1"],
    ["\u{1f3f4}\u{e0067}\u{e0062}\u{e007f}|x", ["Backspace"], "x", "#0:0"],
    ["ก็|", ["Backspace"], "ก", "#0:1"],
    ["לָ|", ["Backspace"], "ל", "#0:1"],
  ]);
});

test("Enter splits the block and keeps empty lines open", () => {
  check([
    ["ab|cd", ["Enter"], "ab<div>cd</div>", "#1/0:0"],
    ["|", ["Enter"], "<div><br></div><div><br></div>", "1:0"],
    ["|ab", ["Enter"], "<div><br></div>ab", "#1:0"],
    ["<p>ab|cd</p>", ["Enter"], "<p>ab</p><p>cd</p>", "#1/0:0"],
    ["<p>ab|</p>", ["Enter"], "<p>ab</p><p><br></p>", "1:0"],
    ["<p>|ab</p>", ["Enter"], "<p><br></p><p>ab</p>", "#1/0:0"],
    ["<p>a[b</p><p>c]d</p>", ["Enter"], "<p>a</p><p>d</p>", "#1/0:0"],
    ["<p><b>a|b</b></p>", ["Enter"], "<p><b>a</b></p><p><b>b</b></p>", "#1/0/0:0"],
    ["<p><b>ab|</b></p>", ["Enter", "x"], "<p><b>ab</b></p><p><b>x</b></p>", "#1/0/0:1"],
    ["<p>a |b</p>", ["Enter"], "<p>a&nbsp;</p><p>b</p>", "#1/0:0"],
    ["<p>a<br>|b</p>", ["Enter"], "<p>a<br><br></p><p>b</p>", "#1/0:0"],
    ["<h1>ab|</h1>", ["Enter"], "<h1>ab</h1><div><br></div>", "1:0"],
    ["<h1>a|b</h1>", ["Enter"], "<h1>a</h1><h1>b</h1>", "#1/0:0"],
    ["<pre>a|b</pre>", ["Enter"], "<pre>a<br>b</pre>", "#0/2:0"],
    ["<table><tr><td>a|b</td></tr></table>", ["Enter"], "<table><tr><td>a<br>b</td></tr></table>", "#0/0/0/2:0"],
  ]);
});

test("Enter in a list adds an item, and leaves the list from an empty one", () => {
  check([
    ["<ul><li>a|b</li></ul>", ["Enter"], "<ul><li>a</li><li>b</li></ul>", "#0/1/0:0"],
    ["<ul><li>a</li><li>|<br></li></ul>", ["Enter"], "<ul><li>a</li></ul><div><br></div>", "1:0"],
    ["<ul><li>a<ul><li>|<br></li></ul></li></ul>", ["Enter"], "<ul><li>a</li><li><br></li></ul>", "0/1:0"],
    ["<ul><li>a|<ul><li>b</li></ul></li></ul>", ["Enter"], "<ul><li>a</li><li><br><ul><li>b</li></ul></li></ul>", "0/1:0"],
    ["<ul><li><p>a|b</p></li></ul>", ["Enter"], "<ul><li><p>a</p></li><li><p>b</p></li></ul>", "#0/1/0/0:0"],
  ]);
});

test("Shift+Enter breaks the line, as does Enter in a plaintext-only host", () => {
  check([
    ["<p>ab|cd</p>", ["Shift+Enter"], "<p>ab<br>cd</p>", "#0/2:0"],
    ["<p>ab|</p>", ["Shift+Enter"], "<p>ab<br><br></p>", "0:2"],
    ["<p>ab|</p>", ["Shift+Enter", "x"], "<p>ab<br>x</p>", "#0/2:1"],
    ["<div>|<br></div>", ["Shift+Enter"], "<div><br><br></div>", "0:1"],
    ["ab|cd", ["Enter"], "ab\ncd", "#2:0", pre],
    ["ab|cd", ["Shift+Enter"], "ab\ncd", "#2:0", pre],
    ["ab|cd", ["Enter", "x"], "ab\nxcd", "#2:1", pre],
  ]);
});

test("an edit sends its events in Chromium's order around one mutation", async () => {
  const edit = editor("<p>ab|cd</p>");
  const { host, document } = edit;
  const observed = [];
  new edit.document.defaultView.MutationObserver(records => {
    for (const { type, oldValue, target } of records) observed.push([type, oldValue, target.data]);
  }).observe(host, { characterData: true, characterDataOldValue: true, childList: true, subtree: true });
  const text = host.firstChild.firstChild;
  host.addEventListener("beforeinput", event => {
    assert.equal(event.target, host);
    assert.equal(event.cancelable, true);
    const [range] = event.getTargetRanges();
    assert.deepEqual([range.startContainer, range.startOffset, range.endOffset], [text, 2, 2]);
    assert.equal(text.data, "abcd");
  }, { once: true });
  host.addEventListener("input", event => {
    assert.equal(event.cancelable, false);
    assert.equal(text.data, "abxcd");
    assert.deepEqual(event.getTargetRanges(), []);
  });
  const events = record(edit);
  edit.key("x");
  await new Promise(resolve => setTimeout(resolve));
  assert.deepEqual(events, ["keydown", "keypress", "beforeinput insertText x", "input insertText x", "selectionchange"]);
  assert.deepEqual(observed, [["characterData", "abcd", "abxcd"]]);
  assert.equal(document.getSelection().anchorNode, text);
});

test("dead keys and AltGr type the characters they make", () => {
  const { host, key } = editor("|");
  for (const name of ["å", "Ø"]) key(name);
  key("Dead");
  assert.equal(host.textContent, "åØ");
  key("é");
  assert.equal(host.textContent, "åØé");
  const edit = editor("|");
  const events = record(edit);
  edit.down("AltGraph", { code: "AltRight", ctrlKey: true, altKey: true });
  edit.down("@", { ctrlKey: true, altKey: true });
  edit.down("a", { ctrlKey: true });
  assert.equal(edit.host.textContent, "@");
  assert.equal(events.filter(event => event.startsWith("input")).length, 1);
});

test("a canceled key or beforeinput leaves the host alone", () => {
  for (const type of ["keydown", "keypress", "beforeinput"]) {
    const edit = editor("ab|cd");
    edit.host.addEventListener(type, event => event.preventDefault());
    const events = record(edit);
    edit.key("x");
    assert.equal(edit.host.innerHTML, "abcd", type);
    assert.equal(events.some(event => event.startsWith("input ")), false, type);
  }
});

test("each key names its edit, and a deletion names what it would take", () => {
  for (const [markup, key, modifiers, inputType, range, options] of [
    ["ab|cd", "Backspace", {}, "deleteContentBackward", "#0:1~#0:2"],
    ["ab|cd", "Delete", {}, "deleteContentForward", "#0:2~#0:3"],
    ["a[b]c", "Backspace", {}, "deleteContentBackward", "#0:1~#0:2"],
    ["|ab", "Backspace", {}, "deleteContentBackward", "#0:0~#0:0"],
    ["ab|cd", "Enter", {}, "insertParagraph", "#0:2~#0:2"],
    ["ab|cd", "Enter", { shiftKey: true }, "insertLineBreak", "#0:2~#0:2"],
    ["ab|cd", "Enter", {}, "insertLineBreak", undefined, pre],
    [`<p>a${island}|b</p>`, "Backspace", {}, "deleteContentBackward", "#0/0:1~#0/2:0"],
    ["<p>a<img>|b</p>", "Backspace", {}, "deleteContentBackward", "0:1~0:2"],
  ]) {
    const edit = editor(markup, options);
    let seen;
    edit.host.addEventListener("beforeinput", event => {
      event.preventDefault();
      const [target] = event.getTargetRanges();
      seen = [event.inputType, target && `${edit.path(target.startContainer, target.startOffset)}~${edit.path(target.endContainer, target.endOffset)}`];
    });
    edit.key(key, modifiers);
    assert.deepEqual(seen, [inputType, range], `${markup} ${key}`);
  }
});

test("an edit goes where a beforeinput listener left the selection", () => {
  const edit = editor("<p>ab|</p><p>cd</p>");
  edit.host.addEventListener("beforeinput", () => edit.selection.collapse(edit.host.lastChild.firstChild, 1));
  edit.key("x");
  assert.equal(edit.host.innerHTML, "<p>ab</p><p>cxd</p>");
});

test("deletion at the edge of the only text changes nothing and sends no input", () => {
  const edit = editor("<p>|ab</p>");
  const events = record(edit);
  edit.key("Backspace");
  assert.equal(edit.host.innerHTML, "<p>ab</p>");
  assert.deepEqual(events, ["keydown", "beforeinput deleteContentBackward null"]);
});

test("execCommand edits the selection with no beforeinput", () => {
  for (const [markup, command, value, html, inputType, data] of [
    ["a[b]c", "insertText", "xy", "axyc", "insertText", "xy"],
    ["a[b]c", "insertText", "", "ac", "insertText", ""],
    ["a[b]c", "delete", "", "ac", "deleteContentBackward", "null"],
    ["ab|c", "forwardDelete", "", "ab", "deleteContentForward", "null"],
    ["ab|c", "insertParagraph", "", "ab<div>c</div>", "insertParagraph", "null"],
    ["ab|c", "insertLineBreak", "", "ab<br>c", "insertLineBreak", "null"],
  ]) {
    const edit = editor(markup);
    const events = record(edit);
    assert.equal(edit.document.queryCommandSupported(command), true);
    assert.equal(edit.document.queryCommandEnabled(command), true);
    assert.equal(edit.document.execCommand(command, false, value), true);
    assert.equal(edit.host.innerHTML, html, command);
    assert.deepEqual(events, [`input ${inputType} ${data}`]);
  }
  const { document, host } = editor("a|b");
  host.blur();
  assert.equal(document.execCommand("insertText", false, "x"), false);
  assert.equal(document.queryCommandEnabled("insertText"), false);
  assert.equal(document.execCommand("bold"), false);
  assert.equal(document.queryCommandSupported("bold"), false);
});

test("fields edit by the same clusters, and by command", () => {
  const { document, key } = editor("|");
  const field = document.body.appendChild(document.createElement("input"));
  const family = "\u{1f468}‍\u{1f469}";
  field.value = `a${family}é`;
  field.focus();
  field.setSelectionRange(8, 8);
  key("Backspace");
  assert.equal(field.value, `a${family}e`);
  key("ArrowLeft");
  key("ArrowLeft");
  assert.equal(field.selectionStart, 1);
  key("Delete");
  assert.equal(field.value, "ae");
  const events = [];
  for (const type of ["beforeinput", "input"]) field.addEventListener(type, event => events.push(`${event.type} ${event.data}`));
  field.setSelectionRange(1, 2);
  assert.equal(document.execCommand("insertText", false, "Z"), true);
  assert.equal(document.execCommand("delete"), true);
  assert.equal(field.value, "a");
  assert.deepEqual(events, ["input Z", "input null"]);
});

test("a deletion that ends in a nested table keeps what follows it in the outer cell", () => {
  const edit = editor("<table><tr><td>ab[cd<table><tr><td>g]h</td><td>k1</td></tr></table><p>k2</p></td></tr></table>");
  edit.key("Delete");
  assert.equal(edit.host.textContent, "abhk1k2");
});

test("the formatting of deleted text is gone once the caret has moved", () => {
  const edit = editor("<p>a<b>x|</b></p><p>z</p>");
  edit.key("Backspace");
  const [node, offset] = [edit.selection.anchorNode, edit.selection.anchorOffset];
  edit.selection.collapse(edit.host.lastChild.firstChild, 1);
  edit.key("y");
  edit.selection.collapse(node, offset);
  edit.key("c");
  assert.equal(edit.host.innerHTML, "<p>ac</p><p>zy</p>");

  const kept = editor("<p>a<b>x|</b></p>");
  kept.key("Backspace");
  kept.key("c");
  assert.equal(kept.host.innerHTML, "<p>a<b>c</b></p>");
});

test("the ranges that a key makes for itself are not kept up to date for longer", () => {
  const edit = editor("<p>one| two</p>");
  const kept = key => {
    const before = liveRangeCount();
    for (let count = 0; count < 20; count++) edit.key(key);
    return (liveRangeCount() - before) / 20;
  };
  assert.deepEqual([kept("a"), kept("Backspace")], [1, 1]);
  assert.equal(edit.host.innerHTML, "<p>one two</p>");
});

test("a dead key that does not go with the next one is typed on its own", () => {
  const edit = editor("<p>a|b</p>"), events = record(edit);
  edit.down("x", { code: "KeyX", text: "^x" });
  assert.equal(edit.host.innerHTML, "<p>a^xb</p>");
  assert.equal(edit.caret(), "#0/0:3");
  assert.deepEqual(events.filter(event => event !== "selectionchange"), ["keydown",
    "keypress", "beforeinput insertText ^", "input insertText ^", "keypress", "beforeinput insertText x", "input insertText x"]);
  edit.down("Dead", { code: "BracketRight", text: "^^" });
  assert.equal(edit.host.innerHTML, "<p>a^x^^b</p>");
  // A canceled keypress only takes its own character along.
  edit.host.addEventListener("keypress", event => { if (event.key === "~") event.preventDefault(); });
  edit.down("x", { text: "~x" });
  assert.equal(edit.host.innerHTML, "<p>a^x^^xb</p>");
  edit.host.addEventListener("keydown", event => event.preventDefault());
  edit.down("x", { text: "^x" });
  assert.equal(edit.host.innerHTML, "<p>a^x^^xb</p>");

  const field = edit.document.body.appendChild(edit.document.createElement("input"));
  field.focus();
  edit.down("x", { text: "^x" });
  assert.equal(field.value, "^x");
});
