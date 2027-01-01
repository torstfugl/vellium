// SPDX-License-Identifier: MIT
// Loads one page in Chromium and in Vellium, for tests that compare what the
// page finds out by itself.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";
import { CountingDriver } from "./work-counts.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const built = (name) => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));

/** What a test that starts both needs. */
export const gated = { skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 90_000 };

async function withPage(html, use, { allow, folders = {} } = {}) {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "same-page-"));
  try {
    const distDir = path.join(work, "dist");
    fs.mkdirSync(distDir);
    fs.writeFileSync(path.join(distDir, "index.html"), html);
    for (const [name, from] of Object.entries(folders)) fs.cpSync(from, path.join(distDir, name), { recursive: true });
    const pack = path.join(work, "page.velpak");
    if (allow === undefined) execFileSync(process.env.VELLIUM_BIN ?? built("vellium"), ["pack", distDir, "--out", pack], { timeout: 15_000 });
    else {
      // Only a build takes the hosts that the page may reach.
      fs.writeFileSync(path.join(work, "vellium.config.json"), JSON.stringify({ name: "page", network: { allow } }));
      execFileSync(process.env.VELLIUM_BIN ?? built("vellium"), ["build", work, "--dist", distDir, "--skip-app-build", "--no-installer",
        "--runtime", process.env.VELLIUM_RUNTIME_BIN ?? built("vellium-runtime"), "--velpak-out", pack], { timeout: 30_000 });
    }
    return await use(distDir, pack);
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
}
async function run(driver, use) {
  try {
    return await use(driver);
  } finally {
    await driver.close();
  }
}
const options = (pack, { width, height }) => ({
  binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? built("vellium-runtime"),
  args: [pack], width, height, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER,
});
const launch = (pack, size) => VelliumDriver.launch(options(pack, size));

/**
 * Runs `use` with a driver of each on the page, Chromium first, and gives what it returned for each.
 * With `allow` in the options the page may reach those hosts, `folders` are copied beside it by their names, and `args` go to Chromium.
 */
export function inBoth(html, use, { allow, folders, args, ...size } = {}) {
  size = { width: 640, height: 480, ...size };
  return withPage(html, async (distDir, pack) =>
    [await run(await ChromiumDriver.launch({ distDir, args, ...size }), use), await run(await launch(pack, size), use)], { allow, folders });
}

/** The same with Vellium alone, for what Chromium does outside the page. */
export function inVellium(html, use, size = { width: 640, height: 480 }) {
  return withPage(html, async (_, pack) => run(await launch(pack, size), use));
}

/** The same with a driver that counts the work of the runtime. */
export function inCounted(html, use, size = { width: 640, height: 480 }) {
  return withPage(html, async (_, pack) => {
    const counting = await CountingDriver.launch(options(pack, size));
    try {
      return await use(counting);
    } finally {
      await counting.driver.close();
    }
  });
}

/** What the page puts in `window.result` in the end. */
export async function result(driver, seconds = 15) {
  const deadline = Date.now() + seconds * 1000;
  while (!(await driver.eval("window.result !== undefined"))) {
    assert.ok(Date.now() < deadline, "the page has no result");
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return JSON.parse(await driver.eval("JSON.stringify(window.result)"));
}
