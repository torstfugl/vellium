// SPDX-License-Identifier: MIT
// apps/lib-quill: Quill with its snow theme. Marks, headers, lists, code,
// links, pickers, undo, paste and an IME.

import { pageSteps } from "../scripts/page-state.mjs";

const line = (number) => `.ql-editor > :nth-child(${number})`;

const steps = pageSteps([
  ["click in the text", (act) => act.click(line(2), 60, 10)],
  ["type", (act) => act.type("new "), { shot: true }],
  ["enter", (act) => act.keys("End", "Enter")],
  ["undo", (act) => act.keys("ctrl+z", "ctrl+z")],
  ["redo", (act) => act.keys("ctrl+y")],
  ["pick a word", (act) => act.dblclick(line(1), 60, 16)],
  ["italic", (act) => act.keys("ctrl+i"), { shot: true }],
  ["strike by button", (act) => act.click(".ql-strike")],
  ["header picker", (act) => act.click(".ql-header .ql-picker-label"), { shot: true }],
  ["second header", (act) => act.click('.ql-header .ql-picker-item[data-value="2"]')],
  ["colour picker", (act) => act.click(".ql-color .ql-picker-label"), { shot: true }],
  ["colour", (act) => act.click(".ql-color .ql-picker-item:nth-of-type(9)")],
  ["align picker", (act) => act.click(".ql-align .ql-picker-label")],
  ["align right", (act) => act.click('.ql-align .ql-picker-item[data-value="right"]')],
  ["drag a selection", (act) => act.drag(line(2), 60, 40), { shot: true }],
  ["shift and arrows", (act) => act.keys("shift+ArrowUp", "shift+ArrowRight")],
  ["link", (act) => act.click(".ql-link"), { shot: true }],
  ["give the link", async (act) => {
    await act.type("https://vellium.dev");
    await act.keys("Enter");
  }],
  ["click a link", (act) => act.click(".ql-editor a", 5, 8), { shot: true }],
  ["list item", async (act) => {
    await act.click(".ql-editor li:nth-of-type(2)", 60, 10);
    await act.keys("End", "Enter");
    await act.type("Third");
  }],
  ["indent", (act) => act.keys("Home", "Tab")],
  ["outdent", (act) => act.keys("shift+Tab")],
  ["check list", (act) => act.click('.ql-list[value="check"]')],
  ["tick", (act) => act.click('.ql-editor li[data-list="unchecked"] .ql-ui', 5, 8), { shot: true }],
  ["type in the code", async (act) => {
    await act.click(".ql-code-block", 30, 10);
    await act.keys("End", "Enter");
    await act.type("a++;");
  }],
  ["markdown list", async (act) => {
    await act.click(".ql-editor > :last-child", 20, 10);
    await act.keys("End", "Enter", "-", "Space");
    await act.type("dash");
  }],
  ["copy and paste", (act) => act.keys("shift+Home", "ctrl+c", "End", "ctrl+v")],
  ["compose", (_act, driver) => driver.compose("ka")],
  ["commit", (_act, driver) => driver.commit("か")],
  ["select all", (act) => act.keys("ctrl+a"), { shot: true }],
  ["clean", (act) => act.click(".ql-clean")],
  ["remove all", (act) => act.keys("Backspace"), { shot: true }],
]);

export default {
  name: "lib-quill",
  dir: "apps/lib-quill",
  libraries: ["quill"],
  screenshotsReportOnly: "antialiased text on a selection differs by 0.6%",
  ...steps,
};
