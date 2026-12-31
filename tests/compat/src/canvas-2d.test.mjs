// SPDX-License-Identifier: MIT
// What a canvas draws with arcTo, added paths, patterns and directions, what
// reset leaves, and canvases that are not in a page, against Chromium.
//
// `VELLIUM_CANVAS_SEEDS=100..200` draws other random pictures than the usual few.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const start = `const log = {}, attempt = (what) => { try { return what(); } catch (error) { return error.name + ": " + error.message; } };
const finish = (work) => work.then(() => { window.result = log; }, (error) => { window.result = { failed: String(error.stack) }; });
const pixels = (g) => Array.from(g.getImageData(0, 0, g.canvas.width, g.canvas.height).data);
`;
/**
 * How many pixels differ by much along with those around them, and by how much all
 * differ on average. Along edges the renderers differ, most where two shapes meet.
 */
function difference(expected, seen, width) {
  const far = [];
  let sum = 0;
  for (let at = 0; at < expected.length; at += 4) {
    // Colors count as much as they show.
    const parts = [0, 1, 2, 3].map((part) => part === 3 ? Math.abs(expected[at + 3] - seen[at + 3]) : Math.abs(expected[at + part] * expected[at + 3] - seen[at + part] * seen[at + 3]) / 255);
    const most = Math.max(...parts);
    far.push(most > 40);
    sum += most;
  }
  const areas = far.filter((is, at) => is && [-width, -1, 1, width].every((step) => far[at + step] !== false)).length;
  return { areas, mean: sum / far.length };
}
function same(name, expected, seen, width) {
  assert.equal(seen?.length, expected.length, name);
  const { areas, mean } = difference(expected, seen, width);
  // Letters have thicker edges.
  const isText = name.startsWith("text");
  assert.ok(areas <= (isText ? 20 : 0) && mean <= (isText ? 4 : 2), `${name}: ${areas} pixels in areas differ, and all by ${mean.toFixed(3)} on average`);
}
async function compare(page) {
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8>${page}`, result);
  assert.equal(expected.failed, undefined);
  assert.equal(seen.failed, undefined);
  for (const [name, value] of Object.entries(expected)) {
    if (Array.isArray(value) && value.length > 1000) same(name, value, seen[name], expected.width ?? 100);
    else assert.deepEqual(seen[name], value, name);
  }
}

const [first, end] = (process.env.VELLIUM_CANVAS_SEEDS ?? "0..24").split("..").map(Number);
test("random pictures of corners, added paths and patterns are those of Chromium", { ...gated, timeout: 300_000 }, async () => {
  const [expected, seen] = await inBoth(`<!doctype html><canvas id=canvas width=120 height=120></canvas><script>${start}
    function picture(seed) {
      let state = seed * 7919 + 13;
      const next = (count) => { state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0; return (state >>> 8) / 16777216 * count; };
      for (let index = 0; index < 5; index++) next(2);
      const g = canvas.getContext("2d"), at = () => next(120), pick = (all) => all[Math.floor(next(all.length))], spread = () => next(80) - 20;
      g.reset();
      const tile = document.createElement("canvas");
      [tile.width, tile.height] = [5 + Math.floor(next(20)), 5 + Math.floor(next(20))];
      const t = tile.getContext("2d");
      t.fillStyle = "#28c";
      t.fillRect(0, 0, 40, 40);
      t.fillStyle = "rgba(255, 120, 0, 0.7)";
      t.fillRect(2, 1, tile.width / 2 | 0, tile.height / 2 | 0);
      const matrix = () => pick([undefined, { e: spread(), f: spread() }, { a: 1 + next(2), d: 0.5 + next(2), e: 7 }, new DOMMatrix().rotate(next(90)).scale(1 + next(1), 1), { a: 1, b: 0.4, c: -0.3, d: 1, e: 20, f: 5 }]);
      const shape = (path, count) => {
        path.moveTo(at(), at());
        for (let part = 0; part < count; part++) {
          const kind = Math.floor(next(7));
          if (kind < 3) path.arcTo(at(), at(), at(), at(), pick([0, 5, 12, 30, 90]));
          else if (kind === 3) path.lineTo(at(), at());
          else if (kind === 4) path.closePath();
          else if (kind === 5) path.rect(at(), at(), next(40), next(40));
          else path.ellipse(at(), at(), next(30), next(30), next(3), next(6), next(6), next(2) > 1);
        }
        return path;
      };
      for (let part = 0; part < 3; part++) {
        g.setTransform(...pick([[1, 0, 0, 1, 0, 0], [1, 0, 0, 1, 0, 0], [0.8, 0.2, -0.2, 0.9, 10, 5]]));
        const pattern = g.createPattern(tile, pick(["repeat", "repeat-x", "repeat-y", "no-repeat"]));
        const moved = matrix();
        if (moved !== undefined) pattern.setTransform(moved);
        g.fillStyle = pick([pattern, pattern, "rgba(0, 90, 30, 0.6)"]);
        g.strokeStyle = pick([pattern, "#903"]);
        g.lineWidth = 1 + next(9);
        g.imageSmoothingEnabled = next(2) > 1;
        if (next(2) > 1) {
          g.beginPath();
          shape(g, 5);
          pick([() => g.fill(), () => g.stroke(), () => g.fill("evenodd")])();
        } else {
          const path = shape(new Path2D(), 3);
          path.addPath(shape(new Path2D(), 3), matrix());
          if (next(3) > 2) path.addPath(path, matrix());
          path.lineTo(at(), at());
          pick([() => g.fill(path), () => g.stroke(path), () => g.fill(path, "evenodd")])();
        }
      }
      return pixels(g);
    }
    window.result = 1;</script>`, async (driver) => {
    const all = [];
    for (let seed = first; seed < end; seed++) all.push(JSON.parse(await driver.eval(`JSON.stringify(picture(${seed}))`)));
    return all;
  });
  const wrong = [];
  expected.forEach((picture, index) => {
    const { areas, mean } = difference(picture, seen[index], 120);
    if (areas > 6 || mean > 4) wrong.push(`seed ${first + index}: ${areas} pixels in areas differ, all by ${mean.toFixed(2)}`);
  });
  assert.deepEqual(wrong, []);
});

test("a canvas has the smaller members of Chromium", gated, () => compare(`<canvas id=c width=100 height=60></canvas><canvas id=r width=100 height=60 dir=rtl></canvas><canvas id=empty width=0></canvas><img id=broken src="data:,x"><script>${start}
finish((async () => {
  const g = c.getContext("2d");
  const names = (type) => Object.getOwnPropertyNames(type.prototype).sort().join();
  log.pattern = [names(CanvasPattern), String(g.createPattern(c, "repeat")), attempt(() => new CanvasPattern()).split(":")[0]];
  await broken.decode().catch(() => {});
  log.mistakes = [attempt(() => g.arcTo(0, 0, 1, 1, -1)).split(":")[0], attempt(() => g.arcTo(NaN, 0, 1, 1, -1)), attempt(() => g.createPattern(c)).split(":")[0], attempt(() => g.createPattern(c, "x")), attempt(() => g.createPattern({}, "")).split(":")[0], attempt(() => g.createPattern(empty, "")),
    attempt(() => g.createPattern(broken, "")), attempt(() => g.createPattern(new Image(), "") === null).toString().split(":")[0], attempt(() => new Path2D().addPath({})).split(":")[0], attempt(() => new Path2D().addPath(new Path2D(), { a: 1, m11: 2 })).split(":")[0],
    attempt(() => g.createPattern(c, "").setTransform({ a: 1, m11: 2 })).split(":")[0], attempt(() => g.createPattern(c, null) instanceof CanvasPattern)];
  log.direction = [g.direction, (g.direction = "rtl", g.direction), (g.direction = "x", g.direction), (g.direction = "inherit", g.direction)];
  const kept = g.createPattern(c, "repeat");
  log.style = [(g.fillStyle = kept, g.fillStyle === kept), (g.fillStyle = "nope", g.fillStyle === kept), (g.save(), g.fillStyle = "red", g.restore(), g.fillStyle === kept)];
  // What reset leaves: nothing drawn, no path, no saved state, no clip and all values as at first.
  g.save();
  g.translate(20, 20); g.fillStyle = "red"; g.lineWidth = 9; g.direction = "rtl"; g.globalAlpha = 0.5; g.setLineDash([4, 2]);
  g.beginPath(); g.rect(0, 0, 10, 10); g.clip(); g.fillRect(0, 0, 100, 100); g.moveTo(5, 5);
  g.reset();
  log.reset = [g.fillStyle, g.lineWidth, g.direction, g.globalAlpha, g.getLineDash().length, g.getTransform().e, (g.restore(), g.fillStyle)];
  g.lineTo(50, 5); g.lineTo(90, 50); g.lineTo(10, 50); g.fill();
  log.afterReset = pixels(g);
  // A pattern keeps the pixels that its canvas had, and takes a new transform when it is used again.
  const tile = document.createElement("canvas"), t = tile.getContext("2d");
  tile.width = tile.height = 8;
  t.fillStyle = "blue"; t.fillRect(0, 0, 4, 8);
  const pattern = g.createPattern(tile, "repeat");
  t.fillStyle = "red"; t.fillRect(0, 0, 8, 8);
  g.reset();
  g.fillStyle = pattern;
  g.fillRect(0, 0, 100, 30);
  pattern.setTransform({ a: 2, d: 2, e: 4 });
  g.globalAlpha = 0.5;
  g.imageSmoothingEnabled = false;
  g.fillRect(0, 30, 100, 30);
  log.keeps = pixels(g);
  // Added paths start where they do and end where the next line starts.
  g.reset();
  g.lineWidth = 3;
  const path = new Path2D("M5 5L30 5"), arc = new Path2D(), closed = new Path2D("M10 20L30 30L10 40Z");
  arc.ellipse(60, 30, 20, 10, 0, 0, 2);
  path.addPath(arc); path.lineTo(90, 10); path.addPath(closed, { e: 5 }); path.lineTo(40, 55); path.addPath(path, new DOMMatrix([1, 0, 0, 1, 2, 4])); path.addPath(arc, { a: NaN });
  g.stroke(path);
  log.added = pixels(g);
  // Text goes by the direction of the context and else of the canvas.
  for (const [name, canvas] of [["ltr", c], ["rtl", r]]) {
    const g = canvas.getContext("2d");
    g.reset();
    g.font = "16px 'Liberation Sans'";
    for (const [index, direction] of ["inherit", "ltr", "rtl"].entries()) { g.direction = direction; g.fillText("ab!", 50, 16 + 18 * index); }
    log["text " + name] = pixels(g);
  }
})());
</script>`));

test("a canvas outside the page draws, encodes and gives its picture away", gated, () => compare(`<canvas id=c width=100 height=60></canvas><script>${start}
finish((async () => {
  const o = new OffscreenCanvas(100, 60), g = o.getContext("2d");
  log.interfaces = [String(o), String(g), g.canvas === o, o.getContext("2d") === g, g instanceof OffscreenCanvasRenderingContext2D, g instanceof CanvasRenderingContext2D, o instanceof EventTarget, "fillRect" in OffscreenCanvasRenderingContext2D.prototype, "arcTo" in OffscreenCanvasRenderingContext2D.prototype];
  log.mistakes = [attempt(() => new OffscreenCanvas(1)), attempt(() => new OffscreenCanvas(-1, 1)).split(":")[0], attempt(() => new OffscreenCanvas("x", 1)).split(":")[0], attempt(() => o.getContext("3d")).split(":")[0], attempt(() => new OffscreenCanvasRenderingContext2D()).split(":")[0],
    attempt(() => new OffscreenCanvas(5, 5).transferToImageBitmap()).split(":")[0], await new OffscreenCanvas(0, 5).convertToBlob().catch((error) => error.name)];
  log.sizes = [o.width, o.height, (o.width = 40.7, o.width), (o.width = 100, o.width), attempt(() => { o.width = -1; }).split(":")[0]];
  g.fillStyle = "green"; g.fillRect(10, 10, 50, 30); g.font = "16px 'Liberation Sans'"; g.fillText("off", 60, 30);
  log.width = 100;
  log.metrics = g.measureText("some text").width;
  log.drawn = pixels(g);
  const blob = await o.convertToBlob();
  log.blob = [blob.type, blob.size > 0, (await o.convertToBlob({ type: "image/jpeg", quality: 0.5 })).type];
  const decoded = await createImageBitmap(blob), direct = await createImageBitmap(o);
  g.translate(5, 5); g.beginPath(); g.rect(0, 0, 20, 20); g.clip();
  const bitmap = o.transferToImageBitmap();
  log.bitmap = [String(bitmap), bitmap.width, bitmap.height, decoded.width, direct.width];
  log.left = pixels(g);
  // The state stays, with the clip and the transform.
  g.fillRect(0, 0, 100, 60);
  log.state = pixels(g);
  const page = c.getContext("2d");
  for (const [name, source] of Object.entries({ bitmap, decoded, direct, o })) { page.reset(); page.drawImage(source, 0, 0); log["shown " + name] = pixels(page); }
  page.reset(); page.fillStyle = page.createPattern(bitmap, "repeat"); page.scale(0.5, 0.5); page.fillRect(0, 0, 200, 120);
  log["text pattern"] = pixels(page);
  const again = await createImageBitmap(bitmap, 10, 10, 20, 20);
  bitmap.close();
  log.closed = [bitmap.width, again.width, attempt(() => page.drawImage(bitmap, 0, 0)).split(":")[0]];
})());
</script>`));
