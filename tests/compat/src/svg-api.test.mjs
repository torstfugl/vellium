// SPDX-License-Identifier: MIT
// What scripts read of SVG elements is as in Chromium: the interface of each
// element, its values and how they are written back, and where the characters
// of texts are.

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const font = fs.readFileSync(new URL("../../reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2", import.meta.url)).toString("base64");

/** Numbers may be as far apart as fonts round, and on curves and where glyphs are stretched a little more.
 * Chromium rounds the ascent and the descent at the size on the screen, which is up to half a pixel each for the scaled text. */
function near(seen, expected, allowed, about) {
  if (typeof expected === "number" && typeof seen === "number") {
    assert.ok(Math.abs(seen - expected) <= allowed, `${about}: ${seen} and not ${expected}`);
  } else if (Array.isArray(expected) && Array.isArray(seen)) {
    assert.equal(seen.length, expected.length, `${about}: ${JSON.stringify(seen)} and not ${JSON.stringify(expected)}`);
    expected.forEach((each, at) => near(seen[at], each, allowed, `${about}[${at}]`));
  } else assert.deepEqual(seen, expected, about);
}
async function compare(page, allowed, more = () => allowed) {
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8>${page}`, result, { width: 800, height: 600 });
  assert.ok(Object.keys(expected).length > 0);
  for (const name of Object.keys(expected)) near(seen[name], expected[name], more(name), name);
}

test("SVG elements have the interfaces and values of Chromium", gated, () => compare(`<svg id=svg width=200 height=100 viewBox="0 0 400 200" font-size=10></svg><script>${String.raw`
const names = "svg g defs symbol use image switch a title desc metadata path rect circle ellipse line polyline polygon text tspan textPath marker pattern mask clipPath linearGradient radialGradient stop filter feBlend feColorMatrix feComponentTransfer feFuncR feFuncG feFuncB feFuncA feComposite feDropShadow feFlood feGaussianBlur feImage feMerge feMergeNode feOffset".split(" ");
const make = (name, attributes = {}) => {
  const element = document.createElementNS("http://www.w3.org/2000/svg", name);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  svg.append(element);
  return element;
};
const show = (value) => {
  if (value === null || typeof value !== "object") return typeof value === "number" ? Math.round(value * 1000) / 1000 : value;
  if (value instanceof SVGLength || value instanceof SVGAngle) return [value.unitType, show(value.value), show(value.valueInSpecifiedUnits)];
  if (value instanceof SVGNumber) return show(value.value);
  if (value instanceof SVGTransform) return [value.type, show(value.angle), show(value.matrix)];
  if (value instanceof SVGMatrix) return [value.a, value.b, value.c, value.d, value.e, value.f].map(show);
  if (value instanceof SVGRect) return [value.x, value.y, value.width, value.height].map(show);
  if (value instanceof SVGPoint) return [value.x, value.y].map(show);
  if (value instanceof SVGPreserveAspectRatio) return [value.align, value.meetOrSlice];
  if ("numberOfItems" in value) return Array.from({ length: value.numberOfItems }, (_, index) => show(value.getItem(index)));
  return "baseVal" in value ? show(value.baseVal) : String(value);
};
const result = {};
const skipped = new Set(["transform", "nearestViewportElement", "farthestViewportElement", "requiredExtensions", "systemLanguage", "animatedPoints", "referrerPolicy", "relList", "ping",
  "interestForElement", "currentScale", "currentTranslate", "zoomAndPan", "decoding", "crossOrigin", "side"]);
// Filters resolve percentages by the box that they are for, and a text without a length has none here.
const unresolved = (element, name) => element.localName.startsWith("fe") && ["x", "y", "width", "height"].includes(name);
const values = (element) => {
  const found = [];
  for (let type = Object.getPrototypeOf(element); type !== SVGElement.prototype; type = Object.getPrototypeOf(type)) {
    for (const [name, { get }] of Object.entries(Object.getOwnPropertyDescriptors(type)).sort(([a], [b]) => a < b ? -1 : 1)) {
      if (!get || skipped.has(name) || name === "viewBox" && !element.hasAttribute(name)) continue;
      if (unresolved(element, name)) found.push(name, element[name].baseVal.valueAsString);
      else if (name !== "textLength" || element.hasAttribute(name)) found.push(name, show(element[name]), element[name] === element[name] || typeof element[name]);
    }
  }
  return found;
};
for (const name of names) {
  const element = make(name), chain = [];
  for (let type = element.constructor; type !== Element; type = Object.getPrototypeOf(type)) chain.push(type.name);
  result["interfaces of " + name] = [chain, String(element), Object.keys(element.constructor).filter((name) => !/ZOOMANDPAN|SIDETYPE/.test(name))];
  result["defaults of " + name] = values(element);
}
const said = {
  svg: { x: "1", y: "10%", width: "50%", height: "3em", viewBox: "1 2 3 4", preserveAspectRatio: "xMinYMax slice" },
  rect: { x: "10%", y: "10%", width: "5%", height: "2cm", rx: "1.5", ry: "bad" }, circle: { cx: "1in", cy: "5%", r: "10%" }, ellipse: { rx: "2em", ry: "3pt" },
  line: { x1: "1", y1: "2", x2: "50%", y2: "1e1" }, polygon: { points: "0,0 10,0 10.5,-3 7" }, polyline: { points: "0 0,1 1 x 5" }, path: { pathLength: "12.5" },
  text: { x: "1 2em 3%", y: "5", dx: "1,2", dy: "bad", rotate: "10 20", textLength: "50", lengthAdjust: "spacingAndGlyphs" },
  textPath: { startOffset: "10", method: "stretch", spacing: "auto", href: "#p" }, image: { href: "a.png", x: "3", width: "4" }, use: { href: "#a" },
  marker: { refX: "5", refY: "50%", markerWidth: "10", orient: "45deg", markerUnits: "userSpaceOnUse", viewBox: "0 0 10 10" },
  pattern: { patternUnits: "userSpaceOnUse", patternContentUnits: "objectBoundingBox", patternTransform: "rotate(45)", width: "10" }, clipPath: { clipPathUnits: "objectBoundingBox" },
  mask: { maskUnits: "userSpaceOnUse", x: "5" }, linearGradient: { x1: "0.5", y2: "100%", gradientUnits: "userSpaceOnUse", gradientTransform: "scale(2)", spreadMethod: "repeat" },
  radialGradient: { cx: "0.3", cy: "20", r: "5", fy: "2" }, stop: { offset: "25%" }, filter: { x: "0", primitiveUnits: "objectBoundingBox" },
  feBlend: { in: "a", in2: "b", mode: "color-dodge", result: "c" }, feColorMatrix: { type: "saturate", values: "0.5" }, feComposite: { operator: "arithmetic", k1: "0.5", k4: "2" },
  feFuncR: { type: "table", tableValues: "0 1", slope: "2" }, feGaussianBlur: { stdDeviation: "3" }, feDropShadow: { stdDeviation: "1 4", dx: "5" }, feOffset: { dx: "1", dy: "2" },
};
for (const [name, attributes] of Object.entries(said)) result["values of " + name] = values(make(name, attributes));

// How values are written.
const writes = [];
const wrote = (element, attribute, change) => {
  let out;
  try { out = show(change(element)); } catch (error) { out = error.name; }
  writes.push([String(change).slice(0, 120), out, element.getAttribute(attribute)]);
};
const L = SVGLength;
wrote(make("circle", { r: "5" }), "r", (e) => { e.r.baseVal.value = 7.5; });
wrote(make("circle", { r: "50%" }), "r", (e) => { e.r.baseVal.valueInSpecifiedUnits = 25; return e.r; });
wrote(make("circle"), "r", (e) => { e.r.baseVal.valueAsString = "2em"; return e.r; });
wrote(make("circle"), "r", (e) => { e.r.baseVal.valueAsString = "two"; });
wrote(make("circle"), "r", (e) => { e.r.baseVal.newValueSpecifiedUnits(L.SVG_LENGTHTYPE_IN, 2); return e.r; });
wrote(make("circle", { r: "96" }), "r", (e) => { e.r.baseVal.convertToSpecifiedUnits(L.SVG_LENGTHTYPE_IN); return e.r; });
wrote(make("circle"), "r", (e) => { e.r.baseVal.convertToSpecifiedUnits(99); });
const points = () => make("polygon", { points: "0 0 10 0 10 10" });
wrote(points(), "points", (e) => { e.points.getItem(1).x = 5; return e.points; });
wrote(points(), "points", (e) => { const p = svg.createSVGPoint(); p.x = 3; p.y = 4; e.points.appendItem(p); p.x = 6; return e.points; });
wrote(points(), "points", (e) => show(e.points.removeItem(0)));
wrote(points(), "points", (e) => { e.points.insertItemBefore(e.points.getItem(2), 0); return e.points; });
wrote(points(), "points", (e) => { const p = svg.createSVGPoint(); e.points.replaceItem(p, 1); return e.points; });
wrote(points(), "points", (e) => { e.points.initialize(svg.createSVGPoint()); return e.points.length; });
wrote(points(), "id", (e) => { e.points.clear(); return e.points; });
wrote(points(), "points", (e) => e.points.getItem(3));
wrote(points(), "points", (e) => { e.points.appendItem({ x: 1, y: 2 }); });
wrote(points(), "points", (e) => [e.points[0].x, e.points[2].y, e.points[3], [...e.points].length, 1 in e.points].join());
wrote(points(), "points", (e) => { const first = e.points.getItem(0); e.setAttribute("points", "9 9"); first.x = 1; return e.points; });
const g = (transform = "translate(1) scale(2)") => make("g", { transform });
wrote(g(), "transform", (e) => { e.transform.baseVal.getItem(0).setRotate(45, 1, 2); return e.transform; });
wrote(g(), "transform", (e) => { e.transform.baseVal.getItem(1).setRotate(45, 0, 0); return e.transform; });
wrote(g(), "transform", (e) => { const t = svg.createSVGTransform(); t.setTranslate(5, 6); e.transform.baseVal.appendItem(t); t.setScale(2, 3); return e.transform; });
wrote(g(), "transform", (e) => { const t = svg.createSVGTransform(); t.setSkewX(10); e.transform.baseVal.insertItemBefore(t, 0); t.setMatrix(svg.createSVGMatrix().translate(3, 4)); return t; });
wrote(g(), "transform", (e) => { const m = svg.createSVGMatrix(); m.e = 7; e.transform.baseVal.initialize(e.transform.baseVal.createSVGTransformFromMatrix(m)); return e.transform; });
wrote(make("text", { x: "1 2" }), "x", (e) => { const l = svg.createSVGLength(); l.valueAsString = "3em"; e.x.baseVal.appendItem(l); return e.x; });
wrote(make("text", { x: "1 2" }), "x", (e) => { e.x.baseVal.getItem(0).value = 8; return e.x; });
wrote(make("text", { rotate: "1 2" }), "rotate", (e) => { const n = svg.createSVGNumber(); n.value = 9; e.rotate.baseVal.appendItem(n); return e.rotate; });
wrote(make("linearGradient"), "gradientUnits", (e) => { e.gradientUnits.baseVal = 1; return e.gradientUnits; });
wrote(make("linearGradient"), "gradientUnits", (e) => { e.gradientUnits.baseVal = 0; });
wrote(make("linearGradient"), "gradientUnits", (e) => { e.gradientUnits.baseVal = 9; });
wrote(make("stop"), "offset", (e) => { e.offset.baseVal = 0.5; return e.offset; });
wrote(make("feGaussianBlur", { stdDeviation: "1" }), "stdDeviation", (e) => { e.stdDeviationX.baseVal = 3; return e.stdDeviationY; });
wrote(make("feGaussianBlur"), "id", (e) => { e.setStdDeviation(3, 4); return e.stdDeviationY; });
wrote(make("marker"), "orient", (e) => { e.setOrientToAuto(); return e.orientType; });
wrote(make("marker"), "orient", (e) => { const a = svg.createSVGAngle(); a.valueAsString = "30grad"; e.setOrientToAngle(a); return e.orientAngle; });
wrote(make("marker", { orient: "auto-start-reverse" }), "orient", (e) => e.orientType);
wrote(make("symbol"), "preserveAspectRatio", (e) => { e.preserveAspectRatio.baseVal.align = 3; return e.preserveAspectRatio; });
wrote(make("symbol"), "preserveAspectRatio", (e) => { e.preserveAspectRatio.baseVal.meetOrSlice = 2; return e.preserveAspectRatio; });
wrote(make("symbol"), "preserveAspectRatio", (e) => { e.preserveAspectRatio.baseVal.align = 11; });
wrote(make("use"), "id", (e) => { e.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", "#a"); const old = e.href.baseVal; e.href.baseVal = "#b"; return old + e.href.baseVal + e.getAttribute("xlink:href"); });
wrote(make("g", { id: "inside" }), "id", () => [svg.getElementById("inside").localName, svg.getElementById("nope")].join());
result.writes = writes;

const shapes = {
  rect: { x: 10, y: 10, width: 20, height: 20 }, hollow: { d: "M0 0H40V40H0ZM10 10H30V30H10Z", "fill-rule": "evenodd" }, wound: { d: "M0 0H40V40H0ZM10 10H30V30H10Z" },
  line: { x1: 5, y1: 5, x2: 30, y2: 30, "stroke-width": 6 }, capped: { d: "M10 20H30", "stroke-width": 10, "stroke-linecap": "round", stroke: "red" }, unfilled: { d: "M0 0L40 0L20 40", fill: "none", stroke: "none" },
  moved: { d: "M0 0H20V20H0Z", transform: "translate(100 100)" }, clipped: { d: "M0 0H20V20H0Z", "clip-path": "url(#none)", "pointer-events": "none" },
};
for (const [name, attributes] of Object.entries(shapes)) {
  const shape = make({ rect: "rect", line: "line" }[name] ?? "path", attributes), at = svg.createSVGPoint();
  const seen = [];
  for (const y of [-3, 1.5, 9.2, 14.6, 20.3, 27.7, 33]) {
    for (const x of [-3, 1.7, 9.4, 15.1, 22.6, 31.2, 37]) {
      at.x = x; at.y = y;
      seen.push((shape.isPointInFill(at) ? 1 : 0) + (shape.isPointInStroke({ x, y }) ? 2 : 0));
    }
  }
  result["points in " + name] = seen.join("");
}
result.detached = [document.createElementNS("http://www.w3.org/2000/svg", "path").isPointInFill({ x: 0, y: 0 }), document.createElementNS("http://www.w3.org/2000/svg", "text").getNumberOfChars()];
window.result = result;
`}</script>`, 0.001));

const texts = {
  plain: `<text x=10 y=50>Hello, world</text>`,
  spaces: `<text x=10 y=50>  two   words
    and  more  </text>`,
  kept: `<text x=10 y=50 style="white-space:pre">  two   words </text>`,
  middle: `<text x=200 y=50 text-anchor=middle>Middle</text>`,
  end: `<text x=200 y=50 text-anchor=end>The end</text>`,
  tspans: `<text x=10 y=50>one <tspan font-size=24>two</tspan> <tspan dy=20 fill=red>three</tspan> four</text>`,
  places: `<text x="10 40 80" y="50 60">abcdef</text>`,
  moves: `<text x=10 y=50 dx="0 5 -3" dy="4 4 4">abcdef</text>`,
  turned: `<text x=50 y=50 rotate="0 30 60 90">abcdef</text>`,
  chunks: `<text x="50 250" y=50 text-anchor=middle>a<tspan x=100 y=90>bcd</tspan>ef</text>`,
  path: `<text><textPath href=#curve startOffset=20>Along the curve</textPath></text>`,
  long: `<text><textPath href=#curve startOffset="50%" text-anchor=middle>This text goes on for longer than the path that it is on does</textPath></text>`,
  spread: `<text x=10 y=50 textLength=200>spread</text>`,
  stretched: `<text x=10 y=50 textLength=200 lengthAdjust=spacingAndGlyphs>stretch</text>`,
  letters: `<text x=10 y=50 letter-spacing=3 word-spacing=10>a b c</text>`,
  mark: `<text x=10 y=50>ae\u0301b</text>`,
  baseline: `<text x=10 y=50 dominant-baseline=middle>xyz</text>`,
  scaled: `<g transform="scale(2)"><text x=10 y=25>scaled</text></g>`,
  empty: `<text x=10 y=50></text>`,
  hidden: `<text x=10 y=50 style="display:none">hidden</text>`,
  inside: `<text x=10 y=50>out <tspan id=target>in</tspan> out</text>`,
};
test("the characters of SVG texts are where Chromium has them", gated, () => compare(`<style>
  @font-face { font-family: Sans; src: url(data:font/woff2;base64,${font}) } text { font: 16px Sans }</style>
<svg width=700 height=300><path id=curve d="M20 80C100 20 200 140 300 80" fill=none />
${Object.entries(texts).map(([name, markup]) => `<g data-name=${name}>${markup}</g>`).join("\n")}</svg><script>${String.raw`
document.fonts.load("16px Sans").then(() => {
  const result = {};
  const attempt = (what) => { try { return what(); } catch (error) { return error.name; } };
  const point = ({ x, y }) => [x, y];
  for (const group of document.querySelectorAll("g[data-name]")) {
    const text = group.querySelector("#target") ?? group.querySelector("textPath, text"), { name } = group.dataset;
    const count = text.getNumberOfChars();
    result[name + " length"] = [count, text.getComputedTextLength(), attempt(() => text.getSubStringLength(1, 2)), attempt(() => text.getSubStringLength(0, 100)), attempt(() => text.getSubStringLength(count, 1))];
    for (let at = 0; at <= count; at++) {
      const place = [attempt(() => point(text.getStartPositionOfChar(at))), attempt(() => point(text.getEndPositionOfChar(at))), attempt(() => text.getRotationOfChar(at)),
        attempt(() => { const { x, y, width, height } = text.getExtentOfChar(at); return [x, y, width, height]; })];
      result[name + " " + at] = place;
      if (at < count) {
        const { x, y, width, height } = text.getExtentOfChar(at);
        result[name + " at the middle of " + at] = width === 0 ? null : text.getCharNumAtPosition({ x: x + width / 2, y: y + height / 2 });
      }
    }
    result[name + " elsewhere"] = text.getCharNumAtPosition({ x: 650, y: 280 });
  }
  window.result = result;
});
`}</script>`, 0.06, (name) => /^scaled \d/.test(name) ? 1 : /^(path|long|stretched) \d/.test(name) ? 0.2 : 0.06));
