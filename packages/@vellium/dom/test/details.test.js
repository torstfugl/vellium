// SPDX-License-Identifier: MIT
// The expected order of events is Chromium's.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";
import { detailsForSummary, flatTreeParent } from "../dist/document.js";

const global = {};
const document = installDOM(global);
const later = () => new Promise(done => setTimeout(done, 5));

function details(attributes = {}, ...children) {
  const node = document.createElement("details");
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  node.append(...children);
  return node;
}
const summary = text => { const node = document.createElement("summary"); node.textContent = text; return node; };
const slot = node => flatTreeParent(node)?.getAttribute("name") ?? "content";

test("details shows its first summary, and the rest while it is open", () => {
  const text = document.createTextNode("text"), first = summary("first");
  const node = details({}, text, first);
  document.body.append(node);
  assert.deepEqual([slot(text), slot(first)], ["content", "summary"]);
  const content = flatTreeParent(text);
  assert.equal(content.hidden, true);
  node.open = true;
  assert.equal(content.hidden, false);

  const other = summary("other");
  node.append(other);
  assert.deepEqual([slot(first), slot(other)], ["summary", "content"]);
  node.prepend(other);
  assert.deepEqual([slot(first), slot(other)], ["content", "summary"]);
  other.remove();
  assert.equal(slot(first), "summary");
  const last = node.appendChild(document.createElement("p"));
  assert.equal(slot(last), "content");
  assert.equal(node.shadowRoot, null);
  assert.equal(node.outerHTML, `<details open="">text<summary>first</summary><p></p></details>`);
  first.click();
  assert.equal(node.open, false);
  node.remove();
});

test("details without a summary has one to click", () => {
  const node = details({}, "text");
  document.body.append(node);
  const own = flatTreeParent(node.firstChild).previousSibling.firstChild;
  assert.equal(own.textContent, "Details");
  assert.equal(detailsForSummary(own), node);
  own.click();
  assert.equal(node.open, true);
  node.remove();
});

test("toggle tells of the changes since the last one", async () => {
  const node = details({}, summary("s"));
  const seen = [];
  node.ontoggle = event => seen.push([event.oldState, event.newState, event.bubbles, event.cancelable, event instanceof global.ToggleEvent]);
  node.open = true;
  assert.deepEqual(seen, []);
  await later();
  node.open = true;
  node.setAttribute("open", "again");
  await later();
  node.open = false;
  node.open = true;
  await later();
  assert.deepEqual(seen, [["closed", "open", false, false, true], ["open", "open", false, false, true]]);
});

test("one of a group is open", async () => {
  const [a, b, c] = ["a", "b", "c"].map(id => details({ id, name: "group" }));
  const seen = [];
  for (const node of [a, b, c]) node.addEventListener("toggle", event => seen.push(`${node.id}:${event.oldState}>${event.newState}`));
  document.body.append(a, b, c);
  a.open = true;
  b.open = true;
  assert.deepEqual([a.open, b.open], [false, true]);
  c.name = "";
  c.open = true;
  assert.equal(b.open, true);
  c.name = "group";
  assert.deepEqual([b.open, c.open], [true, false], "one that joins gives way");
  await later();
  assert.deepEqual(seen, ["b:closed>open", "a:closed>closed", "c:closed>closed"]);
  const late = details({ name: "group", open: "" });
  document.body.append(late);
  assert.deepEqual([b.open, late.open], [true, false]);
  for (const node of [a, b, c, late]) node.remove();
});
