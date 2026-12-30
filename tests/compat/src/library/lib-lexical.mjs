// SPDX-License-Identifier: MIT
// apps/lib-lexical: a Lexical editor with headings, marks, lists and
// history: typing, splitting and joining blocks, marks by key and button,
// indents, selection by pointer and keys, copy and paste, and an IME.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["type in the last line", async (act) => {
    await act.click(".editor > p:last-child", 20, 8);
    await act.type("Then more");
  }, { shot: true }],
  ["bold by key", async (act) => {
    await act.keys("ctrl+b");
    await act.type(" text");
    await act.keys("ctrl+b");
    await act.type(" end");
  }],
  ["split", (act) => act.keys("ArrowLeft", "ArrowLeft", "Enter")],
  ["join", (act) => act.keys("Backspace")],
  ["undo", (act) => act.keys("ctrl+z", "ctrl+z")],
  ["redo", (act) => act.click(id("redo"))],
  ["double click a word", (act) => act.dblclick(".editor > p", 80, 10), { shot: true }],
  ["bold by button", (act) => act.click(id("bold"))],
  ["drag over blocks", (act) => act.drag(".editor > h2", 20, 70), { shot: true }],
  ["type over it", (act) => act.type("New ")],
  ["undo it", (act) => act.click(id("undo"))],
  ["make a heading", async (act) => {
    await act.click(".editor > p", 100, 10);
    await act.click(id("heading"));
  }, { shot: true }],
  ["a new item", async (act) => {
    await act.click(".editor li:nth-child(2)", 100, 10);
    await act.keys("End", "Enter");
    await act.type("Punched cards");
  }],
  ["indent", (act) => act.keys("Tab"), { shot: true }],
  ["leave the list", (act) => act.keys("Enter", "Enter", "Enter")],
  ["words by keys", (act) => act.keys("ArrowUp", "ctrl+ArrowRight", "ctrl+shift+ArrowRight")],
  ["copy and paste", (act) => act.keys("ctrl+c", "ctrl+End", "ctrl+v"), { shot: true }],
  ["select all", (act) => act.keys("ctrl+a")],
  ["cut", (act) => act.keys("ctrl+x"), { shot: true }],
  ["paste it", (act) => act.keys("ctrl+v"), { shot: true }],
  ["compose", (_act, driver) => driver.compose("ne")],
  ["commit", (_act, driver) => driver.commit("né")],
  ["delete words", (act) => act.keys("ctrl+Backspace", "ctrl+Backspace", "Home", "Delete")],
]);

export default { name: "lib-lexical", dir: "apps/lib-lexical", libraries: ["lexical", "@lexical/react"], ...steps };
