// SPDX-License-Identifier: MIT
// Times the steps of editing a long note, in Vellium and in Chromium.
//
//   node bench/editing/run.mjs <vellium-runtime ...|chromium> [--blocks 10000] [--rounds 3] [--keys 120]
//
// The page is the note editor of bench/key-latency with an app around it that
// measures the blocks, checks the spelling and saves (app.js). Several runtimes
// take turns, forwards and then backwards, each round in fresh processes. Build
// the `vellium` CLI first, it packs the page.
//
//   opened  a click and then keys, 80 ms apart, from the first frame of the note on
//   steps   one input at a time once the app has done its work
//
// A time goes from the moment before the input is sent to the end of its frame, by
// the clock of the machine. Chromium runs without a limit on its frame rate, or its
// times would hold the wait for the next refresh.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { ChromiumDriver } from "../../tests/compat/src/chromium-driver.mjs";
import { VelliumDriver, encodeModifiers, keyToCode } from "../../tests/compat/src/vellium-driver.mjs";

const { positionals: runtimes, values } = parseArgs({
  allowPositionals: true,
  options: {
    blocks: { type: "string", default: "10000" }, rounds: { type: "string", default: "3" }, keys: { type: "string", default: "120" },
    parts: { type: "string", default: "opened,steps" }, without: { type: "string", default: "" }, only: { type: "string", default: "" },
    cli: { type: "string", default: "target/release/vellium" }, out: { type: "string" }, late: { type: "string", default: "25" },
  },
});
const blocks = Number(values.blocks);
const size = { width: 1280, height: 800 };
const root = path.join(import.meta.dirname, "../..");
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-editing-"));
const page = path.join(scratch, "page"), pack = path.join(scratch, "page.velpak");
const pause = ms => new Promise(done => setTimeout(done, ms));
const wall = () => performance.timeOrigin + performance.now();

async function open(runtime) {
  if (runtime === "chromium") {
    const driver = await ChromiumDriver.launch({ distDir: page, ...size, timeoutMs: 120_000, args: ["--disable-frame-rate-limit", "--disable-gpu-vsync"] });
    const { mouse, keyboard } = driver._page;
    return {
      eval: text => driver._page.evaluate(text), close: () => driver.close(),
      async key(name, { ctrl, shift } = {}) {
        await keyboard.press(`${ctrl ? "Control+" : ""}${shift ? "Shift+" : ""}${name}`);
      },
      async click(x, y, shift) {
        if (shift) await keyboard.down("Shift");
        await mouse.click(x, y);
        if (shift) await keyboard.up("Shift");
      },
    };
  }
  const driver = await VelliumDriver.launch({ binaryPath: runtime, args: [pack], ...size, gpuAdapter: "software", timeoutMs: 120_000 });
  return {
    driver, eval: text => driver.eval(text), close: () => driver.close(),
    key: (name, modifiers = {}) => driver.press(name, modifiers),
    async click(x, y, shift = false) {
      const at = { x, y, button: 0, modifiers: encodeModifiers({ shift }), pointerId: 1, clickCount: 1 };
      await driver.request("input.pointer", { kind: "down", buttons: 1, ...at });
      await driver.request("input.pointer", { kind: "up", buttons: 0, ...at });
    },
  };
}

/** Sends one input and gives the time until the end of its frame. */
async function time(app, send, { wait = 80, type = "keydown" } = {}) {
  await app.eval("inputs.length = 0");
  const sent = wall();
  await send();
  for (const until = Date.now() + 120_000; Date.now() < until;) {
    await pause(wait);
    const list = JSON.parse(await app.eval("JSON.stringify(inputs)")).filter(input => input.type === type && !["Control", "Shift"].includes(input.key));
    if (list.length > 0) return list.at(-1).done - sent;
  }
  throw new Error("the input made no frame");
}

const ready = async app => {
  while (!await app.eval("!!globalThis.editor?.view.dom.children.length")) await pause(20);
};

async function opened(app) {
  await ready(app);
  const place = JSON.parse(await app.eval(`(() => { const box = editor.view.dom.children[1].getBoundingClientRect(); return JSON.stringify([box.left + 100, box.top + 10]); })()`));
  const click = await time(app, () => app.click(...place), { type: "mousedown", wait: 300 });
  await app.eval("inputs.length = 0, work.notes.length = 0");
  const sent = [];
  const word = "a page of paper lines ";
  for (let index = 0; index < Number(values.keys); index++) {
    const next = pause(80);
    sent.push(wall());
    await app.key(word[index % word.length] === " " ? " " : word[index % word.length]);
    await next;
  }
  await pause(1000);
  const { list, notes, origin } = JSON.parse(await app.eval("JSON.stringify({ list: inputs, notes: work.notes, origin: performance.timeOrigin })"));
  if (list.length !== sent.length) throw new Error(`${list.length} of ${sent.length} keys came`);
  const keys = list.map((input, index) => input.done - sent[index]);
  const during = list.map((input, index) => notes.filter(([, start, length]) => origin + start < input.done && origin + start + length > sent[index]).map(note => note[0]));
  return { click, first: keys[0], keys, during, notes };
}

async function steps(app) {
  await ready(app);
  const without = values.without.split(",");
  const settled = `(${without.includes("measure")} || work.measured >= editor.view.dom.children.length) && (${without.includes("spelling")} || work.checked >= editor.view.state.doc.childCount)`;
  while (!await app.eval(settled)) await pause(100);
  await pause(1000);
  const results = {};
  const wanted = name => values.only === "" || values.only.split(",").some(part => name.includes(part));
  const step = async (name, send, options) => { (results[name] ??= []).push(await time(app, send, options)); };
  const caret = async index => { await app.eval(`editor.caret(${index}), 0`); await pause(300); };
  /** A place in block `index` once it is in view. */
  const place = async index => {
    await app.eval(`editor.view.dom.children[${index}].scrollIntoView({ block: "center" }), 0`);
    await pause(300);
    return JSON.parse(await app.eval(`(() => { const box = editor.view.dom.children[${index}].getBoundingClientRect(); return JSON.stringify([box.left + 100, box.top + 10]); })()`));
  };
  const saved = async () => { await pause(2500); while (!await app.eval("work.saves > 0")) await pause(200); };

  for (const [name, index] of [["start", 1], ["middle", blocks >> 1], ["end", blocks - 20]]) {
    if (wanted("click")) {
      const at = await place(index);
      await step(`click at the ${name}`, () => app.click(...at), { type: "mousedown" });
    }
    if (!wanted(`key at the ${name}`) && !wanted("Enter") && !wanted("Backspace")) continue;
    await caret(index);
    if (wanted("key at")) for (let count = 0; count < 10; count++) await step(`key at the ${name}`, () => app.key("e"));
    if (name !== "middle") continue;
    for (let count = 0; count < 5; count++) {
      if (wanted("Enter") || wanted("Backspace")) {
        await step("Enter", () => app.key("Enter"));
        await step("Backspace that joins", () => app.key("Backspace"));
      }
    }
    // A code block or a list behind the caret is selected as a whole first, or taken apart.
    if (wanted("Backspace")) for (let count = 0; count < 3; count++) {
      await app.eval(`(() => { const { state } = editor.view; let pos = 0; for (let at = 0; at < ${index} + ${count} * 10; at++) pos += state.doc.child(at).nodeSize;
        editor.view.dispatch(state.tr.setSelection(state.selection.constructor.near(state.doc.resolve(pos)).constructor.create(state.doc, pos + 1, pos + state.doc.child(${index} + ${count} * 10).nodeSize - 1))); })(), 0`);
      await pause(200);
      await step("Backspace over a block", () => app.key("Backspace"));
    }
  }
  await saved();
  const from = Math.floor(blocks * 0.3), long = Math.min(1000, blocks >> 2);
  if (wanted("select") || wanted("bold") || wanted("undo")) for (let count = 0; count < 2; count++) {
    await app.click(...await place(from + 1));
    const at = await place(from + 1 + long);
    await step(`select ${long} blocks`, () => app.click(...at, true), { type: "mousedown" });
    await step(`bold on ${long} blocks`, () => app.key("b", { ctrl: true }), { wait: 300 });
    await step("undo bold", () => app.key("z", { ctrl: true }), { wait: 300 });
    await saved();
  }
  if (wanted("copy") || wanted("paste")) for (let count = 0; count < 2; count++) {
    await app.click(...await place(from + 1));
    const at = await place(from + 1 + (long >> 1));
    await app.click(...at, true);
    await step(`copy ${long >> 1} blocks`, () => app.key("c", { ctrl: true }), { wait: 300 });
    await caret(blocks >> 1);
    await step(`paste ${long >> 1} blocks`, () => app.key("v", { ctrl: true }), { wait: 500 });
    const now = await app.eval("editor.view.state.doc.childCount");
    if (now < blocks + (long >> 1) - 10) throw new Error(`the paste left ${now} blocks`);
    await step("undo paste", () => app.key("z", { ctrl: true }), { wait: 500 });
    await saved();
  }
  return results;
}

const at = (list, part) => [...list].sort((a, b) => a - b)[Math.min(list.length - 1, Math.floor(list.length * part))];
const cell = (text, width = 11) => String(text).padStart(width);
const all = Object.fromEntries(runtimes.map(runtime => [runtime, { opened: [], steps: {} }]));
try {
  execFileSync("npx", ["vite", "build", import.meta.dirname, "--outDir", page, "--emptyOutDir", "--logLevel", "error"],
    { cwd: root, env: { ...process.env, BLOCKS: String(blocks), WITHOUT: values.without }, stdio: "inherit" });
  execFileSync(values.cli, ["pack", page, "--out", pack], { stdio: ["ignore", "ignore", "inherit"] });
  for (let round = 0; round < Number(values.rounds); round++) {
    for (const runtime of round % 2 ? [...runtimes].reverse() : runtimes) {
      for (const part of values.parts.split(",")) {
        const app = await open(runtime);
        try {
          if (part === "opened") all[runtime].opened.push(await opened(app));
          else for (const [name, times] of Object.entries(await steps(app))) (all[runtime].steps[name] ??= []).push(...times);
        } finally {
          await app.close();
        }
      }
    }
  }
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}

const names = runtimes.map(runtime => runtime.slice(-30));
const table = (title, rows) => {
  console.log(`\n${title.padEnd(30)}${names.map(name => cell(name, 32)).join("")}`);
  for (const [label, show] of rows) console.log(label.padEnd(30) + runtimes.map(runtime => cell(show(all[runtime]), 32)).join(""));
};
if (values.parts.includes("opened")) {
  const late = Number(values.late);
  const keys = result => result.opened.flatMap(run => run.keys);
  table(`${blocks} blocks, opened, ms`, [
    ["click", result => at(result.opened.map(run => run.click), 0.5).toFixed(1)],
    ["first key", result => at(result.opened.map(run => run.first), 0.5).toFixed(1)],
    ["keys: median, p95, max", result => [0.5, 0.95, 1].map(part => at(keys(result), part).toFixed(1)).join(", ")],
    [`keys over ${late} ms`, result => `${keys(result).filter(ms => ms > late).length} of ${keys(result).length}`],
    ["during nothing else", result => result.opened.flatMap(run => run.keys.filter((ms, key) => ms > late && run.during[key].length === 0)).length],
    ...["measure", "spelling", "spelling again", "save as JSON", "save: elements", "save: HTML"].map(name =>
      [`${name}: median, max`, result => {
        const found = result.opened.flatMap(run => run.notes.filter(note => note[0] === name).map(note => note[2]));
        return found.length === 0 ? "-" : `${at(found, 0.5).toFixed(1)}, ${at(found, 1).toFixed(1)}`;
      }]),
  ]);
}
if (values.parts.includes("steps")) {
  const order = [...new Set(runtimes.flatMap(runtime => Object.keys(all[runtime].steps)))];
  table(`${blocks} blocks, steps, ms`, order.map(name => [name, result => {
    const list = result.steps[name] ?? [];
    return list.length === 0 ? "-" : `${at(list, 0.5).toFixed(1)}, ${at(list, 1).toFixed(1)}`;
  }]));
}
if (values.out) fs.writeFileSync(values.out, JSON.stringify(all));
