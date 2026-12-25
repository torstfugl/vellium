// SPDX-License-Identifier: MIT
// The order of tasks that an editor can depend on, compared with Chromium.
// Each case logs what runs. Chromium gives one order each time, and Vellium has
// to give the same. On a loaded machine input can come between other tasks in
// Chromium too, so any order that it gave will do.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const RUNS = Number(process.env.VELLIUM_ORDER_RUNS ?? 3);

const PAGE = `<!doctype html><meta charset=utf-8><style>
  body { margin: 0; font: 20px/30px monospace }
  #host, #first, #second, #box { position: absolute; left: 0; width: 300px; height: 30px; box-sizing: border-box; font: inherit; outline: 0; border: 0; padding: 0 }
  #first { top: 40px } #second { top: 80px } #box { top: 120px; overflow: auto } #box div { height: 900px }
</style><body></body><script>
  let ran = [], page = new AbortController();
  const note = text => { ran.push(text); };
  const busy = ms => { const until = performance.now() + ms; while (performance.now() < until); };
  const post = (text, then) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => { note(text); then?.(); };
    port2.postMessage(null);
  };
  const timer = (text, ms) => setTimeout(() => note(text), ms);
  const frame = text => requestAnimationFrame(() => note(text));
  /** Two listeners, with a promise and a microtask from each. */
  const twice = (target, type) => {
    for (const each of [1, 2]) target.addEventListener(type, () => {
      note(type + each);
      Promise.resolve().then(() => note("promise" + each));
      queueMicrotask(() => note("microtask" + each));
    }, { signal: page.signal });
  };
  const reset = () => {
    page.abort();
    page = new AbortController();
    document.body.innerHTML = '<div id=host contenteditable>hello there</div><input id=first value="some words">' +
      '<input id=second value="more words"><div id=box><div></div></div>';
    getSelection().removeAllRanges();
  };
  let heard = [];
  for (const type of ["mousedown", "mouseup", "click", "dblclick", "focus", "blur", "selectstart", "select", "selectionchange", "scroll",
    "keydown", "beforeinput", "input", "change", "compositionstart", "compositionupdate", "compositionend", "cut", "paste"]) {
    document.addEventListener(type, event => { if (heard.includes(type)) note(type + ":" + (event.target.id || event.target.nodeName)); }, true);
  }
</script>`;

const at = (x, y) => ({ x, y });
const cases = {
  "a timer without a delay is a posted task": {
    run: `timer("5", 5); busy(20); post("a"); timer("0", 0); post("b"); timer("1", 1);`,
  },
  "a cleared timer without a delay does not run": {
    run: `const none = timer("none", 0); timer("0", 0); clearTimeout(none); let left = 3;
      const id = setInterval(() => { note("interval"); if (--left === 0) clearInterval(id); }, 0);`,
  },
  "nested timers": {
    run: `let depth = 0; const next = () => { note(++depth); if (depth < 4) { setTimeout(next, 0); post("post" + depth); } }; next();`,
  },
  "timers that come due in a long task": {
    hear: ["selectionchange"],
    run: `timer("5", 5); getSelection().collapse(host.firstChild, 1); busy(30); post("a"); timer("1", 1);
      getSelection().collapse(host.firstChild, 2); busy(10); note("end");`,
  },
  "microtasks between the listeners of a message": {
    run: `const { port1, port2 } = new MessageChannel(); twice(port1, "message"); port1.start(); port2.postMessage(0);`,
  },
  "microtasks between the listeners of selectionchange": {
    setup: `twice(document, "selectionchange")`, run: `getSelection().collapse(host.firstChild, 1);`,
  },
  "microtasks between the listeners of scroll": {
    run: `twice(box, "scroll"); box.scrollTop = 9; frame("frame");`,
  },
  "microtasks between observers": {
    run: `for (const each of [1, 2]) {
        new ResizeObserver(() => { note("resize" + each); queueMicrotask(() => note("microtask" + each)); }).observe(host);
        new MutationObserver(() => { note("mutation" + each); queueMicrotask(() => note("microtask" + each)); }).observe(host, { attributes: true });
      }
      new IntersectionObserver(() => note("intersection")).observe(host);
      host.title = "x"; Promise.resolve().then(() => note("promise"));`,
  },
  "a resize observer that starts another": {
    run: `let left = 3; const next = () => {
        const observer = new ResizeObserver(() => { observer.disconnect(); note("resize"); if (--left) next(); });
        observer.observe(document.body.appendChild(document.createElement("p")));
      }; next();`,
  },
  "script scrolls tell in the next frame": {
    hear: ["scroll"],
    run: `box.scrollTop = 9; requestAnimationFrame(() => { note("frame"); box.scrollTop = 20; frame("next"); });`,
  },
  "a script scrolls away and back": {
    hear: ["scroll"], run: `box.scrollTop = 9; box.scrollTop = 0; frame("frame"); setTimeout(() => frame("later"), 40);`,
  },
  "a script scrolls away, looks and goes back": {
    hear: ["scroll"], run: `box.scrollTop = 9; note(box.scrollTop); box.scrollTop = 0; frame("frame"); setTimeout(() => frame("later"), 40);`,
  },
  "what a script selects in fields": {
    hear: ["select", "scroll"],
    run: `first.select(); first.setSelectionRange(1, 2); box.scrollTop = 9; second.select(); first.setSelectionRange(2, 3); frame("frame");`,
  },
  "select all by a command": {
    hear: ["select", "selectionchange", "selectstart"], setup: `first.focus()`, run: `document.execCommand("selectAll"); note("end");`,
  },
  "a command in a listener of a command": {
    hear: ["input", "selectionchange"],
    setup: `host.focus(); getSelection().collapse(host.firstChild, 1);
      host.addEventListener("input", () => note(document.execCommand("insertText", false, "z")), { once: true });`,
    run: `note(document.execCommand("insertText", false, "q")); note(document.execCommand("insertText", false, "r")); note(host.textContent);`,
  },
  "a press into a field": {
    hear: ["mousedown", "blur", "focus", "selectstart", "selectionchange"], setup: `host.focus()`, input: driver => driver.move(20, 55).then(() => driver.click(at(20, 55))),
  },
  "a double click in a field": {
    hear: ["mouseup", "click", "dblclick", "select"], input: driver => driver.dblclick(at(20, 55)),
  },
  "select all by a key": {
    hear: ["selectstart", "select", "selectionchange"], setup: `first.focus()`, input: driver => driver.press("a", { primary: true }),
  },
  "tab into a field": {
    hear: ["blur", "focus", "select", "selectionchange"], setup: `first.focus()`, input: driver => driver.press("Tab"),
  },
  "a key with slow listeners": {
    hear: ["beforeinput", "input", "selectionchange"],
    setup: `host.focus(); getSelection().collapse(host.firstChild, 3);
      host.onkeydown = () => { timer("0", 0); post("task"); Promise.resolve().then(() => note("promise")); busy(30); };
      host.oninput = () => { timer("from input", 0); busy(20); post("task from input"); };`,
    input: driver => driver.press("x"),
  },
  "a composition": {
    hear: ["compositionstart", "compositionupdate", "compositionend", "beforeinput", "input", "selectionchange"],
    setup: `host.focus(); getSelection().collapse(host.firstChild, 3);`,
    input: async driver => {
      for (const text of ["k", "ka"]) { await driver.compose(text); await driver.waitForIdle(2); }
      await driver.commit("漢");
    },
  },
  "cut and paste": {
    hear: ["cut", "paste", "beforeinput", "input", "selectionchange"],
    setup: `host.focus(); getSelection().setBaseAndExtent(host.firstChild, 1, host.firstChild, 4);`,
    input: async driver => { await driver.press("x", { primary: true }); await driver.waitForIdle(2); await driver.press("v", { primary: true }); },
  },
};

/** The orders that the runs give. A frame can be late on a busy machine, so a run has some time to get to `least` notes. */
async function orders(driver, { hear = [], setup = "", run = "", input }, least = 0) {
  const seen = new Set();
  let most = 0;
  for (let i = 0; i < RUNS; i++) {
    await driver.eval("reset()");
    await driver.eval(`(() => { ${setup} })()`);
    await driver.waitForIdle(3);
    // The clock of a headless run stands still for the time that its frames were ahead.
    await new Promise(done => setTimeout(done, 60));
    await driver.eval(`ran = []; heard = ${JSON.stringify(hear)}; setTimeout(() => { ${run} }, ${3 + 5 * i}); undefined`);
    if (input) await input(driver);
    await new Promise(done => setTimeout(done, 150));
    let count = await driver.eval("ran.length");
    for (let late = 0; count < least && late < 1000; late += 50) {
      await new Promise(done => setTimeout(done, 50));
      count = await driver.eval("ran.length");
    }
    most = Math.max(most, count);
    seen.add(await driver.eval(`heard = []; ran.join(" ")`));
  }
  return { seen: [...seen], most };
}

test("tasks run in Chromium's order", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async t => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "task-order-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, PAGE);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    for (const [name, each] of Object.entries(cases)) {
      await t.test(name, async () => {
        const [chromium, vellium] = drivers;
        const { seen: expected, most } = await orders(chromium, each);
        const { seen: actual } = await orders(vellium, each, most);
        assert(!expected.includes(""));
        const wrong = actual.filter(order => !expected.includes(order));
        assert.equal(wrong.length, 0, `Vellium:\n${wrong.join("\n")}\nChromium:\n${expected.join("\n")}`);
      });
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
