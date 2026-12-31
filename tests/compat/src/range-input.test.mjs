// SPDX-License-Identifier: MIT
// Range inputs: where a press, a drag and a key put the value, the events
// they send, and the boxes of author-styled parts must match Chromium's.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { gated, inVellium } from "./same-page.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";
import { CountingDriver } from "./work-counts.mjs";

const page = `<!doctype html><meta charset=utf-8><style>body{margin:20px}input{display:block;margin:0 0 20px;width:200px}
.styled{appearance:none;height:20px;background:none}
.styled::-webkit-slider-runnable-track{height:4px;background:#ccc}
.styled::-webkit-slider-thumb{appearance:none;width:18px;height:18px;margin-top:-7px;background:red}</style>
<input type=range value=30><input type=range class=styled min=0 max=1 step=0.1 value=0.5><input type=range dir=rtl value=30>
<div style="width:300px"><input type=range style="width:100%" min=10 max=20 value=12></div>`;
const watch = `(() => {
  globalThis.log = [];
  for (const type of ["input", "change"]) document.addEventListener(type, event => log.push(type + " " + event.target.value), true);
})()`;
const state = `JSON.stringify([...document.querySelectorAll("input")].map(input => {
  const box = input.getBoundingClientRect();
  return [input.value, box.x, box.y, box.width, box.height];
}).concat([log.splice(0)]))`;

test("range inputs follow the pointer and keys as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "range-input-"));
  const drivers = [];
  try {
    const html = path.join(work, "index.html");
    fs.writeFileSync(html, page);
    const pack = path.join(work, "range.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", html, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    drivers.push(await ChromiumDriver.launch({ distDir: work }));
    const results = [];
    for (const driver of drivers) {
      await driver.eval(watch);
      await driver.waitForIdle(3);
      const steps = [await driver.eval(state)];
      const boxes = JSON.parse(steps[0]);
      for (let index = 0; index < 4; index++) {
        const [, x, y, width, height] = boxes[index];
        const at = fraction => ({ x: x + width * fraction, y: y + height / 2 });
        await driver.click(at(0.8));
        steps.push(await driver.eval(state));
        await driver.drag({ x: at(0.8).x + 3, y: at(0.8).y }, { x: at(0.25).x, y: at(0.25).y + 40 }, 4);
        steps.push(await driver.eval(state));
        for (const key of ["ArrowRight", "ArrowUp", "PageDown", "End"]) await driver.press(key);
        steps.push(await driver.eval(state));
      }
      results.push(steps);
    }
    results[0].forEach((actual, index) => assert.deepEqual(JSON.parse(actual), JSON.parse(results[1][index]), `step ${index}`));
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});

test("a range input that comes to a long page has nothing else in it styled again", gated, async () => {
  await inVellium("<!doctype html><body>", async plain => {
    const driver = new CountingDriver(plain);
    await plain.eval(`document.body.innerHTML = "<p>Some words</p>".repeat(1000); 1`);
    await driver.settle();
    const { restyled } = await driver.count(() => plain.eval(`(() => {
      const input = document.createElement("input");
      input.type = "range";
      document.querySelector("p").append(input);
    })()`));
    assert.ok(restyled < 20, `${restyled} elements`);
  }, { env: { VELLIUM_ENGINE_TIMINGS: "1" } });
});
