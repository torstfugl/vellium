// SPDX-License-Identifier: MIT
// navigator.scheduling.isInputPending() while a long task runs and real input
// comes, compared with Chromium.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><style>body { margin: 0 }</style><button style="width:200px;height:100px">x</button><script>
  const { scheduling } = navigator, log = [];
  const ask = () => scheduling.isInputPending() + " " + scheduling.isInputPending({ includeContinuous: true });
  for (const type of ["keydown", "keyup"]) addEventListener(type, event => log.push(type + event.key));
  /** Waits in one task until \`answer\` or for two seconds, and notes each new answer. */
  function wait(answer) {
    log.length = 0;
    setTimeout(() => {
      for (const end = performance.now() + 2000; performance.now() < end;) {
        const now = ask();
        if (log.at(-1) !== now) log.push(now);
        if (now === answer) break;
      }
      log.push("done");
    });
  }
</script>`;

const pause = time => new Promise(resolve => setTimeout(resolve, time));
const cases = {
  "a move": ["false true", async driver => { await driver.move(50, 50); }],
  "a wheel turn": ["false true", async driver => { await driver.wheel(50, 50, 0, 50); }],
  "a key": ["true true", async driver => { await driver.press("a"); }],
  "nothing": ["never", async () => {}],
};

test("a long task learns of input that waits", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async t => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "compression-"));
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
    const [expected, actual] = await Promise.all(drivers.map(driver => driver.eval(`(() => {
      const results = [];
      for (const make of [() => scheduling.isInputPending(1), () => new Scheduling(), () => scheduling.isInputPending(null), () => scheduling === navigator.scheduling]) {
        try { results.push(make()); } catch (error) { results.push(error.name); }
      }
      return results;
    })()`)));
    assert.deepEqual(actual, expected);
    for (const [name, [answer, act]] of Object.entries(cases)) {
      await t.test(name, async () => {
        const [expected, actual] = await Promise.all(drivers.map(async driver => {
          await driver.waitForIdle(3);
          await driver.eval(`wait("${answer}")`);
          await pause(100);
          await act(driver);
          for (;;) {
            const log = await driver.eval("log");
            // The browser may send a move of its own before the key.
            if (log.includes(name === "a key" ? "keyupa" : "done")) return name === "a key" ? log.filter(line => line !== "false true") : log;
            await pause(20);
          }
        }));
        assert.deepEqual(actual, expected);
      });
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
