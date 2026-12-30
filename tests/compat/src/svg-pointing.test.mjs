// SPDX-License-Identifier: MIT
// Which part of an SVG a point, a pointer and the focus reach, and where the
// parts are, as in Chromium.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><meta charset=utf-8>
<style>
body { margin: 0 }
svg { position: absolute }
.none { pointer-events: none }
#button { position: absolute; left: 20px; top: 330px; width: 80px; height: 30px }
</style>
<svg id=shapes width=400 height=300 viewBox="0 0 200 150" style="left: 10px; top: 10px; border: 2px solid; padding: 3px">
  <defs><clipPath id=clip><circle id=clipped cx=150 cy=30 r=15 /></clipPath></defs>
  <rect id=back width=200 height=150 fill=none />
  <g id=group transform="translate(10 10) rotate(10)">
    <rect id=rect width=40 height=30 fill=red /><circle id=circle cx=40 cy=30 r=12 fill=blue />
    <path id=hollow d="M60 5h30v30h-30z" fill=none stroke=green stroke-width=6 />
    <path id=all d="M60 50h30v30h-30z" fill=none pointer-events=all />
  </g>
  <rect id=cut x=130 y=10 width=40 height=40 clip-path="url(#clip)" />
  <rect id=under x=10 y=100 width=40 height=30 /><rect id=through x=20 y=90 width=40 height=30 pointer-events=none />
  <g class=none><rect id=classed x=60 y=100 width=20 height=30 /><rect id=again x=80 y=100 width=20 height=30 pointer-events=auto /></g>
  <rect id=gone x=110 y=100 width=20 height=30 visibility=hidden /><rect id=clear x=130 y=100 width=20 height=30 opacity=0 />
  <polygon id=star points="170,90 180,140 155,105 190,105 160,140" fill-rule=evenodd />
</svg>
<svg id=swap width=300 height=300 style="left: 450px; top: 10px">
  <g id=parts><rect id=first tabindex=0 x=20 y=20 width=100 height=100 /><rect id=second x=140 y=20 width=100 height=100 /></g>
  <a id=link href="#x"><rect id=linked x=20 y=140 width=100 height=60 /></a><circle id=dot tabindex=0 cx=200 cy=170 r=30 />
</svg>
<div id=around><button id=button>go</button></div>
<script>
globalThis.events = [];
for (const type of ["mouseover", "mouseout", "mouseenter", "mouseleave", "click", "focusin", "focusout"]) {
  document.addEventListener(type, event => { if (event.target.id) events.push(type + " " + event.target.id); }, true);
}
globalThis.replace = () => {
  const copy = parts.cloneNode(true);
  copy.firstElementChild.id = "first-again";
  parts.replaceWith(copy);
};
</script>`;

const HITS = `(() => {
  const hits = [];
  for (const part of [0, 0.3]) for (let y = 4; y < 325; y += 7) for (let x = 4; x < 425; x += 7) {
    hits.push(x + part + " " + y + " " + document.elementsFromPoint(x + part, y + part).map(node => node.id || node.localName).join(" "));
  }
  return hits;
})()`;
const BOXES = `[...document.querySelectorAll("svg [id]")].map(node => {
  const { x, y, width, height } = node.getBoundingClientRect();
  return [node.id, ...[x, y, width, height].map(Math.round)];
})`;

/** Of straight lines, as Skia measures curves a little too short. */
const LENGTHS = `["rect", "hollow", "star"].map(id => {
  const node = document.getElementById(id), { x, y } = node.getPointAtLength(50);
  return [node.getTotalLength(), x, y].map(value => Math.round(value * 10));
})`;

/** Moves and clicks, and reads what the page heard of each. */
async function point(driver) {
  const seen = [];
  const take = async (name) => {
    await driver.waitForIdle();
    seen.push([name, await driver.eval("events.splice(0)")]);
  };
  const click = (x, y) => driver.click({ x, y });
  await driver.move(500, 60);
  await take("over");
  await driver.move(570, 60);
  await take("between");
  await driver.move(620, 60);
  await take("second");
  await click(500, 60);
  await take("press");
  await driver.eval("document.querySelector('#first').addEventListener('click', replace); 0");
  await click(500, 60);
  await take("replace");
  await driver.move(570, 60);
  await take("off");
  await driver.press("Tab");
  await take("tab");
  await driver.press("Tab");
  await take("tab again");
  await driver.eval("dot.blur(); document.querySelector('#first-again').focus()");
  seen.push(await driver.eval("[document.activeElement.id, dot.tabIndex, link.tabIndex, shapes.tabIndex]"));
  await driver.eval("events.length = 0; button.onclick = () => button.remove(); 0");
  await click(60, 345);
  await take("button");
  return seen;
}

test("the parts of an SVG are found, hovered and focused as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 60_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "svg-pointing-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html");
    fs.writeFileSync(page, PAGE);
    const pack = path.join(work, "page.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 30_000,
    }));
    drivers.push(await ChromiumDriver.launch({ distDir: work }));
    const both = async (read) => Promise.all(drivers.map(read));
    const [boxes, expectedBoxes] = await both((driver) => driver.eval(BOXES));
    assert.deepEqual(boxes, expectedBoxes);
    const [lengths, expectedLengths] = await both((driver) => driver.eval(LENGTHS));
    assert.deepEqual(lengths, expectedLengths);
    const [hits, expectedHits] = await both((driver) => driver.eval(HITS));
    assert.deepEqual(hits, expectedHits);
    const [seen, expected] = await both(point);
    assert.deepEqual(seen, expected);
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
