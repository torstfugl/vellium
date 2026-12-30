// SPDX-License-Identifier: MIT
// apps/lib-base-ui: Base UI's combobox, select, number field, slider, tabs,
// form fields, toolbar, menu with a submenu, popover and dialog, most of
// them with transitions from a starting style.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["combobox", async (act) => {
    await act.click(id("combobox"));
    await act.type("an");
  }, { shot: true }],
  ["combobox keys", (act) => act.keys("ArrowDown", "ArrowDown", "Enter")],
  ["no match", (act) => act.type("zz"), { shot: true }],
  ["escape", (act) => act.keys("Escape")],
  ["select", (act) => act.click(id("select")), { shot: true }],
  ["select large", (act) => act.keys("ArrowDown", "Enter")],
  ["more", async (act) => {
    await act.click(id("more"));
    await act.click(id("more"));
  }],
  ["number by typing", async (act) => {
    await act.click(id("number"));
    await act.keys("ctrl+a");
    await act.type("99");
    await act.keys("Tab");
  }],
  ["number by keys", async (act) => {
    await act.click(id("number"));
    await act.keys("ArrowDown", "ArrowDown", "Home");
  }],
  ["slider", (act) => act.drag(`${id("slider")} .thumb`, 50, 0), { shot: true }],
  ["slider keys", (act) => act.keys("ArrowRight", "PageUp")],
  ["tab", (act) => act.click(id("tab-three")), { shot: true }],
  ["tab keys", (act) => act.keys("ArrowRight", "Enter")],
  ["send an empty form", (act) => act.click(id("send")), { shot: true }],
  ["send a wrong address", async (act) => {
    await act.click(id("mail"));
    await act.type("ada");
    await act.keys("Enter");
  }],
  ["send", async (act) => {
    await act.type("@example.org");
    await act.keys("Enter");
  }],
  ["toolbar", async (act) => {
    await act.click(id("cut"));
    await act.keys("ArrowRight", "ArrowRight", "ArrowRight");
  }],
  ["menu", (act) => act.click(id("menu")), { shot: true }],
  ["submenu", (act) => act.keys("ArrowDown", "ArrowDown", "ArrowRight"), { shot: true }],
  ["close the menus", (act) => act.keys("Escape", "Escape")],
  ["popover", (act) => act.click(id("popover")), { shot: true }],
  ["popover closes outside", (act) => act.click({ x: 400, y: 500 })],
  ["dialog", (act) => act.click(id("dialog")), { shot: true }],
  ["dialog tabs", (act) => act.keys("Tab", "Tab", "Tab", "Tab")],
  ["dialog closes", (act) => act.keys("Escape")],
]);

export default { name: "lib-base-ui", dir: "apps/lib-base-ui", libraries: ["@base-ui/react"], ...steps };
