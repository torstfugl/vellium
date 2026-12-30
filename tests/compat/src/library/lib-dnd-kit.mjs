// SPDX-License-Identifier: MIT
// apps/lib-dnd-kit: a sortable list that scrolls while something is dragged
// to its edge, a sortable grid with an overlay, and a card with a handle
// that drops into zones, by pointer and by keys.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["too short to drag", (act) => act.drag(id("Task 1"), 0, 4)],
  ["drag a task", (act) => act.grab(id("Task 1"), 0, 90), { shot: true }],
  ["drag it on", (act) => act.pull(30, 45)],
  ["drop it", (act) => act.drop(), { shot: true }],
  ["escape a drag", async (act) => {
    await act.grab(id("Task 2"), 0, 60);
    await act.keys("Escape");
  }],
  ["release after escape", (act) => act.drop()],
  ["scroll at the edge", async (act, driver) => {
    await act.grab(id("Task 3"), 0, 220, 8);
    for (let turn = 0; turn < 400; turn++) {
      if (await driver.eval(`(() => { const list = document.querySelector('[data-testid="list"]'); return list.scrollTop >= list.scrollHeight - list.clientHeight - 1; })()`)) return;
      await driver.nextFrames();
    }
  }],
  ["drop at the end", (act) => act.drop(), { shot: true }],
  ["drag a tile", (act) => act.grab(id("A"), 100, 95), { shot: true }],
  ["drop the tile", (act) => act.drop(), { shot: true }],
  ["lift by keys", (act) => act.keys("Space")],
  ["move by keys", async (act, driver) => {
    for (const key of ["ArrowRight", "ArrowDown", "ArrowLeft"]) {
      await act.keys(key);
      await new Promise((resolve) => setTimeout(resolve, 300));
      await driver.nextFrames(2);
    }
  }],
  ["drop by keys", (act) => act.keys("Space")],
  ["card over doing", (act) => act.grab(id("handle"), 210, 10), { shot: true }],
  ["card into done", async (act) => {
    await act.pull(220, -5);
    await act.drop();
  }, { shot: true }],
  ["card outside", (act) => act.drag(id("handle"), -100, -200)],
]);

export default {
  name: "lib-dnd-kit",
  dir: "apps/lib-dnd-kit",
  libraries: ["@dnd-kit/core", "@dnd-kit/sortable", "@dnd-kit/utilities"],
  ...steps,
  screenshotsReportOnly:
    "The dashes of a dashed border with round corners start at other places.",
};
