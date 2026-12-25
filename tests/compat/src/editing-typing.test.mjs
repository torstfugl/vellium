// SPDX-License-Identifier: MIT
// Typing, deletion, Enter, editing commands and IME composition in editing
// hosts: the markup, caret and events must match Chromium's.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const host = (html, attributes = "contenteditable") => `<div id=h ${attributes}>${html}</div>`;
const preserved = html => host(html, 'contenteditable style="white-space:pre-wrap"');
const plaintext = html => host(html, "contenteditable=plaintext-only");
const island = "<span contenteditable=false>@m</span>";
const compose = (text, caret) => ({ compose: text, caret });
const commit = text => ({ commit: text });
const command = (name, value = "") => ({ command: name, value });
const family = "\u{1f468}‍\u{1f469}‍\u{1f467}";

// The markup marks the caret with |, or the selection with [ and ].
const cases = [
  // Layout decides these: lines, words, and what stands beyond a block's edge.
  [host("<p>ab</p><p>|cd</p>"), "Backspace"],
  [host("<p>ab|</p><p>cd</p>"), "Delete"],
  [host("<p>a</p>\n<p>|b</p>"), "Backspace"],
  [host("<p>a|</p>\n<p>b</p>"), "Delete"],
  [host("<p>a</p><p>|<br></p>"), "Backspace"],
  [host("<p>|<br></p><p>a</p>"), "Delete"],
  [host("<p>ab</p><p>|<br></p><p>cd</p>"), "Delete"],
  [host("<p>a</p><p>b|</p>"), "Enter", "Enter", "Backspace"],
  [host("<p>|<br></p>"), "Backspace"],
  [host("<p>|<br></p><p>a</p>"), "Backspace"],
  [host("|abc"), "Backspace"],
  [host("abc|"), "Delete"],
  [host("<ul><li>a</li><li>|b</li></ul>"), "Backspace"],
  [host("<p>z</p><ul><li>|a</li></ul>"), "Backspace"],
  [host("<ul><li>a<ul><li>|b</li></ul></li></ul>"), "Backspace"],
  [host("<ul><li><p>a</p></li><li><p>|b</p></li></ul>"), "Backspace"],
  [host("one two|"), "ctrl+Backspace"],
  [host("|one two"), "ctrl+Delete"],
  [host("one, two|"), "ctrl+Backspace"],
  [host("<p>one</p><p>|two</p>"), "ctrl+Backspace"],
  [host("<p>one|</p><p>two</p>"), "ctrl+Delete"],
  // White space as the style has it.
  [preserved("<p>a|</p>"), " ", " "],
  [preserved("<p>ab|</p>"), "shift+Enter"],
  [preserved("<p>a\nb|</p>"), "Backspace"],
  [preserved("<p>a| b</p>"), "Enter"],
  [preserved("a| b"), "Enter"],
  [plaintext("ab|cd"), "Enter", "x"],
  [host("ab|"), " ", "c"],
  [host("<pre>a|b</pre>"), "Enter"],
  // Text nodes, marks, islands and replaced content.
  [host("<p>|<br></p>"), "x"],
  [host("<p>a<b>|bo</b></p>"), "x"],
  [host("<p><b>bo</b>|</p>"), "x"],
  [host("<p>a<b>[b]</b>c</p>"), "x"],
  [host("<p>a[b</p><p>c]d</p>"), "x"],
  [host(`<p>a${island}|b</p>`), "x"],
  [host(`<p>a${island}|b</p>`), "Backspace"],
  [host(`<p>a|${island}b</p>`), "Delete"],
  [host(`<p>${island}|<br></p>`), "x"],
  [host("<p>a<br>b|</p>"), "Backspace", "Backspace"],
  [host("<p><a href=x>b|</a></p>"), "x"],
  // Clusters.
  [host(`a${family}|b`), "Backspace"],
  [host(`a|${family}b`), "Delete"],
  [host("é̂|b"), "Backspace"],
  [host("|क्षिb"), "Delete"],
  [host("क्षि|"), "Backspace"],
  // Lines.
  [host("<p>ab|cd</p>"), "Enter"],
  [host("<h1>ab|</h1>"), "Enter"],
  [host("ab|cd"), "Enter"],
  [host("<ul><li>a</li><li>|<br></li></ul>"), "Enter"],
  [host("<p>ab|</p>"), "shift+Enter", "x"],
  // Commands.
  [host("a[b]c"), command("insertText", "xy")],
  [host("a[b]c"), command("delete")],
  [host("<p>ab|</p><p>c</p>"), command("forwardDelete")],
  // Composition.
  [host("a|b"), compose("に"), compose("にほ"), commit("日本")],
  [host("a|b"), compose("に"), compose("にほ", 1), commit("にほ")],
  [host("a[x]b"), compose("に"), commit("に")],
  [host("<p>a[b</p><p>c]d</p>"), compose("に"), commit("に")],
  [host("<p>a<b>[b]</b>c</p>"), compose("に"), commit("に")],
  [host("<p>|<br></p>"), compose("n"), compose("ni"), commit("に")],
  [host("<p>|<br></p>"), compose("n"), compose("")],
  [host("a|b"), compose("´"), commit("é")],
  [host("<p>a<b>b</b>|c</p>"), compose("に"), commit("に")],
  [plaintext("a|b"), compose("に"), commit("に")],
  [host("a|b"), commit(family)],
  // Undo and redo.
  [host("a|b"), "x", "y", "ctrl+z", "ctrl+y", "ctrl+z", "ctrl+shift+z"],
  [plaintext("a|b"), "x", "Enter", "y", "ctrl+z", "ctrl+z", "ctrl+y"],
  [host("a|b"), "x", "y", "Backspace", "ctrl+z", "ctrl+z"],
  [host("abc|"), "Backspace", "Backspace", "x", "ctrl+z"],
  [host("a|b"), "x", "ArrowLeft", "y", "ctrl+z", "ctrl+z", "ctrl+y", "ctrl+y"],
  [host("<p>a[b</p><p>c]d</p>"), "x", "ctrl+z", "ctrl+y"],
  [host("a|b"), "x", "ctrl+z", "y", "ctrl+y"],
  // Backspace after something else is a step of its own, which typing then joins.
  [host("abc|def"), "x", "Delete", "ctrl+z"],
  [host("abc|def"), "Delete", "Backspace", "ctrl+z", "ctrl+z"],
  [host("abc|def"), "Backspace", "Delete", "x", "ctrl+z"],
  [host("abc|def"), "x", "Backspace", "y", "ctrl+z", "ctrl+z"],
  [host("one two|"), "Backspace", "ctrl+Backspace", "ctrl+z", "ctrl+z"],
  // So does a key that moves the caret, and End also where it does not.
  [host("abc|def"), "x", "ArrowLeft", "ArrowRight", "y", "ctrl+z"],
  [host("abc|"), "x", "ArrowRight", "y", "ctrl+z"],
  [host("abc|"), "x", "End", "y", "ctrl+z"],
];

// Three clicks select up to the next line, which a composition leaves alone.
// The target range of its events ends elsewhere in Chromium.
const lines = [
  [host("<p>[ab</p><p>]cd</p>"), compose("に"), commit("に")],
  [host("<p>[ab</p><p>]cd</p>"), compose("に"), compose("")],
  [host("<p>[ab</p><ul><li>]cd</li></ul>"), compose("に"), commit("に")],
];

const setup = markup => `(() => {
  document.body.innerHTML = ${JSON.stringify(markup)};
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
  const root = document.getElementById("h");
  walk(root);
  root.focus();
  if (marks["|"]) getSelection().collapse(...marks["|"]);
  else getSelection().setBaseAndExtent(...marks["["], ...marks["]"]);
  globalThis.log ??= [];
  globalThis.where = (node, offset) => {
    const steps = [];
    for (let at = node; at !== document.getElementById("h"); at = at.parentNode) steps.unshift([...at.parentNode.childNodes].indexOf(at));
    return steps.join("/") + ":" + offset;
  };
  if (!globalThis.watching) {
    watching = true;
    for (const type of ["keydown", "keypress", "beforeinput", "input", "compositionstart", "compositionupdate", "compositionend"]) {
      document.addEventListener(type, event => log.push([type, event.target.nodeName, event.inputType ?? event.key ?? "", event.data ?? null,
        event.isComposing ?? null, event.cancelable,
        (event.getTargetRanges?.() ?? []).map(range => where(range.startContainer, range.startOffset) + "~" + where(range.endContainer, range.endOffset))]), true);
    }
  }
  log.length = 0;
})()`;
const edited = `(() => {
  const { anchorNode, anchorOffset, focusNode, focusOffset } = getSelection();
  return { html: document.getElementById("h").innerHTML, anchor: where(anchorNode, anchorOffset), focus: where(focusNode, focusOffset),
    log: log.filter(([type, , key]) => type !== "keydown" || !["Control", "Shift"].includes(key)) };
})()`;

async function run(driver, [markup, ...steps]) {
  await driver.eval(setup(markup));
  await driver.waitForIdle(2);
  for (const step of steps) {
    if (step.compose !== undefined) await driver.compose(step.compose, step.caret);
    else if (step.commit !== undefined) await driver.commit(step.commit);
    else if (step.command !== undefined) {
      await driver.eval(`document.execCommand(${JSON.stringify(step.command)}, false, ${JSON.stringify(step.value)})`);
    } else {
      const modifiers = step.split("+");
      await driver.press(modifiers.pop(), Object.fromEntries(modifiers.map(modifier => [modifier, true])));
    }
    await driver.waitForIdle(1);
  }
  return driver.eval(edited);
}

test("edits in editing hosts match Chromium", {
  // Word deletion takes another modifier on macOS.
  skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform === "darwin", timeout: 180_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "editing-typing-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html");
    fs.writeFileSync(page, "<!doctype html><meta charset=utf-8><body></body>");
    const pack = path.join(work, "blank.velpak");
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
    for (const entry of [...cases, ...lines]) {
      const [actual, expected] = [await run(vellium, entry), await run(chromium, entry)];
      if (lines.includes(entry)) delete actual.log, delete expected.log;
      try { assert.deepEqual(actual, expected); }
      catch (error) { differences.push(`${JSON.stringify(entry)}\n${error.message}`); }
    }
    assert.equal(differences.length, 0, differences.join("\n\n"));
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
