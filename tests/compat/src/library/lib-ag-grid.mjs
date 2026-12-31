// SPDX-License-Identifier: MIT
// apps/lib-ag-grid: AG Grid Community with 1,000 rows. Sorting, filters,
// a quick filter, selection, editing, keys, columns that resize and move, and
// scrolling with a pinned column.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;
const head = (name) => `.ag-header-cell[col-id="${name}"]`;
const cell = (row, name) => `.ag-row[row-index="${row}"] [col-id="${name}"]`;

const steps = pageSteps([
  ["sort", (act) => act.click(`${head("price")} .ag-header-cell-label`), { shot: true }],
  ["sort down", (act) => act.click(`${head("price")} .ag-header-cell-label`)],
  ["focus a cell", (act) => act.click(cell(3, "make"))],
  ["cell keys", (act) => act.keys("ArrowRight", "ArrowDown", "ArrowDown", "ArrowLeft")],
  ["page down", (act) => act.keys("PageDown"), { shot: true }],
  ["to the end", (act) => act.keys("ctrl+End")],
  ["to the start", (act) => act.keys("ctrl+Home")],
  ["edit", async (act) => {
    await act.dblclick(cell(1, "make"));
    await act.type("Volvo");
  }, { shot: true }],
  ["edit ends", (act) => act.keys("Enter")],
  ["edit and leave", async (act) => {
    await act.keys("ArrowRight", "Enter");
    await act.type("x");
    await act.keys("Escape");
  }],
  ["pick rows", async (act) => {
    await act.click('.ag-row[row-index="2"] .ag-checkbox-input');
    await act.click('.ag-row[row-index="4"] .ag-checkbox-input');
  }],
  ["pick all", (act) => act.click(".ag-header-select-all .ag-checkbox-input, .ag-header-select-all input")],
  ["resize", (act) => act.drag(`${head("make")} .ag-header-cell-resize`, 60, 0)],
  ["resize back", (act) => act.dblclick(`${head("make")} .ag-header-cell-resize`)],
  ["move a column", (act) => act.drag(`${head("model")} .ag-header-cell-label`, -190, 0, 8)],
  ["wheel", (act) => act.wheel(".ag-grid-viewport", 0, 1500), { shot: true }],
  ["wheel sideways", (act) => act.wheel(".ag-grid-viewport", 150, 0)],
  ["jump", (act) => act.click(id("jump")), { shot: true }],
  ["quick filter", async (act) => {
    await act.click(id("search"));
    await act.type("bmw");
  }, { shot: true }],
  ["quick filter off", (act) => act.keys("ctrl+a", "Backspace")],
  ["column filter", async (act) => {
    await act.hover(head("make"));
    await act.click(`${head("make")} .ag-header-cell-filter-button`);
  }, { shot: true }],
  ["column filter typed", async (act) => {
    await act.type("ford");
    await act.keys("Enter");
  }],
  ["column filter escape", (act) => act.keys("Escape")],
], {
  // It says there what the focus is on, some time after it came.
  // How many parts it has made depends on how many frames a scroll takes.
  skip: ".ag-aria-description-container",
  ignore: /(?<=="(cell-[\w-]+|ag)-)\d+/g,
});

export default {
  name: "lib-ag-grid",
  dir: "apps/lib-ag-grid",
  libraries: ["ag-grid-community", "ag-grid-react"],
  ...steps,
};
