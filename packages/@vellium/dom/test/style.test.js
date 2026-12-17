// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import v8 from "node:v8";
import vm from "node:vm";
import { createDocument } from "../dist/document.js";
import { Journal, RECORD_BYTES } from "../dist/journal.js";
import { CSSStyleDeclaration } from "../dist/style.js";

function inline(text = "") {
  return new CSSStyleDeclaration({ read: () => text, commit: next => { text = next; } });
}

test("inline styles keep every property the engine draws", () => {
  const style = inline();
  style.rotate = "15deg";
  style.placeItems = "center";
  style.strokeLinejoin = "round";
  style.webkitUserSelect = "none";
  assert.equal(style.cssText, "rotate: 15deg; place-items: center; stroke-linejoin: round; -webkit-user-select: none;");
  assert.ok("transitionTimingFunction" in style);
});

test("a property the engine does not know is not a style property", () => {
  const style = inline("column-count: 2; color: red;");
  assert.equal("columnCount" in style, false);
  assert.equal(style.cssText, "color: red;");
});

test("a styled element stays within its memory budget", () => {
  // Long documents hold thousands of these, so closures or objects made per element add up.
  v8.setFlagsFromString("--expose_gc");
  const gc = vm.runInNewContext("gc");
  const document = createDocument(new Journal(bytes => new DataView(bytes).getUint32(0, true) / RECORD_BYTES));
  const elements = Array.from({ length: 5000 }, () => null);
  const build = () => {
    const element = document.createElement("p");
    element.setAttribute("hidden", "");
    element.style.height = "20px";
    return element;
  };
  build();
  gc();
  const before = process.memoryUsage().heapUsed;
  for (let index = 0; index < elements.length; index++) elements[index] = build();
  gc();
  const each = (process.memoryUsage().heapUsed - before) / elements.length;
  assert.ok(each < 950, `${each.toFixed()} bytes an element; the budget is 950`);
});
