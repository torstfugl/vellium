// SPDX-License-Identifier: MIT
// @starting-style with popovers and dialogs that fade in and out, @import and
// @scope behave as in Chromium. Both run the scenarios of the fixture's page.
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
const fixture = path.join(root, "tests/fixtures/at-rules");
const SIZE = { width: 520, height: 400 };
/** `VELLIUM_SCOPE_SEEDS=100..200` runs other random pages than the usual few. */
const seeds = (process.env.VELLIUM_SCOPE_SEEDS ?? "0..60").split("..").map(Number);

async function scenario(driver, name) {
  await driver.eval(`window.scopeSeeds = ${JSON.stringify(seeds)}; window.seen = null; run(${JSON.stringify(name)}).then((lines) => { window.seen = lines; }); 0`);
  const deadline = Date.now() + 60_000;
  while (!(await driver.eval("window.seen !== null"))) {
    assert.ok(Date.now() < deadline, `scenario ${name} never finished`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return JSON.parse(await driver.eval("JSON.stringify(window.seen)"));
}

/** Line breaks in serialized rules are not part of what is compared. */
const compared = (lines) => lines.map((line) => line.replace(/\s+/g, " "));

const gated = { skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 150_000 };

for (const name of ["popover", "dialog", "events", "starts", "imports", "scope"]) {
  test(`at-rules: ${name} matches Chromium`, gated, async () => {
    const suffix = process.platform === "win32" ? ".exe" : "";
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "at-rules-"));
    const chromium = await ChromiumDriver.launch({ distDir: fixture, ...SIZE });
    let native;
    try {
      const pack = path.join(work, "at-rules.velpak");
      execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
        ["pack", fixture, "--out", pack], { timeout: 15_000 });
      native = await VelliumDriver.launch({
        binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
        args: [pack], ...SIZE, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER,
      });
      const expected = compared(await scenario(chromium, name));
      assert.deepEqual(compared(await scenario(native, name)), expected);
      assert.ok(expected.length > 5 && !expected.at(-1).startsWith("failed"), expected.at(-1));
    } finally {
      await native?.close();
      await chromium.close();
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
}
