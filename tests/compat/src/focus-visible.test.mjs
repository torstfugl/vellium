// SPDX-License-Identifier: MIT
// When script focuses an element after a press, its focus ring shows as in Chromium.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

// The selector that is clicked, and what its click does.
const cases = [
  ["#a", "b.focus()"], ["#a", "a.remove(); b.focus()"], ["#a", "a.blur(); b.focus()"], ["#t", "b.focus()"], ["#t", "i.focus()"], ["#b", ""],
  ["#a", "b.focus({ focusVisible: false })"], ["#a", "b.focus({ focusVisible: true })"], ["#a", "i.focus({ focusVisible: false })"],
  ["#t", "b.focus({ focusVisible: true })"], ["#b", "b.focus({ focusVisible: true })"],
];

test("a press hides the focus ring only where it moves the focus", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "focus-visible-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html");
    fs.writeFileSync(page, "<!doctype html><meta charset=utf-8><body></body>");
    const pack = path.join(work, "blank.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    drivers.push(await ChromiumDriver.launch({ distDir: work }));
    for (const [selector, action] of cases) {
      // With Tab an element has the focus before the click.
      for (const key of [null, "x", "Tab"]) {
        const results = [];
        for (const driver of drivers) {
          await driver.eval(`(() => {
            document.body.innerHTML = "<button id=a>a</button><p id=t>text</p><button id=b>b</button><input id=i>";
            document.querySelector(${JSON.stringify(selector)}).onclick = () => { ${action} };
          })()`);
          await driver.waitForIdle(2);
          // A press that focuses the first button starts every case from the pointer.
          await driver.click("#a");
          await driver.eval("document.activeElement.blur()");
          if (selector === "#a") await driver.waitForIdle(1);
          if (key) await driver.press(key);
          if (await driver.queryRect(selector)) await driver.click(selector);
          results.push(await driver.eval("document.activeElement.id + ' ' + document.activeElement.matches(':focus-visible')"));
        }
        assert.equal(results[0], results[1], `${selector} ${action} ${key}`);
      }
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
