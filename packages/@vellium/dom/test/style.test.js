// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import v8 from "node:v8";
import vm from "node:vm";
import { createDocument, installDOM } from "../dist/document.js";
import { Journal, RECORD_BYTES } from "../dist/journal.js";
import { computedStyle, CSSStyleDeclaration } from "../dist/style.js";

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

test("inline styles keep what paints backgrounds, borders and strokes of text", () => {
  const style = inline();
  style.backgroundBlendMode = "multiply";
  style.borderImage = "linear-gradient(red, blue) 1";
  style.webkitTextFillColor = "transparent";
  style.webkitTextStroke = "1px red";
  assert.equal(style.cssText, "background-blend-mode: multiply; border-image: linear-gradient(red, blue) 1; "
    + "-webkit-text-fill-color: transparent; -webkit-text-stroke: 1px red;");
  for (const name of ["borderImageSlice", "borderImageSource", "borderImageWidth", "webkitBorderImage",
    "webkitTextStrokeColor", "webkitTextStrokeWidth"]) assert.ok(name in style, name);
});

test("inline styles keep masks by both of their names", () => {
  const style = inline();
  style.maskImage = "linear-gradient(#000, transparent)";
  style.webkitMaskComposite = "xor";
  assert.equal(style.cssText, "mask-image: linear-gradient(#000, transparent); -webkit-mask-composite: xor;");
  for (const name of ["mask", "maskClip", "maskComposite", "maskMode", "maskOrigin", "maskPosition", "maskRepeat",
    "maskSize", "maskType", "clipRule", "floodColor", "markerEnd", "stopColor", "textAnchor", "transformBox", "webkitMask", "webkitMaskImage", "webkitMaskPositionX", "webkitMaskSize"]) assert.ok(name in style, name);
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

test("declarations set one by one read the same as their text", () => {
  const values = ["1px", "red", "var(--a, 2px)", "url(a;b)", "calc(1px + 2%)", "\"a;b\"", "a/* b */c", "rgb(1 2 3 / 4%)", ""];
  const names = ["color", "--Tone", "--größe", "width", "background-image", "font-family", "scrollbar-width", "float"];
  let seed = 7;
  const next = limit => (seed = seed * 48271 % 2147483647) % limit;
  for (let round = 0; round < 200; round++) {
    const document = installDOM({});
    const [first, second] = [0, 1].map(() => document.body.appendChild(document.createElement("div")));
    for (let step = 0; step < 12; step++) {
      const element = next(4) === 0 ? second : first;
      const [name, value] = [names[next(names.length)], values[next(values.length)]];
      if (next(9) === 0) element.setAttribute("style", `width: 3px; ${name}: ${value}`);
      else element.style.setProperty(name, value, next(5) === 0 ? "important" : "");
      const copy = document.createElement("div");
      copy.setAttribute("style", element.getAttribute("style") ?? "");
      assert.deepEqual([...names, "height"].map(name => [element.style.getPropertyValue(name), element.style.getPropertyPriority(name)]),
        [...names, "height"].map(name => [copy.style.getPropertyValue(name), copy.style.getPropertyPriority(name)]));
      assert.equal(element.style.cssText, copy.style.cssText);
    }
  }
});

test("inline style text without functions reads as the same text with a comment in it does", () => {
  const document = installDOM({});
  const parts = ["color: red", " COLOR : blue ", "width:10px", "", "  ", "nonsense", ": 1px", "margin: 0 auto", "--x: a:b", "--x:", "height: ", "bogus: 1"];
  for (let seed = 0; seed < 500; seed++) {
    let state = seed * 7919;
    const text = Array.from({ length: 1 + seed % 6 }, () => parts[(state = state * 31 + 17 & 0xffff) % parts.length]).join(";");
    const [plain, general] = [text, `/**/${text}`].map(value => {
      const { style } = document.createElement("p");
      style.cssText = value;
      return [style.cssText, ...Array.from({ length: style.length }, (_, index) => style.item(index))];
    });
    assert.deepEqual(plain, general, text);
  }
});

test("a computed style names the writing mode, which an inline style does not take", () => {
  const document = installDOM({});
  const style = computedStyle(name => name === "color" ? "red" : "");
  assert.deepEqual([style.writingMode, style.getPropertyValue("text-orientation"), style.zoom, style.color], ["horizontal-tb", "mixed", "1", "red"]);
  assert("writingMode" in style);
  assert([...style].includes("color"));
  const inline = document.createElement("p").style;
  assert.equal(inline.writingMode, undefined);
  inline.cssText = "color: red; width: 1px";
  assert.deepEqual([...inline], ["color", "width"]);
});
