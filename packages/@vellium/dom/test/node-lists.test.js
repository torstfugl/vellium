// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";

import { createDocument } from "../dist/document.js";
import { Journal } from "../dist/journal.js";

const RECORD_BYTES = 16;

function newDocument() {
  return createDocument(new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES));
}

test("siblings and positions follow every change to a child list", () => {
  const document = newDocument();
  const parents = [document.createElement("div"), document.createElement("div")];
  let seed = 11;
  const below = limit => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) % limit;
  const model = [[], []];
  for (let step = 0; step < 3000; step++) {
    const side = below(2);
    const list = model[side];
    if (below(3) !== 0 || list.length === 0) {
      const from = model[below(2)];
      const node = below(3) === 0 && from.length !== 0 ? from[below(from.length)] : document.createElement("p");
      const before = below(4) === 0 ? null : list[below(list.length + 1)] ?? null;
      if (node === before) continue;
      for (const other of model) if (other.includes(node)) other.splice(other.indexOf(node), 1);
      list.splice(before === null ? list.length : list.indexOf(before), 0, node);
      parents[side].insertBefore(node, before);
    } else {
      list.splice(list.indexOf(list[below(list.length)]), 1)[0].remove();
    }
    if (list.length < 2) continue;
    const at = below(list.length);
    const other = below(list.length);
    assert.equal(list[at].nextSibling, list[at + 1] ?? null);
    assert.equal(list[at].previousSibling, list[at - 1] ?? null);
    const position = at === other ? 0 : at < other ? 4 : 2;
    assert.equal(list[at].compareDocumentPosition(list[other]), position);
    if (step % 50 === 0) {
      const walked = [];
      for (let node = parents[side].firstChild; node !== null; node = node.nextSibling) walked.push(node);
      assert.deepEqual(walked, list);
    }
  }
});

test("a walk over siblings does not search the child list for each of them", () => {
  const document = newDocument();
  const parent = document.createElement("div");
  for (let count = 0; count < 500; count++) parent.append(document.createElement("p"));
  parent.insertBefore(document.createElement("h1"), parent.childNodes[100]);
  const { indexOf } = Array.prototype;
  let searches = 0;
  Array.prototype.indexOf = function (...args) { searches++; return indexOf.apply(this, args); };
  try {
    for (let node = parent.childNodes[50]; node !== null; node = node.nextSibling);
    for (let node = parent.lastChild; node !== null; node = node.previousSibling);
  } finally {
    Array.prototype.indexOf = indexOf;
  }
  assert.ok(searches <= 2, `${searches} searches`);
});

test("getters refuse what is not a node", () => {
  const document = newDocument();
  let holder = document.createElement("p");
  while (!Object.hasOwn(holder, "nodeType")) holder = Object.getPrototypeOf(holder);
  const { get } = Object.getOwnPropertyDescriptor(holder, "nodeType");
  for (const value of [{}, null, 1, Object.create(document.createElement("p"))]) assert.throws(() => get.call(value), TypeError);
  const element = document.createElement("p");
  assert.throws(() => element.contains({}), TypeError);
  assert.equal(Object.getOwnPropertySymbols(element).length, 0);
});
