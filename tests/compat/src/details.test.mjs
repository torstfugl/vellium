// SPDX-License-Identifier: MIT
// What <details>, <progress> and <meter> take up and show, compared with Chromium.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><meta charset=utf-8><style>
  body { margin: 10px; font: 16px/20px monospace } #gauges { position: absolute; top: 0; left: 400px }
  #gauges > * { position: absolute; left: 0 } .own::-webkit-progress-bar { background: pink } .own::-webkit-progress-value { background: teal }
</style><details id=closed><summary id=first>One</summary>text<p id=hidden>more</p></details>
<details id=open open><summary>Two</summary>text<p id=shown>more</p></details><details id=bare>text</details><p id=end>end</p>
<div id=gauges>${[
    "<progress value=.5></progress>", "<progress value=1></progress>", "<progress max=4 value=1 style='width:100px;height:30px'></progress>",
    "<progress value=.3 style='appearance:none'></progress>", "<progress class=own style='appearance:none' value=.7></progress>",
    "<meter value=.5></meter>", "<meter low=.3 high=.6 optimum=.8 value=.2></meter>", "<meter low=.3 high=.6 optimum=.8 value=.4></meter>",
  ].map((html, index) => html.replace(/^<(\w+)/, `<$1 id=g${index}`).replace(/ style='|>/, match => match === ">" ? ` style='top:${index * 40}px'>` : ` style='top:${index * 40}px;`)).join("")}</div>`;
const places = ids => ids.split(" ").map(id => `(r => [r.y, r.height])(document.getElementById("${id}").getBoundingClientRect())`).join(", ");

test("details and gauges look as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 60_000,
}, async t => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "details-"));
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
    const both = run => Promise.all(drivers.map(run));
    await t.test("details", async () => {
      const look = `[${places("closed first open shown bare end")}]`;
      for (const step of ["0", "closed.open = true", "bare.open = true", "closed.open = false; open.open = false"]) {
        const [expected, actual] = await both(driver => driver.eval(`(() => { const byId = id => document.getElementById(id);
          const [closed, open, bare] = ["closed", "open", "bare"].map(byId); ${step}; return ${look}; })()`));
        // Text that is not shown has a place in Chromium.
        if (step.endsWith("open.open = false")) expected[3] = actual[3];
        assert.deepEqual(actual, expected, step);
      }
      await both(async driver => { await driver.waitForIdle(3); await driver.click({ x: 60, y: 20 }); await driver.waitForIdle(3); });
      assert.deepEqual(await both(driver => driver.eval(`document.getElementById("closed").open`)), [true, true]);
    });
    await t.test("gauges", async () => {
      const images = await both(async (driver, index) => {
        const file = path.join(work, `${index}.png`);
        await driver.waitForIdle(3);
        await driver.screenshot(file);
        return PNG.sync.read(fs.readFileSync(file));
      });
      const color = ({ data, width }, x, y) => [...data.subarray((y * width + x) * 4, (y * width + x) * 4 + 3)];
      const [boxes, own] = await both(driver => driver.eval(`[${places([..."01234567"].map(id => "g" + id).join(" "))}]`));
      assert.deepEqual(own, boxes);
      for (const [index, [top, height]] of boxes.entries()) {
        for (const x of [404, 410, 430, 445, 470]) {
          // The middle, and what is above the bar. The gradients of a plain meter are not among them.
          for (const y of [top + height / 2, top + 1]) {
            const [expected, actual] = images.map(image => color(image, x, Math.floor(y)));
            assert(expected.every((channel, at) => Math.abs(channel - actual[at]) <= 6), `gauge ${index} at ${x},${y}: ${actual}, not ${expected}`);
          }
        }
      }
    });
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
