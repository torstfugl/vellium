// SPDX-License-Identifier: MIT
// apps/lib-recharts: line, pie, stacked bar and area charts with axes,
// legends, tooltips and a brush, and a container that changes its width.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["line tooltip", (act) => act.hover(`${id("line")} svg`, 200, 100), { shot: true }],
  ["line tooltip at the edge", (act) => act.hover(`${id("line")} svg`, 350, 60)],
  ["pie tooltip", (act) => act.hover(`${id("pie")} svg`, 180, 80), { shot: true }],
  ["pick a part", (act) => act.click(`${id("pie")} svg`, 90, 110)],
  ["bar tooltip", (act) => act.hover(`${id("bar")} svg`, 150, 120), { shot: true }],
  ["area tooltip", (act) => act.hover(`${id("area")} svg`, 150, 120), { shot: true }],
  ["brush", (act) => act.drag(`${id("line")} .recharts-brush-traveller`, 100, 0), { shot: true }],
  ["brush slide", (act) => act.drag(`${id("line")} .recharts-brush-slide`, -50, 0)],
  ["legend", (act) => act.click(`${id("line")} .recharts-legend-item`), { shot: true }],
  ["wider", (act) => act.click(id("wide")), { shot: true }],
  ["arrow keys", async (act) => {
    await act.keys("Tab", "ArrowRight", "ArrowRight");
  }],
]);

export default {
  name: "lib-recharts",
  dir: "apps/lib-recharts",
  libraries: ["recharts"],
  ...steps,
  screenshotsReportOnly:
    "The edges of curves and of text in SVG are smoothed differently.",
};
