// SPDX-License-Identifier: MIT
// Times boxes in each other, as panels in panels.
//
//   node bench/nesting/run.mjs <vellium-runtime ...|chromium> [--depths 5,20,100,400] [--rounds 2] [--only scroll,grid] [--limit 4000]
//
// Several runtimes take turns, forwards and then backwards. The name `chromium` stands for
// the browser that the comparisons use, without a limit on its frame rate. Build the
// `vellium` CLI first, it packs the page.
//
//   layout   reading a height right after the page was put in
//   shown    from putting it in to the end of the frame, with nothing read before
//   edit     another text in the innermost box, to the end of the frame
//
// A kind stops at the depth that takes longer than `--limit` milliseconds.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { ChromiumDriver } from "../../tests/compat/src/chromium-driver.mjs";
import { VelliumDriver } from "../../tests/compat/src/vellium-driver.mjs";

const { positionals: runtimes, values } = parseArgs({
  allowPositionals: true,
  options: {
    depths: { type: "string", default: "5,20,100,400" }, rounds: { type: "string", default: "2" }, repeats: { type: "string", default: "5" },
    only: { type: "string", default: "" }, limit: { type: "string", default: "4000" },
    cli: { type: "string", default: "target/release/vellium" },
  },
});

/** What opens and closes each box, by kind. What is in the innermost one is `text`. */
const kinds = {
  // Each panel is as high as the one around it and has a title, so each scrolls.
  "scroll-fill": ['<div style="height:100%;overflow:auto"><i>title</i>', "</div>"],
  "scroll-fixed": ['<div style="height:300px;overflow:auto"><i>title</i>', "</div>"],
  "scroll-max": ['<div style="max-height:300px;overflow:auto"><i>title</i>', "</div>"],
  "scroll-flex": ['<div style="display:flex;flex-direction:column;height:200px"><i>title</i><div style="flex:1;min-height:0;overflow:auto">', "</div></div>"],
  "scroll-sides": ['<div style="height:300px;width:400px;overflow:auto"><i style="display:block;width:401px">title</i>', "</div>"],
  "scroll-fits": ['<div style="overflow:auto"><i>title</i>', "</div>"],
  "grid": ['<div style="display:grid;grid-template-columns:auto 1fr"><i>title</i>', "</div>"],
  "grid-rows": ['<div style="display:grid;gap:1px"><i>title</i>', "</div>"],
  "wrap": ['<div style="display:flex;flex-wrap:wrap"><i>title</i>', "</div>"],
  "flex": ['<div style="display:flex"><i>t</i>', "</div>"],
  "column": ['<div style="display:flex;flex-direction:column"><i>title</i>', "</div>"],
  "perspective": ['<div style="perspective:900px"><div style="transform:rotateY(1deg)"><i>t</i>', "</div></div>"],
  "clips": ['<div style="overflow:hidden;border-radius:9px;margin:1px"><i>t</i>', "</div>", '<div style="opacity:.9">', "</div>"],
  "groups": ['<div style="opacity:.99"><i>t</i>', "</div>"],
  "blurs": ['<div style="filter:drop-shadow(1px 1px 2px #0003)"><i>t</i>', "</div>"],
  "backdrops": ['<div style="backdrop-filter:blur(2px);margin:1px"><i>t</i>', "</div>"],
};
const only = values.only.split(",").filter(Boolean);
const chosen = Object.keys(kinds).filter(kind => !only.length || only.some(name => kind.startsWith(name)));

/** Runs in the page. */
const script = `
  const afterFrame = () => new Promise(done => requestAnimationFrame(() => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => done(performance.now());
    port2.postMessage(0);
  }));
  const inFrame = () => new Promise(done => requestAnimationFrame(done));
  const quiet = ms => new Promise(done => setTimeout(done, ms));
  const kinds = ${JSON.stringify(kinds)};
  const main = document.querySelector("main");
  async function run(kind, depth, repeats) {
    const [open, close, before = "", after = ""] = kinds[kind];
    const html = before + open.repeat(depth) + '<b id="last">text</b>' + close.repeat(depth) + after;
    const times = { layout: [], shown: [], edit: [] };
    const empty = async () => { main.textContent = ""; await afterFrame(); await quiet(30); };
    const started = performance.now();
    for (let round = 0; round < repeats && performance.now() - started < ${Number(values.limit)}; round++) {
      await empty();
      main.innerHTML = html;
      const start = performance.now();
      main.offsetHeight;
      times.layout.push(performance.now() - start);
      await empty();
      await inFrame();
      const first = performance.now();
      main.innerHTML = html;
      times.shown.push(await afterFrame() - first);
      await quiet(30);
      await inFrame();
      const edit = performance.now();
      document.querySelector("#last").textContent = "more text " + round;
      times.edit.push(await afterFrame() - edit);
    }
    await empty();
    return JSON.stringify(times);
  }`;

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-nesting-"));
fs.writeFileSync(path.join(scratch, "index.html"),
  `<!doctype html><meta charset="utf-8"><title>Nesting</title><style>
  body { margin: 0; font: 14px/1.4 "Liberation Sans", sans-serif } i { font-style: normal } main { height: 600px }</style><main></main><script>${script}</script>`);
execFileSync(values.cli, ["pack", scratch, "--out", `${scratch}.velpak`]);

const middle = list => list.toSorted((a, b) => a - b)[list.length >> 1];
const depths = values.depths.split(",").map(Number);
const all = new Map();

async function measure(runtime) {
  const size = { width: 1280, height: 800 };
  const driver = runtime === "chromium"
    ? await ChromiumDriver.launch({ distDir: scratch, ...size, args: ["--disable-frame-rate-limit", "--disable-gpu-vsync"] })
    : await VelliumDriver.launch({ binaryPath: runtime, args: [`${scratch}.velpak`], ...size, gpuAdapter: "software", timeoutMs: 120_000 });
  try {
    for (const kind of chosen) {
      for (const depth of depths) {
        const run = `run(${JSON.stringify(kind)}, ${depth}, ${Number(values.repeats)})`;
        await driver.eval(`window.result = null; ${run}.then(times => { window.result = times; }), 0`);
        let result;
        while (!result) {
          await new Promise(next => setTimeout(next, 20));
          result = await driver.eval("window.result");
        }
        const times = JSON.parse(result);
        for (const [step, list] of Object.entries(times)) {
          const key = `${kind} ${depth} ${step} ${runtime}`;
          all.set(key, [...(all.get(key) ?? []), ...list]);
        }
        if (middle(times.shown) > Number(values.limit)) break;
      }
    }
  } finally {
    await driver.close();
  }
}

try {
  for (let round = 0; round < Number(values.rounds); round++) {
    for (const runtime of round % 2 ? [...runtimes].reverse() : runtimes) await measure(runtime);
  }
  const names = runtimes.map(runtime => path.basename(runtime).slice(-10).padStart(11)).join("");
  console.log(`Medians in ms\n${"".padEnd(20)}${["layout", "shown", "edit"].map(step => step.padEnd(names.length + 2)).join("")}\n${"".padEnd(18)}${[names, names, names].join("  ")}`);
  for (const kind of chosen) {
    for (const depth of depths) {
      const cells = ["layout", "shown", "edit"].map(step => runtimes.map(runtime => {
        const list = all.get(`${kind} ${depth} ${step} ${runtime}`);
        return (list ? middle(list).toFixed(2) : "-").padStart(11);
      }).join(""));
      console.log(`${kind.padEnd(13)}${String(depth).padStart(5)}${cells.join("  ")}`);
    }
  }
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
  fs.rmSync(`${scratch}.velpak`, { force: true });
}
