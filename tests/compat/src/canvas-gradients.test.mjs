// SPDX-License-Identifier: MIT
// Linear, radial and conic gradients of a canvas have the colors that they have
// in Chromium, also with stops that come after the gradient is in use.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

test("canvas gradients have Chromium's colors", gated, async () => {
  const [expected, seen] = await inBoth(`<!doctype html><canvas id=c width=300 height=200></canvas><script>const log = {};
    const attempt = (what) => { try { return what(); } catch (error) { return error.name + ": " + error.message; } };
    const g = c.getContext("2d");
    const paint = (gradient, stops, x, y) => { g.fillStyle = gradient; for (const [at, color] of stops) gradient.addColorStop(at, color); g.fillRect(x, y, 100, 100); };
    const three = [[0, "red"], [0.5, "rgba(0, 255, 0, 0.5)"], [1, "blue"]];
    paint(g.createLinearGradient(10, 10, 80, 60), three, 0, 0);
    paint(g.createRadialGradient(150, 50, 10, 160, 60, 40), three, 100, 0);
    paint(g.createConicGradient(1, 250, 50), three, 200, 0);
    paint(g.createLinearGradient(5, 5, 5, 5), three, 0, 100);
    paint(g.createLinearGradient(100, 0, 200, 0), [], 100, 100);
    const late = g.createLinearGradient(200, 0, 300, 0);
    late.addColorStop(0, "white");
    g.save();
    g.strokeStyle = late;
    g.lineWidth = 40;
    g.strokeRect(220, 120, 60, 60);
    late.addColorStop(1, "black");
    g.strokeRect(220, 120, 60, 60);
    g.restore();
    const data = g.getImageData(0, 0, 300, 200).data, pixels = [];
    for (let y = 5; y < 200; y += 10) for (let x = 5; x < 300; x += 10) pixels.push([x, y, ...data.subarray(4 * (y * 300 + x), 4 * (y * 300 + x) + 4)]);
    const one = g.createLinearGradient(0, 0, 1, 1);
    log.mistakes = [attempt(() => one.addColorStop(2, "red")), attempt(() => one.addColorStop(0, "nope")), attempt(() => one.addColorStop(NaN, "red")), attempt(() => g.createRadialGradient(0, 0, -1, 0, 0, 1)), attempt(() => g.createLinearGradient(0, 0, 1)),
      attempt(() => g.createLinearGradient(0, 0, 1, Infinity)), String(one), (g.fillStyle = one, g.fillStyle === one), String(g.strokeStyle), attempt(() => new CanvasGradient()).split(":")[0]];
    window.result = { pixels, ...log };
  </script>`, result);
  assert.deepEqual(seen.mistakes, expected.mistakes);
  for (const [at, pixel] of expected.pixels.entries()) {
    const other = seen.pixels[at];
    assert.ok(pixel.every((value, part) => Math.abs(value - other[part]) <= 3), `${other} and not ${pixel}`);
  }
});
