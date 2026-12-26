// SPDX-License-Identifier: MIT
//! Scroll anchoring keeps what the user looks at in place when the content above
//! it changes. The offsets and scroll events are compared with Chromium's.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><meta charset=utf-8><style>
  body { margin: 0; font: 16px/20px monospace }
  #box { width: 300px; height: 200px; overflow: auto; position: relative }
  #box > div { height: 50px } #box > .auto { height: auto }
</style><body></body><script>
  let box, seen = [], page;
  const kids = (count = 40) => Array.from({ length: count }, (_, i) => "<div id=d" + i + ">" + i + "</div>").join("");
  const $ = id => document.getElementById(id);
  const add = (before, height = 30, tag = "div") => {
    const node = document.createElement(tag);
    node.style.height = height + "px";
    before.before(node);
    return node;
  };
  const frames = count => new Promise(done => { const next = () => count-- ? requestAnimationFrame(next) : done(); next(); });
  const run = async (html, top, edit) => {
    page?.abort(); page = new AbortController();
    document.body.innerHTML = "<div id=box>" + html + "</div>";
    box = $("box"); seen = [];
    box.scrollTop = top;
    await frames(3);
    box.addEventListener("scroll", () => seen.push("scroll" + box.scrollTop), { signal: page.signal });
    const extra = await edit();
    const now = box.scrollTop;
    await frames(3);
    return [now, box.scrollTop, ...seen, ...(extra === undefined ? [] : [extra])].join(" ");
  };
</script>`;

const cases = {
  "an insert above": `run(kids(), 500, () => { add($("d2")); })`,
  "an insert above, read at once": `run(kids(), 500, () => { add($("d2")); box.getBoundingClientRect(); return box.scrollTop; })`,
  "an insert below": `run(kids(), 500, () => { add($("d14")); })`,
  "an insert right before the first visible one": `run(kids(), 500, () => { add($("d10")); })`,
  "an insert before a partly visible one": `run(kids(), 520, () => { add($("d10")); })`,
  "an insert after a partly visible one": `run(kids(), 520, () => { add($("d11")); })`,
  "a removal above": `run(kids(), 500, () => { $("d2").remove(); })`,
  "a taller one above": `run(kids(), 500, () => { $("d2").style.height = "90px"; })`,
  "the partly visible one grows": `run(kids(), 520, () => { $("d10").style.height = "90px"; })`,
  "at the top": `run(kids(), 0, () => { add($("d0")); })`,
  "one pixel down": `run(kids(), 1, () => { add($("d0")); })`,
  "two inserts with a layout between": `run(kids(), 500, () => { add($("d2")); box.offsetHeight; add($("d3")); })`,
  "inserts in two frames": `run(kids(), 500, async () => { add($("d2")); await frames(2); add($("d3"), 7); })`,
  "a script scrolls after the insert": `run(kids(), 500, () => { add($("d2")); box.scrollTop = 300; })`,
  "a script scrolls after the insert and a layout": `run(kids(), 500, () => { add($("d2")); box.offsetHeight; box.scrollTop = 300; })`,
  "a script scrolls by the same amount": `run(kids(), 500, () => { const top = $("d10").getBoundingClientRect().top; add($("d2")); box.scrollTop += $("d10").getBoundingClientRect().top - top; })`,
  "an anchor that is replaced": `run(kids(), 500, () => { add($("d2")); const node = add($("d10"), 50); $("d10").remove(); })`,
  "all visible ones replaced": `run(kids(), 500, () => { for (let i = 10; i < 14; i++) { add($("d" + i), 50); $("d" + i).remove(); } add($("d2")); })`,
  "blocks above replaced by taller ones": `run(kids(), 500, () => { for (let i = 0; i < 10; i++) { add($("d" + i), 60); $("d" + i).remove(); } })`,
  "all replaced": `run(kids(), 500, () => { for (let i = 0; i < 40; i++) { add($("d" + i), 60); $("d" + i).remove(); } })`,
  "an anchor that is hidden": `run(kids(), 500, () => { add($("d2")); $("d10").style.display = "none"; })`,
  "an anchor that moves in the tree": `run(kids(), 500, () => { box.prepend($("d10")); })`,
  "near the end": `run(kids(), 1800, () => { $("d2").remove(); })`,
  "near the end with less below": `run(kids(), 1800, () => { add($("d2")); $("d39").remove(); })`,
  "fractions": `run(kids(), 500, () => { add($("d2"), 10.4); })`,
  "fractions that round up": `run(kids(), 500, () => { add($("d2"), 10.6); })`,
  "a fraction twice": `run(kids(), 500, async () => { add($("d2"), .4); await frames(2); add($("d2"), .4); await frames(2); add($("d2"), .4); })`,
  "a margin on the anchor": `run(kids(), 500, () => { add($("d2")); $("d10").style.marginBottom = "3px"; })`,
  "a margin on the one after": `run(kids(), 500, () => { add($("d2")); $("d11").style.marginBottom = "3px"; })`,
  "a color on the anchor": `run(kids(), 500, () => { add($("d2")); $("d10").style.color = "red"; })`,
  "a top on the anchor": `run(kids(), 500, () => { $("d10").style.position = "relative"; add($("d2")); })`,
  "a transform on the anchor": `run(kids(), 500, () => { add($("d2")); $("d10").style.transform = "translateX(1px)"; })`,
  "the scroller gets padding": `run(kids(), 500, () => { box.style.paddingTop = "13px"; })`,
  "the scroller gets shorter": `run(kids(), 500, () => { add($("d2")); box.style.height = "150px"; })`,
  "the scroller gets shorter from outside": `run(kids(), 500, () => { box.style.height = "100%"; document.body.style.height = "170px"; add($("d2")); })`,
  "suppressed and then another": `run(kids(), 500, async () => { add($("d2")); $("d10").style.marginBottom = "3px"; await frames(2); add($("d2"), 9); })`,
  "none on the scroller": `run(kids(), 500, () => { box.style.overflowAnchor = "none"; add($("d2")); })`,
  "none on the first visible one": `run(kids(), 500, async () => { $("d10").style.overflowAnchor = "none"; box.scrollTop = 501; box.scrollTop = 500; await frames(2); add($("d11")); })`,
  "none on all": `run(kids(), 500, async () => { for (const kid of box.children) kid.style.overflowAnchor = "none"; await frames(2); add($("d2")); })`,
  "a nested one": `run('<div class=auto>' + kids(20) + '</div>', 170, () => { add($("d3")); })`,
  "a nested one, in a list with items": `run('<ul class=auto style="margin:0">' + kids(20).replaceAll("div", "li") + '</ul>', 90, () => { add($("d1"), 30, "li"); })`,
  "text in the scroller": `run("<br>".repeat(30) + "<span>some words</span>" + "<br>".repeat(30), 400, () => { box.prepend(add(box.firstChild)); })`,
  "lines in a paragraph": `run("<p id=p class=auto style='margin:0'>" + "line<br>".repeat(60) + "</p>", 400, () => { $("p").prepend(document.createElement("br"), document.createElement("br")); })`,
  "spans in a paragraph": `run("<p id=p class=auto style='margin:0'>" + "<span>line</span><br>".repeat(60) + "</p>", 400, () => { $("p").prepend(document.createElement("br"), document.createElement("br")); })`,
  "inline blocks in a paragraph": `run("<p id=p class=auto style='margin:0'>" + "<span style='display:inline-block;height:20px;vertical-align:top'>line</span><br>".repeat(60) + "</p>", 400, () => { $("p").prepend(document.createElement("br"), document.createElement("br")); })`,
  "an empty one with children that overflow": `run(kids(10) + "<div id=e style='height:0'><div style='height:300px'>x</div></div><div style='height:900px'></div>", 550, () => { add($("d2")); })`,
  "one that overflows down": `run("<div id=e style='height:100px'>" + kids(20) + "</div><div style='height:900px'></div>", 300, () => { add($("e")); })`,
  "one that overflows down, a change inside": `run("<div id=e style='height:100px'>" + kids(20).replaceAll("<div", "<div style='height:50px'") + "</div><div style='height:900px'></div>", 300, () => { add($("d1")); })`,
  "a fixed one first": `run(kids(10) + "<div id=f style='position:fixed;top:0;height:20px;width:20px'></div>" + kids(20).replaceAll("id=d", "id=e"), 500, () => { add($("d2")); })`,
  "a sticky one first": `run("<div id=s style='position:sticky;top:0'>s</div>" + kids(), 520, () => { add($("d2")); })`,
  "an absolute one first": `run("<div id=a style='position:absolute;top:510px;height:20px;width:20px'>a</div>" + kids(), 500, () => { add($("d2")); })`,
  "an absolute one from outside": `run("<div style='height:900px;position:static'><div id=a style='position:absolute;top:510px;height:20px;width:20px'>a</div>" + kids(5).replaceAll("<div", "<div style='height:50px'") + "</div>" + kids(9).replaceAll("id=d", "id=e"), 500, () => { box.style.position = "static"; })`,
  "a focused field below": `run(kids(12) + "<input id=i style='display:block;height:20px;margin:0;padding:0;border:0'>" + kids(20).replaceAll("id=d", "id=e"), 500, async () => { $("i").focus({ preventScroll: true }); box.scrollTop = 501; await frames(2); add($("d11")); })`,
  "a focused editor below": `run(kids(12) + "<div id=i contenteditable>edit</div>" + kids(20).replaceAll("id=d", "id=e"), 500, async () => { $("i").focus({ preventScroll: true }); box.scrollTop = 501; await frames(2); add($("d11")); })`,
  "a focused editor around": `run("<div id=i class=auto contenteditable>" + kids(30) + "</div>", 170, async () => { $("i").focus({ preventScroll: true }); box.scrollTop = 171; await frames(2); add($("d3")); })`,
  "one that turns absolute": `run(kids(), 500, () => { $("d20").style.position = "absolute"; add($("d2")); })`,
  "an image above without a size": `run(kids(), 500, () => { const image = new Image(); image.style.display = "block"; image.src = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='40'/>"; $("d2").before(image); return new Promise(done => image.onload = () => requestAnimationFrame(() => done())); })`,
  "the property": `run(kids(1), 0, () => [box.style.overflowAnchor === "", getComputedStyle(box).overflowAnchor, CSS.supports("overflow-anchor", "none"), CSS.supports("overflow-anchor", "visible")].join())`,
};
/**
 * The outer box holds on to something in the inner one, which puts it back in
 * place. Chromium scrolls the outer one first on some runs, and then it moves.
 */
const nested = `run("<div id=in style='height:120px;overflow:auto'>" + kids(20).replaceAll("<div", "<div style='height:50px'") + "</div>" + kids(20).replaceAll("id=d", "id=e"), 40, async () => { $("in").scrollTop = 200; await frames(2); add($("d1")); await frames(2); return $("in").scrollTop; })`;
const stays = "40 40 230", moves = "70 70 scroll70 230";

/** Runs a script and waits for the text it ends with. */
async function ask(driver, script) {
  await driver.eval(`window.answer = undefined; Promise.resolve(${script}).then(String, String).then(text => { answer = text; }); undefined`);
  for (let i = 0; i < 200; i++) {
    const text = await driver.eval("window.answer");
    if (text !== undefined && text !== null) return text;
    await new Promise(done => setTimeout(done, 20));
  }
  throw new Error("no answer");
}

const windows = {
  "the document": `(async () => { document.body.innerHTML = kids().replaceAll("<div", "<div style='height:50px'"); scrollTo(0, 500); await frames(3); add($("d2")); const now = scrollY; await frames(3); return now + " " + scrollY; })()`,
};

test("scroll anchoring works as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async t => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "scroll-anchor-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, PAGE);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    for (const [name, script] of Object.entries({ ...cases, ...windows })) {
      await t.test(name, async () => {
        const [expected, actual] = await Promise.all(drivers.map(driver => ask(driver, script)));
        if (process.env.SHOW) console.log(name.padEnd(48), "C", String(expected).padEnd(34), "V", actual, expected === actual ? "" : "DIFF");
        assert.equal(actual, expected);
      });
    }
    await t.test("a scroller in a scroller", async () => {
      const [chromium, vellium] = await Promise.all(drivers.map(driver => ask(driver, nested)));
      assert.ok([stays, moves].includes(chromium), chromium);
      assert.equal(vellium, stays);
    });
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
