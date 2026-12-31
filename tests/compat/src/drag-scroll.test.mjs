// SPDX-License-Identifier: MIT
// A drag that selects text scrolls what it started in while the pointer stays
// at or past an edge, by as much in each frame as Chromium.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const lines = (count, end = "<br>") => Array.from({ length: count }, (_, index) => `line ${index}`).join(end);
const box = (name, style, content, more = "") => `<div id=${name} class=s style="${style}" ${more}>${content}</div>`;
const tall = "<div style=height:1500px></div>";
const page = box("a", "", lines(40)) + tall;
const nested = box("b", "height:200px", box("a", "position:static", lines(20)) + lines(40)) + tall;
const frame = `<iframe id=f srcdoc="<style>body{margin:0;font:16px/20px Liberation Sans,Arial,sans-serif}</style>${lines(20)}"></iframe>${tall}`;
// The markup, the points of the press, of a first move and of the last, and what
// scrolled before the drag.
const cases = {
  "past the bottom": [page, [60, 60], [70, 60], [70, 170]],
  "near the bottom": [page, [60, 60], [70, 60], [70, 145]],
  "past the top": [page, [60, 120], [70, 120], [70, 40], { a: 500 }],
  "near the top": [page, [60, 120], [70, 120], [70, 62], { a: 500 }],
  "inside": [page, [60, 60], [70, 100], [72, 100], { a: 100 }],
  "near the edge from the start": [page, [60, 140], [70, 140], [72, 140]],
  "a scroller in another": [nested, [60, 60], [70, 60], [70, 270]],
  "a scroller and the page": [page, [60, 60], [70, 60], [70, 610]],
  "the page": [lines(80), [20, 100], [30, 100], [30, 590]],
  "above the page": [lines(80), [20, 100], [30, 100], [30, -10], { page: 700 }],
  "a page that does not scroll": [`<style>body{overflow:hidden}</style>${lines(80)}`, [20, 100], [30, 100], [30, 590]],
  "a hidden box": [box("a", "overflow:hidden", lines(40)), [60, 60], [70, 60], [70, 170]],
  "a hidden box in a scroller": [box("b", "", `<div id=a style="height:60px;overflow:hidden">${lines(9)}</div>${lines(40)}`),
    [60, 60], [70, 60], [70, 170]],
  "a fixed scroller": [box("a", "position:fixed", lines(20)) + tall, [60, 60], [70, 60], [70, 620]],
  "a small scroller": [box("a", "height:30px", lines(20)), [60, 55], [70, 55], [70, 95]],
  "inside a small scroller": [box("a", "height:30px", lines(20)), [60, 55], [70, 55], [70, 65]],
  "sideways": [box("a", "white-space:nowrap", "a long line of words ".repeat(12)), [60, 60], [70, 60], [170, 60]],
  "sideways and back": [box("a", "white-space:nowrap", "a long line of words ".repeat(12)), [100, 60], [90, 60], [45, 60], { a: [500, 0] }],
  "an editing host": [box("a", "", lines(40), "contenteditable"), [60, 60], [70, 60], [70, 170]],
  "a text area": [`<textarea id=a class=s>${lines(40, "\n")}</textarea>`, [60, 60], [70, 60], [70, 170]],
  "a text field": [`<input id=a class=s style=height:20px value="${"some words ".repeat(30)}">`, [60, 60], [70, 60], [170, 60]],
  "unselectable text": [box("a", "user-select:none", lines(40)), [60, 60], [70, 60], [70, 170]],
  "a press that the page cancels": [box("a", "", lines(40), "data-cancel"), [60, 60], [70, 60], [70, 170]],
  "moves that the page cancels": [box("a", "", lines(40), "data-still"), [60, 60], [70, 60], [70, 170]],
  "smooth scrolling": [box("a", "scroll-behavior:smooth", lines(40)), [60, 60], [70, 60], [70, 170]],
  "a frame": [frame, [60, 60], [70, 60], [70, 170]],
  "a frame and the page": [frame, [60, 60], [70, 60], [70, 610]],
};
const setup = (html, scrolled = {}) => `(() => {
  getSelection().removeAllRanges();
  document.activeElement?.blur();
  document.body.innerHTML = ${JSON.stringify(html)};
  scrollTo(0, 0);
  for (const [name, to] of Object.entries(${JSON.stringify(scrolled)})) {
    const [left, top] = [0, to].flat().slice(-2);
    (name === "page" ? window : document.getElementById(name)).scrollTo({ left, top, behavior: "instant" });
  }
  onmousedown = event => { if (event.target.closest("[data-cancel]")) event.preventDefault(); };
  onmousemove = event => { if (document.querySelector("[data-still]")) event.preventDefault(); };
  window.steps = {};
  window.places = () => {
    const all = { page: [scrollX, scrollY], a: [], b: [], f: [] };
    for (const name of ["a", "b"]) {
      const element = document.getElementById(name);
      if (element) all[name] = [element.scrollLeft, element.scrollTop];
    }
    const frame = document.getElementById("f")?.contentWindow;
    if (frame) all.f = [frame.scrollX, frame.scrollY];
    for (const place of Object.values(all)) place.forEach((value, axis) => place[axis] = Math.round(value));
    return all;
  };
  const run = window.run = {};
  let last = places();
  const look = () => {
    if (window.run !== run) return;
    const now = places();
    for (const name in now) {
      const [x, y] = now[name].map((value, axis) => Math.round(value - last[name][axis]));
      if (x || y) (steps[name] ??= []).push(x + "," + y);
    }
    last = now;
    requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
})()`;
// The step that most frames took, since the first and last can be shorter.
const result = `(() => {
  const usual = list => list.sort((a, b) => list.filter(v => v === b).length - list.filter(v => v === a).length)[0];
  const field = document.querySelector("input, textarea");
  const inner = document.getElementById("f")?.contentWindow.getSelection().toString() ?? "";
  const text = field ? field.value.slice(field.selectionStart, field.selectionEnd) : getSelection().toString() + inner;
  // Past the end of a scroller, Chromium counts the line break after it.
  return { steps: Object.fromEntries(Object.entries(steps).map(([name, list]) => [name, usual(list)])), places: places(), text: text.trimEnd() };
})()`;

async function press(driver, kind, [x, y]) {
  if (driver instanceof ChromiumDriver) {
    const { mouse } = driver._page;
    if (kind !== "up") await mouse.move(x, y);
    if (kind !== "move") await mouse[kind]();
    return;
  }
  await driver.request("input.pointer", {
    kind, x, y, button: 0, buttons: kind === "up" ? 0 : 1, modifiers: 0, pointerId: 1, ...kind !== "move" && { clickCount: 1 },
  });
}

test("the drag of a selection scrolls as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 180_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "drag-scroll-"));
  const drivers = [];
  try {
    const html = path.join(work, "index.html");
    fs.writeFileSync(html, `<!doctype html><meta charset=utf-8><style>body{margin:0;font:16px/20px Liberation Sans,Arial,sans-serif}
      .s{position:absolute;left:50px;top:50px;width:100px;height:100px;overflow:auto;scrollbar-width:none;box-sizing:border-box;
      margin:0;border:0;padding:0;font:inherit;resize:none}
      iframe{position:absolute;left:50px;top:50px;width:100px;height:100px;border:0}</style><body></body>`);
    const pack = path.join(work, "blank.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", html, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    drivers.push(await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    const differences = [];
    for (const [name, [markup, down, first, last, scrolled]] of Object.entries(cases)) {
      const [actual, expected] = await Promise.all(drivers.map(async driver => {
        await driver.eval(setup(markup, scrolled));
        await new Promise(resolve => setTimeout(resolve, 100));
        await press(driver, "down", down);
        await press(driver, "move", first);
        await press(driver, "move", last);
        for (let still = 0, last = ""; still < 4;) {
          await new Promise(resolve => setTimeout(resolve, 60));
          const now = JSON.stringify(await driver.eval("places()"));
          still = now === last ? still + 1 : 0;
          last = now;
        }
        const seen = await driver.eval(result);
        await press(driver, "up", last);
        const before = await driver.eval("places()");
        await new Promise(resolve => setTimeout(resolve, 100));
        assert.deepEqual(await driver.eval("places()"), before, `${name}: scrolled after the release`);
        return seen;
      }));
      // The end of a scroller can be between two pixels.
      const [ends, others] = [actual, expected].map(({ places }) => ["page", "a", "b", "f"].flatMap(name => places[name]));
      const near = ends.length === others.length && ends.every((value, index) => Math.abs(value - others[index]) <= 1);
      if (!near || actual.text !== expected.text || !isDeepStrictEqual(actual.steps, expected.steps)) {
        differences.push(`${name}: ${JSON.stringify(actual)} instead of ${JSON.stringify(expected)}`);
      }
    }
    assert.deepEqual(differences, []);
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
