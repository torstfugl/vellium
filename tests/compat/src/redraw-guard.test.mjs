// SPDX-License-Identifier: MIT
// A small change has to stay small on its way from the DOM to the GPU: a
// letter that draws the whole window again is a fault that no picture shows.
// Real pages do common things here, and each has a limit on the work that the
// runtime counts for it. No limit is a time, and none grows with the page.
//
// Every number is in the output of a run. When a limit fails, find out why the
// action does more, and don't raise it.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { CountingDriver } from "./work-counts.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const suffix = process.platform === "win32" ? ".exe" : "";
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Nothing at all happens on a page that is left alone. */
const NOTHING = { drawn: 0, restyled: 0, laidOut: 0, visited: 0, shaped: 0, stacks: 0, items: 0 };
/** The caret is a line of 2 by 20 pixels, and only the GPU hears of it. */
const CARET = { drawn: 0.002, restyled: 0, laidOut: 0, visited: 0, shaped: 0, stacks: 0, items: 4 };

/** Restyled and visited have no limit then: each block gets a look for the pointer that no longer finds it. */
const LOCKS = "the box shows or goes, and the page behind it stays as it is but for its scrollbar";
/** Puts blocks beside the root of an app. */
const fill = (size) => `(() => {
  document.getElementById("fill")?.remove();
  const blocks = document.createElement("div");
  blocks.id = "fill";
  blocks.innerHTML = Array.from({ length: ${size} }, (_, i) => "<p>Line " + i + " of the page, with a few words.</p>").join("");
  document.body.append(blocks);
})()`;
/**
 * An action runs after the ones before it. `limit` is the most it may do, by the names in work-counts.mjs, `moves`
 * the least share of the window that a scroll has to move and not draw, and `draws` is false if it may draw nothing.
 */
const PAGES = [
  {
    name: "note", dir: "apps/lib-prosemirror/dist", ready: ".ProseMirror", sizes: [1000, 10_000],
    load: (size) => `(() => {
      const text = (i) => [{ type: "text", text: "Line " + i + " of the note, with a few words in it." }];
      const block = (i) => i % 12 === 0 ? { type: "heading", content: text(i) }
        : i % 12 === 5 ? { type: "bullet_list", content: [{ type: "list_item", content: [{ type: "paragraph", content: text(i) }] }] }
        : { type: "paragraph", content: text(i) };
      editor.view.dom.blur();
      editor.load({ type: "doc", content: Array.from({ length: ${size} }, (_, i) => block(i)) });
      editor.view.dom.children[${size / 2}].scrollIntoView({ block: "center" });
      globalThis.line = (by) => {
        const { left, top, bottom } = editor.view.dom.children[${size / 2} + 1 + by].getBoundingClientRect();
        return { x: left + 120, y: (top + bottom) / 2 };
      };
    })()`,
    actions: [
      { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "click into the text", run: async (d) => d.click(await d.eval("line(0)")),
        limit: { drawn: 0.01, laidOut: 8, visited: 80, shaped: 2, stacks: 1 },
        why: "the caret shows. Each block gets a look, since it could inherit the outline of the note, so restyled has no limit" },
      { name: "blink", run: () => wait(1200), limit: CARET, why: "only the caret changes" },
      { name: "letter", run: (d) => d.type("x"), limit: { drawn: 0.03, filled: 0.08, restyled: 8, laidOut: 6, visited: 80, shaped: 2, items: 20 },
        why: "one line changes, also with a glyph that is new" },
      { name: "Backspace", run: (d) => d.press("Backspace"), limit: { drawn: 0.03, filled: 0.08, restyled: 8, laidOut: 6, visited: 80, shaped: 2, items: 20 },
        why: "one line changes" },
      { name: "Enter", run: (d) => d.press("Enter"), limit: { drawn: 0.4, filled: 1.6, restyled: 20, laidOut: 30, visited: 160, shaped: 6, stacks: 0, items: 300 },
        why: "the lines below the caret go down, and the ones above and the paper stay" },
      { name: "Backspace that joins", run: (d) => d.press("Backspace"), limit: { drawn: 0.4, filled: 1.6, restyled: 20, laidOut: 30, visited: 160, shaped: 6, stacks: 0, items: 300 },
        why: "the lines below the caret go up" },
      { name: "hide the selection", run: (d) => d.eval("editor.view.dom.classList.add('ProseMirror-hideselection')"), draws: false,
        limit: { drawn: 0.01, laidOut: 8, visited: 80, shaped: 0, stacks: 1, items: 300 },
        why: "ProseMirror does this when a node is selected. The note itself gets another box. Each block gets the new style, so restyled has no limit, but no box of theirs depends on it" },
      { name: "drag a selection by a line", prepare: async (d) => { await d.eval("editor.view.dom.classList.remove('ProseMirror-hideselection')"); await press(d, "down", await d.eval("line(0)")); await press(d, "move", await d.eval("line(3)")); },
        run: async (d) => press(d, "move", await d.eval("line(4)")),
        limit: { drawn: 0.08, filled: 0.25, restyled: 20, laidOut: 2, visited: 80, shaped: 0, items: 300 },
        why: "the last line of the selection and the next one change" },
      { name: "wheel", prepare: async (d) => press(d, "up", await d.eval("line(4)")), run: (d) => d.wheel(400, 300, 0, 100), moves: 0.7,
        limit: { drawn: 0.2, filled: 0.9, restyled: 20, laidOut: 0, visited: 8, shaped: 0, items: 500 },
        why: "a strip of 100 pixels comes into view, and the scrollbar" },
    ],
  },
  {
    // A sticky header and a bar that blur what is under them, a sidebar, and rounded cards in a faded area.
    name: "cards", dir: "tests/fixtures/redraw", ready: "nav a", sizes: [1000, 10_000], load: (size) => `build(${size})`,
    actions: [
      { name: "idle", prepare: (d) => d.move(400, 60), run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "hover a row", prepare: (d) => d.move(60, 90), run: (d) => d.move(60, 118),
        limit: { drawn: 0.03, filled: 0.1, restyled: 16, laidOut: 12, visited: 40, shaped: 4, items: 400 }, why: "two rows of the sidebar change" },
      { name: "hover a card", prepare: (d) => d.move(500, 240), run: (d) => d.move(500, 340),
        limit: { drawn: 0.3, filled: 1.8, restyled: 20, laidOut: 12, visited: 80, shaped: 4, items: 400 }, why: "two cards of 11% of the window each change" },
      { name: "open a menu", run: (d) => d.click("#open"),
        limit: { drawn: 0.2, filled: 1.2, restyled: 40, laidOut: 50, visited: 120, shaped: 12, items: 900 }, why: "the menu and the card that loses the pointer change" },
      { name: "hover an item", run: (d) => d.move(260, 90),
        limit: { drawn: 0.04, filled: 0.3, restyled: 16, laidOut: 12, visited: 40, shaped: 4, items: 400 }, why: "an item and the button change" },
      { name: "close the menu", run: (d) => d.click("#open"),
        limit: { drawn: 0.12, filled: 0.9, restyled: 24, laidOut: 26, visited: 60, shaped: 4, items: 900 }, why: "what was under the menu shows" },
      { name: "a counter in a corner", run: (d) => d.eval("count.textContent = Number(count.textContent) + 1"),
        limit: { drawn: 0.004, filled: 0.06, restyled: 4, laidOut: 8, visited: 30, shaped: 2, items: 20 }, why: "one digit changes" },
      { name: "a picture that loads", run: (d) => d.eval("picture()"),
        limit: { drawn: 0.01, filled: 0.1, restyled: 8, laidOut: 16, visited: 40, shaped: 2, items: 900 }, why: "a picture of 16 by 16 pixels shows" },
      { name: "a drawing that changes", prepare: (d) => d.eval("draw()"), run: (d) => d.eval("draw()"),
        limit: { drawn: 0.01, filled: 0.1, restyled: 0, laidOut: 0, visited: 4, shaped: 0, items: 20 }, why: "a canvas of 40 by 20 pixels changes" },
      { name: "wheel", run: (d) => d.wheel(600, 300, 0, 100), moves: 0.7,
        limit: { drawn: 0.55, filled: 3.6, clipped: 0.6, restyled: 0, laidOut: 0, visited: 8, shaped: 0, items: 400 },
        why: "a strip comes into view, and the sidebar, the header and the bar are drawn over the moved pixels" },
      { name: "cards that come below the view", run: (d) => d.eval("add(5)"),
        limit: { drawn: 0.03, filled: 0.3, restyled: 40, laidOut: 50, visited: 200, shaped: 20, stacks: 0, items: 400 }, why: "only the scrollbar shows it" },
      { name: "wheel while cards come below the view", prepare: (d) => d.eval("loads = true"), run: (d) => d.wheel(600, 300, 0, 100), moves: 0.7,
        limit: { drawn: 0.55, filled: 3.6, clipped: 0.6, restyled: 40, laidOut: 50, visited: 200, shaped: 20, stacks: 0, items: 400 }, why: "as for the wheel alone" },
      { name: "a box in a sheet over the page", prepare: (d) => d.eval("cover()"), run: (d) => d.eval(`document.querySelector("#sheet p").style.background = "#fecaca"`),
        limit: { drawn: 0.4, filled: 1.4, clipped: 0.1, restyled: 24, laidOut: 6, visited: 40, shaped: 0, items: 400 }, why: "neither the page under the sheet nor the frames around the box show in it" },
    ],
  },
  {
    // An editor that keeps an element for each block and hides those out of view. Two high ones stand for the rest.
    name: "hidden blocks", dir: "tests/fixtures/redraw-hidden", ready: "#editor", sizes: [1000, 10_000], load: (size) => `blocks(${size})`,
    actions: [
      { name: "an element after the editor", run: (d) => d.eval("after()"), draws: false,
        limit: { drawn: 0, restyled: 12, laidOut: 8, visited: 80, shaped: 0, stacks: 0, passed: 8, items: 100 },
        why: "it shows nothing. The rules for last children change nothing in the editor" },
      { name: "that element goes", run: (d) => d.eval("after()"), draws: false,
        limit: { drawn: 0, restyled: 12, laidOut: 8, visited: 80, shaped: 0, stacks: 0, passed: 8, items: 100 },
        why: "the editor is the last child again" },
      { name: "jump to the end", run: (d) => d.eval("jump(0.9)"),
        limit: { drawn: 1.1, restyled: 200, laidOut: 160, visited: 260, shaped: 50, stacks: 0, passed: 60, items: 600 },
        why: "40 blocks come and 40 go, wherever they are" },
    ],
  },
  {
    // What opens over a long page, right among its lines: popovers, dialogs, portals and pickers.
    name: "popups", dir: "tests/fixtures/redraw-popups", ready: "#popover ~ dialog", sizes: [1000, 10_000], load: (size) => `build(${size})`,
    actions: popups(),
  },
  {
    name: "popups beside a long sidebar", dir: "tests/fixtures/redraw-popups", ready: "#popover ~ dialog", sizes: [1000, 10_000], load: (size) => `build(200, ${size})`,
    actions: popups().filter(({ name }) => /idle|popover|modal|portal|lock/.test(name)),
  },
  {
    // A select and a menu that lock the page, with blocks beside the root of the app.
    name: "Radix over a long page", dir: "apps/lib-radix/dist", ready: "[data-testid=select]", sizes: [1000, 10_000], load: fill,
    actions: [
      { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "open a select", run: (d) => d.click("[data-testid=select]"), limit: { filled: 3.2, laidOut: 300, shaped: 40, stacks: 0, items: 700 }, why: LOCKS },
      { name: "a key in it", run: (d) => d.press("ArrowDown"), limit: { drawn: 0.1, restyled: 30, laidOut: 20, visited: 80, shaped: 6, stacks: 0, items: 400 }, why: "two items change" },
      { name: "close it", run: (d) => d.press("Escape"), limit: { filled: 3.2, laidOut: 300, shaped: 20, stacks: 0, items: 500 }, why: LOCKS },
      { name: "open a context menu", run: (d) => d.contextClick("[data-testid=area]"), limit: { filled: 3.2, laidOut: 300, shaped: 20, stacks: 0, items: 500 }, why: LOCKS },
      { name: "a key in that", run: (d) => d.press("ArrowDown"), limit: { drawn: 0.1, restyled: 30, laidOut: 20, visited: 80, shaped: 6, stacks: 0, items: 400 }, why: "two items change" },
      { name: "close that", run: (d) => d.press("Escape"), limit: { filled: 3.2, laidOut: 300, shaped: 20, stacks: 0, items: 500 }, why: LOCKS },
      { name: "open a menu that locks nothing", run: (d) => d.click("[data-testid=file]"), limit: { drawn: 0.2, restyled: 100, laidOut: 80, visited: 200, shaped: 20, stacks: 0, items: 500 }, why: "the menu shows" },
      { name: "close it again", run: (d) => d.press("Escape"), limit: { drawn: 0.2, restyled: 60, laidOut: 40, visited: 100, shaped: 10, stacks: 0, items: 500 }, why: "what was under the menu shows" },
    ],
  },
  {
    name: "React Aria over a long page", dir: "apps/lib-react-aria/dist", ready: "[data-testid=menu]", sizes: [1000, 10_000], load: fill,
    actions: [
      { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "open a menu", run: (d) => d.click("[data-testid=menu]"), limit: { filled: 3.2, laidOut: 1200, shaped: 120, stacks: 0, items: 700 }, why: LOCKS },
      { name: "a key in it", run: (d) => d.press("ArrowDown"), limit: { drawn: 0.1, restyled: 40, laidOut: 20, visited: 80, shaped: 6, stacks: 0, items: 400 }, why: "two items change" },
      { name: "close it", run: (d) => d.press("Escape"), limit: { filled: 3.2, laidOut: 1200, shaped: 80, stacks: 0, items: 500 }, why: LOCKS },
    ],
  },
  {
    // 10,000 rows, of which it mounts those near the view.
    name: "virtual list", dir: "apps/virtual-list/dist", ready: "[data-testid=virtual-row]",
    actions: [
      { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "wheel", run: (d) => d.wheel(500, 300, 0, 100), moves: 0.3,
        limit: { drawn: 0.2, filled: 0.9, clipped: 0.25, restyled: 60, laidOut: 70, visited: 100, shaped: 30, items: 400 }, why: "two or three rows come into view" },
      { name: "wheel again", run: (d) => d.wheel(500, 300, 0, 100), moves: 0.3,
        limit: { drawn: 0.2, filled: 0.9, clipped: 0.25, restyled: 60, laidOut: 70, visited: 100, shaped: 30, items: 400 }, why: "two or three rows come into view" },
    ],
  },
  {
    // Monaco draws its overview of the text on a canvas, again for each letter.
    name: "workbench", dir: "apps/workbench/dist", ready: ".monaco-editor .view-line",
    actions: [
      { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "blink", prepare: (d) => d.click({ x: 500, y: 200 }), run: () => wait(1200), limit: CARET, why: "only the caret changes" },
      { name: "first letter", run: (d) => d.type("x"), limit: { drawn: 0.2, filled: 1.1, restyled: 130, laidOut: 70, visited: 220, shaped: 20, items: 1300 },
        why: "a line, the overview, the tab and the status bar change" },
      { name: "letter", run: (d) => d.type("x"), limit: { drawn: 0.2, filled: 1.1, restyled: 110, laidOut: 50, visited: 200, shaped: 14, items: 1300 },
        why: "a line, the overview and the status bar change" },
      { name: "Backspace", run: (d) => d.press("Backspace"), limit: { drawn: 0.2, filled: 1.1, restyled: 110, laidOut: 50, visited: 200, shaped: 14, items: 1300 },
        why: "a line, the overview and the status bar change" },
      { name: "Enter", run: (d) => d.press("Enter"), limit: { drawn: 0.75, filled: 3.4, restyled: 300, laidOut: 300, visited: 480, shaped: 100, items: 1300 },
        why: "the lines below the caret go down, and Monaco places each one" },
    ],
  },
  {
    name: "shadcn", dir: "apps/shadcn/dist", ready: "[data-testid=open-menu]",
    actions: [
      { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
      { name: "hover a tab", prepare: (d) => hover(d, "[data-testid=tab-security]"), run: (d) => hover(d, "[data-testid=tab-prefs]"),
        limit: { drawn: 0.035, filled: 0.12, restyled: 20, laidOut: 10, visited: 24, shaped: 4, items: 120 }, why: "two tabs change" },
      { name: "open a menu", run: (d) => d.click("[data-testid=open-menu]"),
        limit: { drawn: 0.11, filled: 0.55, restyled: 420, laidOut: 400, visited: 360, shaped: 100, items: 260 },
        why: "the menu shows. Radix gives the body another style, which lays the page out" },
      { name: "hover an item", run: (d) => hover(d, "[data-testid=menu-item-archive]"),
        limit: { drawn: 0.02, filled: 0.12, restyled: 40, laidOut: 8, visited: 36, shaped: 4, items: 140 }, why: "an item or two change" },
      { name: "letter in a field", prepare: async (d) => { await d.press("Escape"); await d.waitForIdle(3); await d.click("[data-testid=input-name]"); await d.type("x"); },
        run: (d) => d.type("x"),
        limit: { drawn: 0.005, filled: 0.02, restyled: 4, laidOut: 8, visited: 24, shaped: 8, items: 20 }, why: "the text of the field changes" },
    ],
  },
];

/** What opens and closes in tests/fixtures/redraw-popups. */
function popups() {
  const e = (script) => (d) => d.eval(`${script}; undefined`);
  const opens = { drawn: 0.35, filled: 1.6, restyled: 40, laidOut: 60, visited: 300, shaped: 12, stacks: 0, items: 600 };
  const changes = { drawn: 0.05, filled: 0.3, restyled: 10, laidOut: 16, visited: 80, shaped: 3, stacks: 0, items: 300 };
  const shows = "only what opens or closes changes";
  // The whole window is drawn below a backdrop.
  const over = { ...opens, drawn: 1.1, filled: 4 };
  const pickers = { ...opens, restyled: 120, laidOut: 220, shaped: 60 };
  return [
    { name: "idle", run: () => wait(1000), limit: NOTHING, why: "nothing changes" },
    { name: "open a popover", run: e("popover.showPopover()"), limit: opens, why: shows },
    { name: "a change in the popover", run: e("pick(popover, 1)"), limit: changes, why: "a line in it changes" },
    { name: "an edit beside the open popover", run: e("lines[6].firstChild.data = 'Other words'"), limit: changes, why: "a line of the page changes" },
    { name: "close the popover", run: e("popover.hidePopover()"), limit: opens, why: shows },
    { name: "open a popover in a line", run: e("deep.showPopover()"), limit: opens, why: shows },
    { name: "a change in that popover", run: e("deep.textContent = 'Deeper'"), limit: changes, why: "its text changes" },
    { name: "close that popover", run: e("deep.hidePopover()"), limit: opens, why: shows },
    { name: "open a dialog", run: e("dialog.show()"), limit: opens, why: shows },
    { name: "close the dialog", run: e("dialog.close()"), limit: opens, why: shows },
    { name: "open a modal dialog", run: e("dialog.showModal()"), limit: over, why: shows },
    { name: "a change in the modal dialog", run: e("pick(dialog, 1)"), limit: changes, why: "a line in it changes" },
    { name: "close the modal dialog", run: e("dialog.close()"), limit: over, why: shows },
    { name: "open a portal", run: e("portal('menu')"), limit: opens, why: shows },
    { name: "a change in the portal", run: e("pick(menu, 1)"), limit: changes, why: "a line in it changes" },
    { name: "close the portal", run: e("portal('menu')"), limit: opens, why: shows },
    { name: "a toast", run: e("portal('toast')"), limit: opens, why: shows },
    { name: "the toast goes", run: e("portal('toast')"), limit: opens, why: shows },
    { name: "a tooltip that follows the pointer", prepare: async (d) => { await d.move(500, 300); await d.eval("portal('tip'); undefined"); }, run: (d) => d.move(520, 310),
      limit: { ...changes, drawn: 0.15, filled: 0.5, visited: 120 }, why: "one box moves" },
    { name: "open a date picker", prepare: async (d) => { await d.eval("portal('tip'); document.querySelector('header input').focus(); undefined"); }, run: (d) => d.press(" "), limit: pickers, why: shows },
    { name: "a key in the date picker", run: (d) => d.press("ArrowRight"), limit: { ...pickers, drawn: 0.25 }, why: "two days and the value change" },
    { name: "close the date picker", run: (d) => d.press("Escape"), limit: pickers, why: shows },
    { name: "open a date picker in a line", prepare: e("document.getElementById('inside').focus()"), run: (d) => d.press(" "), limit: pickers, why: shows },
    { name: "a key in that date picker", run: (d) => d.press("ArrowRight"), limit: { ...pickers, drawn: 0.25 }, why: "two days and the value change" },
    { name: "close that date picker", run: (d) => d.press("Escape"), limit: pickers, why: shows },
    { name: "open a color picker", prepare: e("document.querySelector('[type=color]').focus()"), run: (d) => d.press(" "), limit: pickers, why: shows },
    { name: "a key in the color picker", run: (d) => d.press("ArrowRight"), limit: { ...changes, restyled: 20, laidOut: 20 }, why: "the color and its handle change" },
    { name: "close the color picker", run: (d) => d.press("Escape"), limit: pickers, why: shows },
    // A line gets a look for the pointer that no longer finds it, so restyled and visited have no limit.
    { name: "lock the page", prepare: e("document.activeElement.blur()"), run: e("lock(true)"), limit: { drawn: 0.4, laidOut: 80, shaped: 6, items: 400 }, why: "the margin takes the place of the scrollbar, so nothing moves" },
    { name: "unlock the page", run: e("lock(false)"), limit: { drawn: 0.4, laidOut: 400, shaped: 6, items: 400 }, why: "the first lines tell that the scrollbar is needed" },
  ];
}

async function hover(driver, selector) {
  const { x, y, width, height } = await driver.queryRect(selector);
  await driver.move(x + width / 2, y + height / 2);
}

function press(driver, kind, { x, y }) {
  return driver.request("input.pointer", { kind, x, y, button: 0, buttons: kind === "up" ? 0 : 1, modifiers: 0, pointerId: 1 });
}

/** All counts, for a look at how far they are from their limits. */
function shown(work) {
  const share = ["drawn", "moved", "filled", "clipped"];
  return Object.entries(work).map(([name, value]) => `${name} ${share.includes(name) ? `${(value * 100).toFixed(2)}%` : value}`).join(", ");
}

for (const page of PAGES) {
  test(`${page.name}: small changes make little work`, { skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 240_000 }, async (t) => {
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "redraw-guard-"));
    let counting;
    try {
      const pack = path.join(work, "page.velpak");
      execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
        ["pack", path.join(root, page.dir), "--out", pack], { timeout: 15_000 });
      counting = await CountingDriver.launch({
        binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
        args: [pack], width: 1000, height: 700, dpr: 1, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
      });
      const { driver } = counting;
      await driver.waitForSelector(page.ready);
      for (const size of page.sizes ?? [null]) {
        if (size) await driver.eval(page.load(size));
        for (const { name, prepare, run, limit, moves, draws = limit !== NOTHING, why } of page.actions) {
          await t.test(size ? `${name}, ${size} blocks` : name, async (t) => {
            await prepare?.(driver);
            // The caret blinks for as long as it is there.
            if (limit === NOTHING) await counting.settle();
            const did = await counting.count(run);
            t.diagnostic(shown(did));
            if (draws) assert.ok(did.frames > 0, "it draws nothing, so this checks nothing");
            const over = Object.entries(limit).filter(([count, most]) => did[count] > most);
            const list = over.map(([count, most]) => `${count} is ${did[count]} and at most ${most} is allowed`);
            if (moves && did.moved < moves) list.push(`${did.moved} of the window moved and at least ${moves} should`);
            assert.equal(list.length, 0, `${list.join(", ")}. Expected: ${why}. Counted: ${shown(did)}`);
          });
        }
      }
    } finally {
      await counting?.driver.close();
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
}
