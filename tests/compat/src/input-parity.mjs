// SPDX-License-Identifier: MIT
// Runs the same input in Vellium and Chromium and compares what each step
// leaves: the markup or value, the selection, the focus and the events.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { encodeModifiers, keyToCode, VelliumDriver } from "./vellium-driver.mjs";

const PAGE = "<!doctype html><meta charset=utf-8><style>body{font:20px/28px monospace;margin:8px}" +
  "p,div,ul,ol,h1,pre{margin:0 0 12px}#h{width:24ch}input,textarea{font:20px/28px monospace;margin:0}</style><body></body>";

/** Shows markup whose #h has the caret at |, or the selection between [ and ]. */
const setup = markup => `(() => {
  document.activeElement?.blur();
  getSelection().removeAllRanges();
  document.body.innerHTML = ${JSON.stringify(markup)};
  const host = globalThis.host = document.getElementById("h");
  const marks = {};
  const walk = node => {
    if (node.nodeType !== 3) return [...node.childNodes].forEach(walk);
    for (const mark of "[]|") {
      const at = node.data.indexOf(mark);
      if (at < 0) continue;
      node.data = node.data.slice(0, at) + node.data.slice(at + 1);
      marks[mark] = [node, at];
      if (node.data !== "") continue;
      marks[mark] = [node.parentNode, [...node.parentNode.childNodes].indexOf(node)];
      node.remove();
    }
  };
  if (host && "value" in host) {
    const start = host.value.search(/[|[]/);
    if (start >= 0) {
      const end = host.value.includes("]") ? host.value.indexOf("]") - 1 : start;
      host.value = host.value.replace(/[|[\\]]/g, "");
      host.focus();
      host.setSelectionRange(start, end);
    }
  } else if (host) {
    walk(host);
    if (marks["|"] || marks["["]) host.focus();
    if (marks["|"]) getSelection().collapse(...marks["|"]);
    else if (marks["["]) getSelection().setBaseAndExtent(...marks["["], ...marks["]"]);
  }
  globalThis.nameOf = node => node === document ? "document" : node === window ? "window" : node.nodeType === 3 ? "text" : node.id || node.localName;
  globalThis.where = (node, offset) => {
    if (node === null) return null;
    const steps = [];
    let at = node;
    for (; at !== document.body && at !== globalThis.host && at.parentNode; at = at.parentNode) steps.unshift([...at.parentNode.childNodes].indexOf(at));
    return (at === globalThis.host ? "h/" : "/") + steps.join("/") + ":" + offset;
  };
  globalThis.log ??= [];
  if (globalThis.watching) return;
  globalThis.watching = true;
  for (const type of ["keydown", "keypress", "beforeinput", "input", "change", "compositionstart", "compositionupdate", "compositionend",
    "selectstart", "selectionchange", "select", "focus", "blur", "focusin", "focusout", "copy", "cut", "paste", "pointerdown", "pointerup",
    "pointerover", "pointerout", "mousedown", "mouseup", "mouseover", "mouseout", "click", "dblclick", "auxclick", "contextmenu", "dragstart", "dragend", "drop", "submit"]) {
    window.addEventListener(type, event => {
      if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return;
      const entry = [type, nameOf(event.target)];
      if (event instanceof InputEvent) {
        entry.push(event.inputType, event.data, event.isComposing, event.cancelable,
          event.getTargetRanges().map(range => where(range.startContainer, range.startOffset) + "~" + where(range.endContainer, range.endOffset)));
      } else if (event instanceof KeyboardEvent) entry.push(event.key, event.keyCode, event.isComposing);
      else if (event instanceof CompositionEvent) entry.push(event.data);
      else if (event instanceof MouseEvent) {
        entry.push(event.button, event.buttons, event.detail, event.relatedTarget && nameOf(event.relatedTarget));
      }
      else if (event instanceof FocusEvent) entry.push(event.relatedTarget && nameOf(event.relatedTarget));
      log.push(entry);
    }, true);
  }
})()`;

const state = `(() => {
  const active = document.activeElement;
  const selection = getSelection();
  const field = active && "selectionStart" in active;
  return {
    content: host ? "value" in host ? host.value : host.innerHTML : null,
    active: active && nameOf(active),
    selection: field ? [active.selectionStart, active.selectionEnd, active.selectionDirection] :
      [where(selection.anchorNode, selection.anchorOffset), where(selection.focusNode, selection.focusOffset)],
    text: selection.toString(),
    scroll: host && [Math.round(host.scrollLeft), Math.round(host.scrollTop)],
    log: log.splice(0),
  };
})()`;

/** A point is [x, y], pixels into an element as { id, x, y }, or a character of its text as { id, at }. */
async function locate(driver, point) {
  if (Array.isArray(point)) return point;
  return driver.eval(`(() => {
    const { id, at, x, y } = ${JSON.stringify(point)};
    const element = document.getElementById(id);
    if (at === undefined) {
      const box = element.getBoundingClientRect();
      return [box.left + x, box.top + y];
    }
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let node = walker.nextNode();
    let offset = at;
    for (; offset >= node.length; node = walker.nextNode()) offset -= node.length;
    const range = document.createRange();
    range.setStart(node, offset);
    range.setEnd(node, offset + 1);
    const box = range.getClientRects()[0];
    return [Math.round(box.left) + 2, box.top + box.height / 2];
  })()`);
}

const BUTTONS = [1, 4, 2];
async function pointer(driver, kind, [x, y], { button = 0, clickCount = 1, modifiers = {} } = {}) {
  if (kind === "down") driver.pressed = BUTTONS[button];
  if (kind === "up") driver.pressed = 0;
  const buttons = driver.pressed ?? 0;
  if (driver instanceof VelliumDriver) {
    await driver.request("input.pointer", {
      kind, x, y, button, buttons, modifiers: encodeModifiers(modifiers), pointerId: 1, ...kind !== "move" && { clickCount },
    });
  } else {
    const bits = (modifiers.alt ? 1 : 0) | (modifiers.ctrl ? 2 : 0) | (modifiers.meta ? 4 : 0) | (modifiers.shift ? 8 : 0);
    const name = ["left", "middle", "right"][kind === "move" ? BUTTONS.indexOf(buttons) : button] ?? "none";
    await driver._devtools("Input.dispatchMouseEvent", {
      type: { down: "mousePressed", up: "mouseReleased", move: "mouseMoved" }[kind], x, y, button: name, buttons, modifiers: bits,
      clickCount: kind === "move" ? 0 : clickCount,
    });
  }
  await driver.waitForIdle(1);
}

async function press(driver, point, { count = 1, button = 0, modifiers = {} }) {
  await pointer(driver, "move", point, { modifiers });
  for (let clickCount = 1; clickCount <= count; clickCount++) {
    if (clickCount > 1) await pointer(driver, "up", point, { button, modifiers, clickCount: clickCount - 1 });
    await pointer(driver, "down", point, { button, modifiers, clickCount });
  }
}

const keyNames = { ctrl: "Control", alt: "Alt", shift: "Shift", meta: "Meta" };
/** The release waits for a frame, so that what the key did is over. */
async function key(driver, name, held) {
  if (driver instanceof VelliumDriver) {
    const fields = { key: name, code: keyToCode(name), modifiers: encodeModifiers(Object.fromEntries(held.map(each => [each, true]))) };
    const printable = name.length === 1 && held.every(each => each === "shift");
    await driver.request("input.key", { kind: "down", ...fields, ...printable && { text: name } });
    await driver.waitForIdle(1);
    await driver.request("input.key", { kind: "up", ...fields });
    return;
  }
  const { keyboard } = driver._page;
  for (const each of held) await keyboard.down(keyNames[each]);
  await keyboard.down(name);
  await driver.waitForIdle(1);
  await keyboard.up(name);
  for (const each of held.toReversed()) await keyboard.up(keyNames[each]);
}

/**
 * A step is a key such as "ctrl+Backspace", { click, count, button, hold },
 * { drag: [from, to], count }, { move }, { compose, caret }, { commit }, { run: script }
 * or { paste: html }, which a script writes to the clipboard first.
 */
async function perform(driver, step) {
  if (typeof step === "string") {
    const held = step.split("+");
    return key(driver, held.pop(), held);
  }
  if (step.run !== undefined) return driver.eval(`(() => { ${step.run} })()`);
  if (step.paste !== undefined) {
    await driver.eval(`void navigator.clipboard.write([new ClipboardItem({
      "text/html": new Blob([${JSON.stringify(step.paste)}], { type: "text/html" }), "text/plain": new Blob(["T"], { type: "text/plain" }) })])
      .then(() => { globalThis.written = true; })`);
    while (!await driver.eval("globalThis.written === true")) await driver.waitForIdle(1);
    await driver.eval("written = false");
    return key(driver, "v", ["ctrl"]);
  }
  if (step.move !== undefined) return pointer(driver, "move", await locate(driver, step.move));
  if (step.compose !== undefined) return driver.compose(step.compose, step.caret);
  if (step.commit !== undefined) return driver.commit(step.commit);
  const modifiers = Object.fromEntries((step.hold ?? "").split("+").filter(Boolean).map(name => [name, true]));
  const options = { ...step, modifiers };
  if (step.click !== undefined) {
    const point = await locate(driver, step.click);
    await press(driver, point, options);
    return pointer(driver, "up", point, { ...options, clickCount: step.count ?? 1 });
  }
  const from = await locate(driver, step.drag[0]);
  const to = await locate(driver, step.drag[1]);
  await press(driver, from, options);
  for (let part = 1; part <= 4; part++) {
    await pointer(driver, "move", from.map((at, axis) => at + (to[axis] - at) * part / 4), options);
  }
  return pointer(driver, "up", to, { ...options, clickCount: step.count ?? 1 });
}

async function trace(driver, [markup, ...steps]) {
  await pointer(driver, "move", [790, 590]);
  await driver.eval(setup(markup));
  await pointer(driver, "move", [791, 590]);
  await driver.waitForIdle(2);
  await driver.eval("log.length = 0");
  const states = [];
  for (const step of steps) {
    await perform(driver, step);
    await driver.waitForIdle(2);
    const after = await driver.eval(state);
    // Its task runs before or after the release, whichever the load allows.
    const changed = after.log.some(([type]) => type === "selectionchange");
    states.push({ ...after, log: after.log.filter(([type]) => type !== "selectionchange"), changed });
  }
  return states;
}

/** Runs each case, its markup and its steps, on both sides. Fails with every case whose states differ. */
export async function compareInput(cases, { events = true } = {}) {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "input-parity-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html");
    fs.writeFileSync(page, PAGE);
    const pack = path.join(work, "page.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    const vellium = await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    });
    drivers.push(vellium);
    const chromium = await ChromiumDriver.launch({ distDir: work });
    drivers.push(chromium);
    const differences = [];
    for (const each of cases) {
      const [actual, expected] = await Promise.all([trace(vellium, each), trace(chromium, each)]);
      if (!events) for (const each of [...actual, ...expected]) delete each.log;
      try { assert.deepEqual(actual, expected); }
      catch (error) { differences.push(`${JSON.stringify(each)}\n${error.message}`); }
    }
    assert.equal(differences.length, 0, differences.join("\n\n"));
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
}
