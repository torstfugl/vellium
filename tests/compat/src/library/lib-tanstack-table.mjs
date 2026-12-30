// SPDX-License-Identifier: MIT
// apps/lib-tanstack-table: a table of 1,000 rows with a sticky head and
// sticky columns, sorted, filtered, grouped and resized, whose rows
// TanStack Virtual puts in and takes out.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["wheel", (act) => act.wheel(id("scroller"), 0, 700), { shot: true }],
  ["wheel sideways", (act) => act.wheel(id("scroller"), 60, 0), { shot: true }],
  ["jump", (act) => act.click(id("jump"))],
  ["wheel to the end", (act) => act.wheel(id("scroller"), 0, 60_000), { shot: true }],
  ["wheel back", (act) => act.wheel(id("scroller"), 0, -700)],
  ["to the start", (act) => act.wheel(id("scroller"), 0, -60_000)],
  ["sort by age", (act) => act.click(`${id("head-age")} span`), { shot: true }],
  ["sort down", (act) => act.click(`${id("head-age")} span`)],
  ["sort by city", (act) => act.click(`${id("head-city")} span`)],
  ["resize city", (act) => act.drag(id("resize-city"), 70, 0), { shot: true }],
  ["resize name", (act) => act.drag(id("resize-name"), -50, 0)],
  ["reset city", (act) => act.dblclick(id("resize-city"))],
  ["pick rows", async (act) => {
    await act.click("tbody tr:nth-child(2) input");
    await act.click("tbody tr:nth-child(4) input");
    await act.keys("Tab", "Space");
  }, { shot: true }],
  ["pick all", (act) => act.click(`${id("head-pick")} input`)],
  ["filter", async (act) => {
    await act.click(id("filter"));
    await act.type("ada 1");
  }, { shot: true }],
  ["filter to one", (act) => act.type("60")],
  ["clear the filter", (act) => act.keys("Escape")],
  ["group", (act) => act.click(id("group")), { shot: true }],
  ["open a group", (act) => act.click("tbody tr:nth-child(2) button")],
  ["wheel in the group", (act) => act.wheel(id("scroller"), 0, 900), { shot: true }],
]);

export default {
  name: "lib-tanstack-table",
  dir: "apps/lib-tanstack-table",
  libraries: ["@tanstack/react-table", "@tanstack/react-virtual"],
  ...steps,
  screenshotsReportOnly:
    "The focus ring of a native field is a pixel further out, and a search field has no button to clear it.",
};
