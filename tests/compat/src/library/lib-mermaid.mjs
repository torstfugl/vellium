// SPDX-License-Identifier: MIT
// apps/lib-mermaid: Mermaid draws a flowchart, a sequence, a Gantt chart, a
// pie, classes, states and entities from their text.

import { pageSteps } from "../scripts/page-state.mjs";

const draw = (name) => [
  name,
  async (act, driver) => {
    await act.click(`[data-testid="${name}"]`);
    await driver.waitForSelector(`#drawing-${name}`);
  },
  { shot: true },
];

const steps = pageSteps([
  ["flow", (_act, driver) => driver.waitForSelector("#drawing-flow"), { shot: true }],
  ["click a node", (act) => act.click("#drawing-flow .node.clickable")],
  ...["sequence", "gantt", "pie", "class", "state", "er"].map(draw),
]);

export default {
  name: "lib-mermaid",
  dir: "apps/lib-mermaid",
  libraries: ["mermaid"],
  screenshotsReportOnly: "SVG filters are not drawn, so boxes have no shadow, and text in SVG is placed on other parts of a pixel",
  ...steps,
};
