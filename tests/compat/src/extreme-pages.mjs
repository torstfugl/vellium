#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Random pages with extreme values: huge and tiny lengths, NaN and infinity by
// calc(), deep trees, long lines and counts at the limits. None may end the
// runtime, take all memory or stand still, and the boxes have to be where
// Chromium has them.
//
//   node src/extreme-pages.mjs --seeds 0..2000
//     --only text,grid   use only these kinds of styles
//     --seconds 50       for at most this long
//     --largest 1e6      with no number beyond this
//     --geometry         also list the pages whose boxes are elsewhere
//     --shot dir         write a screenshot of each listed page by both
//
// VELLIUM_BIN and VELLIUM_RUNTIME_BIN name the binaries, and VELLIUM_GPU_ADAPTER
// the adapter, as for the tests. `extreme-pages.test.mjs` runs a few seeds.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const fonts = path.join(root, "tests/reftests/cases/r1/_assets/fonts");
const built = (name) => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));
const VIEWPORT = { width: 400, height: 300 };
/** The memory of the runtime with one page, and how it may grow over many. */
const MOST_MEGABYTES = 2500;
/** A page may take this long, or this many times as long as in Chromium. */
const SECONDS = 8;
/** Longer than this no page waits for Chromium. */
const CHROMIUM_SECONDS = 5;
const TIMES = 20;
/** Boxes further out than this are where the two clamp them. */
const FAR = 1e6;

function random(seed, largest) {
  let state = (seed + 0x9e3779b9) | 0;
  const next = () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const pick = (list) => list[Math.floor(next() * list.length)];
  const int = (from, to) => from + Math.floor(next() * (to - from + 1));
  const chance = (p) => next() < p;
  /** A number of any size, most of them extreme. */
  const numbers = [0.001, 0.01, 1e-6, 1e-30, 9999, 1e5, 1e6, 1e7, 1e9, 1e20, 1e30, 3e38, 1e39, -1e6, -1e9, -1e30, 2147483647, -2147483648, 33554432];
  const extreme = numbers.filter((value) => Math.abs(value) <= largest);
  const number = () => pick([0, 1, int(2, 90), -int(1, 40), ...extreme]);
  const length = () => pick([() => `${number()}px`, () => `${number()}px`, () => `${number()}${pick(["em", "%", "vw", "rem", "ex", "ch"])}`, () => `calc(${largest === Infinity ? pick(["infinity", "-infinity", "NaN"]) : number()} * 1px)`, () => `${int(1, 120)}px`])();
  const size = () => length().replace(/^-/, "");
  return { next, pick, int, chance, number, length, size, count: () => pick([0, 1, 2, 3, 7, 100, 1000, 99999, 1000000, 2147483647, -1]) };
}

const COLORS = ["red", "#00f8", "#0a0", "transparent", "currentcolor"];
const image = (r) => r.pick([
  () => `linear-gradient(${r.number()}deg, red ${r.length()}, blue ${r.length()})`,
  () => `repeating-linear-gradient(red 0, blue ${r.size()})`,
  () => `radial-gradient(${r.size()} ${r.size()} at ${r.length()} ${r.length()}, red, blue ${r.length()})`,
  () => `repeating-radial-gradient(circle, red, blue ${r.size()})`,
  () => `conic-gradient(from ${r.number()}deg at ${r.length()} 0, red, blue ${r.number()}deg)`,
  () => "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='20' height='9'%3E%3Crect width='9' height='9'/%3E%3C/svg%3E\")",
])();
const layer = (r) => `${image(r)} ${r.length()} ${r.length()} / ${r.size()} ${r.size()} ${r.pick(["repeat", "round", "space", "no-repeat"])}`;
const many = (r, most, one) => Array.from({ length: r.chance(0.05) ? most : r.int(1, 3) }, one).join(", ");

/** Kinds of styles. Each gives the declarations that one box gets of it. */
export const KINDS = {
  size: (r) => [`width: ${r.size()}`, `height: ${r.size()}`, `min-width: ${r.size()}`, `max-height: ${r.size()}`, `aspect-ratio: ${r.number()} / ${r.number()}`],
  edges: (r) => [`padding: ${r.size()}`, `margin: ${r.length()}`, `margin-left: ${r.length()}`, `border: ${r.size()} ${r.pick(["solid", "dashed", "dotted", "double", "groove"])} ${r.pick(COLORS)}`, `outline: ${r.size()} ${r.pick(["solid", "dashed", "dotted"])} red`, `outline-offset: ${r.length()}`],
  round: (r) => [`border-radius: ${r.size()}`, `border-radius: ${r.size()} ${r.size()} / ${r.size()}`, "overflow: hidden"],
  shadow: (r) => [`box-shadow: ${many(r, 300, () => `${r.pick(["", "inset "])}${r.length()} ${r.length()} ${r.size()} ${r.length()} ${r.pick(COLORS)}`)}`, `text-shadow: ${many(r, 60, () => `${r.length()} ${r.length()} ${r.size()} red`)}`],
  background: (r) => [`background: ${many(r, 300, () => layer(r))}`, `border-image: ${image(r)} ${r.int(1, 40)} / ${r.size()} / ${r.size()} round`],
  filter: (r) => [`filter: blur(${r.size()})`, `filter: drop-shadow(${r.length()} ${r.length()} ${r.size()} red) brightness(${Math.abs(r.number())})`, `backdrop-filter: blur(${r.size()})`, `opacity: ${r.number()}`, `mix-blend-mode: ${r.pick(["multiply", "difference"])}`],
  mask: (r) => [`mask: ${layer(r)}`, `clip-path: circle(${r.size()} at ${r.length()} ${r.length()})`, `clip-path: inset(${r.length()} round ${r.size()})`, `clip-path: polygon(${r.length()} ${r.length()}, ${r.length()} ${r.length()}, ${r.length()} ${r.length()})`],
  transform: (r) => [`transform: scale(${r.number()}, ${r.number()})`, `transform: translate(${r.length()}, ${r.length()})`, `transform: rotate(${r.number()}deg) scale(${r.number()})`, `transform: matrix(${Array.from({ length: 6 }, r.number)})`, `transform: perspective(${r.size()}) rotateY(${r.number()}deg) translateZ(${r.number()}px)`, `transform-origin: ${r.length()} ${r.length()}`, `perspective: ${r.size()}`],
  text: (r) => [`font-size: ${r.size()}`, `line-height: ${r.pick([r.size(), Math.abs(r.number())])}`, `letter-spacing: ${r.length()}`, `word-spacing: ${r.length()}`, `text-indent: ${r.length()}`, `tab-size: ${Math.abs(r.number())}; white-space: pre`, `vertical-align: ${r.length()}`, `font-weight: ${r.pick([1, 700, 1000])}; font-style: italic`, `-webkit-text-stroke: ${r.size()} red`],
  line: (r) => [`text-decoration: ${r.pick(["underline", "line-through"])} ${r.pick(["wavy", "dotted", "dashed", "double", "solid"])} ${r.size()} red`, `text-decoration: underline; text-underline-offset: ${r.length()}`],
  grid: (r) => [`display: grid; grid-template-columns: repeat(${r.pick([1, 3, 1000, 20000])}, ${r.size()})`, `display: grid; width: 1e6px; grid-template-columns: repeat(auto-fill, ${r.size()})`, `display: grid; grid-template-rows: minmax(${r.size()}, 1fr) ${Math.abs(r.number())}fr`, `gap: ${r.size()}`, `grid-area: ${r.count() || 1} / ${r.count() || 1} / span ${Math.max(1, r.count())} / auto`],
  flex: (r) => [`display: flex; flex-wrap: ${r.pick(["wrap", "nowrap"])}; gap: ${r.size()}`, `flex: ${Math.abs(r.number())} ${Math.abs(r.number())} ${r.size()}`, `display: flex; flex-direction: column; align-items: ${r.pick(["center", "end"])}`],
  place: (r) => [`position: ${r.pick(["relative", "absolute", "fixed", "sticky"])}; left: ${r.length()}; top: ${r.length()}`, `position: absolute; inset: ${r.length()}`, `position: relative; z-index: ${r.number()}`, `float: ${r.pick(["left", "right"])}; shape-outside: circle(${r.size()}); shape-margin: ${r.size()}`],
  scroll: (r) => [`overflow: ${r.pick(["auto", "scroll", "hidden", "clip"])}`, `overflow: auto; height: ${r.size()}`, `overflow-clip-margin: ${r.size()}; overflow: clip`],
  count: (r) => [`counter-reset: a ${r.pick([2147483647, -2147483648, 0])}; counter-increment: a ${r.pick([1, -1, 2147483647])}`, `-webkit-line-clamp: ${Math.max(1, r.count())}; display: -webkit-box; -webkit-box-orient: vertical; overflow: hidden`, `contain-intrinsic-size: ${r.size()}; contain: size`],
};
const svg = (r) => {
  const n = r.number;
  const shape = () => r.pick([
    () => `<rect x="${n()}" y="${n()}" width="${Math.abs(n())}" height="${Math.abs(n())}" rx="${Math.abs(n())}"/>`,
    () => `<circle cx="${n()}" cy="50" r="${Math.abs(n())}"/>`,
    () => `<path d="M${n()} ${n()} L${n()} ${n()} C${n()} 0 9 ${n()} 50 50 A${n()} ${n()} 0 0 1 90 9 Z"/>`,
    () => `<path d="M0 50H${n()}" stroke-dasharray="${Math.abs(n())} ${Math.abs(n())}" stroke-dashoffset="${n()}"/>`,
    () => `<text x="${n()}" y="50" font-size="${Math.abs(n())}">ab</text>`,
  ])();
  return `<svg width="${r.int(10, 300)}" height="${r.int(10, 200)}" ${r.chance(0.5) ? `viewBox="${n()} ${n()} ${Math.abs(n())} ${Math.abs(n())}"` : ""}><g stroke="red" fill="#00f5" stroke-width="${Math.abs(n())}" ${r.chance(0.3) ? `transform="scale(${n()}) rotate(${n()})"` : ""}>${shape()}${shape()}</g></svg>`;
};
const table = (r) => `<table border="${r.pick([0, 1, 1e7])}" cellspacing="${r.pick([0, 2, 1e7])}" width="${r.pick(["", 1e9, "100%"])}"><tr><td colspan="${Math.max(1, r.count())}">a<td rowspan="${Math.max(0, r.count())}">b<tr><td>c</table>`;
/** Calls on a canvas, each with any number. */
const canvas = (r) => {
  const n = r.number;
  const call = () => r.pick([
    () => `g.fillRect(${n()}, ${n()}, ${n()}, ${n()})`,
    () => `g.strokeRect(${n()}, ${n()}, ${n()}, ${n()})`,
    () => `g.lineWidth = ${n()}; g.setLineDash([${Math.abs(n())}, ${Math.abs(n())}]); g.lineDashOffset = ${n()}`,
    () => `g.beginPath(); g.moveTo(${n()}, ${n()}); g.lineTo(${n()}, ${n()}); g.bezierCurveTo(${n()}, 1, 2, ${n()}, 9, ${n()}); g.fill(); g.stroke()`,
    () => `g.beginPath(); g.arc(${n()}, ${n()}, ${Math.abs(n())}, ${n()}, ${n()}); g.stroke(); g.fill()`,
    () => `g.scale(${n()}, ${n()})`,
    () => `g.rotate(${n()}); g.translate(${n()}, ${n()})`,
    () => `g.font = "${Math.abs(n())}px Sans"; g.fillText("ab", ${n()}, ${n()})`,
    () => `g.save(); g.beginPath(); g.rect(${n()}, ${n()}, ${n()}, ${n()}); g.clip(); g.fillRect(0, 0, 50, 50); g.restore()`,
    () => `g.shadowBlur = ${n()}; g.shadowColor = "red"; g.shadowOffsetX = ${n()}`,
    () => `g.drawImage(c, ${n()}, ${n()}, ${n()}, ${n()})`,
    () => `c.width = ${r.pick([0, 1, 300, 20000, 60000, 1e9])}`,
  ])();
  return [`<canvas id="c" width="${r.pick([0, 1, 200, 200, 200, 20000])}" height="${r.pick([0, 1, 100, 100, 100, 70000])}" style="width: 200px; height: 100px"></canvas>`,
    Array.from({ length: r.int(2, 7) }, () => `try { ${call()} } catch {}`).join("\n")];
};

/** A page as HTML for the body, and a script to run after it is there. */
export function page(seed, only = Object.keys(KINDS), largest = Infinity) {
  const r = random(seed, largest);
  let script = "";
  let left = r.int(2, 9);
  const words = () => r.pick(["a", "ab cd", "Wave fjord gy", "x\ty\nz", r.chance(0.1) ? "long ".repeat(4000) : "one two three", r.chance(0.1) ? "w".repeat(20000) : "word"]);
  const style = () => Array.from({ length: r.int(0, 3) }, () => r.pick(KINDS[r.pick(only)](r))).join("; ");
  const box = (depth) => {
    left--;
    const inside = () => {
      let out = "";
      while (left > 0 && depth < 5 && r.chance(0.6)) out += box(depth + 1);
      return out;
    };
    const kind = r.next();
    if (kind < 0.05) return svg(r);
    if (kind < 0.08) return table(r);
    if (kind < 0.11 && !script) {
      const [html, calls] = canvas(r);
      script = `const c = document.getElementById("c"), g = c.getContext("2d");\n${calls}`;
      return html;
    }
    if (kind < 0.13) {
      const [tag, count] = [r.pick(["div", "span", "b"]), r.pick([200, 1000])];
      // A line of the control socket has room for 4 MB.
      const own = style().slice(0, 1500);
      return `<${tag} style="${own}">`.repeat(count) + words() + `</${tag}>`.repeat(count);
    }
    const tag = r.pick(["div", "div", "div", "span", "i"]);
    return `<${tag} style="${style()}">${r.chance(0.7) ? words() : ""}${inside()}</${tag}>`;
  };
  let html = "";
  while (left > 0) html += box(0);
  if (r.chance(0.2)) {
    const to = () => r.pick(["1e30", "-1e30", "NaN", "Infinity", "7", "1e7"]);
    script += `\nfor (const e of document.body.querySelectorAll("*")) { e.scrollTop = ${to()}; e.scrollLeft = ${to()}; }\nscrollTo(${to()}, ${to()});`;
  }
  return { html, script };
}

/** The rects of the first elements, and where the page ends. */
const MEASURE = `(() => {
  const all = [];
  for (const e of document.body.querySelectorAll("*")) {
    if (e.localName === "svg" || !e.closest("svg")) all.push(e);
    if (all.length === 60) break;
  }
  return JSON.stringify(all.map((e) => { const { x, y, width, height } = e.getBoundingClientRect(); return [e.localName, x, y, width, height]; }));
})()`;
const BASE = `<!doctype html><meta charset="utf-8"><style>
@font-face { font-family: Sans; src: url(LiberationSans-Regular.woff2) }
body { margin: 0; font: 16px/20px Sans; overflow: hidden }
</style><body><i>x</i>`;
const show = ({ html, script }) => `(() => { document.body.innerHTML = ${JSON.stringify(html)}; scrollTo(0, 0); ${script} })(); 0`;

/** Whether the boxes of the two are in the same places, and if not the first that is not. */
export function apart(expected, seen) {
  const [a, b] = [expected, seen].map((text) => JSON.parse(text));
  const far = (value) => value === null || Math.abs(value) > FAR;
  for (const [index, [tag, ...rect]] of a.entries()) {
    const own = b[index]?.slice(1) ?? [];
    // What starts or ends far out is rounded there.
    if (rect.some(far) || own.some(far)) continue;
    const off = rect.findIndex((value, part) => !(Math.abs(value - own[part]) <= 0.6 + Math.abs(value) * 2e-3));
    if (off >= 0) return `${tag} ${index}: ${own} and not ${rect}`;
  }
  return null;
}

/** Runs pages in one runtime, and in a new one after a page that ends it. */
export class Runner {
  static async start() {
    const runner = new Runner();
    runner.work = fs.mkdtempSync(path.join(os.tmpdir(), "extreme-"));
    const dist = path.join(runner.work, "dist");
    fs.mkdirSync(dist);
    fs.copyFileSync(path.join(fonts, "LiberationSans-Regular.woff2"), path.join(dist, "LiberationSans-Regular.woff2"));
    fs.writeFileSync(path.join(dist, "index.html"), BASE);
    runner.pack = path.join(runner.work, "page.velpak");
    execFileSync(process.env.VELLIUM_BIN ?? built("vellium"), ["pack", dist, "--out", runner.pack], { timeout: 15_000 });
    runner.dist = dist;
    await runner.openChromium();
    return runner;
  }

  async openChromium() {
    this.chromium = await ChromiumDriver.launch({ distDir: this.dist, ...VIEWPORT });
  }

  async openVellium() {
    this.vellium = await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? built("vellium-runtime"),
      args: [this.pack], ...VIEWPORT, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER,
    });
    this.pages = 0;
  }

  /** The most memory that the runtime has had, in megabytes, where the system tells it. */
  memory() {
    try {
      const status = fs.readFileSync(`/proc/${this.vellium._child.pid}/status`, "utf8");
      return Number(/VmHWM:\s+(\d+)/.exec(status)[1]) / 1024;
    } catch {
      return 0;
    }
  }

  async stop(driver) {
    const child = driver?._child;
    child?.kill("SIGKILL");
    await driver?.close().catch(() => {});
  }

  /**
   * What is wrong with a page in Vellium: `fatal`, or where a box is `elsewhere`.
   * With `shot` screenshots of both go to files of that name, and with `shots` into the result.
   */
  async run(one, { shot, shots } = {}) {
    const start = performance.now();
    let expected, drawn;
    try {
      await this.within(CHROMIUM_SECONDS, this.chromium.eval(show(one)));
      expected = await this.within(CHROMIUM_SECONDS, this.chromium.eval(MEASURE));
      drawn = await this.within(CHROMIUM_SECONDS, this.chromium.screenshot(shot && `${shot}.chromium.png`));
    } catch (error) {
      // Some pages are too much for Chromium.
      await Promise.race([this.chromium.close().catch(() => {}), new Promise((done) => setTimeout(done, 3000))]);
      await this.openChromium();
    }
    const seconds = Math.max(SECONDS, (TIMES * (performance.now() - start)) / 1000);
    if (!this.vellium) await this.openVellium();
    let most = 0;
    const watch = setInterval(() => {
      most = Math.max(most, this.memory());
      if (most > MOST_MEGABYTES) this.vellium._child.kill("SIGKILL");
    }, 50);
    const began = performance.now();
    try {
      const ask = (method, params) => this.within(seconds, this.vellium.request(method, params, seconds * 1000));
      await ask("dom.eval", { script: show(one) });
      const seen = (await ask("dom.eval", { script: MEASURE })).value;
      await ask("frame.nextPresented", {});
      if (shot) await ask("frame.screenshot", { path: `${shot}.vellium.png` });
      if (shots) shots = [drawn, Buffer.from((await ask("frame.screenshot", {})).pngBase64, "base64")];
      const took = performance.now() - began;
      this.pages++;
      const memory = this.memory();
      // Memory that the pages before left would count for the next ones.
      if (memory > MOST_MEGABYTES / 2) {
        await this.stop(this.vellium);
        this.vellium = null;
      }
      return { took, shots, memory: Math.round(memory), expected, elsewhere: expected && apart(expected, seen) };
    } catch (error) {
      const why = most > MOST_MEGABYTES ? `took ${Math.round(most)} MB` : error.message.split("\n")[0];
      const said = this.vellium.stderrText().trim().split("\n").filter((line) => !/^(GPU|Vulkan)/.test(line)).slice(-3).join(" | ");
      const pages = this.pages;
      await this.stop(this.vellium);
      this.vellium = null;
      return { took: performance.now() - began, fatal: `${why} ${said}`.trim(), pages };
    } finally {
      clearInterval(watch);
    }
  }

  within(seconds, promise) {
    let timer;
    const late = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`took more than ${seconds.toFixed(0)} s`)), seconds * 1000);
    });
    return Promise.race([promise, late]).finally(() => clearTimeout(timer));
  }

  async close() {
    await this.stop(this.vellium);
    await this.chromium.close().catch(() => {});
    fs.rmSync(this.work, { recursive: true, force: true });
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({ options: { seeds: { type: "string", default: "0..200" }, only: { type: "string" }, seconds: { type: "string" }, geometry: { type: "boolean" }, shot: { type: "string" }, print: { type: "boolean" }, largest: { type: "string" } } });
  const [from, to] = values.seeds.split("..").map(Number);
  const only = values.only?.split(",");
  if (values.shot) fs.mkdirSync(values.shot, { recursive: true });
  const runner = await Runner.start();
  const end = performance.now() + Number(values.seconds ?? 1e9) * 1000;
  let [ran, fatal, elsewhere, slowest] = [0, 0, 0, [0, 0]];
  for (let seed = from; seed < to && performance.now() < end; seed++) {
    const one = page(seed, only, Number(values.largest ?? Infinity));
    if (values.print) console.log(one.html, "\n", one.script);
    let result = await runner.run(one, { shot: values.shot && path.join(values.shot, String(seed)) });
    // It could be what the pages before left.
    if (result.fatal && result.pages > 0) {
      const alone = await runner.run(one);
      result = alone.fatal ? alone : { ...result, fatal: `after ${result.pages} others: ${result.fatal}` };
    }
    ran++;
    if (result.took > slowest[0]) slowest = [result.took, seed];
    if (result.fatal) console.log(`${seed} FATAL ${result.fatal}`.slice(0, 400), ++fatal && "");
    else if (result.took > 1500) console.log(`${seed} slow ${Math.round(result.took)} ms, ${result.memory} MB`);
    if (!result.fatal && !result.expected && values.geometry) console.log(`${seed} is too much for Chromium`);
    if (result.elsewhere) {
      elsewhere++;
      if (values.geometry) console.log(`${seed} ${result.elsewhere}`);
    }
  }
  console.log(`${ran} pages, ${fatal} fatal, ${elsewhere} with a box elsewhere, the slowest took ${Math.round(slowest[0])} ms (${slowest[1]})`);
  await runner.close();
}
