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

test("each element that is drawn has its interface, and others have none", () => {
  const { SVGGElement, SVGCircleElement, SVGGeometryElement, SVGTSpanElement, SVGTextContentElement } = global;
  assert.ok(svg("g", {}) instanceof SVGGElement);
  assert.ok(svg("circle", {}) instanceof SVGCircleElement && svg("circle", {}) instanceof SVGGeometryElement);
  assert.ok(svg("tspan", {}) instanceof SVGTSpanElement && svg("tspan", {}) instanceof SVGTextContentElement);
  assert.equal(svg("animate", {}).constructor.name, "SVGElement");
  for (const name of ["SVGAnimateElement", "SVGForeignObjectElement", "SVGFETurbulenceElement"]) assert.equal(name in global, false, name);
});

test("the points of a shape follow its attribute and write it", () => {
  const shape = svg("polygon", { points: "0 0 10 0 10 10" });
  const { points } = shape;
  assert.equal(points, shape.points);
  points.getItem(1).x = 5;
  assert.equal(shape.getAttribute("points"), "0 0 5 0 10 10");
  const old = points.getItem(0);
  shape.setAttribute("points", "1 2");
  old.x = 9;
  assert.equal(shape.getAttribute("points"), "1 2");
  assert.deepEqual([points.length, points[0].y, [...points].length], [1, 2, 1]);
  // A point can be in one place only, so the list takes a copy.
  points.appendItem(points.getItem(0)).x = 7;
  assert.equal(shape.getAttribute("points"), "1 2 7 2");
  assert.throws(() => points.getItem(2), { name: "IndexSizeError" });
  assert.throws(() => points.appendItem({ x: 1 }), TypeError);
});

test("transforms are made by an <svg> and put in lists", () => {
  const drawing = svg("svg", {}), group = svg("g", { transform: "translate(1)" });
  const turn = drawing.createSVGTransform();
  turn.setRotate(90, 0, 0);
  group.transform.baseVal.appendItem(turn);
  assert.equal(group.getAttribute("transform"), "translate(1 0) rotate(90)");
  turn.setScale(2, 3);
  assert.equal(group.getAttribute("transform"), "translate(1 0) scale(2 3)");
  group.transform.baseVal.removeItem(1);
  turn.setScale(9, 9);
  assert.equal(group.getAttribute("transform"), "translate(1 0)");
});

test("keywords are numbers, and numbers in pairs have a name each", () => {
  const gradient = svg("linearGradient", { spreadMethod: "repeat" });
  assert.deepEqual([gradient.spreadMethod.baseVal, gradient.gradientUnits.baseVal], [3, 2]);
  gradient.gradientUnits.baseVal = 1;
  assert.equal(gradient.getAttribute("gradientUnits"), "userSpaceOnUse");
  assert.throws(() => { gradient.gradientUnits.baseVal = 3; }, TypeError);
  const blur = svg("feGaussianBlur", { stdDeviation: "2" });
  blur.stdDeviationY.baseVal = 5;
  assert.deepEqual([blur.getAttribute("stdDeviation"), blur.stdDeviationX.baseVal], ["2 5", 2]);
});
