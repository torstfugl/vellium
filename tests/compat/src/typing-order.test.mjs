// SPDX-License-Identifier: MIT
// What may come between a key and the frame that shows it, on a page like an
// editor that has work left to do. The page logs everything in the order it
// runs. No limit is a time that a slow machine could miss.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { VelliumDriver } from "./vellium-driver.mjs";

/** Background work goes on this long after a press or a key, unless the next key shows how much room there is. */
const STOPPED = 1000;
/** A key that nothing was drawn for in this time no longer holds V8's work back. */
const DRAWN = 50;

const PAGE = `<!doctype html><meta charset=utf-8><style>
  body { margin: 0; font: 16px/24px sans-serif }
  #editor { height: 600px; overflow: auto; outline: 0 } p { margin: 0 }
</style><body><div id=editor contenteditable></div></body><script>
  let log = [], left = 0, spill = false;
  const editor = document.getElementById("editor");
  const note = (what, at = performance.now()) => { log.push([what, at]); };
  for (let i = 0; i < 400; i++) editor.append(Object.assign(document.createElement("p"), { textContent: "Line " + i + " of a long note." }));
  const busy = ms => { const until = performance.now() + ms; while (performance.now() < until); };
  /** An editor measures some of its blocks in each idle callback. */
  const work = () => {
    if (left <= 0) return;
    note("idle");
    left--;
    editor.children[left % 400].getBoundingClientRect();
    busy(12);
    requestIdleCallback(work);
  };
  const start = count => { log = []; left = count; requestIdleCallback(work); };
  // V8 posts a task when it has collected some of these.
  const registry = new FinalizationRegistry(() => note("v8"));
  const litter = () => { for (let i = 0; i < 40; i++) registry.register(new Uint8Array(1 << 18).fill(1), i); };
  addEventListener("pointerdown", () => note("press"), true);
  addEventListener("keydown", () => {
    note("key");
    if (spill) litter();
    requestAnimationFrame(() => note("frame"));
  }, true);
</script>`;

const wait = ms => new Promise(done => setTimeout(done, ms));
/** The gaps before the keys in milliseconds: quick ones, some between words and one after a thought. */
const GAPS = Array.from({ length: 48 }, (_, key) => key === 30 ? 1300 : key % 6 === 5 ? 380 : 55 + (key * 37) % 90);
const TEXT = "abcdefghijklmnopqrstuvwxyz".repeat(2).slice(0, GAPS.length);

/** What ran after each key and before the frame that shows it. */
function betweenKeysAndFrames(log) {
  const found = [];
  let key;
  for (const [what, at] of log) {
    if (what === "key") key = at;
    else if (what === "frame") key = undefined;
    else if (key !== undefined && !(what === "v8" && at - key >= DRAWN)) found.push(what);
  }
  return found;
}

test("keys go before the work of a page and of V8", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async t => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "typing-order-"));
  let driver;
  const read = async () => JSON.parse(await driver.eval("JSON.stringify(log)"));
  const until = async (condition) => {
    for (let i = 0; i < 300; i++) {
      if (await driver.eval(condition)) return;
      await wait(50);
    }
    assert.fail(`never came: ${condition}`);
  };
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, PAGE);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    driver = await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    });

    await t.test("no work follows a press into text until typing could have started", async () => {
      await driver.eval("start(1e6); undefined");
      await until("log.length > 3");
      await driver.click({ x: 100, y: 100 });
      await until(`log.findLastIndex(([what]) => what === "press") < log.length - 1`);
      const log = await read();
      const press = log.findIndex(([what]) => what === "press");
      const [what, at] = log[press + 1];
      assert.equal(what, "idle");
      const waited = at - log[press][1];
      assert.ok(waited >= STOPPED - 20, `it waited for ${waited} ms`);
      await driver.eval("left = 0; undefined");
    });

    await t.test("no work comes between a key and its frame", async () => {
      await driver.eval("spill = true; start(1e6); undefined");
      await driver.click({ x: 100, y: 100 });
      for (const [key, gap] of GAPS.entries()) {
        await wait(gap);
        await driver.type(TEXT[key]);
      }
      await until(`log.filter(([what]) => what === "frame").length === ${GAPS.length}`);
      const log = await read();
      const count = kind => log.filter(([what]) => what === kind).length;
      assert.equal(count("key"), GAPS.length);
      assert.deepEqual(betweenKeysAndFrames(log), []);
      assert.ok((await driver.eval("editor.textContent")).includes(TEXT), "the letters are in order");
      // Otherwise this shows nothing.
      const last = log.findLastIndex(([what]) => what === "key");
      const during = log.slice(0, last).filter(([what], i) => what !== log[i - 1]?.[0]);
      const turns = kind => during.filter(([what]) => what === kind).length;
      t.diagnostic(`while typing: ${turns("idle")} turns of work, ${turns("v8")} of V8`);
      assert.ok(turns("idle") >= 5, "work goes on while someone types");
      assert.ok(turns("v8") >= 5, "V8 collects while someone types");
    });

    await t.test("work comes to an end after typing", async () => {
      await driver.eval("left = 40; undefined");
      await until("left === 0");
    });
  } finally {
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
