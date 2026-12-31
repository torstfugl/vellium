// SPDX-License-Identifier: MIT
// Times changes to many rows at once, as an app makes them when its data changes.
//
//   node bench/updates/run.mjs <vellium-runtime ...|chromium> [--rows 1000] [--rounds 2] [--kinds table,flex] [--only sort]
//
// Several runtimes take turns, forwards and then backwards. The name `chromium` stands
// for the browser that the comparisons use, without a limit on its frame rate. Build the
// `vellium` CLI first, it packs the pages.
//
//   change   the calls that change the document
//   layout   reading a height right after that
//   shown    from the first call to the end of the frame, with nothing read before. The calls
//            come from a frame callback, so that no wait for the next frame counts
//
// The kinds are a `table`, `flex` rows with a cell for each value, and `block` rows
// with the values on one line.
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
    rows: { type: "string", default: "1000" }, rounds: { type: "string", default: "2" }, repeats: { type: "string", default: "5" },
    kinds: { type: "string", default: "table,flex,block" }, only: { type: "string", default: "" },
    cli: { type: "string", default: "target/release/vellium" },
  },
});

const css = `
  body { margin: 0; font: 14px/1.4 "Liberation Sans", sans-serif; color: #222 }
  main { padding: 16px; max-width: 900px }
  table { border-collapse: separate; border-spacing: 0; width: 100% }
  .row { background: #fff }
  .row:hover { background: #eef }
  .row.selected { background: #def; color: #024 }
  .row.selected .name { font-weight: bold }
  .cell { padding: 4px 8px; border-bottom: 1px solid #ddd; text-align: left }
  .flex .row { display: flex }
  .flex .cell { flex: 1 1 0; min-width: 0 }
  .flex .name { flex-grow: 3 }
  .block .row { border-bottom: 1px solid #ddd; padding: 4px 8px }
  .block .cell { border: 0; padding: 0 8px 0 0 }
  .state { color: #666 }`;

/** Runs in the page. */
const script = `
  const afterFrame = () => new Promise(done => requestAnimationFrame(() => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => done(performance.now());
    port2.postMessage(0);
  }));
  const inFrame = () => new Promise(done => requestAnimationFrame(done));
  const quiet = ms => new Promise(done => setTimeout(done, ms));
  const words = "amber basin cedar delta ember fjord grove haven inlet jetty knoll ledge".split(" ");
  const results = window.results = {};
  let list, kind;
  function row(id) {
    const [outer, inner] = kind === "table" ? ["tr", "td"] : kind === "flex" ? ["div", "div"] : ["div", "span"];
    const element = document.createElement(outer);
    element.className = "row";
    const texts = [id, words[id % 12] + " " + words[(id * 7 + 3) % 12] + " " + words[(id * 5 + 1) % 12], (id * 7919) % 1000, "ready"];
    texts.forEach((text, index) => {
      const cell = document.createElement(inner);
      cell.className = "cell " + ["id", "name", "count", "state"][index];
      cell.append(String(text));
      element.append(cell);
    });
    return element;
  }
  const rows = (from, count) => Array.from({ length: count }, (_, index) => row(from + index));
  const each = change => [...list.children].forEach(change);
  const put = order => { for (const element of order) list.append(element); };
  const byCount = (a, b) => a.children[2].textContent - b.children[2].textContent;
  /** What to do before the change, and the change. Each leaves a page that the next one can start from. */
  const steps = {
    "text of one row": round => list.children[list.children.length >> 1].children[2].firstChild.nodeValue = String(500 + round),
    "text in each row": round => each((element, index) => { element.children[2].firstChild.nodeValue = String((index * 31 + round * 77) % 1000); }),
    "longer text in each row": round => each((element, index) => { element.children[1].firstChild.nodeValue = words[(index + round) % 12] + " " + words[round % 12].repeat(1 + round % 3); }),
    "class on each row": round => each(element => { element.className = round % 2 ? "row" : "row selected"; }),
    "sort": round => { const order = [...list.children].sort(byCount); put(round % 2 ? order.reverse() : order); },
    "swap two rows": () => { const [a, b, c] = [1, 2, list.children.length - 2].map(index => list.children[index]); list.insertBefore(c, b); list.insertBefore(a, list.lastChild); },
    "remove every tenth": () => [...list.children].forEach((element, index) => { if (index % 10 === 9) element.remove(); }),
    "append a tenth": round => list.append(...rows(10000 + round * 1000, Math.round(count / 10))),
    "replace all": round => { list.textContent = ""; list.append(...rows(round * 10, count)); },
  };
  let count;
  async function times(size, repeats, only) {
    count = size;
    kind = document.querySelector("main").className;
    list = document.querySelector("tbody, .list");
    list.append(...rows(0, count));
    await afterFrame();
    await quiet(300);
    for (const [name, change] of Object.entries(steps)) {
      if (only && !only.split(",").some(part => name.includes(part))) continue;
      const result = results[name] = { change: [], layout: [], shown: [] };
      for (let round = 0; round < repeats * 2; round++) {
        const shown = round % 2 === 0;
        if (shown) await inFrame();
        const start = performance.now();
        change(round);
        if (!shown) {
          const changed = performance.now();
          document.body.offsetHeight;
          result.change.push(changed - start);
          result.layout.push(performance.now() - changed);
          await afterFrame();
        } else {
          const { port1, port2 } = new MessageChannel();
          const end = new Promise(done => { port1.onmessage = () => done(performance.now()); });
          port2.postMessage(0);
          result.shown.push(await end - start);
        }
        await quiet(40);
      }
      list.textContent = "";
      list.append(...rows(0, count));
      await afterFrame();
      await quiet(100);
    }
  }`;

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-updates-"));
const kinds = values.kinds.split(",");
for (const kind of kinds) {
  const dir = path.join(scratch, kind);
  fs.mkdirSync(dir);
  const list = kind === "table" ? "<table><thead><tr><th class=cell>Id<th class=cell>Name<th class=cell>Count<th class=cell>State</thead><tbody></tbody></table>" : "<div class=list></div>";
  fs.writeFileSync(path.join(dir, "index.html"),
    `<!doctype html><meta charset="utf-8"><title>Updates</title><style>${css}</style><main class=${kind}>${list}</main><script>${script}</script>`);
  execFileSync(values.cli, ["pack", dir, "--out", `${dir}.velpak`]);
}

async function measure(runtime, kind) {
  const size = { width: 1280, height: 800, timeoutMs: 120_000 };
  const driver = runtime === "chromium"
    ? await ChromiumDriver.launch({ distDir: path.join(scratch, kind), ...size, args: ["--disable-frame-rate-limit", "--disable-gpu-vsync"] })
    : await VelliumDriver.launch({ binaryPath: runtime, args: [path.join(scratch, `${kind}.velpak`)], ...size, gpuAdapter: "software" });
  const evaluate = text => runtime === "chromium" ? driver._page.evaluate(text) : driver.eval(text);
  try {
    await evaluate(`times(${values.rows}, ${values.repeats}, ${JSON.stringify(values.only)}).then(() => { window.finished = true; }, error => { window.finished = String(error); }), 0`);
    let done;
    while (!done) {
      await new Promise(next => setTimeout(next, 250));
      done = await evaluate("window.finished");
    }
    if (done !== true) throw new Error(done);
    return JSON.parse(await evaluate("JSON.stringify(results)"));
  } finally {
    await driver.close();
  }
}

const middle = list => [...list].sort((a, b) => a - b)[list.length >> 1];
try {
  for (const kind of kinds) {
    const all = Object.fromEntries(runtimes.map(runtime => [runtime, {}]));
    for (let round = 0; round < Number(values.rounds); round++) {
      for (const runtime of round % 2 ? [...runtimes].reverse() : runtimes) {
        for (const [name, result] of Object.entries(await measure(runtime, kind))) {
          const into = all[runtime][name] ??= { change: [], layout: [], shown: [] };
          for (const part in result) into[part].push(...result[part]);
        }
      }
    }
    console.log(`\n${values.rows} rows, ${kind}: change, layout, shown, ms\n${"".padEnd(26)}${runtimes.map(runtime => runtime.slice(-26).padStart(28)).join("")}`);
    for (const name in all[runtimes[0]]) {
      const cells = runtimes.map(runtime => Object.values(all[runtime][name]).map(list => middle(list).toFixed(1)).join(", ").padStart(28));
      console.log(name.padEnd(26) + cells.join(""));
    }
  }
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}
