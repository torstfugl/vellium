// SPDX-License-Identifier: MIT
// The expected values are Chromium's.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";

const global = {};
installDOM(global);
const { DOMMatrix, DOMMatrixReadOnly, DOMPoint, DOMPointReadOnly, DOMQuad, DOMRect, DOMRectReadOnly, DOMRectList } = global;

const flat = ({ a, b, c, d, e, f }) => [a, b, c, d, e, f];
function near(actual, expected) {
  assert.equal(actual.length, expected.length);
  for (const [index, value] of expected.entries()) {
    assert(Math.abs(actual[index] - value) < 1e-9, `${index}: ${actual[index]} is not ${value}`);
  }
}

test("a matrix reads a transform list", () => {
  const cases = {
    "": [1, 0, 0, 1, 0, 0],
    none: [1, 0, 0, 1, 0, 0],
    "matrix(1.23456, 0, 0, 2, -7.5, 1e2)": [1.23456, 0, 0, 2, -7.5, 100],
    "translate(1in, 2pc) scale(50%)": [0.5, 0, 0, 0.5, 96, 32],
    "rotate(90deg)translateX(10px)": [0, 1, -1, 0, 0, 10],
    "ROTATE(calc(1turn / 8 + 0deg)) /* no turn */": [Math.SQRT1_2, Math.SQRT1_2, -Math.SQRT1_2, Math.SQRT1_2, 0, 0],
    "translate(clamp(1px, 5px, 3px), min(2cm, 4px))": [1, 0, 0, 1, 3, 4],
    "rotateZ(100grad)": [0, 1, -1, 0, 0, 0],
    "scale(1": [1, 0, 0, 1, 0, 0],
  };
  for (const [text, expected] of Object.entries(cases)) {
    const matrix = new DOMMatrix(text);
    near(flat(matrix), expected);
    assert(matrix.is2D, text);
  }
  assert.equal(new DOMMatrixReadOnly("translate3d(1px, 2px, 0px)").is2D, false);
  assert.equal(new DOMMatrix("perspective(0px)").m34, -1);
  for (const text of [" ", "none none", "inherit", "translate(1em)", "translate(10%)", "translate(1)", "scale(calc(1% * 2))", "scale()", "scale(1,)",
    "scale (2)", "scale(2), scale(3)", "scale(1))", "rotate(1px)", "translate(1px 2px)", "perspective(-1px)", null]) {
    assert.throws(() => new DOMMatrix(text), { name: "SyntaxError" }, String(text));
  }
  assert.deepEqual(flat(new DOMMatrix(new DOMMatrix([1, 2, 3, 4, 5, 6]))), [1, 2, 3, 4, 5, 6]);
});

test("a matrix changes itself or gives a new one", () => {
  const base = new DOMMatrix([1, 2, 3, 4, 5, 6]);
  assert.deepEqual(flat(base.translate(10, 20)), [1, 2, 3, 4, 75, 106]);
  assert.deepEqual(flat(base.scale(2)), [2, 4, 6, 8, 5, 6]);
  assert.deepEqual(flat(base.scale(2, 3, 1, 1, 1)), [2, 4, 9, 12, -2, -4]);
  assert.deepEqual(flat(base.rotate(90)), [3, 4, -1, -2, 5, 6]);
  assert.deepEqual(flat(base.flipX()), [-1, -2, 3, 4, 5, 6]);
  assert.deepEqual(flat(base.multiply({ e: 1 })), [1, 2, 3, 4, 6, 8]);
  near(flat(base.inverse()), [-2, 1, 1.5, -0.5, 1, -2]);
  near(flat(base.skewX(45)), [1, 2, 4, 6, 5, 6]);
  assert.deepEqual(flat(base), [1, 2, 3, 4, 5, 6], "the matrix itself is as it was");
  assert.equal(base.translateSelf(1), base);
  assert.deepEqual(flat(base.preMultiplySelf({ f: 1 })), [1, 2, 3, 4, 6, 9]);
  assert.equal(base.rotate(1, 0, 0).is2D, false);
  assert.equal(base.translate(0, 0, 1).is2D, false);
  assert.equal(base.rotate(0, 0, 5).is2D, true);
  assert.equal(String(base.setMatrixValue("scale(2)")), "matrix(2, 0, 0, 2, 0, 0)");
  base.m33 = 4;
  assert.equal(String(base), "matrix3d(2, 0, 0, 0, 0, 2, 0, 0, 0, 0, 4, 0, 0, 0, 0, 1)");
  const flattened = new DOMMatrix([1, 1, 1, 1, 0, 0]).inverse();
  assert(Number.isNaN(flattened.a) && !flattened.is2D);
  assert.throws(() => String(flattened), { name: "InvalidStateError" });
});

test("a matrix takes sequences, arrays and dictionaries", () => {
  assert.throws(() => new DOMMatrix([1, 2, 3]), TypeError);
  assert.equal(new DOMMatrix(new Float32Array(16)).is2D, false);
  assert.throws(() => DOMMatrix.fromFloat32Array([1, 2, 3, 4, 5, 6]), TypeError);
  assert.deepEqual(flat(DOMMatrix.fromFloat64Array(new Float64Array([1, 2, 3, 4, 5, 6]))), [1, 2, 3, 4, 5, 6]);
  assert.deepEqual([...new DOMMatrix([1, 2, 3, 4, 5, 6]).toFloat32Array()], [1, 2, 0, 0, 3, 4, 0, 0, 0, 0, 1, 0, 5, 6, 0, 1]);
  assert.throws(() => DOMMatrixReadOnly.fromMatrix({ a: 1, m11: 2 }), TypeError);
  assert.throws(() => DOMMatrixReadOnly.fromMatrix({ is2D: true, m13: 1 }), TypeError);
  assert.equal(DOMMatrixReadOnly.fromMatrix({ is2D: false }).is2D, false);
  assert(!(DOMMatrixReadOnly.fromMatrix() instanceof DOMMatrix));
  assert(new DOMMatrixReadOnly().translate(1) instanceof DOMMatrix);
  assert.throws(() => { "use strict"; new DOMMatrixReadOnly().a = 2; }, TypeError);
  assert.equal(global.WebKitCSSMatrix, DOMMatrix);
  assert.deepEqual(Object.keys(new DOMMatrix().toJSON()).slice(-4), ["m43", "m44", "is2D", "isIdentity"]);
});

test("points, rectangles and quads", () => {
  const point = new DOMPoint(1, 2);
  assert.deepEqual(point.toJSON(), { x: 1, y: 2, z: 0, w: 1 });
  point.x = "7";
  assert.equal(point.x, 7);
  assert(point instanceof DOMPointReadOnly);
  assert.deepEqual(point.matrixTransform({ a: 2, f: 5 }).toJSON(), { x: 14, y: 7, z: 0, w: 1 });
  assert.deepEqual(new DOMMatrix("translateZ(3px)").transformPoint({ w: 2 }).toJSON(), { x: 0, y: 0, z: 6, w: 2 });
  assert.throws(() => DOMPoint.fromPoint(5), TypeError);

  const rect = DOMRect.fromRect({ x: 5, width: -3, height: 4 });
  assert(rect instanceof DOMRectReadOnly);
  assert.deepEqual([rect.left, rect.right, rect.top, rect.bottom], [2, 5, 0, 4]);
  rect.height = 9;
  assert.equal(JSON.stringify(rect), '{"x":5,"y":0,"width":-3,"height":9,"top":0,"right":5,"bottom":9,"left":2}');
  const members = [];
  for (const name in rect) members.push(name);
  assert.deepEqual(members.sort(), ["bottom", "height", "left", "right", "toJSON", "top", "width", "x", "y"]);
  assert.deepEqual(Object.keys(rect), []);

  const quad = DOMQuad.fromRect({ x: 1, y: 2, width: 3, height: 4 });
  assert.deepEqual(quad.p3.toJSON(), { x: 4, y: 6, z: 0, w: 1 });
  quad.p1.x = -1;
  assert.deepEqual(quad.getBounds().toJSON(), { x: -1, y: 2, width: 5, height: 4, top: 2, right: 4, bottom: 6, left: -1 });
  assert.equal(DOMQuad.fromQuad({ p2: { y: 3 } }).getBounds().height, 3);
  assert.throws(() => new DOMRectList(), TypeError);
});
