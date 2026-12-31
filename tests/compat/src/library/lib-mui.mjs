// SPDX-License-Identifier: MIT
// apps/lib-mui: MUI with Emotion. An autocomplete, a select, a date picker, a
// slider, a switch, a checkbox, ripples, a dialog and the data grid with
// sorting, selection, editing, keys and columns that resize.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["films", (act) => act.click(`${id("films")} input`), { shot: true }],
  ["films type", (act) => act.type("me")],
  ["films pick", (act) => act.keys("ArrowDown", "ArrowDown", "Enter")],
  ["films clear", (act) => act.keys("Escape")],
  ["size", (act) => act.click(`${id("size")} [role="combobox"]`), { shot: true }],
  ["size keys", (act) => act.keys("ArrowDown", "ArrowDown", "Enter")],
  ["size by letter", (act) => act.keys("Space", "s", "Enter")],
  ["date section", (act) => act.click('[role="spinbutton"][aria-label="Day"]')],
  ["date keys", (act) => act.keys("ArrowUp", "ArrowUp", "ArrowLeft", "ArrowUp")],
  ["date typed", (act) => act.type("12252023"), { shot: true }],
  ["calendar", (act) => act.click(".MuiInputAdornment-root button"), { shot: true }],
  ["calendar keys", (act) => act.keys("ArrowLeft", "ArrowUp", "ArrowUp")],
  ["calendar next", (act) => act.click('[aria-label="Next month"]')],
  ["calendar years", (act) => act.click(".MuiPickersCalendarHeader-labelContainer")],
  ["calendar year", (act) => act.click(".MuiYearCalendar-button.Mui-selected")],
  ["calendar pick", (act) => act.click(".MuiPickerDay-root:not(.MuiPickerDay-dayOutsideMonth)")],
  ["slider drag", (act) => act.drag(".MuiSlider-thumb", 60, 0), { shot: true }],
  ["slider keys", (act) => act.keys("ArrowRight", "PageUp", "Home", "ArrowRight")],
  ["slider rail", (act) => act.click(id("slider"), 180, 14)],
  ["switch", (act) => act.click(`${id("switch")} input`)],
  ["check", (act) => act.click(`${id("check")} input`)],
  ["button", (act) => act.click(id("plain")), { shot: true }],
  ["dialog", (act) => act.click(id("open")), { shot: true }],
  ["dialog type", (act) => act.type("me@x")],
  ["dialog escape", (act) => act.keys("Escape")],
  // The pointer leaves, since a tip comes and goes some time after it is there.
  ["sort", async (act) => {
    await act.click('[role="columnheader"][data-field="age"]');
    await act.hover(".MuiTablePagination-displayedRows");
  }, { shot: true }],
  ["sort down", async (act) => {
    await act.click('[role="columnheader"][data-field="age"]');
    await act.hover(".MuiTablePagination-displayedRows");
  }],
  ["pick rows", async (act) => {
    await act.click('[data-rowindex="1"] input');
    await act.click('[data-rowindex="3"] input');
  }],
  ["cell keys", async (act) => {
    await act.click('[data-rowindex="2"] [data-field="first"]');
    await act.keys("ArrowRight", "ArrowDown", "End", "Home");
  }],
  ["edit", async (act) => {
    await act.dblclick('[data-rowindex="2"] [data-field="first"]');
    await act.type("Bran");
  }, { shot: true }],
  ["edit ends", (act) => act.keys("Enter")],
  ["resize", (act) => act.drag('[data-field="first"] .MuiDataGrid-columnSeparator', 50, 0)],
  ["wheel", (act) => act.wheel(".MuiDataGrid-virtualScroller", 0, 700), { shot: true }],
  ["wheel sideways", (act) => act.wheel(".MuiDataGrid-virtualScroller", 200, 0)],
  ["next page", (act) => act.click('[aria-label="Go to next page"]')],
  ["page size", (act) => act.click(".MuiTablePagination-select")],
  ["page size pick", (act) => act.click('[role="option"]')],
  ["column menu", async (act) => {
    await act.hover('[role="columnheader"][data-field="last"]');
    await act.click('[role="columnheader"][data-field="last"] .MuiDataGrid-menuIconButton');
  }, { shot: true }],
  ["hide the column", (act) => act.keys("End", "ArrowUp", "Enter")],
], {
  // Its width is a CSS property of an SVG shape, which Vellium does not have.
  skip: ".MuiDataGrid-iconSeparator rect",
});

export default {
  name: "lib-mui",
  dir: "apps/lib-mui",
  libraries: ["@mui/material", "@mui/x-data-grid", "@mui/x-date-pickers", "@emotion/react", "@emotion/styled"],
  screenshotsReportOnly: "antialiased edges of SVG icons and of text differ by up to 0.7%, over many small icons",
  ...steps,
};
