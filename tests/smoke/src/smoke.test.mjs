// SPDX-License-Identifier: MIT
// Scale smoke tests for the real build/pack/runtime pipeline:
// 1. apps/counter: `vellium build` with real vellium-runtime + headless screenshot.
// 2. vendor/excalidraw: release build -> `vellium pack` -> `vellium inspect` -> headless vellium-runtime
//    (gated on the vendor/excalidraw submodule being checked out).

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runCounterBuildSmoke } from "./counter-build.mjs";
import { isExcalidrawSubmodulePresent, runExcalidrawPackSmoke } from "./excalidraw-pack.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");
const velliumBin = process.env.VELLIUM_BIN || path.join(repoRoot, "target/debug/vellium");
const runtimeBin = process.env.VELLIUM_RUNTIME_BIN || path.join(repoRoot, "target/debug/vellium-runtime");
const gpuEnabled = process.env.VELLIUM_GPU_TESTS === "1";

test("apps/counter vellium build end-to-end with real vellium-runtime", (t) => {
  if (!fs.existsSync(velliumBin) || !fs.existsSync(runtimeBin)) {
    t.skip("requires built target/debug/vellium and target/debug/vellium-runtime");
    return;
  }
  const report = runCounterBuildSmoke({
    velliumBin,
    runtimeBin,
    skipScreenshot: !gpuEnabled,
  });
  assert.ok(report.binaryBytes > report.packBytes);
  if (gpuEnabled) {
    assert.equal(report.screenshot.width, 800);
    assert.equal(report.screenshot.height, 600);
    assert.ok(report.screenshot.maxDelta <= 2);
  }
});

test("Excalidraw v0.18.1 release build, vellium pack, vellium inspect, and headless vellium-runtime startup", (t) => {
  if (!isExcalidrawSubmodulePresent()) {
    t.skip("vendor/excalidraw submodule is not checked out");
    return;
  }
  if (!fs.existsSync(velliumBin)) {
    t.skip("requires built target/debug/vellium");
    return;
  }
  const skipScreenshot = !gpuEnabled || !fs.existsSync(runtimeBin);
  const hasBuiltExcalidraw = fs.existsSync(
    path.join(repoRoot, "vendor/excalidraw/excalidraw-app/build/index.html"),
  );
  const report = runExcalidrawPackSmoke({
    velliumBin,
    runtimeBin,
    skipAppBuild: hasBuiltExcalidraw && process.env.VELLIUM_EXCALIDRAW_REBUILD !== "1",
    skipScreenshot,
  });
  assert.equal(report.skipped, false);
  assert.equal(report.inlineStyles, 2);
  assert.equal(report.scripts, 7);
  assert.ok(report.packBytes > 10 * 1024 * 1024, "expected >10 MiB Excalidraw pack");
  if (!skipScreenshot) {
    assert.equal(report.headless.width, 1280);
    assert.equal(report.headless.height, 800);
  }
});
