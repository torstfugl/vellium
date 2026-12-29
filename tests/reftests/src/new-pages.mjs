#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Lays random pages out in Chromium and in Vellium, as new pages without any
// edit, and compares the rect, client size and scroll size of each element.
//
//   cargo test --release -p vellium-layout --test static_layout --no-run
//   node src/new-pages.mjs --test <the static_layout binary> --seeds 0..2000
//     --reduce 50        make the 50 smallest differing pages smaller
//     --seconds 50       for at most this long
//     --only float,flex  use only these kinds of styles
//     --pages file       compare the pages in a file, one JSON tree in each line
//     --out file         write the differing pages, small if --reduce is given
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";

import { chromium } from "playwright-core";

import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";

/** What boxes with `--q: <index>` get from a container. */
const CONTAINER_RULES = [
  ["(width < 200px)", "width: 50px"],
  ["(width >= 300px)", "display: flex"],
  ["(height > 60px)", "padding: 6px"],
  ["a (min-width: 100px)", "display: none"],
  ["(aspect-ratio > 2)", "width: 50cqw"],
  ["(orientation: portrait)", "height: 40px"],
  ["not (width > 250px)", "display: grid"],
  ["(100px <= width <= 400px)", "text-indent: 20px"],
  ["(width > 10em) and (height > 3em)", "margin: 5px"],
  ["(width > 300px) or (height < 50px)", "position: absolute"],
  ["b (width > 50cqw)", "width: 30cqi; height: 20cqb"],
  ["(inline-size > 180px)", "container-type: inline-size; width: 60%"],
  ["(block-size <= 100px)", "display: inline-block; height: 10cqmax"],
  ["a, (width > 150px)", "container-type: normal; padding-left: 10cqmin"],
];
const CSS = `body { margin: 0; overflow: hidden; font: 15px/20px "Liberation Sans" }
${CONTAINER_RULES.map(([query, style], index) => `@container ${query} { [style*="--q: ${index};"] { ${style.replace(/;|$/g, " !important$&")} } }`).join("\n")}`;
const VIEWPORT = { width: 640, height: 480 };
const FIELDS = ["x", "y", "width", "height", "clientWidth", "clientHeight", "scrollWidth", "scrollHeight"];
/** Lengths in Chromium are multiples of 1/64, so sums differ a little. */
const RECT_TOLERANCE = 0.2;

function random(seed) {
  let state = (seed + 0x9e3779b9) | 0;
  const next = () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const pick = (list) => list[Math.floor(next() * list.length)];
  return { next, pick, chance: (p) => next() < p, int: (from, to) => from + Math.floor(next() * (to - from + 1)) };
}

/** Kinds of styles. Each gives the declarations one box gets of it. Those in ON_REQUEST need `--only`. */
const KINDS = {
  size(r) {
    const length = (max) => r.pick([`${r.int(4, max)}px`, `${r.int(4, max)}.${r.int(1, 9)}px`, `${r.pick([20, 33.3, 50, 75, 100, 120])}%`]);
    const out = [];
    if (r.chance(0.45)) out.push(`width: ${length(260)}`);
    if (r.chance(0.35)) out.push(`height: ${length(140)}`);
    if (r.chance(0.12)) out.push(`min-width: ${length(120)}`);
    if (r.chance(0.12)) out.push(`max-width: ${length(160)}`);
    if (r.chance(0.1)) out.push(`min-height: ${length(80)}`);
    if (r.chance(0.1)) out.push(`max-height: ${length(80)}`);
    if (r.chance(0.08)) out.push(`width: ${r.pick(["min-content", "max-content", "fit-content"])}`);
    if (r.chance(0.2)) out.push("box-sizing: border-box");
    return out;
  },
  edges(r) {
    const out = [];
    const length = () => `${r.int(0, 14)}${r.pick(["", "", ".5"])}px`;
    if (r.chance(0.3)) out.push(`padding: ${length()} ${length()}`);
    if (r.chance(0.08)) out.push(`padding-${r.pick(["top", "left", "bottom"])}: ${r.int(2, 12)}%`);
    if (r.chance(0.2)) out.push(`border: ${r.int(1, 4)}px solid`);
    return out;
  },
  margin(r) {
    const out = [];
    const length = () => `${r.pick([r.int(0, 20), r.int(0, 20), -r.int(1, 12)])}px`;
    if (r.chance(0.35)) out.push(`margin: ${length()} ${r.pick([length(), length(), "auto"])}`);
    if (r.chance(0.2)) out.push(`margin-${r.pick(["top", "bottom", "left", "right"])}: ${r.pick([length(), `${r.int(2, 15)}%`])}`);
    return out;
  },
  rtl: (r) => (r.chance(0.3) ? ["direction: rtl"] : []),
  flex(r) {
    if (r.chance(0.6)) return FLEX_ITEM(r);
    const out = [`display: ${r.pick(["flex", "flex", "flex", "inline-flex"])}`];
    if (r.chance(0.6)) out.push(`flex-direction: ${r.pick(["row-reverse", "column", "column", "column-reverse"])}`);
    if (r.chance(0.35)) out.push(`flex-wrap: ${r.pick(["wrap", "wrap", "wrap-reverse"])}`);
    if (r.chance(0.3)) out.push(`gap: ${r.int(1, 12)}px`);
    if (r.chance(0.35)) out.push(`justify-content: ${r.pick(["center", "flex-end", "space-between", "space-around", "space-evenly", "end"])}`);
    if (r.chance(0.35)) out.push(`align-items: ${r.pick(["center", "flex-end", "flex-start", "baseline"])}`);
    if (r.chance(0.15)) out.push(`align-content: ${r.pick(["center", "flex-end", "space-between", "flex-start"])}`);
    return out.concat(FLEX_ITEM(r));
  },
  grid(r) {
    const out = [];
    if (r.chance(0.4)) {
      const track = () => r.pick(["1fr", "2fr", "auto", `${r.int(10, 90)}px`, "30%", "minmax(0, 1fr)", "minmax(40px, 1fr)", "min-content"]);
      out.push(`display: ${r.pick(["grid", "grid", "grid", "inline-grid"])}`);
      if (r.chance(0.8)) out.push(`grid-template-columns: ${Array.from({ length: r.int(1, 3) }, track).join(" ")}`);
      if (r.chance(0.25)) out.push(`grid-template-rows: ${Array.from({ length: r.int(1, 2) }, track).join(" ")}`);
      if (r.chance(0.3)) out.push(`gap: ${r.int(1, 12)}px`);
      if (r.chance(0.2)) out.push(`justify-items: ${r.pick(["center", "end", "start"])}`);
      if (r.chance(0.2)) out.push(`align-items: ${r.pick(["center", "end", "start", "baseline"])}`);
      if (r.chance(0.12)) out.push(`justify-content: ${r.pick(["center", "end", "space-between"])}`);
      if (r.chance(0.12)) out.push(`align-content: ${r.pick(["center", "end", "space-between"])}`);
    }
    if (r.chance(0.12)) out.push(`grid-column: ${r.pick(["span 2", "2", "1 / -1"])}`);
    if (r.chance(0.08)) out.push(`justify-self: ${r.pick(["center", "end"])}`);
    return out;
  },
  float(r) {
    const out = [];
    if (r.chance(0.3)) out.push(`float: ${r.pick(["left", "left", "right", "inline-start", "inline-end"])}`);
    if (r.chance(0.1)) out.push(`clear: ${r.pick(["left", "right", "both", "inline-start"])}`);
    if (r.chance(0.08)) out.push("display: flow-root");
    return out;
  },
  position(r) {
    if (!r.chance(0.35)) return [];
    const kind = r.pick(["relative", "relative", "absolute", "absolute", "sticky"]);
    const out = [`position: ${kind}`];
    for (const side of ["top", "left", "right", "bottom"]) {
      if (r.chance(0.35)) out.push(`${side}: ${r.pick([`${r.int(-10, 40)}px`, `${r.int(0, 30)}px`, "10%", "0"])}`);
    }
    return out;
  },
  inline(r) {
    const out = [];
    if (r.chance(0.45)) out.push(`display: ${r.pick(["inline", "inline", "inline-block", "inline-block", "inline-flex"])}`);
    if (r.chance(0.2)) out.push(`vertical-align: ${r.pick(["top", "middle", "bottom", "text-top", "text-bottom", "sub", "super", "4px", "-20%"])}`);
    if (r.chance(0.1)) out.push(`font-size: ${r.pick([10, 12.5, 20, 28])}px`);
    if (r.chance(0.12)) out.push(`line-height: ${r.pick(["1", "1.5", "normal", "12px", "30px"])}`);
    if (r.chance(0.08)) out.push(`white-space: ${r.pick(["nowrap", "pre-wrap", "pre"])}`);
    if (r.chance(0.12)) out.push(`text-align: ${r.pick(["center", "right", "end"])}`);
    return out;
  },
  scroll(r) {
    const out = [];
    if (r.chance(0.35)) out.push(`overflow: ${r.pick(["auto", "auto", "auto", "scroll", "hidden", "hidden auto", "auto hidden", "clip"])}`);
    if (r.chance(0.1)) out.push(`scrollbar-gutter: ${r.pick(["stable", "stable both-edges"])}`);
    if (r.chance(0.06)) out.push(`scrollbar-width: ${r.pick(["thin", "none"])}`);
    return out;
  },
  ratio: (r) => (r.chance(0.25) ? [`aspect-ratio: ${r.pick(["1", "16 / 9", "2 / 3", "3"])}`] : []),
  transform: (r) => (r.chance(0.2) ? [`transform: ${r.pick(["translate(10px, 6px)", "translateX(-50%)", "scale(0.5)", "scale(1.5)", "rotate(90deg)", "rotate(20deg)"])}`] : []),
  table: () => [],
  container(r) {
    const out = [];
    if (r.chance(0.35)) out.push(`container-type: ${r.pick(["inline-size", "inline-size", "size"])}`);
    if (r.chance(0.2)) out.push(`container-name: ${r.pick(["a", "b", "a b"])}`);
    if (r.chance(0.45)) out.push(`--q: ${r.int(0, CONTAINER_RULES.length - 1)}`);
    const unit = () => `${r.pick([5, 10, 33.3, 50, 100])}${r.pick(["cqw", "cqw", "cqi", "cqh", "cqb", "cqmin", "cqmax"])}`;
    if (r.chance(0.3)) out.push(`${r.pick(["width", "width", "height", "max-width", "margin-left", "gap"])}: ${unit()}`);
    if (r.chance(0.1)) out.push(`border-left: ${r.pick(["2cqi", "1cqw", "calc(3px + 2cqmin)"])} solid`);
    return out;
  },
};

/** Vellium has no floats, and few pages have containers. */
const ON_REQUEST = ["container"];

function FLEX_ITEM(r) {
  const out = [];
  if (r.chance(0.3)) out.push(`flex: ${r.pick(["1", "none", "0 1 auto", "2 1 0", "1 1 40px", "1 0 auto"])}`);
  if (r.chance(0.15)) out.push(`align-self: ${r.pick(["center", "flex-end", "stretch", "flex-start", "baseline"])}`);
  if (r.chance(0.08)) out.push("min-width: 0");
  if (r.chance(0.08)) out.push(`order: ${r.int(-1, 2)}`);
  return out;
}

const WORDS = "a of the note keeps every block in order while typing continues again".split(" ");

export function generate(seed, only) {
  const r = random(seed);
  const names = Object.keys(KINDS).filter((name) => (only ? only.includes(name) : !ON_REQUEST.includes(name)));
  const kinds = only ? names : names.filter((name) => name === "size" || r.chance(0.35));
  const text = () => Array.from({ length: r.int(1, 7) }, () => r.pick(WORDS)).join(" ") + r.pick(["", "", " "]);
  const style = () => kinds.flatMap((kind) => KINDS[kind](r)).join("; ").replace(/(--q: \d+)$/, "$1;");
  const table = (depth) => [
    "table",
    [style(), r.chance(0.3) ? "border-spacing: 0" : "", r.chance(0.2) ? "table-layout: fixed" : ""].filter(Boolean).join("; "),
    [["tbody", "", Array.from({ length: r.int(1, 3) }, () => ["tr", "", Array.from({ length: r.int(1, 3) }, () => ["td", style().replace(/display: [^;]*/g, ""), content(depth + 2)])])]],
  ];
  const node = (depth) => {
    if (kinds.includes("table") && depth < 3 && r.chance(0.25)) return table(depth);
    return [r.pick(["div", "div", "div", "div", "span", "p"]), style(), content(depth + 1)];
  };
  const content = (depth) => {
    const count = depth > 3 ? 0 : r.pick([0, 1, 1, 2, 2, 3, 4]);
    const out = [];
    for (let i = 0; i < count; i++) out.push(r.chance(0.25) ? text() : node(depth));
    if (count === 0 && r.chance(0.5)) out.push(text());
    return out;
  };
  return [node(0), ...(r.chance(0.5) ? [node(0)] : [])];
}

/** What Chromium measures, and nothing for a page that crashes it, as a few with containers do. */
async function measureChromium(browser, pages) {
  const tab = await browser.newPage({ viewport: VIEWPORT });
  try {
    await tab.setContent(`<!doctype html><style>${CSS}</style><body>`);
    return await measurePages(tab, pages);
  } catch (error) {
    if (!/crashed/i.test(String(error))) throw error;
    if (pages.length === 1) return [null];
    const half = Math.ceil(pages.length / 2);
    return [...(await measureChromium(browser, pages.slice(0, half))), ...(await measureChromium(browser, pages.slice(half)))];
  } finally {
    await tab.close();
  }
}

/** For each page a list with the eight fields of each element. */
async function measurePages(tab, pages) {
  const out = [];
  for (let at = 0; at < pages.length; at += 400) {
    out.push(
      ...(await tab.evaluate((pages) => {
        const build = (parent, children, nodes) => {
          for (const child of children) {
            if (typeof child === "string") {
              parent.append(child);
              continue;
            }
            const element = document.createElement(child[0]);
            element.setAttribute("style", child[1]);
            nodes.push(element);
            build(element, child[2], nodes);
            parent.append(element);
          }
        };
        return pages.map((page) => {
          document.body.replaceChildren();
          document.body.offsetWidth;
          const nodes = [];
          const all = document.createDocumentFragment();
          build(all, page, nodes);
          document.body.append(all);
          return nodes.map((e) => {
            const rect = e.getBoundingClientRect();
            return [rect.x, rect.y, rect.width, rect.height, e.clientWidth, e.clientHeight, e.scrollWidth, e.scrollHeight];
          });
        });
      }, pages.slice(at, at + 400))),
    );
  }
  return out;
}

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-pages-"));

async function measureVellium(binary, pages) {
  const file = path.join(scratch, "pages");
  fs.writeFileSync(file, pages.map((page) => JSON.stringify(page)).join("\n"));
  await new Promise((resolve, reject) => {
    const child = spawn(binary, ["--ignored", "--exact", "pages::measures_pages"], {
      env: { ...process.env, VELLIUM_PAGES: file, VELLIUM_PAGES_CSS: CSS },
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 600_000,
    });
    let log = "";
    child.stdout.on("data", (data) => (log += data));
    child.stderr.on("data", (data) => (log += data));
    child.on("exit", (code) => (code === 0 ? resolve() : reject(new Error(log.slice(-2000)))));
  });
  return fs.readFileSync(`${file}.out`, "utf8").trimEnd().split("\n").map((line) => JSON.parse(line));
}

/** The fields that differ, as `[element, field, Chromium's value, ours]`. */
function differences(theirs, ours) {
  if (!theirs) return [];
  if (!ours) return [[0, "panic", 0, 0]];
  const out = [];
  theirs.forEach((values, element) => {
    let moved = false;
    values.forEach((value, field) => {
      const found = ours[element][field];
      const off = Math.abs(value - found);
      // Chromium rounds the two edges of a box, so a size can be one more.
      const wrong = field < 4 ? off > RECT_TOLERANCE : off > 1;
      if (field < 4) moved ||= wrong;
      if (wrong) out.push([element, FIELDS[field], value, found]);
    });
  });
  return out;
}

/** Every page that is one step smaller. */
function* smaller(page) {
  const paths = [];
  const visit = (children, at) =>
    children.forEach((child, index) => {
      paths.push([...at, index]);
      if (typeof child !== "string") visit(child[2], [...at, index]);
    });
  visit(page, []);
  const edit = (at, change) => {
    const copy = structuredClone(page);
    let list = copy;
    for (const index of at.slice(0, -1)) list = list[index][2];
    change(list, at.at(-1));
    return copy;
  };
  for (const at of paths) {
    yield edit(at, (list, i) => list.splice(i, 1));
    yield edit(at, (list, i) => typeof list[i] !== "string" && list.splice(i, 1, ...list[i][2]));
    let node;
    edit(at, (list, i) => (node = list[i]));
    if (typeof node === "string") {
      const words = node.trim().split(" ");
      if (words.length > 1) {
        yield edit(at, (list, i) => (list[i] = words.slice(1).join(" ")));
        yield edit(at, (list, i) => (list[i] = words.slice(0, -1).join(" ")));
      }
      if (node !== node.trim()) yield edit(at, (list, i) => (list[i] = node.trim()));
      continue;
    }
    if (node[0] === "p" || node[0] === "span") yield edit(at, (list, i) => (list[i][0] = "div"));
    const styles = node[1].split("; ").filter(Boolean);
    for (let k = 0; k < styles.length; k++) {
      yield edit(at, (list, i) => (list[i][1] = styles.toSpliced(k, 1).join("; ")));
      const rounded = styles[k].replace(/(\d+)\.\d+/g, "$1");
      const tens = styles[k].replace(/\b(\d*)[1-9](px|%)/g, (_, rest, unit) => `${rest || 1}0${unit}`);
      for (const value of new Set([rounded, tens])) {
        if (value !== styles[k]) yield edit(at, (list, i) => (list[i][1] = styles.with(k, value).join("; ")));
      }
    }
  }
}

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** Candidates of one page that are tried together. */
const WINDOW = 16;

/** Makes all pages small at once, as each start of Vellium takes a while. */
async function reduce(compare, pages) {
  // Where to go on in the smaller pages, and how many failed in a row.
  const at = pages.map(() => 0);
  const failed = pages.map(() => 0);
  const deadline = Date.now() + Number(options.seconds) * 1000;
  while (Date.now() < deadline) {
    const candidates = [];
    pages.forEach((page, index) => {
      const all = [...smaller(page.tree)].filter((next) => !same(next, page.tree));
      if (failed[index] >= all.length) return;
      for (let k = 0; k < Math.min(WINDOW, all.length); k++) candidates.push([index, all[(at[index] + k) % all.length]]);
    });
    if (!candidates.length) break;
    const found = await compare(candidates.map(([, tree]) => tree));
    const taken = new Set();
    candidates.forEach(([index, tree], i) => {
      if (taken.has(index)) return;
      if (!found[i].length || kindOf(found[i]) !== kindOf(pages[index].found)) {
        at[index]++;
        failed[index]++;
        return;
      }
      taken.add(index);
      failed[index] = 0;
      pages[index] = { ...pages[index], tree, found: found[i] };
    });
  }
  return pages;
}

/** Whether a box is misplaced, or only its scrollbars or scroll size differ. */
function kindOf(found) {
  const fields = found.map(([, field]) => field);
  if (fields[0] === "panic") return "panic";
  if (fields.includes("width") || fields.includes("height")) return "size";
  if (fields.includes("x") || fields.includes("y")) return "place";
  return fields.some((field) => field.startsWith("client")) ? "client" : "scroll";
}

const html = (nodes) =>
  nodes.map((node) => (typeof node === "string" ? node : `<${node[0]}${node[1] && ` style="${node[1]}"`}>${html(node[2])}</${node[0]}>`)).join("");

const { values: options } = parseArgs({
  options: {
    test: { type: "string" },
    seeds: { type: "string", default: "0..1000" },
    reduce: { type: "string", default: "0" },
    seconds: { type: "string", default: "50" },
    only: { type: "string" },
    pages: { type: "string" },
    out: { type: "string" },
  },
});
const browser = await chromium.launch({ ...chromiumRenderOptions(), executablePath: findChromiumPath() });
try {
  const compare = async (trees) => {
    if (!trees.length) return [];
    const [theirs, ours] = await Promise.all([measureChromium(browser, trees), measureVellium(options.test, trees)]);
    return trees.map((_, i) => differences(theirs[i], ours[i]));
  };
  const [from, to] = options.seeds.split("..").map(Number);
  const pages = options.pages
    ? fs.readFileSync(options.pages, "utf8").trim().split("\n").map((line, seed) => ({ seed, tree: JSON.parse(line) }))
    : Array.from({ length: to - from }, (_, i) => ({ seed: from + i, tree: generate(from + i, options.only?.split(",")) }));
  const found = await compare(pages.map((page) => page.tree));
  let wrong = pages.map((page, i) => ({ ...page, found: found[i] })).filter((page) => page.found.length);
  console.log(`${browser.version()}: ${wrong.length} of ${pages.length} pages differ (${((100 * wrong.length) / pages.length).toFixed(2)}%)`);
  // The smallest pages first, as they take the least time.
  wrong.sort((a, b) => JSON.stringify(a.tree).length - JSON.stringify(b.tree).length);
  if (Number(options.reduce)) wrong = await reduce(compare, wrong.slice(0, Number(options.reduce)));
  if (options.out) {
    fs.writeFileSync(options.out, wrong.map((page) => JSON.stringify({ ...page, kind: kindOf(page.found), html: html(page.tree) })).join("\n") + "\n");
  }
} finally {
  await browser.close();
  fs.rmSync(scratch, { recursive: true });
}
