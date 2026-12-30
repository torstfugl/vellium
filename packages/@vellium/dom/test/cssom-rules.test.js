// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import {
  CSSConditionRule, CSSContainerRule, CSSFontFaceRule, CSSImportRule, CSSKeyframeRule, CSSKeyframesRule, CSSNestedDeclarations, CSSRule, CSSStartingStyleRule, CSSStyleRule,
  createSheet,
} from "../dist/stylesheet.js";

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

test("container rules expose their name and query, and all of several conditions", () => {
  const conditions = ["(width <= 520px)", "side (min-width: 10px) and (orientation: landscape)", "not (height > 1em)", "side not (width > 1px)",
    "style(--x: y)", "side style(--x: \",\")", "side", "nothing (width > 1px)", "a, b (width > min(1px, 2px))"];
  const sheet = sheetOf(...conditions.map(condition => `@container ${condition} { p { color: red; } }`));
  const rules = [...sheet.cssRules];
  for (const [index, rule] of rules.entries()) {
    assert.ok(rule instanceof CSSContainerRule && rule instanceof CSSConditionRule);
    assert.equal(rule.type, 0);
    assert.equal(rule.conditionText, conditions[index]);
    assert.equal(rule.cssRules[0].selectorText, "p");
    assert.equal(rule.cssRules[0].parentRule, rule);
  }
  assert.deepEqual(rules.map(rule => [rule.containerName, rule.containerQuery]), [
    ["", "(width <= 520px)"], ["side", "(min-width: 10px) and (orientation: landscape)"], ["", "not (height > 1em)"],
    ["side", "not (width > 1px)"], ["", "style(--x: y)"], ["side", "style(--x: \",\")"], ["side", ""], ["nothing", "(width > 1px)"], ["", ""],
  ]);
  assert.deepEqual(rules.at(-1).conditions, [{ name: "a", query: "" }, { name: "b", query: "(width > min(1px, 2px))" }]);
  assert.equal(rules[0].conditions, rules[0].conditions);
});

/** A sheet whose engine takes each text as it is, apart from what it cannot parse. */
function plainSheet(rules, { valid = () => true, ...source } = {}) {
  const owner = { hasAttribute: () => false };
  return createSheet(owner, null, {
    read: () => [...rules],
    parse: text => valid(text) ? text.trim().replace(/\s+/g, " ") : null,
    insert: (index, rule) => rules.splice(index, 0, rule),
    remove: index => rules.splice(index, 1),
    ...source,
  });
}

test("keyframes can be found, added, removed and edited", () => {
  const rules = ["@keyframes fade { 0% { opacity: 0; } 50%, 60% { opacity: 0.5; } 100% { opacity: 1; } }"];
  const valid = text => !/foo|\{ {2}\}/.test(text);
  const sheet = plainSheet(rules, { valid });
  const [fade] = sheet.cssRules;
  assert.ok(fade instanceof CSSKeyframesRule);
  assert.deepEqual([fade.name, fade.length, fade.type], ["fade", 3, CSSRule.KEYFRAMES_RULE]);
  assert.equal(fade[1], fade.cssRules[1]);
  assert.equal(fade[3], undefined);
  assert.equal(fade.findRule("from"), fade[0]);
  assert.equal(fade.findRule("50%,60%"), fade[1]);
  assert.equal(fade.findRule("50%"), null);
  const [first] = fade.cssRules;
  assert.ok(first instanceof CSSKeyframeRule && first instanceof CSSRule);
  assert.deepEqual([first.keyText, first.type, first.parentRule], ["0%", CSSRule.KEYFRAME_RULE, fade]);
  first.style.opacity = "0.2";
  first.keyText = "10%";
  assert.throws(() => { first.keyText = "foo"; }, { name: "SyntaxError" });
  fade.appendRule("70% { top: 0px; }");
  fade.appendRule("foo { top: 0px; }");
  fade.deleteRule("to");
  fade.deleteRule("33%");
  fade.name = "a b";
  assert.equal(rules[0], "@keyframes a\\ b { 10% { opacity: 0.2; } 50%, 60% { opacity: 0.5; } 70% { top: 0px; } }");
  assert.equal(fade.name, "a b");
  assert.equal(sheet.cssRules[0], fade);
});

test("a style rule keeps its nested rules apart from its declarations", () => {
  const rules = [".a { color: red; --x: {b: c}; @starting-style { opacity: 0; } &:hover { color: blue; } top: 0px; }"];
  const [rule] = plainSheet(rules).cssRules;
  assert.equal(rule.style.cssText, "color: red; --x: {b: c};");
  const [starting, hover, rest] = rule.cssRules;
  assert.ok(starting instanceof CSSStartingStyleRule);
  assert.ok(starting.cssRules[0] instanceof CSSNestedDeclarations);
  assert.ok(hover instanceof CSSStyleRule && rest instanceof CSSNestedDeclarations);
  assert.equal(rest.style.top, "0px");
  starting.cssRules[0].style.opacity = "0.5";
  rule.style.color = "green";
  rule.deleteRule(1);
  assert.equal(hover.parentRule, null);
  rule.insertRule("& b { top: 1px; }", 0);
  assert.equal(rules[0],
    ".a { color: green; --x: {b: c}; & b { top: 1px; } @starting-style { opacity: 0.5; } top: 0px; }");
});

test("scope, property, namespace and counter style rules say what they hold", () => {
  const rules = [
    '@namespace svg url("http://www.w3.org/2000/svg");',
    '@property --x { syntax: "<length>"; inherits: false; initial-value: 1px; }',
    '@property --y { syntax: "*"; inherits: true; }',
    "@scope (.card, :is(.a)) to (.content) { img { color: red; } }",
    "@scope to (.end) { }",
    "@scope { }",
    '@counter-style box { system: fixed 3; symbols: a "b;"; suffix: " "; }',
  ];
  const sheet = plainSheet(rules, { valid: text => !/: ;/.test(text) });
  const [svg, x, y, card, end, all, box] = sheet.cssRules;
  assert.deepEqual([svg.prefix, svg.namespaceURI, svg.type], ["svg", "http://www.w3.org/2000/svg", CSSRule.NAMESPACE_RULE]);
  assert.deepEqual([x.name, x.syntax, x.inherits, x.initialValue], ["--x", "<length>", false, "1px"]);
  assert.deepEqual([y.name, y.syntax, y.inherits, y.initialValue], ["--y", "*", true, null]);
  assert.deepEqual([card.start, card.end, card.cssRules.length], [".card, :is(.a)", ".content", 1]);
  assert.deepEqual([end.start, end.end, all.start, all.end], [null, ".end", null, null]);
  assert.deepEqual([box.name, box.system, box.symbols, box.suffix, box.pad], ["box", "fixed 3", 'a "b;"', '" "', ""]);
  box.system = "cyclic";
  box.system = "fixed 5";
  box.suffix = "";
  box.pad = '2 "0"';
  assert.equal(rules[6], '@counter-style box { system: fixed 5; symbols: a "b;"; suffix: " "; pad: 2 "0"; }');
  assert.throws(() => sheet.insertRule("@namespace a url(b);", 1), { name: "InvalidStateError" });
});

test("import rules give the sheet they import, but not one around it", () => {
  const files = {
    "https://app.test/css/a.css": ['@import url("b.css");', "p { color: red; }"],
    "https://app.test/css/b.css": ['@import url("a.css");'],
  };
  const rules = ['@import url("css/a.css") layer(x.y) supports(display: grid) screen, print;', '@import url("no.css") layer;'];
  let loads = 0;
  const sheet = plainSheet(rules, {
    base: () => "https://app.test/index.html", imported: url => files[url] ?? null, load: () => loads++,
  });
  const [first, second] = sheet.cssRules;
  assert.ok(first instanceof CSSImportRule);
  assert.deepEqual([first.href, first.layerName, first.supportsText, first.media.mediaText, first.media.length],
    ["css/a.css", "x.y", "display: grid", "screen, print", 2]);
  assert.deepEqual([second.layerName, second.supportsText, second.media.mediaText], ["", null, ""]);
  const imported = first.styleSheet;
  assert.equal(first.styleSheet, imported);
  assert.deepEqual([imported.href, imported.ownerRule, imported.parentStyleSheet, imported.ownerNode],
    ["https://app.test/css/a.css", first, sheet, null]);
  const inner = imported.cssRules[0].styleSheet;
  assert.equal(inner.href, "https://app.test/css/b.css");
  assert.equal(inner.cssRules[0].styleSheet, null);
  assert.equal(second.styleSheet.cssRules.length, 0);
  assert.throws(() => imported.insertRule("a { }"), { name: "NotAllowedError" });
  first.media.mediaText = "all";
  assert.equal(rules[0], '@import url("css/a.css") layer(x.y) supports(display: grid) all;');
  assert.equal(loads, 0);
  sheet.insertRule('@import url("c.css");');
  assert.equal(loads, 1);
});
