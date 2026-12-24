// SPDX-License-Identifier: MIT
// Times keys in the note editor from the key event to the submitted frame.
//
//   node bench/key-latency/run.mjs <runtime> <page500.velpak> [--keys 200] [--out times.json]
//
// The control interface answers a key once its frame is submitted, so a time is
// the round trip of one request. The pause between keys lets the page and the
// GPU go quiet, as they do between the keys of a person. A software adapter needs
// 80 ms and more for that, or its work on one frame counts for the next key.
//
// The page is made and packed first, here with 500 blocks:
//
//   BLOCKS=500 npx vite build bench/key-latency --outDir <dir> --emptyOutDir
//   vellium pack <dir> --out page500.velpak
import fs from "node:fs";
import { parseArgs } from "node:util";
import { VelliumDriver, encodeModifiers, keyToCode } from "../../tests/compat/src/vellium-driver.mjs";

const { positionals: [runtime, pack], values } = parseArgs({
  allowPositionals: true,
  options: {
    keys: { type: "string", default: "200" }, pause: { type: "string", default: "80" }, out: { type: "string" },
    kinds: { type: "string", default: "" }, block: { type: "string", default: "" },
  },
});
const total = Number(values.keys);
const pause = () => new Promise(done => setTimeout(done, Number(values.pause)));
const times = {};

const driver = await VelliumDriver.launch({ binaryPath: runtime, args: [pack], width: 1280, height: 800, gpuAdapter: "software" });

async function key(kind, name, shift = false) {
  const params = { key: name, code: keyToCode(name), modifiers: encodeModifiers({ shift }) };
  const start = performance.now();
  await driver.request("input.key", { kind: "down", ...params, ...(name.length === 1 ? { text: name } : {}) });
  if (kind !== null) (times[kind] ??= []).push([start, performance.now() - start]);
  await driver.request("input.key", { kind: "up", ...params });
  await pause();
}

/** Each kind is a round of 20 keys that leaves the note as it was, or its undoing is a kind too. */
const letters = "vellium draws a page";
const rounds = {
  async letters(round) {
    for (const letter of letters) await key("letter", letter);
    for (const _ of letters) await key("Backspace", "Backspace");
  },
  async shifted() {
    for (const letter of letters.replaceAll(" ", "").slice(0, 10).toUpperCase()) {
      const shift = { key: "Shift", code: "ShiftLeft" };
      await driver.request("input.key", { kind: "down", ...shift, modifiers: encodeModifiers({ shift: true }) });
      await key("shifted letter", letter, true);
      await driver.request("input.key", { kind: "up", ...shift, modifiers: 0 });
    }
    for (let count = 0; count < 10; count++) await key(null, "Backspace");
  },
  async enter() {
    for (let count = 0; count < 10; count++) {
      await key("Enter", "Enter");
      await key("Backspace that joins", "Backspace");
    }
  },
  async sideways() {
    for (let count = 0; count < 10; count++) await key("arrow left or right", "ArrowLeft");
    for (let count = 0; count < 10; count++) await key("arrow left or right", "ArrowRight");
  },
  async lines() {
    for (let count = 0; count < 10; count++) await key("arrow up or down", "ArrowDown");
    for (let count = 0; count < 10; count++) await key("arrow up or down", "ArrowUp");
  },
};
const sizes = { letters: 20, shifted: 10, enter: 10, sideways: 20, lines: 20 };

const marks = {};
try {
  await driver.request("frame.waitIdle", { frames: 3 }, 60_000);
  const blocks = Number(await driver.request("dom.eval", { script: "editor.view.state.doc.childCount" }));
  const middle = values.block === "" ? blocks >> 1 : Number(values.block);
  const chosen = values.kinds === "" ? Object.keys(rounds) : values.kinds.split(",");
  for (const warm of [true, false]) {
    for (const kind of chosen) {
      const count = warm ? 2 : Math.ceil(total / sizes[kind]);
      for (let round = 0; round < count; round++) {
        await driver.request("dom.eval", { script: `editor.caret(${middle + round % 5 * 10 + 1})` });
        await driver.request("frame.waitIdle", { frames: 2 });
        await pause();
        await rounds[kind](round);
      }
    }
    if (warm) for (const kind of Object.keys(times)) delete times[kind];
  }
  marks.memory = await driver.request("memory.sample", {});
} finally {
  await driver.close();
}

const at = (sorted, part) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * part))];
console.log(`${"key".padEnd(22)} count  median    p95    max`);
for (const [kind, samples] of Object.entries(times)) {
  const sorted = samples.map(sample => sample[1]).sort((a, b) => a - b);
  console.log(`${kind.padEnd(22)} ${String(sorted.length).padStart(5)} ${[at(sorted, 0.5), at(sorted, 0.95), sorted.at(-1)].map(ms => ms.toFixed(2).padStart(6)).join(" ")}`);
}
if (values.out) fs.writeFileSync(values.out, JSON.stringify({ times, ...marks }));
