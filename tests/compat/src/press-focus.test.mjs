// SPDX-License-Identifier: MIT
// Where a press leaves the focus, where Tab goes from there, and what a right
// click reaches after the press closed a menu, as in Chromium.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { pointIn } from "./scripts/page-state.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><meta charset=utf-8>
<style>button, input, select, textarea, fieldset { width: 80px; height: 24px; margin: 4px; padding: 0 } p { margin: 4px; user-select: none }
#menu { position: fixed; right: 0; top: 0; width: 100px; height: 100px }</style>
<button id=a>a</button><p id=p>text</p><button id=b>b</button>
<button id=off disabled><span id=in>off</span></button><input id=field disabled><select id=list disabled><option>x</select>
<div id=box tabindex=0><button id=boxed disabled>off</button></div><fieldset disabled><button id=group>off</button></fieldset>
<button id=c>c</button><div id=menu></div>
<script>
globalThis.targets = [];
addEventListener("contextmenu", event => targets.push(event.target.id || event.target.localName));
for (const type of ["pointerdown", "mousedown"]) addEventListener(type, event => { if (globalThis.prevented === type) event.preventDefault(); });
document.addEventListener("pointerdown", () => { document.body.style.pointerEvents = ""; });
</script>`;

async function run(driver) {
  const seen = [];
  const active = () => driver.eval("document.activeElement.id || document.activeElement.localName");
  const click = async (id, right = false) => {
    const point = await pointIn(driver, `#${id}`);
    await driver.move(point.x, point.y);
    await (right ? driver.contextClick(point) : driver.click(point));
  };
  for (const id of ["p", "off", "in", "field", "list", "boxed", "group", "b"]) {
    for (const right of [false, true]) {
      await driver.eval("a.focus()");
      await click(id, right);
      seen.push([id, right, await active()]);
    }
  }
  for (const [id, shift] of [["p", false], ["p", true], ["group", false], ["menu", true], ["off", true]]) {
    await driver.eval("a.focus()");
    await click(id);
    await driver.press("Tab", { shift });
    seen.push([id, shift, await active()]);
  }
  // A press that a listener prevented moves no focus, and Tab goes on from it.
  for (const type of ["pointerdown", "mousedown"]) {
    await driver.eval(`document.activeElement.blur(); prevented = "${type}"`);
    await click("p");
    await driver.press("Tab");
    seen.push([type, await active()]);
  }
  // Past the last one it leaves the page, and starts over from the first.
  await driver.eval("prevented = null; c.focus()");
  for (let turn = 0; turn < 3; turn++) {
    await driver.press("Tab");
    seen.push(["around", await active()]);
  }
  await driver.eval("b.focus(); b.blur()");
  await driver.press("Tab");
  seen.push(["blur", await active()]);
  await driver.eval("b.focus(); b.remove()");
  await driver.press("Tab");
  seen.push(["remove", await active()]);
  await driver.eval("targets.length = 0; document.body.style.pointerEvents = 'none'");
  await click("p", true);
  seen.push(await driver.eval("targets"));
  return seen;
}

test("a press moves the focus and the start of Tab as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 60_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "press-focus-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html");
    fs.writeFileSync(page, PAGE);
    const pack = path.join(work, "page.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 30_000,
    }));
    drivers.push(await ChromiumDriver.launch({ distDir: work }));
    const [ours, theirs] = [await run(drivers[0]), await run(drivers[1])];
    assert.deepEqual(ours, theirs);
    assert.deepEqual(theirs.at(-1), ["p"]);
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
