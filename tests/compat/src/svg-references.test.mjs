// SPDX-License-Identifier: MIT
// What boxes and drawings show of SVG elements elsewhere on the page, before and
// after animations end and a script changes those elements, as in Chromium.

import assert from "node:assert/strict";
import test from "node:test";
import { PNG } from "pngjs";
import { gated, inBoth } from "./same-page.mjs";

const SIDE = 100;
const box = (style) => `<div style="background: linear-gradient(45deg, gold, teal); ${style}"></div>`;
const svg = (content, attributes = "") => `<svg width=90 height=90 ${attributes}>${content}</svg>`;

/** One cell each. Those before the empty one change by themselves. */
const CELLS = {
  "a group that turns": svg(`<g class=spin><rect x=40 y=10 width=20 height=30 /></g>`),
  "a faded group that turns": svg(`<g class=spin opacity=.5><rect x=30 y=20 width=30 height=30 fill=red /><circle cx=60 cy=60 r=20 /></g>`),
  "a fill": svg(`<rect class=hue width=80 height=80 fill=red />`),
  "dashes": svg(`<path class=dash d="M0 50H90" stroke=black stroke-width=10 />`),
  "a stop of a gradient": svg(`<rect width=80 height=80 fill="url(#gradient)" />`),
  "a copy": svg(`<use href="#icon" fill=red />`, `style="color: blue"`),
  "a new icon": svg(`<use href="#late" fill=green />`),
  "a transition": svg(`<rect id=moved width=30 height=30 />`),
  "a circle that grows": svg(`<circle id=grown cx=40 cy=40 r=15 fill=purple />`),
  "a pattern": svg(`<rect width=80 height=80 fill="url(#pattern)" />`),
  "a marker": svg(`<path d="M10 40H60" stroke=black stroke-width=4 marker-end="url(#marker)" />`),
  "text on a path": svg(`<text font-size=20><textPath href="#line">Around it</textPath></text>`),
  "a clip": box("clip-path: url(#clip)"),
  "a mask": box("mask: url(#mask)"),
  "a filter": box("filter: url(#filter); width: 50px; height: 50px; margin: 20px"),
};

const PAGE = `<!doctype html><meta charset=utf-8><style>
  body { margin: 0; font-family: "Liberation Sans" }
  section { position: absolute; width: ${SIDE}px; height: ${SIDE}px }
  section > * { display: block; width: 90px; height: 90px }
  .on .spin { animation: spin .1s forwards linear; transform-origin: 45px 45px }
  .on .hue { animation: hue .1s forwards } .on .stop { animation: stop .1s forwards }
  .dash { stroke-dasharray: 30 } .on .dash { animation: dash .1s forwards }
  #moved { transition: transform .1s } #grown { transition: r .1s }
  @keyframes spin { to { transform: rotate(90deg) } } @keyframes hue { to { fill: lime } }
  @keyframes stop { to { stop-color: blue } } @keyframes dash { to { stroke-dashoffset: -45 } }
</style>
<svg style="display: none"><symbol id=icon viewBox="0 0 10 10"><path id=shape d="M0 0H5V5Z" /><path d="M0 6H9V9H0Z" fill=currentColor /></symbol></svg>
<svg width=0 height=0 style="position: absolute">
  <linearGradient id=gradient><stop class=stop stop-color=red /><stop offset=1 stop-color=gold /></linearGradient>
  <pattern id=pattern width=20 height=20 patternUnits=userSpaceOnUse><rect id=dot width=10 height=10 fill=red /></pattern>
  <marker id=marker refX=2 refY=2 markerWidth=5 markerHeight=5><rect id=head width=4 height=4 fill=red /></marker>
  <path id=line d="M5 60Q45 0 85 60" /><clipPath id=clip><circle id=hole cx=30 cy=30 r=20 /></clipPath>
  <mask id=mask><rect id=part width=50 height=80 fill=white /></mask>
  <filter id=filter><feGaussianBlur id=blur stdDeviation=0 /></filter>
</svg>
${Object.values(CELLS).map((cell, index) => `<section style="left: ${(index % 5) * SIDE}px; top: ${Math.floor(index / 5) * SIDE}px">${cell}</section>`).join("\n")}
<script>
  const byId = (id) => document.getElementById(id);
  globalThis.change = () => {
    document.body.className = "on";
    byId("shape").setAttribute("d", "M0 0H10V5Z");
    const late = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    late.innerHTML = "<circle id=late cx=40 cy=40 r=30 />";
    late.style.cssText = "position: absolute; width: 0; height: 0";
    document.body.append(late);
    byId("moved").style.transform = "translate(40px, 30px)";
    byId("grown").style.r = "35px";
    byId("dot").setAttribute("width", "4");
    byId("head").setAttribute("fill", "blue");
    byId("line").setAttribute("d", "M5 20Q45 90 85 20");
    byId("hole").setAttribute("cx", "60");
    byId("part").setAttribute("height", "40");
    byId("blur").setAttribute("stdDeviation", "3");
  };
</script>`;

/** How many pixels of each cell are far from those in the other picture. */
function apart(a, b) {
  const [left, right] = [a, b].map((png) => PNG.sync.read(png));
  return Object.keys(CELLS).map((name, index) => {
    let count = 0;
    for (let y = 0; y < SIDE; y++) for (let x = 0; x < SIDE; x++) {
      const at = ((Math.floor(index / 5) * SIDE + y) * left.width + (index % 5) * SIDE + x) * 4;
      const far = [0, 1, 2].some((channel) => Math.abs(left.data[at + channel] - right.data[at + channel]) > 48);
      count += Number(far);
    }
    return [name, count];
  });
}

test("changes of what others draw with show as in Chromium", gated, async () => {
  const [chromium, vellium] = await inBoth(PAGE, async (driver) => {
    await driver.waitForIdle();
    const before = await driver.screenshot();
    await driver.eval("change(); 0");
    await new Promise((resolve) => setTimeout(resolve, 500));
    await driver.waitForIdle();
    return [before, await driver.screenshot()];
  });
  for (const at of [0, 1]) {
    // Soft edges are not the same to the pixel, and small glyphs are mostly edges.
    const most = (name) => name.startsWith("text") ? 280 : 150;
    const wrong = apart(chromium[at], vellium[at]).filter(([name, count]) => count > most(name));
    assert.deepEqual(wrong, [], at === 0 ? "at first" : "after the changes");
  }
  for (const shots of [chromium, vellium]) {
    const same = apart(shots[0], shots[1]).filter(([, count]) => count < 20);
    assert.deepEqual(same, [], "every cell changes");
  }
});
