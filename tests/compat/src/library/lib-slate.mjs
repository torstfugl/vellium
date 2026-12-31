// SPDX-License-Identifier: MIT
// apps/lib-slate: Slate. Typing, marks, blocks, an inline atom, a void block,
// decorations, selection by pointer and keys, undo, paste and an IME.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["click in the text", (act) => act.click(".editor p", 60, 9)],
  ["type", (act) => act.type("new ")],
  ["end and enter", async (act) => {
    await act.keys("End", "Enter");
    await act.type("Between");
  }, { shot: true }],
  ["undo", (act) => act.keys("ctrl+z", "ctrl+z")],
  ["redo", (act) => act.keys("ctrl+y")],
  ["pick a word", (act) => act.dblclick("h2", 30, 12), { shot: true }],
  ["italic by key", (act) => act.keys("ctrl+i")],
  ["bold by button", (act) => act.click(id("bold"))],
  ["type over it", (act) => act.type("note")],
  ["drag a selection", (act) => act.drag(".editor p", 70, 60), { shot: true }],
  ["shift and arrows", (act) => act.keys("shift+ArrowRight", "shift+ArrowUp", "shift+End")],
  ["remove it", (act) => act.keys("Backspace")],
  ["undo that", (act) => act.keys("ctrl+z")],
  ["click beside the atom", (act) => act.click(".mention", -3, 9)],
  ["over the atom", (act) => act.keys("ArrowRight", "ArrowRight", "ArrowRight")],
  ["remove the atom", (act) => act.keys("ArrowLeft", "ArrowLeft", "Backspace")],
  ["undo the atom", (act) => act.keys("ctrl+z")],
  ["pick the image", (act) => act.click(".image"), { shot: true }],
  ["from the image", (act) => act.keys("ArrowDown", "End")],
  ["type in the quote", (act) => act.type(" more")],
  ["make a quote", async (act) => {
    await act.click(".editor > :last-child", 20, 9);
    await act.click(id("quote"));
  }],
  ["copy and paste", (act) => act.keys("Home", "shift+End", "ctrl+c", "End", "ctrl+v", "ctrl+v")],
  ["join lines", (act) => act.keys("Home", "Backspace"), { shot: true }],
  ["compose", (_act, driver) => driver.compose("ka")],
  ["commit", (_act, driver) => driver.commit("か")],
  ["select all", (act) => act.keys("ctrl+a"), { shot: true }],
  ["search", async (act) => {
    await act.click(id("search"));
    await act.type("it");
  }, { shot: true }],
  ["search off", (act) => act.keys("Backspace", "Backspace")],
]);

export default {
  name: "lib-slate",
  dir: "apps/lib-slate",
  libraries: ["slate", "slate-react", "slate-history"],
  ...steps,
};
