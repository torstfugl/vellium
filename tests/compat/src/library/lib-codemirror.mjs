// SPDX-License-Identifier: MIT
// apps/lib-codemirror: CodeMirror 6 with its basic setup and JavaScript:
// typing, brackets, completion, folding, search, several cursors, selection
// by pointer and keys, undo and lines that come in while it scrolls.

import { pageSteps } from "../scripts/page-state.mjs";

const line = (number) => `.cm-line:nth-of-type(${number})`;

const steps = pageSteps([
  ["click in the text", (act) => act.click(line(3), 60, 8)],
  ["type at the end", async (act) => {
    await act.keys("End", "Enter");
    await act.type("const list = [1, (2");
  }, { shot: true }],
  ["over the brackets", (act) => act.type(")];")],
  ["enter in braces", async (act) => {
    await act.keys("Enter");
    await act.type("if (a) {");
    await act.keys("Enter");
  }],
  ["backspace", (act) => act.keys("Backspace", "Backspace", "ctrl+Backspace")],
  ["undo", (act) => act.keys("ctrl+z", "ctrl+z")],
  ["redo", (act) => act.keys("ctrl+y")],
  ["double click", (act) => act.dblclick(line(2), 80, 8), { shot: true }],
  ["add the next match", (act) => act.keys("ctrl+d", "ctrl+d")],
  ["type at each cursor", (act) => act.type("tally"), { shot: true }],
  ["escape", (act) => act.keys("Escape")],
  ["drag a selection", (act) => act.drag(line(5), 60, 50), { shot: true }],
  ["shift and arrows", (act) => act.keys("shift+ArrowDown", "shift+ArrowRight", "shift+End")],
  ["indent", (act) => act.keys("Tab"), { shot: true }],
  ["outdent", (act) => act.keys("shift+Tab")],
  ["comment", (act) => act.keys("ctrl+/")],
  ["fold", (act) => act.click('.cm-foldGutter .cm-gutterElement span[title="Fold line"]'), { shot: true }],
  ["unfold", (act) => act.click(".cm-foldPlaceholder")],
  ["search", async (act) => {
    await act.keys("ctrl+f");
    await act.type("result");
  }, { shot: true }],
  ["next match", (act) => act.keys("Enter", "Enter")],
  ["close search", (act) => act.keys("Escape")],
  ["wheel", (act) => act.wheel(".cm-scroller", 0, 900), { shot: true }],
  ["click after the wheel", (act) => act.click({ x: 160, y: 250 })],
  ["end of the text", (act) => act.keys("ctrl+End"), { shot: true }],
  ["complete", async (act, driver) => {
    await act.type("cons");
    await driver.waitForSelector(".cm-tooltip-autocomplete");
  }, { shot: true }],
  ["complete another", (act) => act.keys("ArrowDown")],
  ["page up", (act) => act.keys("Escape", "PageUp", "PageUp")],
  ["top", (act) => act.keys("ctrl+Home")],
  ["compose", (_act, driver) => driver.compose("ka")],
  ["commit", (_act, driver) => driver.commit("か")],
  ["select all", (act) => act.keys("ctrl+a")],
], {
  // CodeMirror hides it only for the user agents of WebKit and Chrome.
  skip: ".cm-selectionLayer",
});

export default {
  name: "lib-codemirror",
  dir: "apps/lib-codemirror",
  libraries: ["codemirror", "@codemirror/lang-javascript"],
  ...steps,
  screenshotsReportOnly:
    "Glyph positions differ: inline text widths are not rounded to 1/64 px.",
};
