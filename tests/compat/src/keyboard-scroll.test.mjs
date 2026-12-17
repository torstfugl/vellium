// SPDX-License-Identifier: MIT
// What keys scroll, and where Page Up and Down take the caret of an editing
// host. A press that focuses a host scrolls nothing.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const lines = Array.from({ length: 100 }, (_, index) => `<p>line ${index}</p>`).join("");
const keys = ["PageDown", "PageDown", "PageUp", "ArrowDown", " ", "ctrl+End", "ctrl+Home"];
const cases = {
  "editing host in a scroller": [`<div class=s><div id=h contenteditable>${lines}</div></div>`, keys],
  "editing host that scrolls": [`<div class=s id=h contenteditable>${lines}</div>`, keys],
  "page": [`<div id=h tabindex=0>${lines}</div>`, [...keys, "End", "Home"]],
  "scroller": [`<div class=s id=h tabindex=0>${lines}</div>`, [...keys, "End", "Home"]],
  "button in a scroller": [`<div class=s><button id=h>b</button>${lines}</div>`, keys],
  "text field": [`<input id=h value=abc>${lines}`, ["PageDown", "PageUp"]],
};
const setup = html => `(() => {
  document.body.innerHTML = ${JSON.stringify(html)};
  scrollTo(0, 0);
  document.getElementById("h").focus({ preventScroll: true });
})()`;
const state = `(() => {
  const { focusNode, focusOffset } = getSelection();
  return { scroll: [scrollY, document.querySelector(".s")?.scrollTop ?? 0],
    caret: document.activeElement.isContentEditable ? (focusNode.data ?? focusNode.textContent) + ":" + focusOffset : "" };
})()`;

test("keys scroll as in Chromium", {
  // Command and Option take the place of these keys on macOS.
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform === "darwin", timeout: 180_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "keyboard-scroll-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html");
    fs.writeFileSync(page, `<!doctype html><meta charset=utf-8><style>body{margin:0;font:16px/24px sans-serif}p{margin:0}
      .s{height:300px;overflow:auto}</style><body></body>`);
    const pack = path.join(work, "blank.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    drivers.push(await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    const differences = [];
    for (const [name, [html, pressed]] of Object.entries(cases)) {
      for (const driver of drivers) {
        await driver.eval(setup(html));
        await driver.waitForIdle(2);
      }
      for (const key of pressed) {
        const states = [];
        for (const driver of drivers) {
          const parts = key.split("+");
          await driver.press(parts.pop(), { ctrl: parts.includes("ctrl") });
          // Chromium animates the scroll, and puts a caret 3px higher, without its line's leading.
          await new Promise(resolve => setTimeout(resolve, 800));
          states.push(await driver.eval(state));
        }
        const [actual, expected] = states;
        if (actual.caret !== expected.caret || actual.scroll.some((value, axis) => Math.abs(value - expected.scroll[axis]) > 4)) {
          differences.push(`${name}, ${key}: ${JSON.stringify(actual)} instead of ${JSON.stringify(expected)}`);
        }
      }
    }
    assert.deepEqual(differences, []);
    for (const driver of drivers) {
      await driver.eval(`document.body.innerHTML = ${JSON.stringify(cases["editing host in a scroller"][0])}; document.activeElement.blur()`);
      await driver.waitForIdle(2);
      await driver.click({ x: 20, y: 200 });
      await driver.waitForIdle(2);
      assert.equal(await driver.eval("document.querySelector('.s').scrollTop"), 0);
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
