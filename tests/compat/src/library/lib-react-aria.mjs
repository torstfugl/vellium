// SPDX-License-Identifier: MIT
// apps/lib-react-aria: React Aria Components. A combo box, a date picker with
// its segments and calendar, a number field, a slider, tags, a menu, a table
// with sorting and selection, and a tree.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["combo type", async (act) => {
    await act.click(`${id("combo")} input`);
    await act.type("ap");
  }, { shot: true }],
  ["combo keys", (act) => act.keys("ArrowDown", "ArrowDown", "Enter")],
  ["combo button", (act) => act.click(`${id("combo")} button`)],
  ["combo wheel", (act) => act.wheel(".react-aria-ListBox", 0, 80)],
  ["combo pick", (act) => act.click('[role="option"]:nth-of-type(7)')],
  ["date segment", (act) => act.click(`${id("date")} [data-type="day"]`), { shot: true }],
  ["date up", (act) => act.keys("ArrowUp", "ArrowUp", "ArrowUp")],
  ["date type", (act) => act.type("15112025")],
  ["date clear", (act) => act.keys("Backspace", "Backspace")],
  ["date type the year", (act) => act.type("2024")],
  ["calendar", (act) => act.click(`${id("date")} button`), { shot: true }],
  ["calendar keys", (act) => act.keys("ArrowRight", "ArrowDown", "PageDown", "Home")],
  ["calendar hover", (act) => act.hover('.react-aria-CalendarCell[data-focused]')],
  ["calendar next", (act) => act.click('[slot="next"]')],
  ["calendar pick", (act) => act.click("tbody tr:nth-of-type(3) td:nth-of-type(4) > div")],
  ["number step", (act) => act.click(`${id("number")} [slot="increment"]`)],
  ["number keys", async (act) => {
    await act.click(`${id("number")} input`);
    await act.keys("ArrowUp", "ArrowUp", "ArrowDown", "PageUp");
  }],
  ["number typed", async (act) => {
    await act.keys("ctrl+a");
    await act.type("42.5x");
    await act.keys("Tab");
  }],
  ["slider drag", (act) => act.drag(".react-aria-SliderThumb", 50, 0), { shot: true }],
  ["slider keys", (act) => act.keys("ArrowRight", "PageUp", "Home")],
  ["slider track", (act) => act.click(".react-aria-SliderTrack", 190, 5)],
  ["tag", (act) => act.click('.react-aria-Tag:nth-of-type(2)'), { shot: true }],
  ["tag keys", (act) => act.keys("ArrowRight", "Space", "ArrowLeft", "ArrowLeft", "Space")],
  ["menu", (act) => act.click(id("menu"))],
  ["menu keys", (act) => act.keys("ArrowDown", "ArrowDown", "Enter")],
  ["menu press and slide", async (act) => {
    await act.click(id("menu"));
    await act.hover('[role="menuitem"]:nth-of-type(4)');
  }, { shot: true }],
  ["menu outside", (act) => act.click({ x: 700, y: 580 })],
  ["table sort", (act) => act.click('[role="columnheader"]:nth-of-type(2)')],
  ["table sort by size", (act) => act.click('[role="columnheader"]:nth-of-type(4)')],
  ["table pick", (act) => act.click('tbody [role="row"]:nth-of-type(2) .react-aria-Checkbox', 7, 9), { shot: true }],
  ["table row", (act) => act.click('tbody [role="row"]:nth-of-type(3) td')],
  ["table keys", (act) => act.keys("ArrowDown", "Space", "ArrowRight", "ArrowRight", "Home")],
  ["table all", (act) => act.keys("ctrl+a")],
  ["tree open", (act) => act.click('[role="row"][aria-level="2"] [slot="chevron"]')],
  ["tree keys", (act) => act.keys("ArrowDown", "ArrowRight", "ArrowUp", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowRight")],
  ["tree pick", (act) => act.keys("Enter"), { shot: true }],
  ["shift tab", (act) => act.keys("shift+Tab", "shift+Tab")],
], {
  // It says what was picked for some seconds. The hidden field for a form is
  // of type date, which has no control in Vellium.
  skip: '[role="log"], input[type="date"]',
});

export default {
  name: "lib-react-aria",
  dir: "apps/lib-react-aria",
  libraries: ["react-aria-components", "@internationalized/date"],
  ...steps,
};
