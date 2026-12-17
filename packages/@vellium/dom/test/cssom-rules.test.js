// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { CSSFontFaceRule, CSSRule, CSSStyleRule, createSheet } from "../dist/stylesheet.js";

function sheetOf(...rules) {
  const owner = { hasAttribute: () => false };
  return createSheet(owner, null, {
    read: () => [...rules],
    parse: text => /^[^{}]+\{[^{}]*\}$/.test(text) ? text.trim() : null,
    insert: (index, rule) => rules.splice(index, 0, rule),
    remove: index => rules.splice(index, 1),
  });
}

test("style rules expose their selector and declarations, and other rules do not", () => {
  const sheet = sheetOf('a[title="{"], b { color: red; margin: 0px; }', "@media print { a { color: blue; } }");
  const [style, media] = sheet.cssRules;
  assert.equal(sheet.rules, sheet.cssRules);
  assert.ok(style instanceof CSSStyleRule);
  assert.equal(style.selectorText, 'a[title="{"], b');
  assert.equal(style.style.color, "red");
  assert.equal(style.style.cssText, "color: red; margin: 0px;");
  assert.ok(media instanceof CSSRule && !(media instanceof CSSStyleRule));
});

test("editing a style rule replaces it in the sheet and keeps the object", () => {
  const rules = ["a { color: red; }", "b { color: blue; }"];
  const sheet = sheetOf(...rules);
  const [, second] = sheet.cssRules;
  second.style.setProperty("width", "5px");
  second.selectorText = "p";
  assert.equal(sheet.cssRules[1], second);
  assert.equal(second.cssText, "p { color: blue; width: 5px; }");
  second.selectorText = "{}";
  assert.equal(second.selectorText, "p");
});

test("font face rules expose their descriptors", () => {
  const sheet = sheetOf('@font-face { font-family: "Own Face"; src: url("data:font/woff2;base64,AA=="); unicode-range: U+0-FF; }');
  const [rule] = sheet.cssRules;
  assert.ok(rule instanceof CSSFontFaceRule);
  assert.equal(rule.style.getPropertyValue("font-family"), '"Own Face"');
  assert.equal(rule.style.src, 'url("data:font/woff2;base64,AA==")');
  rule.style.color = "red";
  rule.style.setProperty("font-display", "swap");
  assert.equal(rule.cssText, '@font-face { font-family: "Own Face"; src: url("data:font/woff2;base64,AA=="); unicode-range: U+0-FF; font-display: swap; }');
});
