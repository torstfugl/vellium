// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import v8 from "node:v8";
import vm from "node:vm";
import { bootstrapDocument, installDocumentBindings, installDOM } from "@vellium/dom";
import { Journal } from "@vellium/dom/journal";
import { keepFrameTree, nodeById, nodeId, retireFrameDocument } from "../dist/document.js";
import { Engine } from "./fixtures/engine.js";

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

function setup(fewest) {
  const engine = new Engine(fewest);
  const journal = new Journal((buffer, length) => engine.apply(buffer, length));
  const document = bootstrapDocument(journal, 1, 0, []);
  const window = {};
  installDOM(window, document);
  installDocumentBindings(window, document, engine.bindings);
  const root = document.appendChild(document.createElement("html"));
  root.append(document.createElement("head"), document.createElement("body"));
  return { engine, journal, document, window, body: document.body };
}

/** Long enough for the engine to make the nodes. */
const LONG = "l".repeat(512);
const html = `<section title="${LONG}"><p id="one" class="a b">One <b>bold <i>both</i></b><!--note--></p><p>Two</p></section>`;

test("the nodes of long HTML are the engine's until something asks for them", () => {
  const { engine, journal, document, body } = setup(1);
  body.innerHTML = html;
  const section = body.firstChild;
  assert.equal(section.getAttribute("title"), LONG);
  assert.equal(engine.made, 10);
  journal.flush();
  const [first] = engine.get(nodeId(section)).children;
  const bold = engine.nodes.entries().find(([, node]) => node.name === "b")[0];
  const found = nodeById(journal, bold);
  assert.equal(found.outerHTML, "<b>bold <i>both</i></b>");
  assert.equal(found.parentNode, section.firstChild);
  assert.equal(nodeById(journal, first), section.firstChild);
  assert.equal(found.ownerDocument, document);
  assert.equal(section.firstChild.childNodes.length, 3);
  assert.equal(section.firstChild.className, "a b");
  assert.equal(section.firstChild.lastChild.nodeType, 8);
  assert.equal(body.innerHTML, html);
  assert.equal(found, section.querySelector?.("b") ?? section.firstChild.childNodes[1]);
});

test("nodes that do more than exist get their objects at once", () => {
  const { engine, body, document } = setup(1);
  body.innerHTML = `<div title="${LONG}"><p>plain <b>text</b></p><p><input id="field" value="v"><i>italic</i></p><p contenteditable="true"><u>line</u></p></div>`;
  // The paragraph without a field, the text in the others, and what is around it.
  assert.equal(engine.made, 8);
  const input = document.getElementById("field");
  assert.equal(input.value, "v");
  assert.equal(input.nextSibling.outerHTML, "<i>italic</i>");
  assert.equal(body.firstChild.lastChild.isContentEditable, true);
  assert.equal(body.firstChild.lastChild.firstChild.isContentEditable, true);
});

test("looking for what the engine does not have leaves its nodes there", () => {
  const { engine, document, body } = setup(1);
  body.innerHTML = html;
  const { parsedChildren } = engine.bindings;
  engine.bindings.parsedChildren = () => assert.fail("nothing asked for the nodes");
  assert.equal(document.title, "");
  assert.equal(document.getElementById("none"), null);
  assert.equal(document.getElementsByTagName("head")[0], document.head);
  assert.equal(document.scripts.length, 0);
  assert.equal(document.styleSheets.length, 0);
  assert.ok(document.baseURI);
  engine.bindings.parsedChildren = parsedChildren;
  assert.deepEqual([...document.getElementsByTagName("I")].map(({ outerHTML }) => outerHTML), ["<i>both</i>"]);
  assert.equal(document.getElementsByClassName("b").length, 1);
});

test("an engine that goes leaves script with the whole tree", () => {
  const { document, engine, body } = setup(1);
  body.innerHTML = html;
  const held = document.createElement("div");
  held.innerHTML = html;
  engine.bindings.parsedChildren = (children => id => {
    assert.ok(!engine.gone);
    return children(id);
  })(engine.bindings.parsedChildren);
  // The host lets no call through once it retires the document.
  keepFrameTree(document);
  engine.gone = true;
  retireFrameDocument(document);
  assert.equal(body.innerHTML, html);
  assert.equal(held.innerHTML, html);
});

/** Markup that parses to the tree it looks like. */
function markup(next, depth) {
  const kind = next(14);
  if (depth === 0 || kind < 3) return `text ${next(100)}`;
  if (kind === 3) return `<!--${next(100)}-->`;
  if (kind === 4 && next(3) === 0) return `<input value="${next(9)}">`;
  if (kind === 5 && next(3) === 0) return `<template><i>${next(9)}</i></template>`;
  if (kind === 6) return `<svg viewBox="0 0 1 1"><path d="M${next(9)}"></path></svg>`;
  if (kind === 7 && next(3) === 0) return `<x-late>${next(9)}</x-late>`;
  // Nothing that closes another element, or the parser would build another tree.
  const tag = depth === 3 ? "div" : ["span", "b", "a", "i"][depth === 1 ? next(2) : 2 + next(2)];
  const attributes = [` class="c${next(5)}"`, ` id="i${next(6)}"`, ` slot="s"`, ""][next(4)];
  return `<${tag}${attributes}>${Array.from({ length: next(4) }, () => markup(next, depth - 1)).join("")}</${tag}>`;
}
const fragment = next => `<div title="${LONG}"></div>${Array.from({ length: 1 + next(5) }, () => markup(next, 3)).join("")}`;

/** One of the nodes below a node, or the node. */
function somewhere(next, node) {
  while (node.childNodes?.length && next(4) !== 0) node = node.childNodes[next(node.childNodes.length)];
  return node;
}

/** The same edits and reads for a seed. Returns what they gave. */
function edits(seed, fewest) {
  const next = numbers(seed);
  const { engine, journal, document, window, body } = setup(fewest);
  const log = [];
  const held = [body];
  let observer;
  const range = document.createRange();
  const describe = node => node === null || node === undefined ? null : node.nodeType === 1 ? node.outerHTML : `${node.nodeType} ${node.data}`;
  const other = document.implementation.createHTMLDocument("other");
  for (let step = 0; step < 40; step++) {
    const target = held[next(held.length)];
    const isElement = target.nodeType === 1 && target.localName !== "template";
    switch (next(18)) {
      case 0: case 1: case 2: case 3: if (isElement) target.innerHTML = fragment(next); break;
      case 4: if (isElement) target.insertAdjacentHTML(["afterbegin", "beforeend"][next(2)], fragment(next)); break;
      case 5: if (target !== body && target.parentNode?.nodeType === 1) target.outerHTML = fragment(next); break;
      case 6: if (target !== body) target.remove(); break;
      case 7: if (isElement && next(3) === 0) target.textContent = next(2) === 0 ? "" : "text"; break;
      case 8: held.push(target.cloneNode(true)); break;
      case 9: case 10: {
        const moved = somewhere(next, target);
        if (isElement && moved !== target && moved.nodeType !== 11) target.insertBefore(moved, target.childNodes[next(3)] ?? null);
        held.push(moved);
        break;
      }
      case 11: log.push(describe(document.getElementById(`i${next(8)}`))); break;
      case 12: if (next(2) === 0 && isElement) log.push([...target.getElementsByTagName(["i", "input", "*", "path"][next(4)])].map(describe));
        log.push(target.textContent, target.isConnected, describe(target.nextSibling)); break;
      case 13:
        if (observer === undefined) {
          observer = new window.MutationObserver(() => {});
          observer.observe(body, { childList: true, subtree: true });
        } else {
          log.push(observer.takeRecords().map(({ target, addedNodes, removedNodes }) =>
            [describe(target), [...addedNodes].map(describe), [...removedNodes].map(describe)]));
        }
        break;
      case 14: {
        const node = somewhere(next, target);
        range.selectNodeContents(node);
        log.push(String(range));
        if (next(4) === 0 && body.contains(node)) log.push(describe(range.extractContents().firstChild));
        break;
      }
      case 15:
        if (target === body || target.nodeType === 11) break;
        other.body.appendChild(target);
        log.push(other.body.innerHTML);
        if (next(2) === 0) body.appendChild(target);
        break;
      case 16: if (isElement && target.localName === "div" && target.shadowRoot === null) {
        target.attachShadow({ mode: "open" }).innerHTML = `<slot name="s"></slot><p>${LONG}</p><slot></slot>`;
        log.push([...target.shadowRoot.childNodes].filter(node => node.assignedNodes).map(slot => slot.assignedNodes().map(describe)));
      }
        break;
      default: held.push(somewhere(next, target));
    }
    if (next(6) === 0) {
      // The engine has the tree of the page, whatever script has seen of it.
      journal.flush();
      log.push(engine.tree(nodeId(body)));
    }
    // An event can name any node of the engine.
    if (next(3) === 0) {
      journal.flush();
      const ids = [nodeId(body), ...engine.below(nodeId(body))];
      const at = next(ids.length);
      const node = nodeById(journal, ids[at]);
      assert.equal(nodeId(node), ids[at], `seed ${seed}`);
      log.push(describe(node));
      held.push(node);
    }
  }
  journal.flush();
  // What script sees is what the engine has.
  const seen = node => node.nodeType === 1 ?
    [node.localName, Object.fromEntries([...node.attributes].map(({ name, value }) => [name, value])), ...[...node.childNodes].map(seen)] : node.nodeType === 3 ? node.data : [node.nodeType, node.data];
  const inEngine = engine.tree(nodeId(body));
  assert.deepEqual(seen(body), inEngine, `seed ${seed}`);
  log.push(inEngine, held.map(describe));
  return { log, made: engine.made };
}

test("edits give the same with nodes that wait in the engine as with all made at once", () => {
  // VELLIUM_DEFERRED_SEEDS=1000..2000 runs others.
  const [first, end] = (process.env.VELLIUM_DEFERRED_SEEDS ?? "1..80").split("..").map(Number);
  let made = 0;
  for (let seed = first; seed < end; seed++) {
    const { log, made: count } = edits(seed, 1);
    made += count;
    assert.deepEqual(log, edits(seed, Infinity).log, `seed ${seed}`);
  }
  assert.ok(made > 0);
});

test("nodes without objects are released with the tree they are in, and only with it", async () => {
  const [first, end] = (process.env.VELLIUM_DEFERRED_SEEDS ?? "1..8").split("..").map(Number);
  for (let seed = first; seed < end; seed++) {
    const next = numbers(seed);
    const { engine, journal, document, body } = setup(1);
    let held = [];
    const edit = () => {
      for (let step = 0; step < 6; step++) {
        const target = held[next(held.length)] ?? document.createElement("div");
        if (target.nodeType === 1 && target.localName !== "template") target.innerHTML = fragment(next);
        if (next(3) === 0) body.append(target);
        else if (next(3) === 0) target.remove();
        // Any node keeps the tree that it is in.
        held.push(next(2) === 0 ? target : somewhere(next, target));
      }
    };
    for (let round = 0; round < 4; round++) {
      for (let part = 0; part < 3; part++) {
        edit();
        await new Promise(resolve => setTimeout(resolve, 0));
      }
      held = held.filter(() => next(4) === 0);
      // A function of its own, as a suspended one can keep what its variables last held.
      const reachable = () => {
        const roots = new Set([document, ...held.map(node => {
          while (node.parentNode) node = node.parentNode;
          return node;
        })]);
        let count = 0;
        const visit = id => {
          count++;
          engine.get(id).children.forEach(visit);
        };
        for (const root of roots) visit(nodeId(root));
        // The contents of a template are a tree beside it.
        for (const [id, { type, parent }] of engine.nodes) if (type === 11 && parent === 0) visit(id);
        return count;
      };
      for (let turn = 0; turn < 20; turn++) {
        await new Promise(resolve => setTimeout(resolve, 0));
        gc();
        await new Promise(resolve => setTimeout(resolve, 1));
        journal.flush();
        if (engine.nodes.size === reachable()) break;
      }
      assert.equal(engine.nodes.size, reachable(), `seed ${seed}, round ${round}`);
    }
    // The nodes that are left get their objects, and the engine has counted all.
    const visit = node => {
      node.childNodes.forEach(visit);
      if (node.content) visit(node.content);
    };
    [document, ...held].forEach(node => visit(node.getRootNode()));
    assert.equal(engine.withoutObject, 0, `seed ${seed}`);
  }
});
