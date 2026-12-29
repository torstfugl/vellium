// SPDX-License-Identifier: MIT
// Random editing in ProseMirror, a plain editing host, an input and a
// textarea, each in the page, a scroller, an iframe and a shadow tree. The
// keys come faster than slow listeners of the page let it go on. No character
// may be lost, doubled or misplaced: a model of the text and Chromium with the
// same steps say what is right.
//
// VELLIUM_EDITING_SEEDS=100..400 runs other seeds. VELLIUM_EDITING_EDITOR and
// VELLIUM_EDITING_PLACE choose one of each. With VELLIUM_WINDOW_TESTS=1 the
// runtime has a window. A headless one draws a frame after each input, so
// input never waits behind other input there.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { encodeModifiers, keyToCode, VelliumDriver } from "./vellium-driver.mjs";

const EDITORS = ["prosemirror", "contenteditable", "textarea", "input"];
const PLACES = ["page", "scroller", "frame", "shadow"];
const STEPS = Number(process.env.VELLIUM_EDITING_STEPS ?? 6);
const [FIRST, LAST] = (process.env.VELLIUM_EDITING_SEEDS ?? "0..16").split("..").map(Number);
const WINDOW = process.env.VELLIUM_WINDOW_TESTS === "1";
const SLOW = ["mousedown", "mouseup", "focus", "focusin", "blur", "scroll", "selectionchange", "keydown", "keyup", "beforeinput", "input",
  "compositionstart", "compositionend", "paste"];
const KEY_CODES = { Enter: 13, Backspace: 8, Delete: 46, ArrowLeft: 37, ArrowRight: 39, Home: 36, End: 35 };

function generator(seed) {
  let state = (seed + 1) * 0x9e3779b9 >>> 0;
  return below => {
    state = Math.imul(state ^ state >>> 15, state | 1);
    state ^= state + Math.imul(state ^ state >>> 7, state | 61);
    return ((state ^ state >>> 14) >>> 0) % below;
  };
}

/**
 * Sends input without waiting for what it does. Only between the pointer, the
 * keyboard and an input method the page gets to run its tasks, as it does
 * between a user's hands. DevTools would let a key overtake a press otherwise.
 */
class Input {
  #kind = null;
  #sent = [];
  #last = Promise.resolve();

  constructor(driver) { this.driver = driver; }

  send(kind, send) {
    const earlier = this.#kind === kind ? null : this.#sent.splice(0);
    this.#kind = kind;
    const reply = this.#last.then(async () => {
      if (earlier !== null) await this.#handled(earlier);
      // The reply is not awaited here, so that the next input can follow.
      return { reply: send() };
    });
    this.#last = reply;
    this.#sent.push(reply.then(({ reply }) => reply));
  }

  async #handled(replies) {
    await Promise.all(replies);
    await this.tasks();
  }

  /** The replies of a window come before the page has handled the input. */
  async tasks() { for (let i = 0; i < 3; i++) await this.driver.eval("0"); }

  /** Lets the page show and handle what was sent so far, however long that takes to send. */
  async frame() {
    await this.#last;
    await this.driver.waitForIdle(1);
    await this.tasks();
  }

  async finish() {
    await this.#last;
    await this.#handled(this.#sent.splice(0));
  }
}

class VelliumInput extends Input {
  #request(kind, method, fields) { this.send(kind, () => this.driver.request(method, fields)); }
  key(key, { ctrl = false, shift = false } = {}) {
    const fields = { key, code: keyToCode(key), modifiers: encodeModifiers({ ctrl, shift }) };
    this.#request("key", "input.key", { kind: "down", ...fields, ...key.length === 1 && !ctrl && { text: key } });
    this.#request("key", "input.key", { kind: "up", ...fields });
  }
  pointer(kind, { x, y }, { count = 1, buttons = kind === "down" ? 1 : 0, shift = false } = {}) {
    this.#request("pointer", "input.pointer", { kind, x, y, button: 0, buttons, modifiers: encodeModifiers({ shift }), pointerId: 1,
      ...kind !== "move" && { clickCount: count } });
  }
  compose(text) {
    const end = Buffer.byteLength(text);
    this.#request("ime", "input.ime", { kind: "preedit", text, cursor: [end, end] });
  }
  commit(text) { this.#request("ime", "input.ime", { kind: "commit", text }); }
}

class ChromiumInput extends Input {
  #request(kind, method, fields) { this.send(kind, () => this.driver._devtools(method, fields)); }
  key(key, { ctrl = false, shift = false } = {}) {
    const text = key === "Enter" ? "\r" : key.length === 1 && !ctrl ? key : undefined;
    const fields = { key, code: keyToCode(key), modifiers: (ctrl ? 2 : 0) | (shift ? 8 : 0),
      windowsVirtualKeyCode: KEY_CODES[key] ?? key.toUpperCase().charCodeAt(0) };
    this.#request("key", "Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", ...fields, ...text && { text, unmodifiedText: text } });
    this.#request("key", "Input.dispatchKeyEvent", { type: "keyUp", ...fields });
  }
  pointer(kind, { x, y }, { count = 1, buttons = kind === "down" ? 1 : 0, shift = false } = {}) {
    this.#request("pointer", "Input.dispatchMouseEvent", { type: { down: "mousePressed", up: "mouseReleased", move: "mouseMoved" }[kind], x, y,
      button: kind === "move" && buttons === 0 ? "none" : "left", buttons, modifiers: shift ? 8 : 0, clickCount: kind === "move" ? 0 : count });
  }
  compose(text) { this.#request("ime", "Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length }); }
  commit(text) { this.#request("ime", "Input.insertText", { text }); }
}

const isWord = character => /\w/.test(character ?? " ");

/** What the steps do to the text. Steps with rules of their own leave it unsure until the next look at Chromium. */
class Model {
  constructor(editor, text) { Object.assign(this, { editor, text, anchor: 0, head: 0, copied: null, units: false, sure: true }); }
  get empty() { return this.anchor === this.head; }
  get selected() { return this.text.slice(Math.min(this.anchor, this.head), Math.max(this.anchor, this.head)); }
  #replace(text) {
    const start = Math.min(this.anchor, this.head);
    this.text = this.text.slice(0, start) + text + this.text.slice(Math.max(this.anchor, this.head));
    this.anchor = this.head = start + text.length;
  }
  apply(step) {
    const { length } = this.text;
    const rich = this.editor === "prosemirror" || this.editor === "contenteditable";
    const within = offset => Math.max(0, Math.min(length, offset));
    if (step.do === "click") {
      // After several clicks it goes on by words or lines.
      if (step.shift && this.units) this.sure = false;
      else if (step.shift) this.head = step.at;
      else this.anchor = this.head = step.at;
      this.units = step.count > 1;
      if (step.count === 2) {
        while (this.anchor > 0 && isWord(this.text[this.anchor - 1])) this.anchor--;
        while (isWord(this.text[this.head])) this.head++;
        // Windows takes the space after the word as well.
        if (process.platform === "win32") while (this.text[this.head] === " ") this.head++;
      } else if (step.count === 3) this.sure = false;
    } else if (step.do === "drag") [this.anchor, this.head] = [step.at, step.to];
    else if (step.do === "compose") this.#replace(step.end);
    if (step.do !== "key") return;
    const { key } = step;
    if (step.ctrl) {
      if (key === "z" || key === "y") this.sure = false;
      else if (key === "Home") this.anchor = this.head = 0;
      else if (key === "End") this.anchor = this.head = length;
      else if (key === "v" && this.copied !== null) this.#replace(this.editor === "input" ? this.copied.replaceAll("\n", " ") : this.copied);
      else if ((key === "x" || key === "c") && !this.empty) {
        this.copied = this.selected;
        if (key === "x") this.#replace("");
      }
      if (rich && (key === "x" || key === "v")) this.sure = false;
    } else if (key.length === 1) this.#replace(key);
    else if (key === "Enter") {
      if (this.editor !== "input") this.#replace("\n");
      if (this.editor === "prosemirror") this.sure = false;
    } else if (key === "Backspace" || key === "Delete") {
      if (this.empty) this.anchor = within(this.anchor + (key === "Delete" ? 1 : -1));
      this.#replace("");
      if (rich) this.sure = false;
    } else if (key === "Home") this.anchor = this.head = this.head === 0 ? 0 : this.text.lastIndexOf("\n", this.head - 1) + 1;
    else if (key === "End") this.anchor = this.head = (this.text + "\n").indexOf("\n", this.head);
    else {
      const right = key === "ArrowRight";
      if (step.shift) this.head = within(this.head + (right ? 1 : -1));
      else if (this.empty) this.anchor = this.head = within(this.head + (right ? 1 : -1));
      else this.anchor = this.head = right ? Math.max(this.anchor, this.head) : Math.min(this.anchor, this.head);
    }
  }
}

async function rest(driver) {
  await driver.waitForIdle(3);
  await driver.eval("random.rest()");
  while (!await driver.eval("random.rested")) await driver.waitForIdle(1);
  for (let before = null; ;) {
    await driver.waitForIdle(2);
    const now = await driver.eval("random.scrolled()");
    if (now === before) return;
    before = now;
  }
}

class Session {
  constructor(inputs, { editor, place, lines }) { Object.assign(this, { inputs, editor, place, lines, done: [], undone: false }); }
  each(run) { return Promise.all(this.inputs.map(run)); }
  eval(script) { return this.each(({ driver }) => driver.eval(script)); }

  async load() {
    await this.eval(`void random.load(${JSON.stringify(this.editor)}, ${JSON.stringify(this.place)}, ${JSON.stringify(this.lines)})`);
    await this.each(async ({ driver }) => { while (!await driver.eval("random.ready")) await driver.waitForIdle(1); });
    await this.each(({ driver }) => rest(driver));
    this.model = new Model(this.editor, (await this.eval("random.read()"))[0].text);
  }

  /** Where an offset is on both sides, if both show it. */
  async find(offset, character) {
    const places = await this.eval(`random.place(${offset}, ${character})`);
    return places.includes(null) ? null : places;
  }

  async perform(step) {
    this.done.push(step);
    const press = (points, options) => {
      for (const kind of ["down", "up"]) this.inputs.forEach((input, side) => input.pointer(kind, points[side], options));
    };
    const move = (points, options) => this.inputs.forEach((input, side) => input.pointer("move", points[side], options));
    if (step.do === "slow") await this.eval(`void (random.slow = ${JSON.stringify(step.types)})`);
    else if (step.do === "block") await this.eval(`random.block(${step.ms})`);
    else if (step.do === "frame") await this.each(input => input.frame());
    else if (step.do === "finish") await this.each(input => input.finish());
    else if (step.do === "outside") {
      const outside = this.inputs.map(() => ({ x: 770, y: 15 }));
      move(outside);
      press(outside);
    } else if (step.do === "wheel") {
      await this.each(async ({ driver }) => { await driver.wheel(200, 250, 0, step.by); await rest(driver); });
    } else if (step.do === "key") {
      if (step.ctrl && (step.key === "z" || step.key === "y")) this.undone = true;
      for (const input of this.inputs) input.key(step.key, step);
    } else if (step.do === "compose") {
      for (const text of step.texts) for (const input of this.inputs) input.compose(text);
      for (const input of this.inputs) step.end === "" ? input.compose("") : input.commit(step.end);
    } else {
      const from = await this.find(step.at, step.count > 1), to = step.do === "drag" ? await this.find(step.to, false) : null;
      // Slower replays can have scrolled elsewhere.
      if (from === null || step.do === "drag" && to === null) return false;
      move(from);
      if (step.do === "click") for (let count = 1; count <= step.count; count++) press(from, { count, shift: step.shift });
      else {
        this.inputs.forEach((input, side) => input.pointer("down", from[side]));
        for (const part of [1 / 3, 2 / 3, 1]) {
          move(from.map(({ x, y }, side) => ({ x: x + (to[side].x - x) * part, y: y + (to[side].y - y) * part })), { buttons: 1 });
        }
        this.inputs.forEach((input, side) => input.pointer("up", to[side]));
      }
    }
    this.model.apply(step);
    return true;
  }

  /** What each side has after the last steps. */
  async look() {
    await this.each(input => input.finish());
    await this.each(({ driver }) => rest(driver));
    return this.eval("random.read()");
  }

  /** The first thing that is wrong on Vellium's side. */
  compare([expected, actual]) {
    const { model } = this;
    if (actual.text !== expected.text) return ["text", actual.text, expected.text];
    if ((actual.page ?? actual.text) !== actual.text) return ["page shows", actual.page, actual.text];
    if (model.sure && actual.text !== model.text) return ["text of the model", actual.text, model.text];
    // After some undos Chromium selects other text.
    if (this.undone) return null;
    for (const key of ["selection", "shown", "html", "focused"]) {
      try { assert.deepEqual(actual[key], expected[key]); }
      catch { return [key, actual[key], expected[key]]; }
    }
    return null;
  }

  /** Goes on from what Chromium has. Returns whether there is a caret to type at. */
  follow({ text, selection: [anchor, head], focused }) {
    const known = focused && anchor !== null && head !== null && !this.undone;
    Object.assign(this.model, { text, anchor: anchor ?? 0, head: head ?? 0, sure: true });
    this.undone = false;
    return known;
  }
}

/** The same steps with time to settle after each one, which no race can spoil. */
async function settled({ inputs, editor, place, lines, done }) {
  const session = new Session(inputs, { editor, place, lines });
  await session.load();
  for (const step of done) {
    if (step.do === "slow" || step.do === "block") continue;
    if (!await session.perform(step)) return null;
    await session.look();
  }
  return (await session.look())[0];
}

const same = (a, b) => a.text === b.text && String(a.selection) === String(b.selection);

const show = step => step.do === "key" ? `${step.ctrl ? "ctrl+" : ""}${step.shift ? "shift+" : ""}${step.key}` : JSON.stringify(step);

/** ProseMirror put its old selection over that of a key. What the engine does with the steps is not known. */
const AGAIN = Symbol("again");

async function run(inputs, seed) {
  const random = generator(seed);
  const one = list => list[random(list.length)];
  const editor = process.env.VELLIUM_EDITING_EDITOR ?? EDITORS[seed % 4];
  const place = process.env.VELLIUM_EDITING_PLACE ?? PLACES[(seed >> 2) % 4];
  const count = editor === "input" ? 1 : editor === "textarea" ? 20 : one([5, 30, 60]);
  const lines = Array.from({ length: count }, (_, i) => count > 1 && random(12) === 0 ? "" :
    `Line ${String(i).padStart(3, "0")} ${one(editor === "prosemirror" ? ["of the note.", "a bold word", "of @ note", "text"] : ["of the note."])}`);
  if (editor === "prosemirror" && random(3) === 0) for (let i = 2; i < 5; i++) lines[i] = `* ${lines[i] || "item"}`;
  const session = new Session(inputs, { editor, place, lines });
  await session.load();
  const { model } = session;
  const story = () => `seed ${seed}, ${editor} in ${place}, ${count} lines\n${session.done.map(show).join(" ")}`;
  let known = false;

  const spot = async character => {
    for (let i = 0; i < 40; i++) {
      const offset = random(model.text.length + 1);
      if ((!character || isWord(model.text[offset])) && await session.find(offset, character)) return offset;
    }
    return null;
  };
  for (let round = 0; round < STEPS; round++) {
    await session.eval("void (random.putBack = false)");
    await session.perform({ do: "slow", types: Object.fromEntries(SLOW.filter(() => random(6) === 0).map(type => [type, one([4, 25, 60])])) });
    if (random(5) === 0) {
      await session.perform({ do: "wheel", by: (random(2) ? 1 : -1) * (50 + random(600)) });
      known = false;
    }
    if (random(5) === 0) await session.perform({ do: "block", ms: one([20, 60, 120]) });
    const action = known ? random(9) : 0;
    if (action <= 4) {
      const at = await spot(action === 2 || action === 3);
      if (at === null) continue;
      const to = action === 4 ? await spot(false) : null;
      // ProseMirror puts its old selection back 20 ms after it gets the focus, in Chromium as well if a
      // double click takes longer than that.
      if (random(3) === 0 && !(editor === "prosemirror" && (action === 2 || action === 3))) await session.perform({ do: "outside" });
      // A press on selected text would drag it.
      if (to !== null && !model.empty) await session.perform({ do: "click", at: to, count: 1 });
      if (to !== null) { await session.perform({ do: "finish" }); await session.perform({ do: "drag", at, to }); }
      else await session.perform({ do: "click", at, count: action === 2 ? 2 : action === 3 ? 3 : 1, shift: action === 1 });
    }
    for (let left = 1 + random(4); left > 0; left--) {
      const wait = random(4);
      if (wait < 2) await session.perform({ do: wait ? "finish" : "frame" });
      const key = (name, options) => session.perform({ do: "key", key: name, ...options });
      const what = random(15);
      if (what <= 4) await key(one("xyzwq"));
      else if (what === 5) await key("Enter");
      else if (what <= 7) for (let i = random(2); i >= 0; i--) await key(what === 6 ? "Backspace" : "Delete");
      else if (what === 8) await key(one(["ArrowLeft", "ArrowRight"]), { shift: random(2) === 1 });
      else if (what === 9 && editor !== "contenteditable") {
        // Chromium groups the steps of an editing host by rules of its own after Enter.
        for (let i = random(3); i >= 0; i--) await key(random(3) ? "z" : "y", { ctrl: true });
        break;
      } else if (what === 10) await key(one(["x", "c"]), { ctrl: true });
      else if (what === 11 && model.copied !== null) { await session.perform({ do: "finish" }); await key("v", { ctrl: true }); }
      else if (what === 12 && !(WINDOW && process.platform === "linux") && !model.selected.includes("\n")) {
        // X11 windows have no input method. Over the end of a line Chromium leaves a letter behind.
        await session.perform({ do: "finish" });
        await session.perform({ do: "frame" });
        await session.perform({ do: "compose", texts: ["k", "ka", "kan"].slice(0, 1 + random(3)), end: one(["漢", "kan", ""]) });
      } else if (what === 13 && editor === "prosemirror") await key(one(["b", "i"]), { ctrl: true });
      else if (what === 14) await key(one(["Home", "End"]), { ctrl: random(3) === 0 });
    }
    const states = await session.look();
    const wrong = session.compare(states);
    if (wrong !== null) {
      if (editor === "prosemirror" && (await session.eval("random.putBack"))[1]) return AGAIN;
      // An editor can lose a race in Chromium as well.
      const right = editor === "prosemirror" ? await settled(session) : undefined;
      if (right === null || right && same(right, states[1]) && !same(right, states[0])) return null;
      const from = [...String(wrong[1])].findIndex((character, i) => character !== [...String(wrong[2])][i]);
      const near = value => JSON.stringify(typeof value === "string" ? value.slice(Math.max(0, from - 20), from + 40) : value);
      return `${wrong[0]} is ${near(wrong[1])} and not ${near(wrong[2])}\n${story()}`;
    }
    known = session.follow(states[0]);
  }
  return null;
}

test("text stays whole in random editing", {
  // The keys take other modifiers on macOS.
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform === "darwin", timeout: 3_600_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "editing-random-"));
  const distDir = path.join(root, "apps/lib-prosemirror/dist");
  const drivers = [];
  try {
    const pack = path.join(work, "note.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", distDir, "--out", pack], { timeout: 15_000 });
    drivers.push(await ChromiumDriver.launch({ distDir, width: 800, height: 600 }));
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, headless: !WINDOW, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    const page = fs.readFileSync(new URL("editing-random-page.js", import.meta.url), "utf8");
    for (const driver of drivers) {
      await driver.waitForSelector(".ProseMirror");
      await driver.eval(page);
    }
    const inputs = [new ChromiumInput(drivers[0]), new VelliumInput(drivers[1])];
    const failures = [];
    for (let seed = FIRST; seed < LAST; seed++) {
      let failure = AGAIN;
      for (let tries = 0; failure === AGAIN; tries++) {
        assert.ok(tries < 5, `ProseMirror put its old selection back every time in seed ${seed}`);
        failure = await run(inputs, seed);
      }
      if (failure !== null) failures.push(failure);
    }
    assert.equal(failures.length, 0, failures.join("\n\n"));
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
