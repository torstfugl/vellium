// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import v8 from "node:v8";
import vm from "node:vm";
import { bootstrapDocument, installDOM } from "@vellium/dom";
import { ElementState, Journal, Opcode, RECORD_BYTES } from "@vellium/dom/journal";
import { installScriptLoader, journalFor, mutate, nodeId, releaseNodesWhenIdle } from "../dist/document.js";

const names = ["div", "span", "input", "select", "option", "style", "label", "p", "svg", "x-late"];

/** A repeatable source of numbers below `limit`. */
function numbers(seed) {
  let state = seed;
  return limit => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return (state >>> 8) % limit;
  };
}

/** The same edits by the methods that take the short way and by those that never do. */
const quick = {
  add: (parent, child, before) => before ? parent.insertBefore(child, before) : parent.appendChild(child),
  replace: (parent, child, old) => { parent.replaceChild(child, old); },
  text: (element, value) => { element.textContent = value; },
};
const general = {
  add: (parent, child, before) => mutate(parent, [child], before),
  replace: (_parent, child, old) => { old.replaceWith(child); },
  text: (element, value) => {
    if (element.replaceChildren === undefined) element.data = value;
    else element.replaceChildren(...(value === "" ? [] : [value]));
  },
};

function edit(seed, { add, text }, fragments = false) {
  const global = {};
  const document = installDOM(global);
  const next = numbers(seed);
  const { body } = document;
  const nodes = [body];
  const range = document.createRange();
  const log = [];
  const name = node => node === null ? null : nodes.includes(node) ? nodes.indexOf(node) : node.data ?? node.localName;
  let observer;
  for (let step = 0; step < 160; step++) {
    const parent = nodes[next(nodes.length)];
    const kind = next(12);
    if (kind === 0 && observer === undefined) {
      observer = new global.MutationObserver(() => {});
      observer.observe(body, { childList: true, subtree: true });
    } else if (kind === 1) {
      text(parent, next(3) === 0 ? "" : `text ${step}`);
    } else if (kind === 2) {
      nodes[next(nodes.length)].remove?.();
    } else if (kind === 3 && parent.localName === "div" && parent.shadowRoot === null) {
      nodes.push(parent.attachShadow({ mode: "open" }));
    } else {
      let child = nodes[next(nodes.length)];
      if (kind > 5) {
        const tag = names[next(names.length)];
        child = kind === 6 ? document.createTextNode(`node ${step}`) : tag === "svg" ?
          document.createElementNS("http://www.w3.org/2000/svg", tag) : document.createElement(tag);
        if (tag === "input" && kind !== 6) {
          child.setAttribute("type", "radio");
          child.setAttribute("name", "group");
          child.checked = true;
        }
        nodes.push(child);
      }
      const children = parent.childNodes;
      const before = next(2) === 0 ? null : children[next(children.length + 1)] ?? null;
      if (before === child || parent.append === undefined) continue;
      if (kind === 11 && fragments) {
        const fragment = document.createDocumentFragment();
        for (let count = next(5); count > 0; count--) {
          const item = next(3) === 0 ? document.createTextNode(`item ${step}`) : document.createElement(names[next(names.length)]);
          general.add(fragment, item, null);
          nodes.push(item);
        }
        child = fragment;
        if (observer !== undefined && next(3) === 0) {
          nodes.push(fragment);
          observer.observe(fragment, { childList: true, subtree: next(2) === 0 });
        }
        if (next(2) === 0) range.setStart(fragment, next(fragment.childNodes.length + 1));
        else range.setStart(parent, next(children.length + 1));
      }
      try {
        add(parent, child, before);
      } catch (error) {
        log.push(error.name);
      }
    }
    log.push(body.outerHTML, name(range.startContainer), range.startOffset, name(range.endContainer), range.endOffset);
  }
  for (const record of observer?.takeRecords() ?? []) {
    log.push([name(record.target), [...record.addedNodes].map(name), [...record.removedNodes].map(name),
      name(record.previousSibling), name(record.nextSibling)]);
  }
  for (const node of nodes) log.push([node.checked, node.value, node.localName === "style" && node.sheet !== null]);
  return { log, journal: new Uint8Array(journalFor(document).snapshot()) };
}

/** Child nodes put in the place of others, with ranges, a selection and the focus in and around them. */
function replacements(seed, { replace }) {
  const global = {};
  const document = installDOM(global);
  const next = numbers(seed);
  const { body } = document;
  const make = () => {
    const tag = ["div", "p", "input", "span", seed % 4 === 0 ? "select" : "b", seed % 3 === 0 ? "style" : "i"][next(6)];
    if (next(6) === 0) return document.createTextNode(`text ${next(100)}`);
    const child = document.createElement(tag);
    if (tag === "div") child.append("a", document.createElement("input"), document.createElement("p"));
    if (tag === "select") child.append(document.createElement("option"), document.createElement("option"));
    return child;
  };
  if (seed % 2 === 0) body.contentEditable = "true";
  for (let count = 0; count < 12; count++) body.append(make());
  const log = [];
  const observer = new global.MutationObserver(() => {});
  if (seed % 5 < 2) observer.observe(body, { childList: true, subtree: true });
  body.addEventListener("focusout", event => log.push(["focusout", event.target.localName]));
  const all = () => [body, ...body.getElementsByTagName("*")];
  const place = () => {
    const node = all()[next(all().length)];
    const inside = node.childNodes[next(node.childNodes.length + 1)];
    return inside?.nodeType === 3 && next(2) === 0 ? [inside, next(inside.length + 1)] : [node, next(node.childNodes.length + 1)];
  };
  const range = document.createRange();
  for (let step = 0; step < 80; step++) {
    const kind = next(8);
    if (kind === 0) range.setStart(...place());
    else if (kind === 1) document.getSelection()?.collapse(...place());
    else if (kind === 2) body.getElementsByTagName("input")[next(5)]?.focus();
    else {
      const parents = all().filter(node => node.firstChild !== null);
      const parent = parents[next(parents.length)];
      replace(parent, make(), parent.childNodes[next(parent.childNodes.length)]);
    }
    const selection = document.getSelection();
    log.push(body.outerHTML, [...body.children].map(child => child.localName),
      ...[range.startContainer, range.endContainer, selection?.anchorNode, document.activeElement].map(node => node?.nodeName),
      range.startOffset, range.endOffset, selection?.anchorOffset);
  }
  for (const { target, addedNodes, removedNodes, previousSibling, nextSibling } of observer.takeRecords()) {
    log.push([target, ...addedNodes, ...removedNodes, previousSibling, nextSibling].map(node => node?.nodeName));
  }
  return { log, journal: new Uint8Array(journalFor(document).snapshot()) };
}

test("a new node takes the place of another the same way whichever method replaces it", async () => {
  // VELLIUM_REPLACE_SEEDS=1000..2000 runs others.
  const [first, end] = (process.env.VELLIUM_REPLACE_SEEDS ?? "1..61").split("..").map(Number);
  for (let seed = first; seed < end; seed++) {
    // Ranges of earlier seeds are only collected between two tasks.
    await new Promise(resolve => setImmediate(resolve));
    const [short, long] = [quick, general].map(way => replacements(seed, way));
    assert.deepEqual(short.log, long.log, `seed ${seed}`);
    assert.deepEqual(short.journal, long.journal, `the journal of seed ${seed}`);
  }
});

test("replacing rejects what is no node, no child and an ancestor", () => {
  const document = installDOM({});
  const outer = document.createElement("div");
  const inner = outer.appendChild(document.createElement("p"));
  const leaf = inner.appendChild(document.createElement("i"));
  assert.throws(() => inner.replaceChild(outer, leaf), { name: "HierarchyRequestError" });
  assert.throws(() => outer.replaceChild(outer, inner), { name: "HierarchyRequestError" });
  assert.throws(() => outer.replaceChild(document.createElement("b"), leaf), { name: "NotFoundError" });
  assert.throws(() => outer.replaceChild("b", inner), TypeError);
  assert.equal(outer.replaceChild(inner, inner), inner);
  assert.equal(outer.outerHTML, "<div><p><i></i></p></div>");
});

test("a new node goes in the same way whichever method inserts it", () => {
  for (let seed = 1; seed <= 150; seed++) {
    const [short, long] = [quick, general].map(way => edit(seed, way));
    assert.deepEqual(short.log, long.log, `seed ${seed}`);
    assert.deepEqual(short.journal, long.journal, `the journal of seed ${seed}`);
  }
});

test("the children of a fragment go in the same way at once and one by one", async () => {
  // VELLIUM_FRAGMENT_SEEDS=1000..2000 runs others.
  const [first, end] = (process.env.VELLIUM_FRAGMENT_SEEDS ?? "1..81").split("..").map(Number);
  for (let seed = first; seed < end; seed++) {
    await new Promise(resolve => setImmediate(resolve));
    const [short, long] = [quick, general].map(way => edit(seed, way, true));
    assert.deepEqual(short.log, long.log, `seed ${seed}`);
    assert.deepEqual(short.journal, long.journal, `the journal of seed ${seed}`);
  }
});

test("inserting rejects what is no node, no child and an ancestor", () => {
  const document = installDOM({});
  const outer = document.createElement("div");
  const inner = outer.appendChild(document.createElement("p"));
  const other = document.createElement("i");
  assert.throws(() => outer.appendChild(outer), { name: "HierarchyRequestError" });
  assert.throws(() => inner.appendChild(outer), { name: "HierarchyRequestError" });
  assert.throws(() => inner.attachShadow({ mode: "open" }).appendChild(outer), { name: "HierarchyRequestError" });
  assert.throws(() => outer.insertBefore(other, document.createElement("b")), { name: "NotFoundError" });
  assert.throws(() => outer.insertBefore(other, "p"), TypeError);
  assert.throws(() => outer.appendChild("p"), TypeError);
  assert.throws(() => outer.appendChild(document), { name: "HierarchyRequestError" });
  assert.equal(outer.outerHTML, "<div><p></p></div>");
});

test("elements that react to being inserted are found however deep they were built", () => {
  const document = installDOM({});
  const radio = () => {
    const input = document.createElement("input");
    input.type = "radio";
    input.name = "one";
    input.checked = true;
    const wrapper = document.createElement("div");
    wrapper.appendChild(document.createElement("span")).appendChild(input);
    return [wrapper, input];
  };
  const [first, a] = radio();
  const [second, b] = radio();
  document.body.appendChild(first);
  assert.equal(a.checked, true);
  document.body.appendChild(second);
  assert.deepEqual([a.checked, b.checked], [false, true]);

  const host = document.createElement("section");
  const style = document.createElement("style");
  style.textContent = "p { color: red }";
  host.appendChild(document.createElement("div")).appendChild(style);
  assert.equal(style.sheet, null);
  document.body.appendChild(host);
  assert.notEqual(style.sheet, null);
  host.remove();
  assert.equal(style.sheet, null);
});

test("a script that an edit inserts finds the other nodes in place and the record queued", () => {
  const global = {};
  const document = installDOM(global);
  const { body } = document;
  let run;
  installScriptLoader(document, script => run(script));
  const ways = {
    fragment(nodes, before) {
      const fragment = document.createDocumentFragment();
      fragment.append(...nodes);
      body.insertBefore(fragment, before);
    },
    before: (nodes, before) => before.before(...nodes),
    replaceWith: (nodes, before) => before.replaceWith(...nodes),
    replaceChildren: nodes => body.replaceChildren(...nodes),
  };
  for (const [name, way] of Object.entries(ways)) {
    const [a, b, script, last, late] = ["a", "b", "script", "i", "u"].map(tag => document.createElement(tag));
    body.replaceChildren(a, b);
    const observer = new global.MutationObserver(() => {});
    observer.observe(body, { childList: true });
    let seen;
    run = node => {
      seen = [...body.childNodes];
      node.before(late);
      last.remove();
    };
    way([script, last], b);
    assert.ok(seen.includes(last), name);
    assert.deepEqual([...body.childNodes].slice(0, 3).filter(node => node !== a && node !== b), [late, script], name);
    const [first, second, third, ...rest] = observer.takeRecords();
    assert.deepEqual([...first.addedNodes], [script, last], name);
    assert.equal(first.previousSibling, name === "replaceChildren" ? null : a, name);
    assert.deepEqual([second.addedNodes[0], third.removedNodes[0], rest], [late, last, []], name);
  }
});

test("a node among those of an edit leaves its parent before the edit finds its place", () => {
  const global = {};
  const document = installDOM(global);
  const { body } = document;
  const [a, b, c] = ["a", "b", "i"].map(tag => body.appendChild(document.createElement(tag)));
  const order = () => [...body.children].map(node => node.localName).join("");
  b.before(b, a);
  assert.equal(order(), "bai");
  b.after(c, b, "x");
  assert.equal(order(), "iba");
  a.replaceWith(c, a);
  assert.equal(order(), "bia");
  a.before(a);
  assert.equal(order(), "bia");
  const observer = new global.MutationObserver(() => {});
  observer.observe(body, { childList: true });
  body.replaceChildren(c, "y");
  const [moved, replaced] = observer.takeRecords();
  assert.deepEqual([[...moved.removedNodes], replaced.removedNodes.length, order()], [[c], 3, "i"]);
});

test("a custom element defined after its tree was built is upgraded when that is inserted", () => {
  const global = {};
  const document = installDOM(global);
  const tree = document.createElement("div");
  tree.appendChild(document.createElement("p")).appendChild(document.createElement("x-later"));
  let connected = 0;
  global.customElements.define("x-later", class extends global.HTMLElement { connectedCallback() { connected++; } });
  document.body.appendChild(tree);
  assert.equal(connected, 1);
});

test("attribute names keep their case rules", () => {
  const document = installDOM({});
  const div = document.createElement("DIV");
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  for (const element of [div, svg]) {
    element.setAttribute("viewBox", "1");
    element.setAttribute("viewbox", "2");
  }
  assert.deepEqual(div.getAttributeNames(), ["viewbox"]);
  assert.deepEqual(svg.getAttributeNames(), ["viewBox", "viewbox"]);
  assert.equal(div.getAttribute("VIEWBOX"), "2");
  assert.equal(svg.getAttribute("VIEWBOX"), null);
  assert.equal(div.getAttributeNS(undefined, "viewbox"), "2");
  assert.throws(() => div.setAttribute("a b", ""), { name: "InvalidCharacterError" });
  assert.throws(() => document.createElement("a b"), { name: "InvalidCharacterError" });
  assert.throws(() => document.createElementNS(null, "xmlns"), { name: "NamespaceError" });
  assert.throws(() => document.createElementNS("http://www.w3.org/2000/xmlns/", "a"), { name: "NamespaceError" });
});

test("a node of another document is adopted", () => {
  const document = installDOM({});
  const other = document.implementation.createHTMLDocument("");
  const child = other.createElement("p");
  child.appendChild(other.createTextNode("x"));
  document.body.appendChild(document.createElement("div")).appendChild(child);
  assert.equal(child.ownerDocument, document);
  assert.equal(child.firstChild.ownerDocument, document);
});

test("disabled and readonly attributes set the state of a control", () => {
  const document = installDOM({});
  const states = () => {
    const batch = new DataView(journalFor(document).snapshot());
    const found = [];
    for (let at = 16; at < 16 + batch.getUint32(0, true); at += RECORD_BYTES) {
      if (batch.getUint8(at) === Opcode.SetState) found.push([batch.getUint32(at + 8, true), batch.getUint32(at + 12, true)]);
    }
    return found;
  };
  const { Disabled, ReadOnly } = ElementState;
  const input = document.createElement("input");
  const before = states().length;
  input.setAttribute("disabled", "");
  input.setAttribute("readonly", "");
  input.removeAttribute("disabled");
  assert.deepEqual(states().slice(before), [[Disabled, Disabled], [ReadOnly, ReadOnly], [0, Disabled]]);
});

test("a collected tree is released from its root down", async () => {
  v8.setFlagsFromString("--expose-gc");
  const gc = vm.runInNewContext("gc");
  const released = [];
  const journal = new Journal((buffer, length) => {
    const batch = new DataView(buffer, 0, length);
    for (let at = 16; at < 16 + batch.getUint32(0, true); at += RECORD_BYTES) {
      if (batch.getUint8(at) === Opcode.Release) released.push(batch.getUint32(at + 4, true));
    }
    return batch.getUint32(0, true) / RECORD_BYTES;
  });
  const document = bootstrapDocument(journal, 1, 0, []);
  const ids = (() => {
    const root = document.createElement("div");
    const child = root.appendChild(document.createElement("p"));
    return [root, child, child.appendChild(document.createTextNode("x"))].map(nodeId);
  })();
  for (let turn = 0; turn < 20 && released.length < 3; turn++) {
    gc();
    await new Promise(resolve => setTimeout(resolve, 5));
    journal.flush();
  }
  assert.deepEqual(released, ids);
});

test("new nodes take the ids of collected ones when there are many and no idle period comes", async () => {
  v8.setFlagsFromString("--expose-gc");
  const gc = vm.runInNewContext("gc");
  const journal = new Journal((buffer, length) => new DataView(buffer, 0, length).getUint32(0, true) / RECORD_BYTES);
  const document = bootstrapDocument(journal, 0x8_0000, 0, []);
  const waiting = [];
  releaseNodesWhenIdle(document, { whenIdle: callback => waiting.push(callback) });
  const slot = node => nodeId(node) & 0xff_ffff;
  const page = () => {
    const root = document.createElement("div");
    for (let i = 0; i < 3000; i++) root.appendChild(document.createElement("p"));
    return slot(root.lastChild);
  };
  const first = page();
  for (let round = 0; round < 5; round++) {
    for (let turn = 0; turn < 20 && journal.nodes.collected.length === 0; turn++) {
      await new Promise(resolve => setTimeout(resolve, 5));
      gc();
    }
    page();
    assert.ok(slot(document.createElement("p")) <= first + 64, `round ${round}`);
  }
  assert.equal(waiting.length, 1, "one callback is enough");
});

test("nodes put in before the last child don't search the whole list", () => {
  const document = installDOM({});
  const list = document.createElement("div");
  const last = list.appendChild(document.createElement("br"));
  const items = Array.from({ length: 3000 }, () => document.createElement("p"));
  const { indexOf } = Array.prototype;
  let searches = 0;
  Array.prototype.indexOf = function(...args) {
    searches += Number(this.length > 1000);
    return indexOf.apply(this, args);
  };
  try {
    for (const item of items) list.insertBefore(item, last);
    // Each one that follows is now one place further on.
    for (let index = 1000; index < 1020; index++) list.insertBefore(document.createElement("i"), items[index]);
    assert.equal(items[1019].nextSibling, items[1020]);
    assert.equal(items[1030].previousSibling, items[1029]);
    list.removeChild(items[1001]);
    assert.equal(items[1002].previousSibling.nodeName, "I");
  } finally {
    Array.prototype.indexOf = indexOf;
  }
  assert.equal(searches, 0);
  assert.equal(last.previousSibling, items.at(-1));
});

test("a mutation record keeps one list of the nodes that came and one of those that went", () => {
  const global = {};
  const document = installDOM(global);
  const list = document.createElement("div");
  const observer = new global.MutationObserver(() => {});
  observer.observe(list, { childList: true });
  const child = list.appendChild(document.createElement("p"));
  child.remove();
  const [added, removed] = observer.takeRecords();
  assert.equal(added.addedNodes, added.addedNodes);
  assert.deepEqual([[...added.addedNodes], added.removedNodes.length], [[child], 0]);
  assert.deepEqual([removed.addedNodes.length, [...removed.removedNodes]], [0, [child]]);
});
