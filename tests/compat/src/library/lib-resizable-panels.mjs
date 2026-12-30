// SPDX-License-Identifier: MIT
// apps/lib-resizable-panels: nested groups of panels resized by dragging
// and by keys, to their limits, collapsed, and set from script.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["hover", (act) => act.hover(id("first"))],
  ["drag", (act) => act.grab(id("first"), 100, 0), { shot: true }],
  ["drop", (act) => act.drop()],
  ["to its limit", (act) => act.drag(id("first"), 500, 0, 8)],
  ["until it collapses", (act) => act.drag(id("first"), -600, 0, 8), { shot: true }],
  ["down", (act) => act.drag(id("second"), 0, 80)],
  ["up to 50 pixels", (act) => act.drag(id("second"), 0, -500, 8), { shot: true }],
  ["the third", (act) => act.drag(id("third"), -80, 0)],
  ["by keys", (act) => act.keys("ArrowRight", "ArrowRight")],
  ["end", (act) => act.keys("End")],
  ["home", (act) => act.keys("Home"), { shot: true }],
  ["expand", (act) => act.click(id("collapse"))],
  ["40%", (act) => act.click(id("resize")), { shot: true }],
  ["collapse", (act) => act.click(id("collapse"))],
  ["enter on the separator", (act) => act.keys("Tab", "Tab", "Enter")],
  ["reset", (act) => act.dblclick(id("third"))],
  ["wheel in a panel", (act) => act.wheel("#editor", 0, 120)],
  ["where two meet", async (act) => act.drag(await act.at(id("second"), 0, 3), -40, 30)],
]);

export default {
  name: "lib-resizable-panels",
  dir: "apps/lib-resizable-panels",
  libraries: ["react-resizable-panels"],
  ...steps,
};
