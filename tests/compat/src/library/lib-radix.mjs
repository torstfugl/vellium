// SPDX-License-Identifier: MIT
// apps/lib-radix: Radix primitives that apps/shadcn does not use. Menus with
// submenus and typeahead, a select over its trigger, a slider with two
// thumbs, a scroll area, checks, radios, an accordion, tips and a toast.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["file menu", (act) => act.click(id("file")), { shot: true }],
  ["submenu by keys", (act) => act.keys("ArrowDown", "ArrowDown", "ArrowRight"), { shot: true }],
  ["back and to the next menu", (act) => act.keys("ArrowLeft", "ArrowUp", "ArrowRight")],
  ["check wrap", (act) => act.click('[role="menuitemcheckbox"]')],
  ["view menu", (act) => act.click(id("view")), { shot: true }],
  ["typeahead", (act) => act.type("size l")],
  ["pick with enter", (act) => act.keys("Enter")],
  ["file, then hover to view", async (act) => {
    await act.click(id("file"));
    await act.hover(id("view"));
  }],
  ["hover into share", async (act) => {
    await act.hover(id("file"));
    await act.hover('[role="menuitem"][aria-haspopup]');
  }],
  ["escape", (act) => act.keys("Escape")],
  ["open select", (act) => act.click(id("select")), { shot: true }],
  ["wheel in select", (act) => act.wheel('[role="listbox"]', 0, 60)],
  ["select typeahead", (act) => act.type("p")],
  ["select end", (act) => act.keys("End")],
  ["pick raspberry", (act) => act.keys("Enter")],
  ["open select again", (act) => act.keys("Space"), { shot: true }],
  ["pick with the pointer", (act) => act.click('[role="option"]:nth-of-type(10)')],
  ["open by letter", (act) => act.type("ba")],
  ["slider drag", (act) => act.drag('[role="slider"]', 60, 0)],
  ["slider track", (act) => act.click(id("slider"), 230, 10)],
  ["slider keys", (act) => act.keys("ArrowLeft", "ArrowLeft", "Home", "PageUp")],
  ["checkbox", (act) => act.click(id("checkbox")), { shot: true }],
  ["checkbox label", (act) => act.click(id("checkbox"), 60, 9)],
  ["switch", (act) => act.keys("Tab", "Space"), { shot: true }],
  ["radio keys", (act) => act.keys("Tab", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown")],
  ["radio click", (act) => act.click(id("medium"))],
  ["toggles", async (act) => {
    await act.click(id("Bold"));
    await act.keys("ArrowRight", "ArrowRight", "Enter");
  }],
  ["accordion opens two", (act) => act.click(id("two")), { shot: true }],
  ["accordion keys", (act) => act.keys("ArrowDown", "Enter", "Home")],
  ["accordion closes", (act) => act.click(id("three"))],
  ["context menu", (act) => act.contextClick(id("area")), { shot: true }],
  ["context menu elsewhere", (act) => act.contextClick(id("area"), 20, 20)],
  ["toast", async (act) => {
    await act.hover('[role="menuitem"]:nth-of-type(3)');
    await act.keys("Enter");
  }, { shot: true }],
  ["toast swipe back", (act) => act.drag(id("toast"), 20, 0)],
  ["toast swipe away", (act) => act.drag(id("toast"), 120, 0)],
  ["scroll area wheel", (act) => act.wheel(id("viewport"), 0, 120)],
  ["scroll area sideways", (act) => act.wheel(id("viewport"), 50, 0), { shot: true }],
  ["scroll area thumb", (act) => act.drag(id("grip"), 0, 50)],
  ["scroll area track", (act) => act.click(id("bar"), 5, 160), { shot: true }],
  ["tooltip", (act) => act.hover(id("tip")), { shot: true }],
  ["hover card", (act) => act.hover(id("card")), { shot: true }],
  ["leave", (act) => act.hover({ x: 400, y: 590 })],
  ["tooltip by focus", (act) => act.keys("shift+Tab", "Tab", "Tab")],
]);

export default {
  name: "lib-radix",
  dir: "apps/lib-radix",
  libraries: ["radix-ui"],
  ...steps,
  screenshotsReportOnly:
    "The dashes of a dashed border with round corners start at other places, and inline text widths are not rounded to 1/64 px.",
};
