// SPDX-License-Identifier: MIT
// Times the load of long pages of text, up to the frame that shows them.
//
//   node bench/page-load/run.mjs <vellium-runtime ...> [--counts 1000,10000] [--rounds 3]
//
// Several runtimes take turns, forwards and then backwards. The name `chromium` stands
// for the browser that the comparisons use. Build the `vellium` CLI first, it packs the pages.
//
//   packed   from the start of the document to the end of its first frame
//   parse    setting innerHTML in a page that is there already
//   layout   reading a height right after that
//   shown    from innerHTML to the end of the frame, with nothing read before
//   resize   another width for a frame with such a page, up to the end of the next frame,
//            as headless windows keep their size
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
    counts: { type: "string", default: "100,1000,10000" }, rounds: { type: "string", default: "2" },
    cli: { type: "string", default: "target/release/vellium" }, repeats: { type: "string", default: "3" },
  },
});

const css = `
  body { margin: 0; font: 16px/1.5 "Liberation Sans", sans-serif }
  .page { max-width: 720px; white-space: pre-wrap }
  .page > * { contain: layout style; margin: 4px 0; word-break: break-word }
  .page code { font-family: "Liberation Mono", monospace; padding: 1px 4px; border-radius: 4px; background: #8882 }`;

/** Paragraphs of two to three lines with five inline children. */
function paragraphs(count, first = 0) {
  const words = `editor state paint token render stream field matrix frame gradient graph lattice delta index vector
    schema cursor window layout measure glyph buffer kernel thread signal`.split(/\s+/);
  const sentence = (seed, length) => Array.from({ length }, (_, i) => words[(seed * 7 + i * 5 + i * i) % words.length]).join(" ");
  return Array.from({ length: count }, (_, i) => first + i).map(i =>
    `<div><span>b${i} </span><b>delta index</b> token render stream <i>field matrix</i> <code>frame gradient</code> ` +
    `<span>graph lattice</span> ${sentence(i, 10 + i % 12)} matrix gradient</div>`).join("");
}

/** Runs in the page. */
const script = `
  const afterFrame = () => new Promise(done => requestAnimationFrame(() => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => done(performance.now());
    port2.postMessage(0);
  }));
  const quiet = ms => new Promise(done => setTimeout(done, ms));
  const paragraphs = ${paragraphs};
  const page = document.querySelector(".page");
  const results = window.results = { packed: 0, parse: [], layout: [], shown: [], resize: [] };
  const firstFrame = afterFrame().then(now => { results.packed = now; });
  async function times(count, repeats) {
    await firstFrame;
    await quiet(200);
    for (let round = 0; round < repeats; round++) {
      for (const read of [true, false]) {
        page.textContent = "";
        await afterFrame();
        await quiet(100);
        const html = paragraphs(count, round * count);
        const start = performance.now();
        page.innerHTML = html;
        const parsed = performance.now();
        if (read) {
          page.offsetHeight;
          results.parse.push(parsed - start);
          results.layout.push(performance.now() - parsed);
        } else {
          results.shown.push(await afterFrame() - start);
        }
        await afterFrame();
        await quiet(100);
      }
    }
    if (window.frameElement) return;
    // Headless windows keep their size, so an inner one takes part here.
    page.textContent = "";
    const frame = document.createElement("iframe");
    frame.style.cssText = "border: 0; width: 1000px; height: 600px";
    const inner = '<!doctype html><style>' + document.querySelector("style").textContent + '</style><div class="page">' + paragraphs(count) + '</div>';
    const loaded = new Promise(done => { frame.onload = done; });
    frame.srcdoc = inner;
    document.body.append(frame);
    await loaded;
    await afterFrame();
    await quiet(200);
    for (let round = 0; round < repeats * 2; round++) {
      const start = performance.now();
      frame.style.width = 600 + round * 10 + "px";
      frame.contentDocument.body.offsetHeight;
      results.resize.push(await afterFrame() - start);
      await quiet(100);
    }
  }`;

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-page-load-"));
const counts = values.counts.split(",").map(Number);
for (const count of counts) {
  const dir = path.join(scratch, String(count));
  fs.mkdirSync(dir);
  fs.writeFileSync(path.join(dir, "index.html"),
    `<!doctype html><meta charset="utf-8"><title>Load</title><style>${css}</style><div class="page">${paragraphs(count)}</div><script>${script}</script>`);
  execFileSync(values.cli, ["pack", dir, "--out", `${dir}.velpak`]);
}

async function measure(runtime, count) {
  const size = { width: 1280, height: 800 };
  const driver = runtime === "chromium"
    ? await ChromiumDriver.launch({ distDir: path.join(scratch, String(count)), ...size })
    : await VelliumDriver.launch({ binaryPath: runtime, args: [path.join(scratch, `${count}.velpak`)], ...size, gpuAdapter: "software", timeoutMs: 120_000 });
  const run = `times(${count}, ${values.repeats}).then(() => { results.done = true; }, error => { results.done = String(error); }), 0`;
  const evaluate = text => runtime === "chromium" ? driver._page.evaluate(text) : driver.eval(text);
  try {
    await evaluate(run);
    let done;
    while (!done) {
      await new Promise(next => setTimeout(next, 250));
      done = await evaluate("results.done");
    }
    if (done !== true) throw new Error(done);
    const results = JSON.parse(await evaluate("JSON.stringify(results)"));
    if (runtime !== "chromium") {
      const status = fs.readFileSync(`/proc/${driver._child.pid}/status`, "utf8");
      results.peakMB = Number(/VmHWM:\s+(\d+)/.exec(status)[1]) / 1024;
    }
    return results;
  } finally {
    await driver.close();
  }
}

const middle = list => list.sort((a, b) => a - b)[list.length >> 1];
try {
  for (const count of counts) {
    console.log(`\n${count} paragraphs, ms\n${"".padEnd(36)}${["packed", "parse", "layout", "shown", "resize", "peakMB"].map(name => name.padStart(9)).join("")}`);
    const order = [];
    for (let round = 0; round < Number(values.rounds); round++) order.push(...(round % 2 ? [...runtimes].reverse() : runtimes));
    for (const runtime of order) {
      const results = await measure(runtime, count);
      const cells = ["packed", "parse", "layout", "shown", "resize", "peakMB"].map(name => {
        const value = [results[name] ?? NaN].flat();
        return middle(value).toFixed(1).padStart(9);
      });
      console.log(`${runtime.slice(-34).padEnd(36)}${cells.join("")}`);
    }
  }
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}
