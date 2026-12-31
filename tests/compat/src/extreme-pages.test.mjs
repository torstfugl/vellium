// SPDX-License-Identifier: MIT
// Pages with extreme values do not end the runtime, take all memory or stand
// still. `extreme-pages.mjs` makes the random ones and says how to run more.
// `VELLIUM_EXTREME_SEEDS=0..500` runs other seeds here than the usual few.

import assert from "node:assert/strict";
import test from "node:test";
import { PNG } from "pngjs";
import { Runner, page } from "./extreme-pages.mjs";
import { gated } from "./same-page.mjs";

const repeat = (count, one) => Array.from({ length: count }, (_, index) => one(index)).join("");
const box = (style, inside = "") => `<div style="width: 100px; height: 60px; margin: 40px; background: #48c; ${style}">${inside}</div>`;
const svg = (inside) => `<svg width="300" height="200">${inside}</svg>`;
const draw = (calls) => ({ html: '<canvas id="c" width="300" height="200"></canvas>', script: `const c = document.getElementById("c"), g = c.getContext("2d"); ${calls}` });

/** Pages that ended the runtime, took all memory or stood still, with whether they look as in Chromium. */
const PAGES = {
  "a letter of 20,000 pixels": [{ html: '<span style="font-size: 20000px">A</span>' }, true],
  "sizes that double in each other": [{ html: repeat(10, () => '<div style="font-size: 2em; line-height: 1">A') }, true],
  "large letters with shadows": [{ html: '<div style="font-size: 1500px; line-height: 300px; white-space: nowrap; text-shadow: 20px 20px 10px red">Rg</div>' }, true],
  "large letters over a background": [{ html: '<div style="font-size: 1500px; line-height: 300px; white-space: nowrap; background: linear-gradient(red, blue) text; color: transparent">Rg</div>' }, true],
  "large letters that are turned": [{ html: '<div style="font-size: 1500px; line-height: 300px; white-space: nowrap; transform: rotate(20deg)">Rg</div>' }, true],
  "a large path beside another": [{ html: svg('<path d="M0 0H9000L150 90V9000z" fill="red"/><path d="M-9000 150H250L-9000 9000z" fill="#00f8"/><path d="M20 20h40v40z"/>') }, true],
  "a million tiny dashes": [{ html: svg('<path d="M0 100H1000000" stroke="red" stroke-width="20" stroke-dasharray="4 2"/><path d="M0 50H1000000" stroke="red" stroke-width="20" stroke-dasharray=".01"/>') }, false],
  "a circle of 1e9 pixels": [{ html: svg('<circle r="1e9" fill="blue" opacity=".2"/><circle cx="-999999900" r="1e9"/>') }, false],
  "shapes of 1e30 pixels": [{ html: svg('<path d="M-1e30 0C9 1e30 1e30 9 50 50A1e30 1e29 9 0 1 90 9z"/><rect width="1e38" height="1e38" rx="1e38" stroke="red" stroke-width="1e30"/>') }, false],
  "many paths over each other": [{ html: svg(repeat(1500, (index) => `<path d="M0 0H300V200L${index % 300} 9z" fill="#00f" opacity=".01"/>`)) }, false],
  "a line of a million letters": [{ html: `<div style="white-space: nowrap">${"a".repeat(1e6)}</div>` }, false],
  "20,000 gradients": [{ html: `<style>i { float: left; width: 2px; height: 2px }</style>${repeat(20000, (index) => `<i style="background: linear-gradient(#${index.toString(16).padStart(6, "0")}, red)"></i>`)}` }, false],
  "a huge circle on a canvas": [draw("g.arc(1e20, 1e20, 1e20, 0, 7); g.fill(); g.lineWidth = 1e30; g.stroke()"), false],
  "a canvas with dashes of 0.01": [draw("g.setLineDash([.01]); g.moveTo(0, 50); g.lineTo(1e6, 50); g.lineWidth = 20; g.stroke()"), false],
  "a canvas scaled by 1e60": [draw("g.scale(1e30, 1e30); g.scale(1e30, 1e30); g.fillRect(0, 0, 1, 1)"), false],
  "canvas text without a size": [draw('g.font = "0px Sans"; g.fillText("a", 9, 9)'), true],
  "canvas text of 1e9 pixels": [draw('g.font = "1e9px Sans"; g.scale(1e6, 1e6); g.fillText("I", 0, 1)'), false],
  "letters and lines 1e30 pixels apart": [{ html: '<div style="letter-spacing: 1e30px; text-decoration: underline wavy 1e30px">ab c</div>' }, true],
  "dots on a line without an end": [{ html: '<div style="letter-spacing: 1e30px; text-decoration: underline dotted 5px">ab c</div>' }, false],
  "a filter of a million octaves": [{ html: svg('<filter id="f" x="-1" y="-1" width="3" height="3"><feTurbulence baseFrequency="1e9" numOctaves="1000000"/><feMorphology radius="1e6"/></filter><rect width="99" height="99" filter="url(#f)"/>') }, false],
  "a line beside a float without an end": [{ html: '<span style="float: right; shape-outside: circle(1%); shape-margin: 1e9px; margin: 1e30px">a</span><b>ab cd</b>' }, false],
  "a long word beside a tall shape": [{ html: `<div style="float: left; shape-outside: circle(50%); padding: 9000px">a</div>${"w".repeat(20000)}` }, false],
  "shadows scaled beyond all numbers": [{ html: `<div style="transform: scale(1e39); text-shadow: 0 0 1e6px red">${"long ".repeat(4000)}</div>` }],
  "shadows of lines without an end": [{ html: `<div style="letter-spacing: calc(infinity * 1px); text-shadow: 0 1px 32px red">${"long ".repeat(2000)}</div>after` }, false],
  "thick waves on a line without an end": [{ html: '<i style="letter-spacing: 1e8px"><u style="text-decoration: underline wavy 1000px red">ab</u></i>' }, false],
  "gradients around a point that is no number": [{ html: `${'<b style="border-image: radial-gradient(9px at calc(NaN * 1px), red, blue) 19 / 18px round">'.repeat(300)}${"long ".repeat(1000)}` }, false],
  "20,000 elements in each other": [{ html: "", script: 'let inner = document.body; for (let left = 20000; left; left--) inner = inner.appendChild(document.createElement("div")); inner.textContent = "x"' }, false],
  "5,000 groups in each other": [{ html: "", script: 'let inner = document.body; for (let left = 5000; left; left--) { inner = inner.appendChild(document.createElement("div")); inner.style.opacity = ".999" } inner.textContent = "x"' }, false],
};

/** The share of the pixels that are clearly not the same. */
function apart(a, b) {
  const [one, other] = [a, b].map((png) => PNG.sync.read(png).data);
  let count = 0;
  for (let at = 0; at < one.length; at += 4) {
    const off = [0, 1, 2].map((part) => Math.abs(one[at + part] - other[at + part]));
    if (Math.max(...off) > 48) count++;
  }
  return count / (one.length / 4);
}

test("pages with extreme values are drawn", { ...gated, timeout: 600_000 }, async (t) => {
  const runner = await Runner.start();
  t.after(() => runner.close());
  for (const [name, [one, same]] of Object.entries(PAGES)) {
    await t.test(name, async () => {
      const { fatal, shots } = await runner.run({ script: "", ...one }, { shots: same });
      assert.equal(fatal, undefined);
      if (same) {
        const off = apart(...shots);
        assert.ok(off < 0.01, `${(100 * off).toFixed(2)}% of the pixels differ`);
      }
    });
  }
});

test("random pages with extreme values are laid out and drawn", { ...gated, timeout: 1_800_000 }, async (t) => {
  const [from, to] = (process.env.VELLIUM_EXTREME_SEEDS ?? "0..40").split("..").map(Number);
  const runner = await Runner.start();
  t.after(() => runner.close());
  for (let seed = from; seed < to; seed++) {
    const { fatal } = await runner.run(page(seed));
    assert.equal(fatal, undefined, `seed ${seed}`);
  }
});
