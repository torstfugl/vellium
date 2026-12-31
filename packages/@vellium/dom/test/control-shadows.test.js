// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";
import { Opcode, RECORD_BYTES } from "@vellium/dom/journal";
import { journalFor } from "../dist/document.js";

/** A repeatable source of numbers below `limit`. */
function numbers(seed) {
  let state = seed;
  return limit => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return (state >>> 8) % limit;
  };
}

/** What the engine gets: the records, and what each slot has in the end, however often it was filled. */
function sent(document) {
  const batch = new DataView(journalFor(document).snapshot());
  const records = [];
  const slots = new Map();
  for (let at = 16; at < 16 + batch.getUint32(0, true); at += RECORD_BYTES) {
    const [a, b, c] = [4, 8, 12].map(offset => batch.getUint32(at + offset, true));
    if (batch.getUint8(at) !== Opcode.AssignSlot) records.push([batch.getUint8(at), a, b, c]);
    else if (b === 0) slots.set(a, []);
    else slots.set(a, [...slots.get(a) ?? [], b]);
  }
  return { records, slots };
}

const names = ["details", "summary", "summary", "progress", "input", "slot", "div", "p"];

/** Random edits in a page with elements that have hidden shadow trees. */
function edits(seed) {
  const document = installDOM({});
  const next = numbers(seed);
  const { body } = document;
  const make = () => {
    if (next(6) === 0) return document.createTextNode(`text ${next(100)}`);
    const element = document.createElement(names[next(names.length)]);
    if (element.localName === "input" && next(2) === 0) element.type = ["range", "date", "time", "color", "file"][next(5)];
    if (element.localName === "slot" && next(2) === 0) element.name = "summary";
    if (next(3) === 0) element.append?.(document.createElement(names[next(names.length)]), "text");
    return element;
  };
  body.append(document.createElement("details"), make(), make());
  const log = [];
  for (let step = 0; step < 60; step++) {
    const all = [body, ...body.getElementsByTagName("*")];
    const pick = () => all[next(all.length)];
    const parent = pick();
    const child = parent.childNodes[next(parent.childNodes.length + 1)] ?? null;
    const kind = next(8);
    if (kind === 0) pick().toggleAttribute("open");
    else if (kind === 1 && parent !== body) parent.remove();
    else if (kind === 2) parent.append(pick().cloneNode(true));
    else if (kind === 3) {
      const fragment = document.createDocumentFragment();
      fragment.append(make(), make(), make());
      parent.insertBefore(fragment, child);
    } else if (kind === 4 && child !== null) parent.replaceChild(make(), child);
    else if (kind === 5) {
      const moved = pick();
      if (!moved.contains(parent) && moved !== child) parent.insertBefore(moved, child);
    } else if (kind === 6 && next(4) === 0) parent.textContent = "new";
    else parent.insertBefore(make(), child);
    log.push(body.outerHTML);
  }
  return { log, sent: sent(document) };
}

test("the hidden shadow trees of controls get the same slots with and without a shadow root of the page", () => {
  // VELLIUM_CONTROL_SEEDS=1000..2000 runs others.
  const [first, end] = (process.env.VELLIUM_CONTROL_SEEDS ?? "1..41").split("..").map(Number);
  const seeds = Array.from({ length: end - first }, (_, index) => first + index);
  const without = seeds.map(edits);
  // From now on every edit in this realm looks for slots.
  installDOM({}).createElement("div").attachShadow({ mode: "open" });
  for (const [index, seed] of seeds.entries()) {
    const { log, sent } = edits(seed);
    assert.deepEqual(without[index].log, log, `seed ${seed}`);
    assert.deepEqual(without[index].sent, sent, `what the engine gets for seed ${seed}`);
  }
});
