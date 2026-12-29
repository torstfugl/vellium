// SPDX-License-Identifier: MIT
// Random programs of scheduler tasks, timers, messages and idle callbacks, with
// priorities that change and signals that abort. They have to run in
// Chromium's order. VELLIUM_PRIORITY_SEEDS sets how many programs run, and
// VELLIUM_PRIORITY_FROM the first.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const SEEDS = Number(process.env.VELLIUM_PRIORITY_SEEDS ?? 40);
const FROM = Number(process.env.VELLIUM_PRIORITY_FROM ?? 1);
const BATCH = 20;

/** Runs in the page. Resolves with what the program of a seed logged. */
async function program(seed) {
  let state = Math.imul(seed, 0x9e3779b1);
  const random = () => {
    state = Math.imul(state ^ state >>> 15, 1 | state);
    state ^= state + Math.imul(state ^ state >>> 7, 61 | state);
    return ((state ^ state >>> 14) >>> 0) / 2 ** 32;
  };
  const pick = list => list[Math.floor(random() * list.length)];
  const log = [], note = text => { log.push(text); };
  const priorities = ["user-blocking", "user-visible", "background"];
  const controllers = [new TaskController(), new TaskController({ priority: "background" }),
    new TaskController({ priority: "user-blocking" }), new AbortController()];
  for (const [index, { signal }] of controllers.entries()) {
    signal.onabort = () => note(`abort${index}`);
    signal.onprioritychange = event => note(`${index}:${event.previousPriority}>${signal.priority}`);
  }
  const signal = () => random() < 0.15
    ? TaskSignal.any([pick(controllers).signal], { priority: pick([...priorities, controllers[0].signal]) })
    : pick(controllers).signal;
  const options = () => ({
    ...(random() < 0.5 && { priority: pick(priorities) }), ...(random() < 0.5 && { signal: signal() }),
  });

  let left = 34, next = 0, open = 0;
  const { promise: ended, resolve: end } = Promise.withResolvers();
  // Nothing is left to run once a later timer finds it so.
  const close = () => { if (--open === 0) setTimeout(() => { if (open === 0) end(); }, 8); };
  const actions = {
    message(id, more) {
      const { port1, port2 } = new MessageChannel();
      port1.onmessage = () => { note(`message${id}`); more(); close(); };
      port2.postMessage(0);
    },
    timer(id, more) { setTimeout(() => { note(`timer${id}`); more(); close(); }, 0); },
    task(id, more, extra = {}) {
      const failing = random() < 0.2;
      scheduler.postTask(() => {
        note(`task${id}`);
        more();
        if (failing) throw new Error("failed");
      }, { ...options(), ...extra }).then(() => note(`done${id}`), error => note(`${error.name}${id}`)).finally(close);
    },
    delayed(id, more) {
      actions.task(id, more, { delay: pick([1, 2, 3]) });
      // All of them are due when this task ends, so their order does not depend on the machine.
      const until = performance.now() + 6;
      while (performance.now() < until);
    },
    yielding(id, more) {
      const run = async () => {
        note(`start${id}`);
        for (let part = pick([1, 2, 3]); part > 0; part--) {
          await scheduler.yield();
          note(`part${id}.${part}`);
          more();
        }
      };
      (random() < 0.8 ? scheduler.postTask(run, options()) : run()).catch(error => note(`${error.name}${id}`)).finally(close);
    },
    idle(id) {
      requestIdleCallback(async () => {
        note(`idle${id}`);
        const rest = scheduler.yield().then(() => note(`rest${id}`));
        scheduler.postTask(() => note(`from idle${id}`));
        await rest;
        close();
      });
    },
  };
  const act = () => {
    for (let count = pick([1, 2, 3, 4]); count > 0 && left > 0; count--) {
      left--;
      const kind = pick([...Object.keys(actions), "task", "task", "yielding", "priority", "priority", "abort", "microtask"]);
      const id = ++next;
      if (kind === "priority") pick(controllers.slice(0, 3)).setPriority(pick(priorities));
      else if (kind === "abort") { if (random() < 0.3) pick(controllers).abort(); }
      else if (kind === "microtask") queueMicrotask(() => note(`microtask${id}`));
      else {
        open++;
        actions[kind](id, () => { if (random() < 0.6) act(); });
      }
    }
  };
  open++;
  await new Promise(done => setTimeout(done, 2));
  act();
  close();
  await ended;
  return log.join(" ");
}

async function logs(driver, from, count) {
  await driver.eval(`logs = null; (async () => {
    const list = [];
    for (let seed = ${from}; seed < ${from + count}; seed++) list.push(await program(seed));
    logs = list;
  })(); undefined`);
  for (;;) {
    const list = await driver.eval("logs");
    if (list) return list;
    await new Promise(done => setTimeout(done, 50));
  }
}

test("scheduler tasks run in Chromium's order", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 60_000 + SEEDS * 200,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "task-priority-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, `<!doctype html><meta charset=utf-8><body></body><script>let logs; ${program}</script>`);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    const chromium = await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 });
    drivers.push(chromium);
    const vellium = await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    });
    drivers.push(vellium);
    for (let from = FROM; from < FROM + SEEDS; from += BATCH) {
      const count = Math.min(BATCH, FROM + SEEDS - from);
      const [expected, actual] = await Promise.all([logs(chromium, from, count), logs(vellium, from, count)]);
      for (let index = 0; index < count; index++) {
        const seed = from + index;
        if (actual[index] === expected[index]) continue;
        // A frame or an idle period can come between on a busy machine, in Chromium too.
        const again = [expected[index], ...await logs(chromium, seed, 1), ...await logs(chromium, seed, 1)];
        const [retried] = await logs(vellium, seed, 1);
        assert(again.includes(retried), `seed ${seed}\nVellium:  ${retried}\nChromium: ${again[0]}`);
      }
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
