// SPDX-License-Identifier: MIT
// apps/lib-react-window: react-window's list, grid and rows of unknown height,
// React Hot Toast, and code coloured by highlight.js and Shiki.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["coloured", (_act, driver) => driver.waitForSelector('[data-ready="true"]'), { shot: true }],
  ["wheel the list", (act) => act.wheel(id("list"), 0, 700)],
  ["to a row", (act) => act.click(id("row")), { shot: true }],
  ["smoothly to a row", (act) => act.click(id("smooth"))],
  ["wheel the grid", (act) => act.wheel(id("grid"), 0, 500)],
  ["wheel the grid sideways", (act) => act.wheel(id("grid"), 500, 0)],
  ["to a cell", (act) => act.click(id("cell")), { shot: true }],
  ["drag the scrollbar", (act) => act.drag({ x: 255, y: 175 }, 0, -40)],
  ["wheel the notes", (act) => act.wheel(id("notes"), 0, 400)],
  ["wheel the notes on", (act) => act.wheel(id("notes"), 0, 2000), { shot: true }],
  ["wheel the notes back", (act) => act.wheel(id("notes"), 0, -900)],
  ["good", (act) => act.click(id("good")), { shot: true }],
  ["bad", (act) => act.click(id("bad"))],
  ["own", (act) => act.click(id("custom")), { shot: true }],
  ["dismiss", async (act, driver) => {
    await act.click(id("dismiss"));
    while (await driver.queryCount(id("dismiss"))) await driver.nextFrames();
  }],
  ["select code", (act) => act.drag({ x: 60, y: 330 }, 120, 60), { shot: true }],
]);

export default {
  name: "lib-react-window",
  dir: "apps/lib-react-window",
  libraries: ["react-window", "react-hot-toast", "highlight.js", "shiki"],
  screenshotsReportOnly: "glyphs of small monospaced text are placed on other parts of a pixel, up to 1.2%",
  ...steps,
};
