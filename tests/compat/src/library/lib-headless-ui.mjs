// SPDX-License-Identifier: MIT
// apps/lib-headless-ui: Headless UI's menu, listbox, combobox, switch,
// checkbox, radios, tabs, disclosure, popover and dialog.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["menu", (act) => act.click(id("menu")), { shot: true }],
  ["menu keys skip what is off", (act) => act.keys("ArrowDown", "ArrowDown", "ArrowDown")],
  ["menu typeahead", (act) => act.type("de")],
  ["menu pick", (act) => act.keys("Enter")],
  ["menu by key", (act) => act.keys("ArrowUp")],
  ["menu hover and click", async (act) => {
    await act.hover('[role="menuitem"]:nth-of-type(1)');
    await act.click('[role="menuitem"]:nth-of-type(2)');
  }],
  ["listbox", (act) => act.click(id("listbox")), { shot: true }],
  ["listbox end", (act) => act.keys("End")],
  ["listbox wheel", (act) => act.wheel('[role="listbox"]', 0, -60)],
  ["listbox typeahead", (act) => act.type("gr")],
  ["listbox pick", (act) => act.keys("Enter")],
  ["listbox again and escape", (act) => act.keys("Enter", "ArrowUp", "Escape")],
  ["listbox outside", async (act) => {
    await act.click(id("listbox"));
    await act.click({ x: 780, y: 580 });
  }],
  ["combobox type", async (act) => {
    await act.click(id("combo"));
    await act.type("al");
  }, { shot: true }],
  ["combobox down and pick", (act) => act.keys("ArrowDown", "Enter")],
  ["combobox button", (act) => act.click(id("combo-button"))],
  ["combobox pick with the pointer", (act) => act.click('[role="option"]:nth-of-type(3)')],
  ["combobox leaves what was typed", async (act) => {
    await act.keys("Backspace", "Backspace");
    await act.keys("Tab");
  }],
  ["switch", (act) => act.click(id("switch")), { shot: true }],
  ["switch by label", (act) => act.click("label")],
  ["check", (act) => act.click(id("check"))],
  ["check by key", (act) => act.keys("Space")],
  ["radio", (act) => act.click(id("Startup")), { shot: true }],
  ["radio keys", (act) => act.keys("ArrowDown", "ArrowDown")],
  ["tab", (act) => act.click(id("tab-3"))],
  ["tab keys", (act) => act.keys("ArrowRight", "ArrowRight", "Home")],
  ["disclosure", (act) => act.click(id("disclosure")), { shot: true }],
  ["disclosure by key", (act) => act.keys("Enter")],
  ["popover", (act) => act.click(id("popover")), { shot: true }],
  ["popover tab", (act) => act.keys("Tab", "Tab", "Tab", "Tab")],
  ["popover escape", async (act) => {
    await act.click(id("popover"));
    await act.keys("Escape");
  }],
  ["dialog", (act) => act.click(id("open")), { shot: true }],
  ["dialog keeps the focus", async (act) => {
    await act.type("no use");
    await act.keys("Tab", "Tab", "Tab");
  }],
  ["dialog closes", (act) => act.click(id("cancel"))],
  ["dialog closes from the backdrop", async (act) => {
    await act.keys("Enter");
    await act.click({ x: 20, y: 580 });
  }],
  ["textarea", async (act) => {
    await act.click(id("text"), 40, 15);
    await act.keys("End");
    await act.type(" and more");
  }],
]);

export default {
  name: "lib-headless-ui",
  dir: "apps/lib-headless-ui",
  libraries: ["@headlessui/react"],
  ...steps,
};
