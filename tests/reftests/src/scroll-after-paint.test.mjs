// SPDX-License-Identifier: MIT
// Scrolls a painted page by script, as the render thread shows it after the
// document thread reuses its previous paint, and compares it with Chromium.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";
import { chromium } from "playwright-core";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";
import { VelliumDriver } from "../../compat/src/vellium-driver.mjs";
import { nativeBinaries } from "../../wpt/lanes.mjs";

const fixture = new URL("../fixtures/scroll-after-paint.html", import.meta.url);
const viewport = { width: 360, height: 240 };

// Scroll offsets of the page, the pane, the outer box and the box inside it.
const STEPS = [
  [50, 20, 0, 0],
  [180, 70, 25, 30],
  [180, 70, 25, 30],
  [30, 0, 60, 10],
  [500, 300, 0, 0],
  [0, 0, 0, 0],
];

const script = ([top, pane, outer, nested]) => `(() => {
  scrollTo(0, ${top});
  document.getElementById("pane").scrollTop = ${pane};
  document.getElementById("outer").scrollTop = ${outer};
  document.getElementById("nested").scrollTop = ${nested};
})()`;

/** The share of pixels that differ by more than a few levels in any channel. */
function difference(a, b) {
  const [x, y] = [PNG.sync.read(a), PNG.sync.read(b)];
  assert.deepEqual([x.width, x.height], [y.width, y.height]);
  let pixels = 0;
  for (let offset = 0; offset < x.data.length; offset += 4) {
    if ([0, 1, 2].some(c => Math.abs(x.data[offset + c] - y.data[offset + c]) > 8)) pixels++;
  }
  return pixels / (x.width * x.height);
}

test("a page scrolled by script after it was painted matches Chromium at every step", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async () => {
  const expected = [];
  const browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
  try {
    const page = await browser.newPage({ viewport });
    await page.goto(fixture.href);
    for (const step of STEPS) {
      await page.evaluate(script(step));
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
      expected.push(await page.screenshot());
    }
  } finally { await browser.close(); }
  assert.ok(difference(expected[0], expected[1]) > 0.05, "the steps show different pages");

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-scroll-after-paint-"));
  try {
    const { velliumBin, runtimeBin } = nativeBinaries();
    const pack = path.join(dir, "page.velpak");
    const file = fileURLToPath(fixture);
    execFileSync(velliumBin, ["pack", path.dirname(file), "--html", file, "--out", pack], { timeout: 15_000 });
    const driver = await VelliumDriver.launch({ binaryPath: runtimeBin, args: [pack], ...viewport, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER });
    try {
      await driver.waitForIdle(3);
      for (const [index, step] of STEPS.entries()) {
        await driver.eval(script(step));
        await driver.waitForIdle(3);
        const ratio = difference(expected[index], await driver.screenshot());
        assert.ok(ratio < 0.002, `step ${index} [${step}] differs from Chromium in ${(ratio * 100).toFixed(2)}% of its pixels`);
      }
    } finally { await driver.close(); }
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});
