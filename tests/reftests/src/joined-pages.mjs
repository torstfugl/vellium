#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Lays the random pages that `rebuild.rs` edits out in Chromium, in the state
// they end in, and compares the rect of each element.
//
//   VELLIUM_PAGES=pages.jsonl VELLIUM_JOINED_SEEDS=0..500 cargo test --release \
//     -p vellium-layout --test static_layout writes_pages -- --ignored
//
// VELLIUM_SEAM_SEEDS in place of VELLIUM_JOINED_SEEDS gives pages that have
// subgrids, anchors and popovers too.
//
//   node src/joined-pages.mjs pages.jsonl [out.jsonl]
import fs from "node:fs";

import { chromium } from "playwright-core";

import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";

const [input, output] = process.argv.slice(2);
const pages = fs.readFileSync(input, "utf8").trim().split("\n").map((line) => JSON.parse(line));
const browser = await chromium.launch({ ...chromiumRenderOptions(), executablePath: findChromiumPath() });

/** Builds a page and gives the rects of its elements once nothing moves. */
async function measure({ sheets, adopted, nodes }) {
  const made = sheets.map((rules) => {
    const sheet = new CSSStyleSheet();
    for (const rule of rules) {
      try {
        sheet.insertRule(rule, sheet.cssRules.length);
      } catch {
        // A rule that does not parse is none in the other engine either.
      }
    }
    return sheet;
  });
  document.adoptedStyleSheets = adopted.map((index) => made[index]);
  const byName = new Map([[1, document], [2, document.documentElement], [5, document.body]]);
  const skipped = new Set();
  for (const node of nodes) {
    const parent = byName.get(node.parent);
    // Chromium has a shadow tree of its own in <details>.
    if (skipped.has(node.parent) || (node.kind === "shadow" && parent.localName === "details")) {
      skipped.add(node.name);
      continue;
    }
    let own = byName.get(node.name);
    if (node.kind === "shadow") {
      own = parent.attachShadow({ mode: "open" });
      own.adoptedStyleSheets = node.adopted.map((index) => made[index]);
    } else if (node.kind === "text") own = document.createTextNode(node.text);
    else own ??= document.createElement(node.text);
    byName.set(node.name, own);
    for (const [name, value] of node.attributes) own.setAttribute(name, value);
    for (const [property, value] of node.style) own.style.setProperty(property, value);
    if (node.kind !== "shadow" && !own.parentNode) parent.append(own);
  }
  for (const { name, open, invoker } of nodes) {
    const popover = byName.get(name);
    if (!open || !popover?.isConnected) continue;
    const source = byName.get(invoker);
    popover.showPopover(source?.isConnected ? { source } : {});
  }
  for (let round = 0; round < 60; round++) {
    const moving = document.getAnimations();
    if (!moving.length) break;
    for (const animation of moving) animation.finish();
    await new Promise((resolve) => requestAnimationFrame(resolve));
  }
  scrollTo(0, 0);
  return nodes.map((node) => {
    if (node.kind !== "element" || skipped.has(node.name)) return null;
    const { x, y, width, height } = byName.get(node.name).getBoundingClientRect();
    return [x, y, width, height];
  });
}

let differing = 0;
let elements = 0;
let wrong = 0;
const out = [];
for (const page of pages) {
  const [width, height] = page.size.map(Math.round);
  const tab = await browser.newPage({ viewport: { width, height }, colorScheme: page.dark ? "dark" : "light" });
  try {
    await tab.setContent(`<!doctype html><style>@position-try --x { inset: auto; top: anchor(top); width: 30px } html { font: 15px/20px "Liberation Sans" }</style><body>`);
    const theirs = await tab.evaluate(measure, page);
    const found = [];
    page.nodes.forEach((node, index) => {
      if (!theirs[index]) return;
      elements++;
      if (theirs[index].some((value, at) => Math.abs(value - node.rect[at]) > 1)) found.push([node.name, theirs[index], node.rect]);
    });
    wrong += found.length;
    if (found.length) {
      differing++;
      out.push(JSON.stringify({ seed: page.seed, found }));
    }
  } finally {
    await tab.close();
  }
}
console.log(`${browser.version()}: ${differing} of ${pages.length} pages differ, ${wrong} of ${elements} elements`);
if (output) fs.writeFileSync(output, `${out.join("\n")}\n`);
await browser.close();
