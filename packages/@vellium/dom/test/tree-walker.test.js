// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";

const global = {};
const document = installDOM(global);

test("a walker goes by the tree where an app replaces the getters of a node", () => {
  const root = document.createElement("div");
  const template = document.createElement("template");
  template.content.append(document.createElement("i"));
  root.append(template, document.createElement("b"));
  // React Aria shows React what is in the contents.
  Object.defineProperty(global.HTMLTemplateElement.prototype, "firstChild", { configurable: true, get() { return this.content.firstChild; } });
  try {
    const walker = document.createTreeWalker(root, global.NodeFilter.SHOW_ELEMENT);
    const names = [];
    while (walker.nextNode()) names.push(walker.currentNode.localName);
    assert.deepEqual(names, ["template", "b"]);
  } finally {
    delete global.HTMLTemplateElement.prototype.firstChild;
  }
});
