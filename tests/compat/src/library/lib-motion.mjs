// SPDX-License-Identifier: MIT
// apps/lib-motion: a line shared by tabs, a box that animates its layout,
// items put in order by dragging, a scroll-linked bar, elements that appear
// in view, a drag within bounds, variants and a drawn path. Animations are
// compared at rest.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["drafts", (act) => act.click(id("Drafts")), { shot: true }],
  ["sent", (act) => act.click(id("Sent mail"))],
  ["hover the box", (act) => act.hover(id("box"), 20, 40), { shot: true }],
  ["open the box", (act) => act.click(id("box"), 20, 40), { shot: true }],
  ["close the box", (act) => act.click(id("box"), 20, 40), { shot: true }],
  ["drag an entry", (act) => act.grab(id("One"), 0, 100, 10), { shot: true }],
  ["drop the entry", (act) => act.drop(), { shot: true }],
  ["drag it up", (act) => act.drag(id("Four"), 0, -140, 10)],
  ["scroll the pages", (act) => act.wheel(id("pages"), 0, 150), { shot: true }],
  ["scroll to the end", (act) => act.wheel(id("pages"), 0, 1000), { shot: true }],
  ["drag the puck", (act) => act.drag(id("puck"), 80, 40)],
  ["drag it out", (act) => act.drag(id("puck"), 300, 200, 8), { shot: true }],
  ["show the dots", (act) => act.click(id("show")), { shot: true }],
  ["hide the dots", (act) => act.keys("Space"), { shot: true }],
]);

export default { name: "lib-motion", dir: "apps/lib-motion", libraries: ["motion"], ...steps };
