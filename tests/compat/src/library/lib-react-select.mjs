// SPDX-License-Identifier: MIT
// apps/lib-react-select: React Select, single, multiple, grouped in a portal,
// creatable and async, and Downshift's select, combobox and chips.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["open one", (act) => act.click("#one"), { shot: true }],
  ["keys", (act) => act.keys("ArrowDown", "ArrowDown", "PageDown", "End")],
  ["wheel", (act) => act.wheel('[role="listbox"]', 0, -90)],
  ["pick", (act) => act.keys("Enter")],
  ["search", (act) => act.type("co"), { shot: true }],
  ["pick with the pointer", (act) => act.click('[role="option"]:nth-of-type(2)')],
  ["clear", (act) => act.keys("Delete")],
  ["many", (act) => act.click("#many")],
  ["many pick two", async (act) => {
    await act.click('#react-select-many-listbox [role="option"]');
    await act.click('#react-select-many-listbox [role="option"]:nth-of-type(2)');
  }, { shot: true }],
  ["many drop one", (act) => act.click('[aria-label="Remove Chocolate"]')],
  ["many by keys", (act) => act.keys("ArrowLeft", "ArrowLeft", "Delete", "Backspace")],
  ["many nothing found", (act) => act.type("zzz")],
  ["group", (act) => act.click("#group"), { shot: true }],
  ["group skips what is off", (act) => act.keys("ArrowUp", "ArrowUp")],
  ["group pick", (act) => act.keys("Tab", "Tab")],
  ["create", async (act) => {
    await act.type("Lime");
    await act.keys("Enter");
  }],
  ["create a second", async (act) => {
    await act.type("Plum");
    await act.click('[role="option"]');
  }, { shot: true }],
  ["async", async (act, driver) => {
    await act.click("#async");
    await act.type("mi");
    await driver.waitForSelector('#react-select-async-listbox [role="option"]');
  }, { shot: true }],
  ["async pick", (act) => act.keys("Enter")],
  ["size", (act) => act.click(id("size")), { shot: true }],
  ["size keys", (act) => act.keys("ArrowDown", "End", "Enter")],
  ["size typeahead", (act) => act.keys("Enter", "m", "Enter")],
  ["book", async (act) => {
    await act.click(id("book"));
    await act.type("m");
  }, { shot: true }],
  ["book keys", (act) => act.keys("ArrowDown", "ArrowDown", "Enter")],
  ["book escape", (act) => act.keys("ArrowDown", "Escape", "Escape")],
  ["chips", (act) => act.click(id("Green"))],
  ["chips keys", (act) => act.keys("ArrowRight", "Delete", "ArrowRight", "Backspace")],
]);

export default {
  name: "lib-react-select",
  dir: "apps/lib-react-select",
  libraries: ["react-select", "downshift"],
  ...steps,
};
