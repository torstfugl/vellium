// SPDX-License-Identifier: MIT
// Clicks, drags and arrow keys across tabs put the caret and the selection
// where Chromium puts them, in a text field, an editable box and plain text.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const suffix = process.platform === "win32" ? ".exe" : "";
const font = "font: 16px/24px Mono";
const page = `<!doctype html><meta charset=utf-8><style>
  @font-face { font-family: Mono; src: url(mono.woff2) }
  body { margin: 0 }
  textarea, div { position: absolute; left: 10px; width: 300px; height: 80px; margin: 0; padding: 0; border: 0; outline: 0; ${font}; white-space: pre-wrap }
</style>
<textarea id=field style="top: 10px; tab-size: 4">a\tbc\td\n\t\tx\nabcd\te</textarea>
<div id=box contenteditable style="top: 110px; tab-size: 30px">a\tbc\td\n\t\tx\nabcd\te</div>
<div id=text style="top: 210px; tab-size: 8; white-space: pre">a\tbc\td\n\t\tx\nabcd\te</div>
<div id=spaced contenteditable style="top: 310px; tab-size: 3; letter-spacing: 2px; white-space: break-spaces">a\tbc\td\n\t\tx\nabcd\te</div>`;

const read = `(() => {
  const field = document.activeElement;
  if (field.id === "field") return [field.selectionStart, field.selectionEnd, field.selectionDirection];
  const { anchorNode, anchorOffset, focusOffset } = getSelection();
  return [anchorNode?.parentNode.id, anchorOffset, focusOffset];
})()`;

async function run(driver) {
  await driver.waitForSelector("#spaced");
  await driver.eval("document.fonts.load('16px Mono').then(() => { globalThis.ready = true; }); undefined");
  for (let i = 0; i < 100 && !await driver.eval("globalThis.ready === true"); i++) await driver.waitForIdle(1);
  await driver.waitForIdle(3);
  const seen = [];
  const note = async (about) => {
    await driver.waitForIdle(1);
    seen.push([about, ...await driver.eval(read)]);
  };
  for (const [id, top] of [["field", 10], ["box", 110], ["text", 210], ["spaced", 310]]) {
    for (let line = 0; line < 3; line++) {
      for (let x = 11; x < 170; x += 13) {
        await driver.click({ x, y: top + 12 + 24 * line });
        await note(`${id}: click at ${x} in line ${line}`);
      }
    }
    await driver.drag({ x: 12, y: top + 12 }, { x: 47, y: top + 12 });
    await note(`${id}: drag into a tab`);
    await driver.drag({ x: 90, y: top + 36 }, { x: 24, y: top + 36 });
    await note(`${id}: drag back over two tabs`);
    if (id === "text") continue;
    await driver.click({ x: 11, y: top + 12 });
    for (const key of ["ArrowRight", "ArrowRight", "ArrowDown", "ArrowDown", "ArrowUp", "End", "ArrowLeft", "ArrowUp"]) {
      await driver.press(key);
      await note(`${id}: ${key}`);
    }
  }
  return seen;
}

test("the caret goes around tabs as in chromium", { skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000 }, async () => {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-tabs-"));
  const distDir = path.join(work, "dist");
  const drivers = [];
  try {
    fs.mkdirSync(distDir);
    fs.writeFileSync(path.join(distDir, "index.html"), page);
    fs.copyFileSync(path.join(root, "tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.woff2"), path.join(distDir, "mono.woff2"));
    const pack = path.join(work, "page.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix), ["pack", distDir, "--out", pack], { timeout: 15_000 });
    drivers.push(await ChromiumDriver.launch({ distDir, width: 400, height: 420 }));
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 400, height: 420, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    const [chromium, vellium] = await Promise.all(drivers.map(run));
    assert.deepEqual(vellium.map((line) => line.join(" ")), chromium.map((line) => line.join(" ")));
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
