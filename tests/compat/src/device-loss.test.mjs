// SPDX-License-Identifier: MIT
// A window whose graphics device is lost shows the same page with a new one.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { VelliumDriver } from "./vellium-driver.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const suffix = process.platform === "win32" ? ".exe" : "";
const picture = (color) => `<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><rect width="40" height="30" fill="${color}"/></svg>`;

const PAGE = `<!DOCTYPE html><html><head><meta charset="utf-8"><style>
  body { margin: 8px; font: 16px/22px sans-serif; background: linear-gradient(#fff, #cde) }
  .card { padding: 8px; margin: 8px 0; border-radius: 8px; background: #fff; box-shadow: 0 2px 8px #0004 }
  .big { transform: scale(1.5); transform-origin: 0 0; height: 40px }
  .glass { position: absolute; top: 20px; left: 200px; width: 120px; height: 90px; backdrop-filter: blur(6px); background: #fff8 }
</style></head><body>
<div class="card">Some words on a card</div><div class="big">Bigger words</div>
<img id="data" src='data:image/svg+xml,${encodeURIComponent(picture("teal"))}'><img id="blob">
<canvas id="canvas" width="60" height="40"></canvas><svg width="40" height="30"><circle cx="15" cy="15" r="12" fill="purple"/></svg>
<iframe srcdoc="<p>Words in a frame</p>" width="180" height="60"></iframe>
<div class="glass"></div><p id="typed" contenteditable>Text</p>
<script>
  const url = URL.createObjectURL(new Blob([${JSON.stringify(picture("orange"))}], { type: "image/svg+xml" }));
  const image = document.getElementById("blob");
  image.onload = () => { URL.revokeObjectURL(url); globalThis.ready = true; };
  image.src = url;
  const canvas = document.getElementById("canvas"), context = canvas.getContext("2d");
  globalThis.events = [];
  function draw() { context.fillStyle = "crimson"; context.fillRect(5, 5, 30, 20); context.drawImage(document.getElementById("data"), 20, 10); }
  document.getElementById("data").decode().then(draw);
  canvas.addEventListener("contextlost", () => events.push("lost"));
  canvas.addEventListener("contextrestored", () => { events.push("restored"); draw(); });
</script></body></html>`;

test("a window draws the same with a new device after it lost one", { skip: process.env.VELLIUM_WINDOW_TESTS !== "1", timeout: 90_000 }, async () => {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "device-loss-"));
  let driver;
  try {
    fs.mkdirSync(path.join(work, "page"));
    fs.writeFileSync(path.join(work, "page/index.html"), PAGE);
    const pack = path.join(work, "page.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", path.join(work, "page"), "--out", pack], { timeout: 15_000 });
    driver = await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], headless: false, width: 400, height: 420, timeoutMs: 20_000,
    });
    for (let turn = 0; turn < 200 && !await driver.eval("globalThis.ready === true"); turn++) {
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    const shot = async () => { await driver.waitForIdle(3); return driver.screenshot(); };
    const before = await shot();
    assert.deepEqual(await shot(), before, "the page does not stand still");
    // The third loss in a minute goes on with another adapter, which may differ by a little.
    for (const count of [1, 2]) {
      await driver.request("gpu.loseDevice", {});
      for (let turn = 0; turn < 250 && await driver.eval("events.length") < 2 * count; turn++) {
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      assert.deepEqual(await driver.eval("events"), Array(count).fill(["lost", "restored"]).flat());
      assert.deepEqual(await shot(), before, `other pixels after loss ${count}`);
    }
    await driver.click("#typed");
    await driver.type("ab");
    assert.match(await driver.eval("typed.textContent"), /ab/);
    assert.notDeepEqual(await shot(), before);
  } finally {
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
