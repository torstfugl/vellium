// SPDX-License-Identifier: MIT
// apps/lib-carousels: Embla, sideways and as a loop from top to bottom, and
// Swiper with arrows, dots, a scrollbar, keys, the wheel and a loop.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;
const swiper = `${id("swiper")}`;

const steps = pageSteps([
  ["next", (act) => act.click(id("next")), { shot: true }],
  ["next to the end", async (act) => {
    await act.click(id("next"));
    await act.click(id("next"));
  }],
  ["back", (act) => act.click(id("prev"))],
  ["embla drag held", (act) => act.grab(id("embla"), -120, 0), { shot: true }],
  ["embla drag", (act) => act.drop()],
  ["embla drag past the start", (act) => act.drag(id("embla"), 280, 0, 8)],
  ["tall drag", (act) => act.drag(id("tall"), 0, -60), { shot: true }],
  ["tall drag round", (act) => act.drag(id("tall"), 0, 90)],
  ["swiper next", (act) => act.click(".swiper-button-next"), { shot: true }],
  ["swiper dot", (act) => act.click(".swiper-pagination-bullet:nth-of-type(4)")],
  ["swiper keys", (act) => act.keys("ArrowLeft")],
  ["swiper wheel", (act) => act.wheel(swiper, 60, 0)],
  ["swiper drag held", (act) => act.grab(swiper, 100, 0)],
  ["swiper drag", (act) => act.drop()],
  ["swiper scrollbar", (act) => act.drag(".swiper-scrollbar-drag", -150, 0), { shot: true }],
  ["loop drag", (act) => act.drag(id("fade"), 160, 0)],
  ["loop drag on", (act) => act.drag(id("fade"), 160, 0), { shot: true }],
  ["tab through", (act) => act.keys("Tab", "Tab", "Tab")],
]);

export default {
  name: "lib-carousels",
  dir: "apps/lib-carousels",
  libraries: ["embla-carousel-react", "swiper"],
  ...steps,
};
