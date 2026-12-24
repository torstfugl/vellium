// SPDX-License-Identifier: MIT
// Random scrolling, jumps, clicks, selections and typing in a long
// ProseMirror note. Text must always land where the caret was put, also when
// the page's own listeners are slow. The same steps run in Chromium, which
// shows that the expected results are right.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const LINES = 400;
const STEPS = Number(process.env.VELLIUM_CARET_STEPS ?? 40);
const [FIRST, LAST] = (process.env.VELLIUM_CARET_SEEDS ?? "0..6").split("..").map(Number);

function generator(seed) {
  let state = (seed + 1) * 0x9e3779b9 >>> 0;
  return (below) => {
    state = Math.imul(state ^ state >>> 15, state | 1);
    state ^= state + Math.imul(state ^ state >>> 7, state | 61);
    return ((state ^ state >>> 14) >>> 0) % below;
  };
}

/** Slow listeners stand for a big note. The one on focusin runs after the editor's own on focus. */
const prepare = `(() => {
  globalThis.slow = {};
  const listen = (target, type) => target.addEventListener(type, () => {
    const until = performance.now() + (slow[type] ?? 0);
    while (performance.now() < until);
  }, true);
  for (const type of ["mousedown", "focus", "focusin", "blur", "scroll", "selectionchange", "keydown", "input"]) listen(document, type);
  const outside = document.body.appendChild(document.createElement("button"));
  outside.style.cssText = "position:fixed;top:0;right:0;width:60px;height:30px";
  globalThis.visible = () => {
    const found = [], { view } = editor;
    view.state.doc.forEach((node, at) => {
      const { top, bottom } = view.nodeDOM(at).getBoundingClientRect();
      if (top > 40 && bottom < innerHeight - 10) found.push(at + 1);
    });
    return found;
  };
  globalThis.point = pos => {
    const { left, top, bottom } = editor.view.coordsAtPos(pos);
    return { x: left, y: (top + bottom) / 2 };
  };
})()`;

const load = `(() => {
  slow = {};
  const line = i => ({ type: "paragraph", content: [{ type: "text", text: "Line " + String(i).padStart(3, "0") + " of the note." }] });
  editor.load({ type: "doc", content: Array.from({ length: ${LINES} }, (_, i) => line(i)) });
  scrollTo(0, 0);
})()`;

const read = `(() => {
  const { state, docView } = editor.view;
  const lines = [];
  state.doc.forEach(node => lines.push(node.textContent));
  const { anchor, head } = state.selection;
  const own = getSelection();
  const at = (node, offset) => node && editor.view.dom.contains(node) ? docView.posFromDOM(node, offset, 0) : null;
  const shown = [...editor.view.dom.children].map(node => node.textContent);
  return { lines, shown, anchor, head, dom: [at(own.anchorNode, own.anchorOffset), at(own.focusNode, own.focusOffset)],
    focused: document.activeElement === editor.view.dom, top: document.scrollingElement.scrollTop };
})()`;

/** The note as plain text with one position between paragraphs' ends and starts, as ProseMirror counts. */
class Model {
  constructor(state) {
    this.lines = state.lines;
    this.anchor = state.anchor;
    this.head = state.head;
    this.past = [];
  }
  resolve(pos) {
    let start = 1;
    for (let line = 0; line < this.lines.length; line++) {
      if (pos <= start + this.lines[line].length) return { line, offset: pos - start, start };
      start += this.lines[line].length + 2;
    }
    throw new Error(`no position ${pos}`);
  }
  insert(text) {
    const from = this.resolve(Math.min(this.anchor, this.head)), to = this.resolve(Math.max(this.anchor, this.head));
    const joined = this.lines[from.line].slice(0, from.offset) + text + this.lines[to.line].slice(to.offset);
    this.lines = this.lines.toSpliced(from.line, to.line - from.line + 1, joined);
    this.anchor = this.head = from.start + from.offset + text.length;
  }
  end() { return this.lines.reduce((sum, line) => sum + line.length + 2, 0) - 1; }
}

async function settle(driver) {
  let before = null;
  for (let i = 0; i < 60; i++) {
    await driver.waitForIdle(2);
    const top = await driver.eval("document.scrollingElement.scrollTop");
    if (top === before) return;
    before = top;
  }
  throw new Error("the page kept scrolling");
}

async function run(driver, seed) {
  const random = generator(seed);
  await driver.eval(load);
  await driver.waitForIdle(2);
  const model = new Model(await driver.eval(read));
  const log = [];
  const check = async () => {
    await driver.waitForIdle(3);
    // Longer than the timers in which an editor looks at the selection again.
    await driver.eval("new Promise(done => setTimeout(done, 60)).then(() => { globalThis.rested = true; }); undefined");
    await driver.waitForIdle(5);
    const state = await driver.eval(read);
    const story = `seed ${seed}\n${log.slice(-6).join("\n")}`;
    const wrong = state.lines.findIndex((line, i) => line !== model.lines[i]);
    assert.equal(wrong, -1, `line ${wrong} is ${JSON.stringify(state.lines[wrong])} and not ${JSON.stringify(model.lines[wrong])}\n${story}`);
    assert.equal(state.lines.length, model.lines.length, story);
    assert.deepEqual(state.shown, state.lines, `the page shows another text\n${story}`);
    if (state.focused) {
      assert.deepEqual([state.anchor, state.head], [model.anchor, model.head], `the selection\n${story}`);
      assert.deepEqual(state.dom, [model.anchor, model.head], `the page's selection\n${story}`);
    }
    return state;
  };
  const spot = async () => {
    const starts = await driver.eval("visible()");
    const start = starts[random(starts.length)];
    const { line } = model.resolve(start);
    const pos = start + random(model.lines[line].length + 1);
    return { pos, at: await driver.eval(`point(${pos})`) };
  };
  const type = async () => {
    // Sometimes right away, before the page has heard of the new selection.
    if (random(2)) await driver.waitForIdle(1);
    const text = ["x", "yz", "w"][random(3)];
    log.push(`type ${text}`);
    await driver.type(text);
    model.insert(text);
  };
  const press = async (at) => { await driver.move(at.x, at.y); await driver.click(at); };

  for (let step = 0; step < STEPS; step++) {
    const slow = {};
    for (const name of ["mousedown", "focus", "focusin", "blur", "scroll", "selectionchange", "keydown", "input"]) {
      if (random(4) === 0) slow[name] = [5, 25, 60][random(3)];
    }
    await driver.eval(`slow = ${JSON.stringify(slow)}; undefined`);
    if (Object.keys(slow).length) log.push(`slow ${JSON.stringify(slow)}`);
    const action = random(8);
    if (action === 0 || action === 1) {
      const by = (random(2) ? 1 : -1) * (100 + random(3000));
      log.push(`wheel ${by}`);
      await driver.wheel(200, 300, 0, by);
      await settle(driver);
    }
    if (action <= 3) {
      if (action !== 2) { log.push("press outside"); await press({ x: 770, y: 15 }); }
      const { pos, at } = await spot();
      log.push(`click ${pos}`);
      await press(at);
      model.anchor = model.head = pos;
    } else if (action === 4) {
      const from = await spot(), to = await spot();
      log.push(`drag ${from.pos} to ${to.pos}`);
      await driver.drag(from.at, to.at);
      model.anchor = from.pos;
      model.head = to.pos;
    } else if (action === 5) {
      const { pos, at } = await spot();
      await press(at);
      model.anchor = model.head = pos;
      await driver.waitForIdle(1);
      const count = 1 + random(3);
      log.push(`click ${pos} and select ${count} on`);
      for (let i = 0; i < count; i++) {
        await driver.press("ArrowRight", { shift: true });
        const { line, offset } = model.resolve(model.head);
        if (offset < model.lines[line].length) model.head++;
        else if (line < model.lines.length - 1) model.head += 2;
        await driver.waitForIdle(1);
      }
    } else {
      const { pos, at } = await spot();
      await press(at);
      await driver.waitForIdle(1);
      const start = random(2) === 0;
      log.push(`click ${pos} and jump to the ${start ? "start" : "end"}`);
      await driver.press(start ? "Home" : "End", { ctrl: true });
      model.anchor = model.head = start ? 1 : model.end();
      await settle(driver);
      if (random(2)) {
        const next = await spot();
        log.push(`click ${next.pos}`);
        await press(next.at);
        model.anchor = model.head = next.pos;
      }
    }
    if (random(4) === 0) await check();
    await type();
    await check();
  }
}

test("typing lands at the caret after random scrolling, jumps and selections", {
  // The keys to the start and end of a note take another modifier on macOS.
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform === "darwin", timeout: 600_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "caret-random-"));
  const distDir = path.join(root, "apps/lib-prosemirror/dist");
  const drivers = {};
  try {
    const pack = path.join(work, "note.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", distDir, "--out", pack], { timeout: 15_000 });
    const only = process.env.VELLIUM_CARET_ENGINE;
    if (only !== "vellium") drivers.chromium = await ChromiumDriver.launch({ distDir, width: 800, height: 600 });
    if (only !== "chromium") {
      drivers.vellium = await VelliumDriver.launch({
        binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
        args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
      });
    }
    const failures = [];
    await Promise.all(Object.entries(drivers).map(async ([name, driver]) => {
      await driver.waitForSelector(".ProseMirror");
      await driver.eval(prepare);
      for (let seed = FIRST; seed < LAST; seed++) {
        try { await run(driver, seed); }
        catch (error) { failures.push(`${name}: ${error.message}`); }
      }
    }));
    assert.equal(failures.length, 0, failures.join("\n\n"));
  } finally {
    for (const driver of Object.values(drivers)) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
