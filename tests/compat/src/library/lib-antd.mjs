// SPDX-License-Identifier: MIT
// apps/lib-antd: Ant Design. Selects with a virtual list and tags, a date
// picker, a cascader, a slider, numbers, a table with sorting, filters and
// pages, a tree, tabs, a form, a modal, a message and menus.

import { pageSteps } from "../scripts/page-state.mjs";

const id = (name) => `[data-testid="${name}"]`;

const steps = pageSteps([
  ["select", (act) => act.click(id("select")), { shot: true }],
  ["select wheel", (act) => act.wheel(".ant-select-dropdown-list-holder", 0, 900)],
  ["select search", (act) => act.type("17")],
  ["select pick", (act) => act.keys("ArrowDown", "Enter")],
  ["tags", (act) => act.click(id("tags"))],
  ["tags pick two", (act) => act.keys("ArrowDown", "Enter", "ArrowDown", "Enter"), { shot: true }],
  ["tags drop one", (act) => act.keys("Backspace", "Escape")],
  ["date", (act) => act.click(id("date")), { shot: true }],
  ["date hover", (act) => act.hover('.ant-picker-cell[title="2024-02-14"]')],
  ["date next month", (act) => act.click(".ant-picker-header-next-btn")],
  ["date pick", (act) => act.click('.ant-picker-cell[title="2024-03-14"]')],
  ["date typed", async (act) => {
    await act.click(id("date"));
    await act.keys("ctrl+a");
    await act.type("2025-01-02");
    await act.keys("Enter");
  }],
  ["cascader", (act) => act.click(id("cascader"))],
  ["cascader open", (act) => act.click(".ant-cascader-menu-item"), { shot: true }],
  ["cascader pick", (act) => act.click(".ant-cascader-menu:nth-of-type(2) .ant-cascader-menu-item:nth-of-type(2)")],
  ["slider drag", (act) => act.drag(".ant-slider-handle-1", 40, 0)],
  ["slider keys", (act) => act.keys("ArrowRight", "ArrowRight", "ArrowLeft")],
  ["slider rail", (act) => act.click(`${id("slider")} .ant-slider`, 170, 5), { shot: true }],
  ["number", async (act) => {
    await act.click(id("number"));
    await act.keys("ArrowUp", "ArrowUp", "ArrowDown");
  }],
  ["number too large", async (act) => {
    await act.keys("ctrl+a");
    await act.type("99");
    await act.keys("Tab");
  }],
  ["switch", (act) => act.keys("Space")],
  ["check", (act) => act.click(id("check"))],
  ["modal", (act) => act.click(id("open")), { shot: true }],
  ["modal field", async (act) => {
    await act.click(id("answer"));
    await act.type("yes");
  }],
  ["modal escape", (act) => act.keys("Escape")],
  ["dropdown", (act) => act.click(id("dropdown"))],
  ["dropdown submenu", (act) => act.hover(".ant-dropdown-menu-submenu-title"), { shot: true }],
  ["dropdown pick", async (act) => {
    await act.click(".ant-dropdown-menu-submenu-popup .ant-dropdown-menu-item");
    await act.hover(id("dropdown"));
  }],
  ["confirm", (act) => act.click(id("delete")), { shot: true }],
  ["confirm no", (act) => act.click(".ant-popconfirm-buttons button")],
  ["sort", (act) => act.click(".ant-table-column-has-sorters:nth-of-type(3)"), { shot: true }],
  ["sort down", (act) => act.click(".ant-table-column-has-sorters:nth-of-type(3)")],
  ["filter", (act) => act.click(".ant-table-filter-trigger"), { shot: true }],
  ["filter pick", async (act) => {
    await act.click(".ant-table-filter-dropdown .ant-dropdown-menu-item");
    await act.click(".ant-table-filter-dropdown-btns .ant-btn-primary");
  }],
  ["pick rows", async (act) => {
    await act.click(".ant-table-row:nth-of-type(2) .ant-checkbox-input");
    await act.click(".ant-table-row:nth-of-type(3) .ant-checkbox-input");
  }],
  ["table wheel", (act) => act.wheel(".ant-table-body", 0, 90), { shot: true }],
  ["tree open", (act) => act.click(".ant-tree-switcher_close")],
  ["tree check", (act) => act.click(".ant-tree-treenode:nth-of-type(2) .ant-tree-checkbox")],
  ["segmented", (act) => act.click(".ant-segmented-item:nth-of-type(2)")],
  ["tab", (act) => act.click(".ant-tabs-tab:nth-of-type(2)"), { shot: true }],
  ["tab keys", (act) => act.keys("ArrowRight", "Enter")],
  ["submit without a mail", (act) => act.click(id("submit"))],
  ["give a mail", async (act) => {
    await act.click(id("mail"));
    await act.type("a@b");
  }],
  ["message", (act) => act.click(id("message")), { shot: true }],
], {
  // It goes some time after a wheel turn.
  skip: ".ant-select-dropdown-list-scrollbar",
});

export default {
  name: "lib-antd",
  dir: "apps/lib-antd",
  libraries: ["antd", "dayjs"],
  height: 700,
  ...steps,
};
