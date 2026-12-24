// SPDX-License-Identifier: MIT
// Clicks, movement and deletion in inputs and textareas, as Chromium has them.

import test from "node:test";
import { compareInput } from "./input-parity.mjs";

const line = "alpha beta, gamma-delta  don't foo.bar 3.14 end";
const wrapped = "alpha beta gamma delta epsilon zeta\nshort\n\nverylongwordwithoutanybreaksatall x";
const input = value => `<input id=h value="${value}">`;
const area = (value, attributes = "rows=6") => `<textarea id=h cols=20 ${attributes}>${value}</textarea>`;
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
