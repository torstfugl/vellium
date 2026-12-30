// SPDX-License-Identifier: MIT
// apps/lib-sonner: a stack of toasts that opens on hover, swipes, closes by
// button, and changes when a promise settles.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["one", (act) => act.click(id("message")), { shot: true }],
  ["two", (act) => act.click(id("success"))],
  ["three", (act) => act.click(id("error")), { shot: true }],
  ["four", (act) => act.click(id("warning")), { shot: true }],
  ["open the stack", (act) => act.hover('[data-sonner-toast][data-index="0"]'), { shot: true }],
  ["swipe back", (act) => act.drag('[data-sonner-toast][data-index="1"]', 20, 0)],
  ["swipe away", (act) => act.drag('[data-sonner-toast][data-index="1"]', 120, 0)],
  ["close one", (act) => act.click('[data-sonner-toast][data-index="0"] [data-close-button]')],
  ["leave", (act) => act.hover({ x: 200, y: 300 }), { shot: true }],
  ["action", (act) => act.click(id("action")), { shot: true }],
  ["undo", (act) => act.click("[data-action]")],
  ["promise", (act) => act.click(id("promise"))],
  ["finish", (act) => act.click(id("finish")), { shot: true }],
  ["focus by key", (act) => act.keys("alt+t")],
  ["escape", (act) => act.keys("Escape")],
  ["clear", (act) => act.click(id("clear"))],
]);

export default { name: "lib-sonner", dir: "apps/lib-sonner", libraries: ["sonner"], ...steps };
