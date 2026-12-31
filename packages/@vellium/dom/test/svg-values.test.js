// SPDX-License-Identifier: MIT
// What the values of SVG elements say without a layout. The compat test
// `library-details` compares those with one to Chromium.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";

const global = {};
const document = installDOM(global);

function svg(name, attributes) {
  const element = document.createElementNS("http://www.w3.org/2000/svg", name);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  return element;
}

test("the sizes of an <svg> are lengths that follow and write its attributes", () => {
  const element = svg("svg", { width: "2in", height: "bad", viewBox: "1 2, 30 40" });
  const { baseVal } = element.width;
  assert.deepEqual([baseVal.unitType, baseVal.value, baseVal.valueInSpecifiedUnits, baseVal.valueAsString], [8, 192, 2, "2in"]);
  baseVal.value = 96;
  assert.equal(element.getAttribute("width"), "1in");
  assert.equal(element.height.baseVal.valueAsString, "100%");
  const { x, y, width, height } = element.viewBox.baseVal;
  assert.deepEqual([x, y, width, height], [1, 2, 30, 40]);
});

test("a transform is a list, and one with a mistake has nothing", () => {
  const element = svg("g", { transform: "translate(10 20), scale(2)rotate(90)" });
  const list = element.transform.baseVal;
  assert.deepEqual([list.length, list.getItem(0).type, list.getItem(2).angle], [3, 2, 90]);
  const { a, b, c, d, e, f } = list.consolidate().matrix;
  assert.deepEqual([a, b, c, d, e, f].map(value => Math.round(value * 1e6) / 1e6 + 0), [0, 2, -2, 0, 10, 20]);
  assert.throws(() => list.getItem(3), { name: "IndexSizeError" });
  element.setAttribute("transform", "translate(1) nothing(2)");
  assert.equal(list.consolidate(), null);
});

test("the class name of an SVG element is an object, and its list still writes the attribute", () => {
  const element = svg("svg", { class: "a" });
  element.classList.add("b");
  assert.deepEqual([element.className.baseVal, element.getAttribute("class")], ["a b", "a b"]);
  element.className.baseVal = "c";
  assert.equal(element.classList.contains("c"), true);
});

test("inert is a boolean attribute", () => {
  const element = document.createElement("div");
  element.inert = 1;
  assert.deepEqual([element.inert, element.getAttribute("inert")], [true, ""]);
  element.inert = false;
  assert.equal(element.hasAttribute("inert"), false);
});
