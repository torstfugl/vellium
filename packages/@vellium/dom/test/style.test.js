// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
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
