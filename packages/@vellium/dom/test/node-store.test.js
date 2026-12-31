// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import v8 from "node:v8";
import vm from "node:vm";
import { bootstrapDocument, installDocumentBindings, installDOM } from "@vellium/dom";
import { Journal, Opcode, RECORD_BYTES } from "@vellium/dom/journal";
import { nodeById, nodeId } from "../dist/document.js";

v8.setFlagsFromString("--expose-gc");
const gc = vm.runInNewContext("gc");

/** A repeatable source of numbers below `limit`. */
function numbers(seed) {
  let state = seed;
  return limit => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return (state >>> 8) % limit;
  };
}

/** The tree that an engine would have after the journal it was sent. */
class Mirror {
  nodes = new Map([[1, { children: [], parent: 0 }]]);
  slots = new Set([1]);

  get(id) {
    const node = this.nodes.get(id);
    assert.ok(node, `the engine does not know node ${id}`);
    return node;
  }

  unlink(id) {
    const node = this.get(id);
    if (node.parent === 0) return;
    const { children } = this.get(node.parent);
    children.splice(children.indexOf(id), 1);
    node.parent = 0;
  }

  create(id, parent = 0) {
    assert.ok(!this.slots.has(id & 0xffffff), `the slot of ${id} is in use`);
    this.slots.add(id & 0xffffff);
    this.nodes.set(id, { children: [], parent });
  }

  apply(buffer, length) {
    const view = new DataView(buffer, 0, length);
    const bytes = view.getUint32(0, true);
    for (let at = 16; at < 16 + bytes; at += RECORD_BYTES) {
      const [a, b, c] = [4, 8, 12].map(offset => view.getUint32(at + offset, true));
      switch (view.getUint8(at)) {
        case Opcode.CreateElement:
        case Opcode.CreateText:
        case Opcode.CreateNode: this.create(a); break;
        case Opcode.AttachShadow:
          this.create(a);
          this.get(b).shadow = a;
          break;
        case Opcode.Insert: {
          this.unlink(b);
          const { children } = this.get(a);
          children.splice(c === 0 ? children.length : children.indexOf(c), 0, b);
          this.get(b).parent = a;
          break;
        }
        case Opcode.Remove:
          assert.equal(this.get(b).parent, a);
          this.unlink(b);
          break;
        case Opcode.Release: {
          this.unlink(a);
          for (const child of this.get(a).children) this.get(child).parent = 0;
          this.nodes.delete(a);
          this.slots.delete(a & 0xffffff);
          break;
        }
        default: break;
      }
    }
    return bytes / RECORD_BYTES;
  }
}

function setup() {
  const mirror = new Mirror();
  const journal = new Journal((buffer, length) => mirror.apply(buffer, length));
  return { mirror, journal, document: bootstrapDocument(journal, 1, 0, []) };
}

/** Collects garbage until the engine has as many nodes as it should, or gives up. */
async function collect(journal, mirror, size) {
  for (let turn = 0; turn < 20; turn++) {
    await new Promise(resolve => setTimeout(resolve, 0));
    gc();
    await new Promise(resolve => setTimeout(resolve, 1));
    journal.flush();
    if (mirror.nodes.size === size) return;
  }
}

/** Every node of the trees that some nodes are in, with the contents of templates. */
function reachable(document, held) {
  const found = new Set();
  const visit = node => {
    if (found.has(node)) return;
    found.add(node);
    for (const child of node.childNodes) visit(child);
    if (node.shadowRoot) visit(node.shadowRoot);
    if (node.content) visit(node.content);
    if (node.host) visit(node.host);
    if (node.parentNode) visit(node.parentNode);
  };
  visit(document);
  for (const node of held) visit(node);
  return found;
}

test("the engine keeps the nodes that script can reach and gets to release all others", async () => {
  // VELLIUM_NODE_SEEDS=1000..2000 runs others.
  const [first, end] = (process.env.VELLIUM_NODE_SEEDS ?? "1..13").split("..").map(Number);
  for (let seed = first; seed < end; seed++) {
    const next = numbers(seed);
    const { mirror, journal, document } = setup();
    const root = document.appendChild(document.createElement("html"));
    let held = [root];
    const pick = () => held[next(held.length)];
    const make = depth => {
      const kind = next(8);
      if (kind === 0) return document.createTextNode("text");
      const node = document.createElement(["div", "p", "template", "form"][next(4)]);
      if (kind === 1 && node.localName === "div") node.attachShadow({ mode: "open" }).appendChild(document.createElement("b"));
      if (depth > 0) for (let count = next(4); count > 0; count--) (node.content ?? node).appendChild(make(depth - 1));
      return node;
    };
    // A function of its own, as a suspended one can keep what its variables last held.
    const edit = () => {
      for (let step = 0; step < 12; step++) {
        const parent = pick();
        const child = next(2) === 0 ? pick() : make(2);
        switch (next(9)) {
          case 0: child.parentNode?.removeChild(child); break;
          case 1: parent.textContent = "new"; break;
          case 2: held.push(parent.cloneNode(true)); break;
          case 3: {
            const fragment = document.createDocumentFragment();
            fragment.append(make(1), make(0));
            if (parent.nodeType === 1) parent.append(fragment);
            held.push(fragment);
            break;
          }
          case 4: if (parent.firstChild && parent.nodeType === 1) parent.replaceChild(make(1), parent.lastChild); break;
          // Any node of a tree keeps all of it.
          case 5: for (let node = child; node; node = node.firstChild) held.push(node); break;
          default:
            if (parent.nodeType !== 1 || child.nodeType === 11 || child.contains(parent)) break;
            try {
              parent.insertBefore(child, parent.childNodes[next(3)] ?? null);
            } catch (error) {
              assert.equal(error.name, "HierarchyRequestError");
            }
        }
        held.push(child);
      }
    };
    const check = () => {
      for (const node of reachable(document, held)) {
        const id = nodeId(node);
        assert.deepEqual(mirror.get(id).children, [...node.childNodes].map(nodeId), `seed ${seed}`);
        if (next(3) === 0) assert.equal(nodeById(journal, id), node);
      }
    };
    for (let round = 0; round < 6; round++) {
      for (let part = 0; part < 3; part++) {
        edit();
        // Trees that no document has go to sleep when the task ends.
        await new Promise(resolve => setTimeout(resolve, 0));
      }
      held = [root, ...held.filter(() => next(5) === 0)];
      const { size } = reachable(document, held);
      await collect(journal, mirror, size);
      assert.equal(mirror.nodes.size, size, `seed ${seed}, round ${round}`);
      check();
    }
  }
});

test("an id that was given back finds nothing, also when its slot has a new node", async () => {
  const { mirror, journal, document } = setup();
  const old = (() => nodeId(document.createElement("p")))();
  await collect(journal, mirror, 1);
  assert.equal(nodeById(journal, old), undefined);
  const fresh = document.createElement("p");
  assert.equal(nodeId(fresh) & 0xffffff, old & 0xffffff);
  assert.equal(nodeById(journal, old), undefined);
  assert.equal(nodeById(journal, nodeId(fresh)), fresh);
});

test("a tree waits for an idle period when it has more nodes than a task may look at", async () => {
  const { mirror, journal, document } = setup();
  const idle = [];
  journal.nodes.whenIdle = callback => idle.push(callback);
  let list = document.createElement("ul");
  for (let count = 0; count < 20_000; count++) list.appendChild(document.createElement("li"));
  await null;
  await null;
  assert.equal(idle.length, 1);
  assert.equal(nodeById(journal, nodeId(list.lastChild)), list.lastChild);
  list = null;
  journal.flush();
  assert.equal(mirror.nodes.size, 20_002);
  for (let turn = 0; turn < 100 && mirror.nodes.size > 1; turn++) {
    const before = mirror.nodes.size;
    idle.shift()?.();
    assert.ok(before - mirror.nodes.size <= 1024);
    await new Promise(resolve => setTimeout(resolve, 0));
    gc();
    await new Promise(resolve => setTimeout(resolve, 0));
  }
  assert.equal(mirror.nodes.size, 1);
});

test("only an event target takes listeners", () => {
  const { document } = setup();
  const { addEventListener, removeEventListener } = document;
  const listener = () => {};
  for (const target of [{}, Object.create(document)]) {
    assert.throws(() => addEventListener.call(target, "click", listener), TypeError);
    assert.throws(() => removeEventListener.call(target, "click", listener), TypeError);
  }
  removeEventListener.call(document.createElement("p"), "click", listener);
});

test("what a detached element gets by innerHTML after its task goes with it", async () => {
  const { mirror, journal, document } = setup();
  const window = {};
  installDOM(window, document);
  installDocumentBindings(window, document, { parseFragment: () => [1, 1, "b", 0, 1, 3, "text"] });
  const before = mirror.nodes.size;
  await (async () => {
    const element = document.createElement("p");
    await new Promise(resolve => setTimeout(resolve, 0));
    element.innerHTML = "<b>text</b>";
    journal.flush();
    assert.equal(mirror.nodes.size, before + 3);
  })();
  await collect(journal, mirror, before);
  assert.equal(mirror.nodes.size, before);
});
