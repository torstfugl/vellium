// SPDX-License-Identifier: MIT
// Runs a list of steps on a page and records all of it after each one: every
// element with its attributes and box, the focus, the selection, field values
// and scroll positions. Library apps whose markup a library makes use it.

import { createRecorder, waitForFonts } from "./library-helpers.mjs";

/** Runs in the page. Leaves out what is in `skip`, a selector. */
function readPage(skip) {
  const round = (value) => Math.round(value * 100) / 100 + 0;
  const attributes = (el) =>
    [...el.attributes]
      .map(({ name, value }) => `${name}="${name === "style" ? "" : value}"`)
      .filter((text) => text !== 'style=""')
      .sort()
      .join(" ");
  const where = (node) => {
    const steps = [];
    for (; node && node !== document.body && node.parentNode; node = node.parentNode) steps.unshift([...node.parentNode.childNodes].indexOf(node));
    return steps.join("/");
  };
  const lines = [];
  // What turns without an end has another box each time.
  const turning = document.getAnimations().map(({ effect }) => effect).filter((effect) => effect.getComputedTiming().endTime === Infinity).map(({ target }) => target);
  const visit = (el, depth) => {
    if (el.matches(skip)) return;
    const { x, y, width, height } = turning.some((target) => target.contains(el)) ? { x: 0, y: 0, width: 0, height: 0 } : el.getBoundingClientRect();
    let line = `${" ".repeat(depth)}${el.localName} ${attributes(el)} [${round(x)} ${round(y)} ${round(x + width)} ${round(y + height)}]`;
    const text = [...el.childNodes].filter((node) => node.nodeType === 3).map((node) => node.data).join("|");
    if (text) line += ` ${JSON.stringify(text)}`;
    if (el.scrollTop || el.scrollLeft) line += ` scrolled ${round(el.scrollLeft)} ${round(el.scrollTop)}`;
    if ("value" in el && typeof el.value === "string") line += ` value ${JSON.stringify(el.value)}`;
    if ("checked" in el) line += ` checked ${el.checked} ${el.indeterminate}`;
    lines.push(line);
    for (const child of el.children) visit(child, depth + 1);
  };
  visit(document.body, 0);
  const active = document.activeElement;
  const selection = getSelection();
  // Nobody sees a caret outside of a field and an editor.
  const shown = selection.toString() !== "" || active?.isContentEditable;
  // Two places around the same tags are one place to the reader.
  const before = (node, offset) => {
    if (!node) return null;
    const range = document.createRange();
    range.setStart(document.body, 0);
    range.setEnd(node, offset);
    return range.toString().length;
  };
  return {
    page: lines,
    focus: active && `${active.localName} ${where(active)} ${active.matches(":focus-visible") ? "visible" : ""}`,
    selection:
      active && "selectionStart" in active
        ? [active.selectionStart, active.selectionEnd]
        : shown && [before(selection.anchorNode, selection.anchorOffset), before(selection.focusNode, selection.focusOffset)],
    selected: selection.toString(),
    scroll: [round(scrollX), round(scrollY)],
  };
}

/** How far an edge may be from where Chromium has it, in pixels: glyphs and layout units round apart below one. */
const EDGE_TOLERANCE = 0.75;

const BOX = /\[-?[\d.]+ -?[\d.]+ -?[\d.]+ -?[\d.]+\]/;

/** The numbers that a library measured and wrote into an attribute, also into a transform or a path. */
const MEASURED = /(?<==")-?\d+\.\d+(?=")|-?\d+\.\d{3,}/g;
const MEASURED_TOLERANCE = 0.02;

function sameLine(actual, expected, ignore) {
  if (actual === expected) return true;
  if (actual === undefined || expected === undefined) return false;
  if (ignore) [actual, expected] = [actual, expected].map((line) => line.replaceAll(ignore, ""));
  const near = (pattern, tolerance) => {
    const [ours, theirs] = [actual, expected].map((line) => line.match(pattern)?.join(" ").match(/-?\d+(\.\d+)?/g) ?? []);
    return ours.length === theirs.length && ours.every((value, at) => Math.abs(value - theirs[at]) <= tolerance);
  };
  const rest = (line) => line.replace(BOX, "[]").replaceAll(MEASURED, "");
  return rest(actual) === rest(expected) && near(BOX, EDGE_TOLERANCE) && near(MEASURED, MEASURED_TOLERANCE);
}

/** What differs between two recorded pages, as lines to read, without the parts that match `ignore`. */
export function pageDifferences(actual, expected, ignore) {
  const differences = [];
  for (let at = 0; at < Math.max(actual.page.length, expected.page.length); at++) {
    if (!sameLine(actual.page[at], expected.page[at], ignore)) differences.push(`- ${expected.page[at]}\n+ ${actual.page[at]}`);
  }
  for (const key of ["focus", "selection", "selected", "scroll"]) {
    const [ours, theirs] = [JSON.stringify(actual[key]), JSON.stringify(expected[key])];
    if (ours !== theirs) differences.push(`- ${key} ${theirs}\n+ ${key} ${ours}`);
  }
  return differences;
}

/** Throws when a page differs from Chromium's in more than a part of a pixel. */
export function comparePages(actual, expected, ignore) {
  const differences = pageDifferences(actual, expected, ignore);
  if (differences.length) throw new Error(`${differences.length} differences, first of them:\n${differences.slice(0, 8).join("\n")}`);
}

const SKIP = "script, style, link";

export const pageState = (driver, skip = SKIP) => driver.eval(`(${readPage})(${JSON.stringify(skip)})`);

/** Waits until the page looks the same for a while and nothing in it animates. Gives the time of the last change. */
export async function settlePage(driver, { quietMs = 250, timeoutMs = 10_000 } = {}) {
  const read = `JSON.stringify([(${readPage})("${SKIP}"), document.getAnimations().filter((animation) =>
    animation.playState === "running" && animation.effect.getComputedTiming().endTime !== Infinity).length])`;
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let since = 0;
  for (;;) {
    await driver.nextFrames(2);
    const now = await driver.eval(read);
    if (now !== last || !now.endsWith(",0]")) {
      last = now;
      since = Date.now();
    } else if (Date.now() - since >= quietMs) return since;
    if (Date.now() >= deadline) throw new Error(`The page did not come to rest in ${timeoutMs}ms`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

/** The point `[x, y]` pixels into the first match of a selector, or its middle, on whole pixels. */
export async function pointIn(driver, selector, x, y) {
  const box = await driver.queryRect(selector);
  if (!box) throw new Error(`Nothing matches ${selector}`);
  return {
    x: Math.round(box.x) + (x ?? Math.floor(box.width / 2)),
    y: Math.round(box.y) + (y ?? Math.floor(box.height / 2)),
  };
}

/** What the steps of a script can do. The pointer always moves to a place before it acts there. */
export function actions(driver) {
  const at = (target, x, y) => (typeof target === "string" ? pointIn(driver, target, x, y) : target);
  let held;
  const act = {
    at,
    async hover(target, x, y) {
      const point = await at(target, x, y);
      await driver.move(point.x, point.y);
      await driver.nextFrames();
      return point;
    },
    async click(target, x, y) {
      await driver.click(await act.hover(target, x, y));
    },
    async dblclick(target, x, y) {
      await driver.dblclick(await act.hover(target, x, y));
    },
    async contextClick(target, x, y) {
      await driver.contextClick(await act.hover(target, x, y));
    },
    async wheel(target, dx, dy) {
      const { x, y } = await act.hover(target);
      await driver.wheel(x, y, dx, dy);
    },
    async keys(...names) {
      for (const name of names) {
        const held = name.split(/\+(?=.)/);
        const key = held.pop();
        await driver.press(key === "Space" ? " " : key, Object.fromEntries(held.map((each) => [each, true])));
        await driver.nextFrames();
      }
    },
    async type(text) {
      for (const letter of text) await act.keys(letter === " " ? "Space" : letter);
    },
    /** Presses at a place and moves by `[dx, dy]`, a frame for each part of the way. */
    async grab(target, dx, dy, parts) {
      held = await act.hover(target);
      await driver.down(held.x, held.y);
      await act.pull(dx, dy, parts);
    },
    /** Moves on from where the pointer is held. */
    async pull(dx, dy, parts = 4) {
      const from = held;
      for (let part = 1; part <= parts; part++) {
        held = { x: from.x + Math.round((dx * part) / parts), y: from.y + Math.round((dy * part) / parts) };
        await driver.move(held.x, held.y);
        await driver.nextFrames();
      }
    },
    async drop() {
      await driver.up(held.x, held.y);
    },
    async drag(target, dx, dy, parts) {
      await act.grab(target, dx, dy, parts);
      await act.drop();
    },
  };
  return act;
}

/**
 * What a library app registers beside its name for a list of steps
 * `[name, step, options]`. Each step gets the actions and the driver. The page
 * comes to rest and is recorded after it. `shot` in the options takes a
 * screenshot too. `skip` is a selector for what a library makes only for some
 * browsers. `ignore` matches the parts of a line that count what the library
 * made on the way.
 */
export function pageSteps(steps, { skip, ignore } = {}) {
  const script = async (driver, { screenshotDir = null } = {}) => {
    const { record, snap, checkpoints, screenshots } = createRecorder(driver, { screenshotDir, snapshot: (page) => pageState(page, skip && `${SKIP}, ${skip}`) });
    const act = actions(driver);
    const times = {};
    await driver.waitForSelector("#root > *");
    await waitForFonts(driver);
    for (const [name, step, { shot = false } = {}] of [["start", () => {}, { shot: true }], ...steps]) {
      try {
        const start = Date.now();
        await step(act, driver);
        times[name] = Math.max(0, (await settlePage(driver)) - start);
      } catch (error) {
        throw new Error(`${name}: ${error.message}`, { cause: error });
      }
      await record(name);
      if (shot) await snap(name);
    }
    return { checkpoints, screenshots, times };
  };
  return { script, compareState: (actual, expected) => comparePages(actual, expected, ignore), ignore, timeoutMs: 60_000 };
}
