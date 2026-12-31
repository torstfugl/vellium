// SPDX-License-Identifier: MIT
// Long HTML, whose plain nodes only the engine has until script reads them.
// Whatever reads or changes them first, the page finds what it does in Chromium.
import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

/** Runs in the page. */
function setUp() {
  /** A repeatable source of numbers below `limit`. */
  window.numbers = seed => {
    let state = seed;
    return limit => {
      state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
      return (state >>> 8) % limit;
    };
  };
  /** Many blocks, a few of which have a node that does more than exist. */
  window.blocks = (next, from = 0) => Array.from({ length: 24 }, (_, at) => {
    const n = from + at;
    const special = [
      `<label>Field <input name="f${n}" value="${n}"></label>`, `<select name="s${n}"><option>a<option selected>b</select>`,
      `<x-c id="c${n}">custom</x-c>`, `<template><i>in ${n}</i></template>`, `<img alt="none" width="8" height="8">`,
      `<button name="b${n}">Button</button>`, `<span contenteditable="true">edit <b>me</b></span>`, `<style>.s${n} { color: red }</style>`,
      `<slot name="t"></slot>`, `<details><summary>More</summary>text</details>`,
    ][next(30)] ?? "";
    return `<div class="block k${n % 3}" id="b${n}"><p title="t${n}">Block ${n} <b>bold <i class="deep">deep ${next(9)}</i></b> &amp; more</p>` +
      `<ul><li>one</li><li slot="t">two <a href="#x${n}">link</a></li></ul><!-- ${n} -->` +
      `<svg width="10" height="10"><path class="deep" d="M0 0h10v10z"/></svg>${special}</div>`;
  }).join("");
  window.show = node => node === null || node === undefined ? null :
    node.nodeType === 1 ? `<${node.localName} ${node.id || node.getAttribute("class") || ""}>${node.textContent.length}` : `${node.nodeName} ${node.data ?? ""}`;
  window.log = [];
  customElements.define("x-c", class extends HTMLElement {
    connectedCallback() { log.push(`connected ${this.id} ${this.parentNode?.id}`); }
    disconnectedCallback() { log.push(`disconnected ${this.id}`); }
  });
}

/** Reads and edits of a page of blocks, in an order that the seed gives. */
function edits(seed) {
  const next = numbers(seed), out = [];
  const root = document.createElement("form");
  document.body.replaceChildren(root);
  root.innerHTML = blocks(next);
  const observer = new MutationObserver(() => {});
  if (next(2) === 0) observer.observe(root, { childList: true, subtree: true });
  // These two setters run the reactions of custom elements later than Chromium does.
  const later = html => html.replaceAll("x-c", "x-d");
  const all = () => [...root.children];
  const block = () => root.children[next(root.children.length)] ?? root.appendChild(document.createElement("div"));
  const steps = {
    query: () => show(root.querySelector(`#b${next(24)} .deep`)),
    all: () => [...root.querySelectorAll(["b", ".deep", "li + li a", "p:first-child"][next(4)])].map(show),
    id: () => show(document.getElementById(`b${next(30)}`)),
    point: () => show(document.elementFromPoint(20 + next(100), 20 + next(300))),
    walk: () => {
      const walker = document.createTreeWalker(block(), NodeFilter.SHOW_TEXT);
      const texts = [];
      while (walker.nextNode()) texts.push(walker.currentNode.data);
      return texts;
    },
    siblings: () => [show(block().firstChild?.nextSibling), show(block().lastChild?.previousSibling), show(block().lastElementChild)],
    text: () => [block().textContent, block().innerText.trim().split("\n")[0]],
    markup: () => block().outerHTML,
    form: () => [[...root.elements].map(element => element.name), [...new FormData(root)].map(String)],
    label: () => [...root.querySelectorAll("label")].map(label => show(label.control)),
    sheets: () => document.styleSheets.length,
    selection: () => {
      const range = document.createRange();
      range.setStart(block(), 0);
      range.setEnd(root, root.childNodes.length);
      return String(range).length;
    },
    copy: () => { root.append(block().cloneNode(true)); },
    move: () => { root.insertBefore(block(), block()); },
    deep: () => {
      const moved = root.querySelector(".deep");
      if (moved) block().append(moved);
    },
    remove: () => {
      const gone = block();
      gone.remove();
      return [gone.isConnected, gone.querySelectorAll("*").length, show(gone.querySelector("b"))];
    },
    insert: () => { block().insertAdjacentHTML(["beforebegin", "afterbegin", "beforeend", "afterend"][next(4)], blocks(next, 100)); },
    outer: () => { block().outerHTML = later(blocks(next, 200)); },
    clear: () => { block().textContent = ""; },
    shadow: () => {
      const host = block();
      if (host.shadowRoot || host.localName !== "div") return null;
      host.attachShadow({ mode: "open" }).innerHTML = `<slot name="t"></slot><slot></slot>` + later(blocks(next, 300));
      return [...host.shadowRoot.querySelectorAll("slot")].map(slot => slot.assignedNodes().map(show));
    },
    editable: () => {
      const edited = block();
      edited.contentEditable = "true";
      return edited.querySelector("b")?.isContentEditable;
    },
    style: () => [...block().querySelectorAll("b")].map(element => getComputedStyle(element).fontWeight),
    adopt: () => {
      const other = document.implementation.createHTMLDocument("");
      const moved = other.body.appendChild(block());
      const found = [moved.ownerDocument === other, moved.querySelector("b")?.ownerDocument === other];
      if (next(2) === 0) root.append(moved);
      return found;
    },
    frame: () => {
      const frame = document.createElement("iframe");
      root.append(frame);
      const inner = frame.contentDocument;
      inner.body.innerHTML = blocks(next, 400);
      const kept = inner.body.children[3];
      const is = [kept instanceof frame.contentWindow.HTMLElement, kept.firstChild instanceof frame.contentWindow.HTMLElement];
      frame.remove();
      return [is, kept.outerHTML, inner.body.children.length];
    },
    records: () => observer.takeRecords().map(({ target, addedNodes, removedNodes }) =>
      [show(target), [...addedNodes].map(show), [...removedNodes].map(show)]),
  };
  const names = Object.keys(steps);
  for (let step = 0; step < 14; step++) {
    const name = names[next(names.length)];
    let found;
    try {
      found = steps[name]();
    } catch (error) {
      found = error.name;
    }
    out.push([name, found ?? null]);
  }
  out.push(root.innerHTML, all().map(show), log.splice(0));
  return out;
}

const page = script => `<!doctype html><style>body { margin: 8px; font: 14px/18px "Liberation Sans" } ul { margin: 0 }</style><body><script>
(${setUp})();
${script}
</script>`;

test("reads and edits of long HTML give what they do in Chromium", gated, async () => {
  // VELLIUM_PARSED_SEEDS=100..200 runs others.
  const [first, end] = (process.env.VELLIUM_PARSED_SEEDS ?? "1..40").split("..").map(Number);
  const [chromium, vellium] = await inBoth(page(`const edits = ${edits}; const all = [];
    for (let seed = ${first}; seed < ${end}; seed++) all.push(edits(seed)); window.result = all;`), result);
  chromium.forEach((run, at) => assert.deepEqual(vellium[at], run, `seed ${first + at}`));
});

test("a click finds a node that script has not seen", gated, async () => {
  const [chromium, vellium] = await inBoth(page(`
    document.body.innerHTML = blocks(numbers(3));
    addEventListener("click", event => { window.result = event.composedPath().map(node => node.localName ?? node.nodeName ?? "window"); });`), async driver => {
    const place = await driver.eval(`JSON.stringify((({ left, top }) => ({ x: left + 4, y: top + 6 }))(document.querySelector("#b2 .deep").getBoundingClientRect()))`);
    const { x, y } = JSON.parse(place);
    await driver.click({ x, y });
    return result(driver);
  });
  assert.deepEqual(vellium, chromium);
  assert.equal(vellium[0], "i");
});
