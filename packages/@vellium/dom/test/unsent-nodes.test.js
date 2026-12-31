// SPDX-License-Identifier: MIT
// Plain nodes that script makes stay unknown to the engine until they go into a
// tree that it knows, or until something asks it about them.

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installDocumentBindings, installDOM } from "@vellium/dom";
import { Journal, Opcode, RECORD_BYTES } from "@vellium/dom/journal";
import { inOrder } from "./fixtures/fragment.js";
import { journalFor, mutate, nodeId, nodeState } from "../dist/document.js";

const HTML = "http://www.w3.org/1999/xhtml";
const NO_STRING = 0xffff_ffff;

/** The nodes that an engine has after the journal it was sent. */
class Engine {
  nodes = new Map();
  atoms = new Map();
  records = 0;

  get(id) {
    const node = this.nodes.get(id);
    assert.ok(node, `the engine does not know node ${id}`);
    return node;
  }

  create(id, node) {
    assert.ok(id !== 0 && !this.nodes.has(id), `node ${id} is made twice or has no id`);
    this.nodes.set(id, { parent: null, children: [], attrs: new Map(), ...node });
  }

  unlink(child) {
    if (child.parent !== null) child.parent.children.splice(child.parent.children.indexOf(child), 1);
    child.parent = null;
  }

  apply(buffer, length) {
    const view = new DataView(buffer, 0, length);
    const [bytes, count] = [view.getUint32(0, true), view.getUint32(4, true)];
    const offsets = 16 + bytes, start = offsets + (count + 1) * 4;
    const string = index => {
      const [from, to] = [index, index + 1].map(at => view.getUint32(offsets + at * 4, true));
      return String.fromCharCode(...new Uint16Array(buffer, start + from * 2, to - from));
    };
    for (let at = 16; at < 16 + bytes; at += RECORD_BYTES) {
      this.records++;
      const flags = view.getUint8(at + 1);
      const [a, b, c] = [4, 8, 12].map(offset => view.getUint32(at + offset, true));
      switch (view.getUint8(at)) {
        case Opcode.DefineAtom: this.atoms.set(a, string(b)); break;
        case Opcode.CreateElement: this.create(a, { name: this.atoms.get(b) }); break;
        case Opcode.CreateText: this.create(a, { name: "#text", text: string(b) }); break;
        case Opcode.CreateNode: this.create(a, { name: b === 8 ? "#comment" : "#document-fragment", template: b === 11 && c !== NO_STRING }); break;
        case Opcode.AttachShadow: {
          this.create(a, { name: "#shadow" });
          assert.equal(this.get(b).shadow, undefined);
          this.get(b).shadow = this.get(a);
          break;
        }
        case Opcode.Insert: {
          const [parent, child] = [this.get(a), this.get(b)];
          assert.equal(child.parent, null, "a node is taken out before it goes elsewhere");
          parent.children.splice(c === 0 ? parent.children.length : parent.children.indexOf(this.get(c)), 0, child);
          child.parent = parent;
          break;
        }
        case Opcode.Remove:
          assert.equal(this.get(b).parent, this.get(a));
          this.unlink(this.get(b));
          break;
        case Opcode.SetText: this.get(a).text = string(b); break;
        case Opcode.SetAttr:
          if (this.atoms.get(b) === "style") this.get(a).color = /color: (\w+);/.exec(string(c))?.[1] ?? "";
          else this.get(a).attrs.set(this.atoms.get(b), string(c));
          break;
        case Opcode.SetStyle:
          assert.equal(this.atoms.get(b), "color");
          this.get(a).color = string(c);
          break;
        case Opcode.RemoveAttr: this.get(a).attrs.delete(this.atoms.get(b)); break;
        case Opcode.Listeners: if (a !== 0) this.get(a).listeners = b; break;
        default: break;
      }
    }
    return bytes / RECORD_BYTES;
  }
}

function setup() {
  const engine = new Engine();
  engine.create(1, { name: "#document" });
  const journal = new Journal((buffer, length) => engine.apply(buffer, length));
  const global = {};
  const document = installDOM(global, bootstrapDocument(journal, 1, 0, []));
  installDocumentBindings(global, document, {
    query: () => null,
    parseFragment: html => inOrder([
      { kind: "element", namespace: HTML, localName: "p", prefix: null, attrs: [{ namespace: null, localName: "title", prefix: null, value: html }],
        children: [{ kind: "text", value: html }, { kind: "element", namespace: HTML, localName: "b", prefix: null, attrs: [], children: [] }] },
      { kind: "text", value: "after" },
    ]),
  });
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  return { engine, journal, global, document, body };
}

/** Compares a tree with the engine's, or checks that the engine knows none of it. */
function compare(node, engine, sent, seen) {
  const state = nodeState(node);
  assert.equal(state.id !== 0, sent, `${node.nodeName} ${sent ? "is" : "is not"} in a tree that the engine knows`);
  const own = sent ? engine.get(state.id) : null;
  if (own !== null) {
    seen.add(own);
    if (node.nodeType === 1) {
      assert.equal(own.name, node.localName);
      assert.equal(own.color ?? "", node.style.color);
      const attributes = [...node.attributes].map(({ name, value }) => [name, value]).filter(([name]) => name !== "style");
      assert.deepEqual([...own.attrs].filter(([name]) => !name.startsWith("-vellium-")).sort(), attributes.sort());
    } else if (node.nodeType === 3) assert.equal(own.text, node.data);
    assert.deepEqual(own.children, [...node.childNodes].map(child => engine.get(nodeState(child).id)));
  }
  for (const child of node.childNodes) compare(child, engine, sent, seen);
  if (state.shadow !== undefined) {
    if (sent) assert.equal(own.shadow, engine.get(nodeState(state.shadow).id));
    compare(state.shadow, engine, sent, seen);
  }
}

function numbers(seed) {
  let state = seed;
  return limit => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return (state >>> 8) % limit;
  };
}

const plain = ["div", "p", "span", "b", "li", "img"];
const names = [...plain, "input", "select", "option", "x-own", "style", "template"];

// A select or shadow root in any page turns the short ways to insert off, so the plain pages go first.
for (const kinds of [plain, names]) test(`the engine knows a tree of ${kinds.length} kinds as a whole and as it is, or not at all`, () => {
  // VELLIUM_UNSENT_SEEDS=1000..2000 runs others.
  const [first, end] = (process.env.VELLIUM_UNSENT_SEEDS ?? "1..121").split("..").map(Number);
  let unsent = 0;
  for (let seed = first; seed < end; seed++) {
    const { engine, journal, global, document, body } = setup();
    const next = numbers(seed);
    const nodes = [body];
    const pick = () => nodes[next(nodes.length)];
    if (seed % 3 === 0) new global.MutationObserver(() => {}).observe(body, { childList: true, subtree: true });
    const make = () => {
      const kind = next(8);
      const node = kind === 0 ? document.createDocumentFragment() : kind < 3 ? document.createTextNode(`text ${next(100)}`) :
        document.createElement(kinds[next(kinds.length)]);
      nodes.push(node);
      return node;
    };
    for (let step = 0; step < 150; step++) {
      const kind = next(20);
      const node = pick();
      try {
        if (kind < 3) make();
        else if (kind < 8) node.appendChild(next(3) === 0 ? pick() : make());
        else if (kind === 8) node.insertBefore(next(2) === 0 ? pick() : make(), node.childNodes[next(node.childNodes.length + 1)] ?? null);
        else if (kind === 9) node.replaceChild(next(2) === 0 ? pick() : make(), node.childNodes[next(node.childNodes.length)]);
        else if (kind === 10) mutate(node, [pick()], node.childNodes[next(node.childNodes.length + 1)] ?? null);
        else if (kind === 11) node.remove();
        else if (kind === 12) node.textContent = `new ${step}`;
        else if (kind === 13) node.setAttribute(["class", "id", "title", "contenteditable"][next(4)], ["a", "b", "true"][next(3)]);
        else if (kind === 14) node.removeAttribute(["class", "id"][next(2)]);
        else if (kind === 15) node.style.color = ["red", "blue", ""][next(3)];
        else if (kind === 16 && next(2) === 0) node.insertAdjacentHTML?.(["beforebegin", "afterbegin", "beforeend", "afterend"][next(4)], "beside");
        else if (kind === 16) nodes.push(node.cloneNode(next(2) === 0));
        else if (kind === 17 && kinds === names && next(3) === 0) nodes.push(node.attachShadow({ mode: "open" }));
        else if (kind === 18) node.addEventListener("click", () => {});
        else if (kind === 16 + next(2) * 3 && next(3) === 0) node[next(2) === 0 ? "innerHTML" : "outerHTML"] = `parsed ${step}`;
        else if (kind === 19 && next(3) === 0) assert.equal(nodeId(node), nodeState(node).id);
        else if (kind === 19) node.append?.(pick(), "more", pick());
      } catch (error) {
        const allowed = ["HierarchyRequestError", "NotFoundError", "NotSupportedError", "NoModificationAllowedError"];
        assert.ok(error instanceof TypeError || allowed.includes(error.name), `seed ${seed}: ${error.stack}`);
      }
      if (step % 10 !== 0) continue;
      journal.flush();
      const roots = new Set(nodes.map(node => {
        let root = node;
        while (nodeState(root).parent !== null || nodeState(root).host !== undefined) root = nodeState(root).parent ?? nodeState(root).host;
        return root;
      }));
      const seen = new Set();
      try {
        for (const root of roots) {
          const sent = nodeState(root).id !== 0;
          if (root !== document && !nodeState(root).templateContent) compare(root, engine, sent, seen);
          if (!sent) unsent++;
        }
        compare(body, engine, true, seen);
      } catch (error) {
        error.message = `seed ${seed}, step ${step}: ${error.message}`;
        throw error;
      }
    }
  }
  assert.ok(unsent > end - first, "the pages have trees that the engine does not know");
});

test("a tree that only script reads never reaches the engine", () => {
  const { engine, journal, document, body } = setup();
  journal.flush();
  const before = engine.records;
  const holder = document.createElement("div");
  const fragment = document.createDocumentFragment();
  for (let index = 0; index < 100; index++) {
    const block = document.createElement("p");
    block.setAttribute("data-id", `b${index}`);
    block.style.color = "red";
    block.append("text ", document.createElement("strong"));
    block.lastChild.textContent = "bold";
    fragment.appendChild(block);
  }
  holder.appendChild(fragment.cloneNode(true));
  holder.append(fragment);
  assert.equal(holder.childNodes.length, 200);
  assert.ok(holder.innerHTML.startsWith('<p data-id="b0" style="color: red;">text <strong>bold</strong></p>'));
  journal.flush();
  assert.equal(engine.records, before);
  body.append(holder);
  journal.flush();
  compare(body, engine, true, new Set());
});

test("what a question to the engine is about is sent before the question", () => {
  const { engine, journal, document } = setup();
  const outer = document.createElement("div");
  const inner = outer.appendChild(document.createElement("p"));
  outer.append("after");
  journal.flush();
  assert.equal(nodeState(inner).id, 0);
  const id = nodeId(inner);
  journalFor(document).flush();
  assert.equal(engine.get(id).parent, engine.get(nodeState(outer).id));
  compare(outer, engine, true, new Set());
});
