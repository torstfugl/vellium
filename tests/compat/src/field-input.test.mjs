// SPDX-License-Identifier: MIT
// Clicks, movement and deletion in inputs and textareas, as Chromium has them.

import test from "node:test";
import { compareInput } from "./input-parity.mjs";

const line = "alpha beta, gamma-delta  don't foo.bar 3.14 end";
const wrapped = "alpha beta gamma delta epsilon zeta\nshort\n\nverylongwordwithoutanybreaksatall x";
const input = value => `<input id=h value="${value}">`;
const area = (value, attributes = "rows=6") => `<textarea id=h cols=20 ${attributes}>${value}</textarea>`;
const narrow = `<textarea id=h rows=9 style="width:78px;padding:0;overflow:hidden">|aa bb cc dd\nee ff gg hh\nii jj kk ll</textarea>`;
const at = (x, y = 12) => ({ id: "h", x, y });

const presses = [input(line), area(`${line}\n\nsecond line`, "rows=4")].flatMap(field =>
  [3, 60, 130, 190].flatMap(x => (field.startsWith("<input") ? [12] : [12, 40, 96]).flatMap(y =>
    [1, 2, 3].map(count => [field, { click: at(x, y), count }]))));

test("presses in fields select what they do in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000,
}, () => compareInput([
  ...presses,
  ...[1, 2, 3].flatMap(count => [
    [area(line), { drag: [at(30), at(130)], count }],
    [area(line), { drag: [at(130), at(30)], count }],
    [area(line), { click: at(60), count }, { click: at(150), hold: "shift" }, { click: at(10), hold: "shift" }, "x", "ctrl+z"],
  ]),
  // Above the first line and below the last one.
  [`<input id=h value="ab|cd" style="padding:20px">`, { click: at(60, 4) }, { click: at(60, 62) }, { click: at(60, 30) }],
  [area("ab\ncd ef"), { click: at(40, 140) }, { click: at(40, 2) }],
  // Words stay hidden in a password.
  [`<input id=h type=password value="ab cd">`, { click: at(5), count: 2 }],
  // Nothing is under the pointer where the button comes up.
  [area(line), { drag: [at(30), [600, 500]] }],
]));

test("keys in fields move and delete as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000,
}, () => compareInput([
  // Lines are those on screen, and the end of a wrapped one is not the start of the next.
  [area(`|${wrapped}`), "End", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowUp", "ArrowUp", "ArrowUp", "ArrowUp", "Home"],
  [area(`|${wrapped}`), "End", "ArrowRight", "End", "End", "Home", "Home"],
  [area(`|${wrapped}`), "ArrowDown", "End", "x", "Home", "y"],
  [area(`|${wrapped}`), "PageDown", "PageUp", "shift+PageDown"],
  [area(`|${wrapped}`), "shift+End", "shift+ArrowDown", "shift+Home", "ArrowDown"],
  [area(`|${wrapped}`), "ctrl+End", "Home", "End", "ArrowUp", "End", "ctrl+ArrowDown", "ctrl+ArrowUp", "ctrl+shift+ArrowUp"],
  [input("a|bc"), "ArrowDown", "ArrowUp", "shift+ArrowDown", "PageUp"],
  // A selection that ends where a line wraps ends on the line before, but with Shift and up or down on the one after.
  // Where the next line has the caret at the same offset, Control goes no further.
  ...["ArrowUp", "ArrowDown", "Home", "End", "ctrl+ArrowUp", "ctrl+ArrowDown"].flatMap(key => [key, `shift+${key}`]).flatMap(key =>
    ["forward", "backward"].map(direction =>
      [narrow, { run: `host.setSelectionRange(${direction === "forward" ? "15, 18" : "18, 21"}, "${direction}")` }, key])),
  // A key that moves nothing leaves the place that up and down keep.
  [narrow.replace("|", "").replace("cc", "c|c"), "ctrl+ArrowUp", "Home", "End", "ctrl+ArrowDown", "End", "End", "ArrowUp"],
  // Words.
  [input("one two| three"), "ctrl+Backspace", "ctrl+Delete", "ctrl+z"],
  [input("one [two] three"), "ctrl+Backspace"],
  [area(`|${wrapped}`), "ctrl+Backspace", "ctrl+Delete", "ctrl+Delete"],
  [`<input id=h type=password value="ab cd|">`, "ctrl+Backspace"],
  // Only a selection of text sends a select event.
  [input("ab|cd"), "shift+ArrowRight", "ArrowRight", "ArrowLeft"],
  // Tab selects an input's text, but not a textarea's.
  [`${area("abc")}<input id=i value=def><textarea id=j>ghi</textarea>`, { click: { id: "i", x: 5, y: 5 } }, "Tab"],
]));

test("undo in fields takes back the steps that it does in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000,
}, () => compareInput([
  ["Backspace", "Backspace", "x"], ["x", "y", "Backspace", "z"], ["Backspace", "Delete"], ["x", "Delete"], ["Delete", "x"], ["Delete", "Backspace"],
  ["Backspace", "x", "Backspace", "y"], ["x", "Enter", "y"], ["Enter", "Backspace"], ["x", "ArrowLeft", "y"], ["shift+ArrowLeft", "x", "y"],
  ["ctrl+End", "x", "ArrowRight", "y"], ["ctrl+End", "x", "End", "y"], ["shift+ArrowLeft", "Backspace", "Backspace"], ["shift+ArrowLeft", "ctrl+x", "Delete"], ["x", "ctrl+Backspace", "y"], ["ctrl+Delete", "ctrl+Delete"],
].map(keys => [area("abc|def ghi jkl"), ...keys, "ctrl+z", "ctrl+z", "ctrl+z"]).concat([
  // Deleting ends the step where it joins two lines or leaves one empty.
  ["x", "Delete", "y"], ["Delete", "Delete", "x"], ["Delete", "x"], ["Enter", "Delete", "x"], ["Enter", "Enter", "Delete", "x"],
  ["x", "Delete", { compose: "k" }, { commit: "漢" }], ["Backspace", "Delete", "x"], ["Home", "Backspace", "Backspace", "x"],
  ["Backspace", "Backspace", "x"], ["Home", "Delete", "Delete", "x"], ["ArrowLeft", "Enter", "Delete", "x"],
].map(keys => [area("a\n\nbc|\n\nde"), ...keys, "ctrl+z", "ctrl+z", "ctrl+z"]))));

const focus = id => ({ run: `document.getElementById("${id}").focus()` });
const value = { run: 'log.push(["value", host.value])' };

test("fields report what the user entered as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000,
}, () => compareInput([
  // A number is typed one character at a time, and shows before it is one.
  ["<input id=h type=number>", focus("h"), "1", ".", value, "5", "x", "e", value, "Backspace", value, "Backspace", "Backspace", "Backspace"],
  ["<input id=h type=number>", focus("h"), "-", value, "3", "Home", "1", value],
  ["<input id=h type=number>", focus("h"), "ArrowUp", "ArrowUp", "ArrowDown", "5", "ArrowUp"],
  ["<input id=h type=number value=5 min=3 max=6 step=2>", focus("h"), "ArrowUp", "ArrowDown"],
  // A change event comes with Enter or before the blur, and only for a value that is another one.
  ["<input id=h value=a><input id=i>", focus("h"), "x", focus("i")],
  ["<input id=h value=a><input id=i>", focus("h"), "x", "Backspace", focus("i")],
  ["<input id=h value=a><input id=i>", focus("h"), "x", "Enter", "y", "Backspace", focus("i")],
  ["<textarea id=h>a</textarea><input id=i>", focus("h"), "x", focus("i")],
  ["<form id=f onsubmit='event.preventDefault()'><input id=h value=a></form>", focus("h"), "x", "Enter"],
  // Typing what is selected moves the caret on.
  [input("a[b]b"), "b", "b"],
  [`<input id=h maxlength=3 value="ab|">`, "x", "y"],
  // A composition can be taken back.
  [input("a|b"), { compose: "に" }, { compose: "" }],
  [input("a|b"), { compose: "に" }, { compose: "にほ" }, { commit: "日本" }],
  // One that was given up leaves nothing to redo.
  [input("a|b"), "x", "ctrl+z", { compose: "に" }, { compose: "" }, "ctrl+y"],
  // Keys that act on links, summaries and radio buttons.
  ["<a id=a href='#x'>x</a>", focus("a"), "Enter"],
  ["<details><summary id=a>x</summary>y</details>", focus("a"), "Enter", " "],
  ["<input id=a type=radio name=r><input type=radio name=r disabled><input id=b type=radio name=r>", focus("a"), "ArrowDown", "ArrowRight", "ArrowUp"],
  // The page takes what happens where nothing is.
  ["<p id=p>text</p>", { move: { id: "p", at: 1 } }, { move: [600, 500] }, { move: { id: "p", at: 1 } }],
  ["<p id=p>text</p><p id=q>more</p>", { move: { id: "p", at: 1 } }, { run: "document.getElementById('p').remove()" }],
]));

// The two sides see another number of drag events, since DevTools replays the drag.
test("text dropped on a field goes where Chromium puts it", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000,
}, () => compareInput([area("abc"), input("abc")].map(field =>
  [`<p id=p>one two three</p>${field}`, { click: { id: "p", at: 5 }, count: 2 }, { drag: [{ id: "p", at: 5 }, at(15, 10)] }]), { events: false }));

test("a field that is removed reports its change and blur first", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000,
}, () => compareInput(
  ["host.remove()", "host.parentNode.remove()", "host.parentNode.innerHTML = '<i>x</i>'", "document.body.append(host)"].flatMap(leave => [
    ["<div><input id=h value='|'></div>", "a"],
    ["<div><textarea id=h>|</textarea></div>"],
    ["<div><div id=h contenteditable><p>|a</p></div></div>", "x"],
  ].map(steps => [...steps, { run: `${leave}; getSelection().removeAllRanges()` }]))));
