// SPDX-License-Identifier: MIT
// apps/lib-cmdk: a command menu in the page and one in a dialog, filtered
// and ordered while typing, walked with keys, pointer and wheel.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["arrows", async (act) => {
    await act.click(id("input"));
    await act.keys("ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown");
  }, { shot: true }],
  ["end", (act) => act.keys("End")],
  ["loop", (act) => act.keys("ArrowDown")],
  ["by group", (act) => act.keys("alt+ArrowDown")],
  ["filter", (act) => act.type("file"), { shot: true }],
  ["enter", (act) => act.keys("Enter")],
  ["nothing found", (act) => act.type("xx"), { shot: true }],
  ["another word", async (act) => {
    await act.keys("ctrl+a");
    await act.type("larger");
  }],
  ["cleared", (act) => act.keys("ctrl+a", "Backspace"), { shot: true }],
  ["wheel", (act) => act.wheel(id("list"), 0, 90)],
  ["hover", (act) => act.hover(id("Undo"))],
  ["click", (act) => act.click(id("Select all"))],
  ["dialog", (act) => act.keys("ctrl+k"), { shot: true }],
  ["dialog filter", (act) => act.type("wi")],
  ["pick in the dialog", (act) => act.keys("ArrowDown", "Enter")],
  ["dialog again", (act) => act.keys("ctrl+k", "Escape")],
]);

export default { name: "lib-cmdk", dir: "apps/lib-cmdk", libraries: ["cmdk"], ...steps };
