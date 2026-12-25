// SPDX-License-Identifier: MIT
// Editing where the nodes are not simply in the page: a host in an iframe that
// the page around it filled with its own nodes, and a host in a shadow tree.
// The markup, the text and what each Selection shows must match Chromium's.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><meta charset=utf-8><style>body { margin: 0; font: 20px/30px monospace } p { margin: 0 } iframe { border: 0; display: block; height: 90px }</style>
<p id=light>light text</p><div id=box></div><iframe></iframe><p id=measure>x</p>
<script>
  const css = "<style>body { margin: 0; font: 20px/30px monospace } p { margin: 0 } div { outline: 0; white-space: pre-wrap }</style>";
  const root = box.attachShadow({ mode: "open" });
  const width = () => { const range = document.createRange(); range.selectNodeContents(measure); return range.getBoundingClientRect().width; };
  const name = node => node === null ? null : node === document || node === root ? node.nodeName : node.nodeType === 3 ? node.data : node.id || node.localName;
  const shows = selection => [name(selection.anchorNode), selection.anchorOffset, name(selection.focusNode), selection.focusOffset,
    selection.isCollapsed, selection.rangeCount, selection.type, selection.direction, selection.rangeCount && selection.toString()];
  let host, view;
  function shadow() {
    root.innerHTML = css + "<p>shadow one</p><div contenteditable></div>";
    host = root.querySelector("div");
    host.innerHTML = "<p>edit me</p><p>second</p>";
    view = window;
  }
  function frame() {
    view = document.querySelector("iframe").contentWindow;
    view.document.body.innerHTML = css;
    host = view.document.body.appendChild(document.createElement("div"));
    host.contentEditable = "true";
    for (const text of ["edit me", "", "second"]) {
      const line = document.createElement("p");
      line.append(text === "" ? document.createElement("br") : document.createTextNode(text));
      host.append(line);
    }
  }
  /** The place of a character, with a range that this page makes. */
  function place(line, offset) {
    const text = host.children[line].firstChild, range = document.createRange();
    range.setStart(text, offset);
    range.setEnd(text, offset + 1);
    const box = range.getBoundingClientRect(), outer = view === window ? { left: 0, top: 0 } : view.frameElement.getBoundingClientRect();
    return { x: outer.left + box.left + 1, y: outer.top + box.top + box.height / 2 };
  }
  const state = () => ({ html: host.innerHTML, page: shows(view.getSelection()), tree: view === window ? shows(root.getSelection()) : null });
  // After some keys Chromium has the place beside the text here.
  const ranges = () => ({ known: view.getSelection().getComposedRanges({ shadowRoots: [root] }).map(range => [name(range.startContainer), range.startOffset, range.endOffset]),
    unknown: view.getSelection().getComposedRanges().map(range => [name(range.startContainer), range.startOffset, range.endOffset]) });
</script>`;

const click = (line, offset, options) => async driver => {
  await driver.waitForIdle(2);
  const point = await driver.eval(`place(${line}, ${offset})`);
  await driver.move(point.x, point.y);
  await (options?.twice ? driver.dblclick(point) : driver.click(point));
};
const press = (key, modifiers) => driver => driver.press(key, modifiers);
const type = text => driver => driver.type(text);
const run = script => driver => driver.eval(`(() => { ${script} })()`);

const keys = {
  "click": click(0, 4), "type": type("xy"), "Backspace": press("Backspace"), "Shift and an arrow": press("ArrowRight", { shift: true }),
  "type over it": type("z"), "Enter": press("Enter"), "End": press("End"), "Backspace at the end": press("Backspace"), "undo": press("z", { primary: true }),
  "Home": press("Home"), "Backspace at the start": press("Backspace"), "click twice": click(0, 1, { twice: true }), "type over the word": type("w"),
};
const scripts = {
  "the tree's Selection": run(`root.getSelection().collapse(host.firstChild.firstChild, 2)`),
  "type there": type("q"),
  "extend": run(`root.getSelection().extend(host.lastChild.firstChild, 3)`),
  "the document's Selection": run(`getSelection().setBaseAndExtent(host.firstChild.firstChild, 1, host.lastChild.firstChild, 2)`),
  "text of the page": run(`getSelection().collapse(light.firstChild, 2)`),
  "back": click(1, 2),
  "a command": run(`document.execCommand("insertText", false, "k")`),
};

test("hosts in iframes and shadow trees edit as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async t => {
  const repository = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "editing-places-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, PAGE);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(repository, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(repository, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }), await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    const same = async (what, script) => {
      const [actual, expected] = await Promise.all(drivers.map(driver => driver.eval(script)));
      assert.deepEqual(actual, expected, what);
    };
    for (const [place, steps] of [["frame", keys], ["shadow", keys], ["shadow", scripts]]) {
      await t.test(`${place}: ${Object.keys(steps).join(", ")}`, async () => {
        for (const driver of drivers) await driver.eval(`${place}()`);
        for (const [what, step] of Object.entries(steps)) {
          await Promise.all(drivers.map(async driver => { await step(driver); await driver.waitForIdle(3); }));
          await same(what, "state()");
          if (steps === scripts) await same(what, "ranges()");
        }
      });
    }
    await t.test("a range of the page measures text in the frame", async () => {
      for (const driver of drivers) {
        await driver.eval("frame()");
        await driver.waitForIdle(2);
        assert(await driver.eval("Math.abs(place(0, 3).x - place(0, 1).x - 2 * width()) < 1"));
      }
    });
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
