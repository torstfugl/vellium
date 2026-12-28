// SPDX-License-Identifier: MIT
// SVG images are drawn from their shapes at the size they take, not from pixels at their own size.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { PNG } from "pngjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const suffix = process.platform === "win32" ? ".exe" : "";
const half = (size) => `<svg xmlns="http://www.w3.org/2000/svg" ${size}><rect width="5" height="10"/></svg>`;

const CANVAS = `<!DOCTYPE html><html><body><script>
  const load = (svg) => new Promise((resolve) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.src = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml" }));
  });
  // The alpha of the middle row, as runs of [alpha, count].
  const row = (width, draw) => {
    const canvas = Object.assign(document.createElement("canvas"), { width, height: 60 });
    const context = canvas.getContext("2d");
    draw(context);
    const { data } = context.getImageData(0, 30, width, 1), runs = [];
    for (let x = 0; x < width; x++) {
      const alpha = data[x * 4 + 3], last = runs.at(-1);
      if (last?.[0] === alpha) last[1]++; else runs.push([alpha, 1]);
    }
    return runs;
  };
  (async () => {
    const image = await load(${JSON.stringify(half('width="10" height="10"'))});
    const ratio = await load(${JSON.stringify(half('viewBox="0 0 10 10"'))});
    globalThis.rows = {
      stretched: row(80, (c) => c.drawImage(image, 0, 0, 80, 60)),
      transformed: row(80, (c) => { c.scale(8, 6); c.drawImage(image, 0, 0); }),
      part: row(80, (c) => c.drawImage(image, 4, 0, 2, 10, 0, 0, 80, 60)),
      twoSizes: row(120, (c) => { c.drawImage(image, 0, 0, 40, 60); c.drawImage(image, 40, 0, 80, 60); }),
      small: row(20, (c) => c.drawImage(image, 5, 25, 10, 10)),
      onlyViewBox: row(80, (c) => c.drawImage(ratio, 0, 0, 80, 60)),
    };
  })();
</script></body></html>`;

const url = (size) => `data:image/svg+xml,${encodeURIComponent(half(size))}`;
// One with a viewBox keeps its shape in a box of another shape.
const own = url('width="10" height="10"'), ratio = url('viewBox="0 0 10 10"');
const background = (image, style) => `<div style="background:url('${image}') ${style}"></div>`;

// Each is 80 by 40, one below the other. The left half of the image is black.
const PAGE = `<!DOCTYPE html><html><head><style>
  body { margin: 0 } img, div { display: block; box-sizing: border-box; width: 80px; height: 40px }
</style></head><body>
<img src="${own}"><img src="${own}" style="object-fit: contain"><img src="${own}" style="object-fit: cover; padding: 0 8px">
<img src="${ratio}"><img src="${url('viewBox="0 0 10 10" preserveAspectRatio="none"')}" style="width: 8px">
${background(own, "0 0 / 80px 40px")}${background(own, "0 0 / contain no-repeat")}${background(own, "0 0 / 50% 100%")}
${background(ratio, "0 0 / 100% 100%")}
<div style="overflow: hidden"><img id="grows" src="${own}" style="width: 20px; height: 20px"></div>
</body></html>`;

async function open(page, options) {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "svg-images-"));
  fs.mkdirSync(path.join(work, "page"));
  fs.writeFileSync(path.join(work, "page/index.html"), page);
  const pack = path.join(work, "page.velpak");
  execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
    ["pack", path.join(work, "page"), "--out", pack], { timeout: 15_000 });
  const driver = await VelliumDriver.launch({
    binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
    args: [pack], width: 400, height: 500, timeoutMs: 20_000, ...options,
  });
  return { driver, async close() {
    await driver.close();
    fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
  } };
}

/** The colors across each box, as runs of [brightness, count]. */
function rows(png, scale) {
  return Array.from({ length: 10 }, (_, box) => {
    const y = Math.floor((box * 40 + 20) * scale), runs = [];
    for (let x = 0; x < 80 * scale; x++) {
      const value = png.data[(y * png.width + x) * 4], last = runs.at(-1);
      if (last?.[0] === value) last[1]++; else runs.push([value, 1]);
    }
    return runs;
  });
}

// Rows of 40 again. A transform draws each at 80 by 40.
const ZOOMED = `<!DOCTYPE html><html><head><style>
  body { margin: 0 } section { height: 40px } section > *, div > img { display: block; width: 10px; height: 5px; transform-origin: 0 0 }
</style></head><body>
<section><img src="${own}" style="transform: scale(8)"></section>
<section><div style="transform: scale(8)"><img src="${own}"></div></section>
<section><div style="transform: scale(2)"><div style="transform: scale(4); transform-origin: 0 0"><img src="${own}"></div></div></section>
<section><div style="transform: scale(8); background: url('${own}') 0 0 / 100% 100%"></div></section>
<section><div style="transform: scale(8)"><img src="${own}" style="position: absolute"></div></section>
<section><div id="zooms"><img src="${own}"></div></section>
</body></html>`;

const skip = process.env.VELLIUM_GPU_TESTS !== "1";

test("a page draws SVG images sharp at any size", { skip, timeout: 60_000 }, async () => {
  for (const scale of [1, 2]) {
    const { driver, close } = await open(PAGE, { dpr: scale });
    try {
      const shot = async () => { await driver.waitForIdle(3); return rows(PNG.sync.read(await driver.screenshot()), scale); };
      const at = (...runs) => runs.map(([value, count]) => [value, count * scale]);
      const expected = [
        at([0, 40], [255, 40]),
        at([255, 20], [0, 20], [255, 40]),
        at([255, 8], [0, 32], [255, 40]),
        at([255, 20], [0, 20], [255, 40]),
        at([0, 4], [255, 76]),
        at([0, 40], [255, 40]),
        at([0, 20], [255, 60]),
        at([0, 20], [255, 20], [0, 20], [255, 20]),
        at([255, 20], [0, 20], [255, 40]),
      ];
      assert.deepEqual(await shot(), [...expected, at([255, 80])], `scale ${scale}`);
      await driver.eval("grows.style.cssText = 'width: 70px; height: 40px'; 0");
      assert.deepEqual(await shot(), [...expected, at([0, 35], [255, 45])], `scale ${scale} after a change`);
    } finally {
      await close();
    }
  }
});

test("a page draws SVG images sharp below a transform", { skip, timeout: 60_000 }, async () => {
  const { driver, close } = await open(ZOOMED);
  try {
    const shot = async () => { await driver.waitForIdle(3); return rows(PNG.sync.read(await driver.screenshot()), 1); };
    const sharp = [[0, 40], [255, 40]];
    assert.deepEqual((await shot()).slice(0, 5), Array(5).fill(sharp));
    for (const scale of [8, 3, 8]) {
      await driver.eval(`zooms.style.transform = "translateY(${20 - scale * 2.5}px) scale(${scale})"; 0`);
      // A larger one comes some frames later.
      let [row] = (await shot()).slice(5);
      for (let turn = 0; turn < 100 && scale === 8 && row.length !== 2; turn++) [row] = (await shot()).slice(5);
      if (scale === 8) assert.deepEqual(row, sharp);
      else assert.deepEqual([row[0], row.at(-1)[0]], [[0, 15], 255], "drawn from a larger one");
    }
  } finally {
    await close();
  }
});

test("a canvas draws SVG images sharp at any size", { skip, timeout: 60_000 }, async () => {
  const { driver, close } = await open(CANVAS);
  try {
    for (let turn = 0; turn < 200 && !await driver.eval("globalThis.rows !== undefined"); turn++) {
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.deepEqual(await driver.eval("rows"), {
      stretched: [[255, 40], [0, 40]],
      transformed: [[255, 40], [0, 40]],
      part: [[255, 40], [0, 40]],
      twoSizes: [[255, 20], [0, 20], [255, 40], [0, 40]],
      small: [[0, 5], [255, 5], [0, 10]],
      onlyViewBox: [[255, 40], [0, 40]],
    });
  } finally {
    await close();
  }
});
