// SPDX-License-Identifier: MIT
// apps/lib-day-picker: React Day Picker with its own styles: a range over
// two months, and a single day with month and year menus.

import { selectOption } from "../scripts/library-helpers.mjs";
import { pageSteps } from "../scripts/page-state.mjs";

const range = '[data-testid="range"]';
const single = '[data-testid="single"]';

const steps = pageSteps([
  ["extend the range", (act) => act.click(`${range} [data-day="2026-02-20"] button`), { shot: true }],
  ["over two months", (act) => act.click(`${range} [data-day="2026-03-12"] button`), { shot: true }],
  ["a disabled day", (act) => act.click(`${range} [data-day="2026-02-15"]`)],
  ["next month", (act) => act.click(`${range} .rdp-button_next`)],
  ["month before", (act) => act.keys("shift+Tab", "Enter", "Enter")],
  ["into the grid", (act) => act.keys("Tab", "Tab")],
  ["walk by keys", (act) => act.keys("ArrowRight", "ArrowDown", "ArrowDown", "End")],
  ["page down", (act) => act.keys("PageDown", "Enter"), { shot: true }],
  ["pick one", (act) => act.click(`${single} [data-day="2026-02-18"] button`)],
  ["another month", (_act, driver) => selectOption(driver, `${single} .rdp-months_dropdown`, "7"), { shot: true }],
  ["another year", (_act, driver) => selectOption(driver, `${single} .rdp-years_dropdown`, "2028")],
  ["hover a day", (act) => act.hover(`${single} [data-day="2028-08-16"] button`)],
]);

export default {
  name: "lib-day-picker",
  dir: "apps/lib-day-picker",
  libraries: ["react-day-picker"],
  ...steps,
  height: 760,
};
