// SPDX-License-Identifier: MIT
// When a frame ends with resizes that no observer was told of, and what the
// page hears of it.
import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><body><script>
const cases = {
 none(d, log) { const o = new ResizeObserver(() => log.push("ro")); o.observe(d); return o },
 self(d, log) { const o = new ResizeObserver(() => { log.push("ro" + d.offsetWidth); if (d.offsetWidth < 104) d.style.width = d.offsetWidth + 1 + "px" }); o.observe(d); return o },
 selfOnce(d, log) { let n = 0; const o = new ResizeObserver(() => { log.push("ro" + d.offsetWidth); if (!n++) d.style.width = "130px" }); o.observe(d); return o },
 child(d, log) { const c = d.appendChild(document.createElement("div")); c.id="c"; const o = new ResizeObserver(e => { log.push(e.map(x => x.target.id || "d").join()); if (e.some(x => x.target === d) && !d.done) { d.done = 1; c.style.width = "50px" } }); o.observe(d); o.observe(c); return o },
 parent(d, log) { const c = d.appendChild(document.createElement("div")); c.id="c"; c.style.height="10px"; let n=0; const o = new ResizeObserver(e => { log.push(e.map(x => x.target.id || "d").join()); if (e.some(x => x.target === c) && !n++) d.style.width = "160px" }); o.observe(c); o.observe(d); return o },
 observeNew(d, log) { const o = new ResizeObserver(e => { log.push("new" + e.length); if (d.childNodes.length < 1) { const c = d.appendChild(document.createElement("div")); c.style.height="5px"; o.observe(c) } }); o.observe(d); return o },
 observeSibling(d, log) { let once; const s = document.createElement("div"); s.style.height="5px"; d.after(s); d.s = s; const o = new ResizeObserver(e => { log.push("sib" + e.length); if (!once) { once = 1; o.observe(s) } }); o.observe(d); return o },
 observeUp(d, log) { let once; const o = new ResizeObserver(e => { log.push("up" + e.length); if (!once) { once = 1; o.observe(document.body) } }); o.observe(d); return o },
 zero(d, log) { d.style.width = d.style.height = "0px"; const o = new ResizeObserver(e => log.push("zero")); o.observe(d); return o },
 zeroNew(d, log) { let once; const s = document.createElement("div"); s.style.cssText = "width:0;height:0"; d.after(s); d.s = s; const o = new ResizeObserver(e => { log.push("zn" + e.length); if (!once) { once = 1; o.observe(s) } }); o.observe(d); return o },
 none2(d, log) { let once; const s = document.createElement("div"); s.style.display = "none"; d.after(s); d.s = s; const o = new ResizeObserver(e => { log.push("dn" + e.length); if (!once) { once = 1; o.observe(s) } }); o.observe(d); return o },
 detached(d, log) { let once; const s = document.createElement("div"); const o = new ResizeObserver(e => { log.push("det" + e.length); if (!once) { once = 1; o.observe(s) } }); o.observe(d); return o },
 inline(d, log) { let once; const s = document.createElement("span"); s.textContent = "x"; d.after(s); d.s = s; const o = new ResizeObserver(e => { log.push("inl" + e.length); if (!once) { once = 1; o.observe(s) } }); o.observe(d); return o },
 removed(d, log) { const o = new ResizeObserver(e => { log.push("rem" + e[0].contentRect.width); d.remove() }); o.observe(d); return o },
 unobserve(d, log) { const o = new ResizeObserver(e => { log.push("uno" + e[0].contentRect.width); d.style.width = "140px"; o.unobserve(d) }); o.observe(d); return o },
 disconnect(d, log) { const o = new ResizeObserver(e => { log.push("dis"); d.style.width = "140px"; o.disconnect() }); o.observe(d); return o },
 back(d, log) { const o = new ResizeObserver(e => { log.push("back" + e[0].contentRect.width); d.style.width = "140px"; d.offsetWidth; d.style.width = "100px" }); o.observe(d); return o },
 two(d, log) { const a = new ResizeObserver(() => { log.push("a"); if (!d.a) { d.a = 1; d.style.width = "120px" } }), b = new ResizeObserver(() => log.push("b")); a.observe(d); b.observe(d); return { disconnect() { a.disconnect(); b.disconnect() } } },
 raf(d, log) { const o = new ResizeObserver(() => { log.push("ro"); requestAnimationFrame(() => { if (!d.r) { d.r = 1; d.style.width = "120px" } }) }); o.observe(d); return o },
 micro(d, log) { const o = new ResizeObserver(() => { log.push("ro"); queueMicrotask(() => { if (!d.r) { d.r = 1; d.style.width = "120px" } }) }); o.observe(d); return o },
 hide(d, log) { const o = new ResizeObserver(e => { log.push("h" + e[0].contentRect.width); d.style.display = "none" }); o.observe(d); return o },
 border(d, log) { let n = 0; const o = new ResizeObserver(e => { log.push("b" + e[0].borderBoxSize[0].inlineSize); if (!n++) d.style.borderWidth = "3px" }); o.observe(d, { box: "border-box" }); return o },
 content(d, log) { let n = 0; const o = new ResizeObserver(e => { log.push("b" + e[0].borderBoxSize[0].inlineSize); if (!n++) d.style.borderWidth = "3px" }); o.observe(d); return o },
 subpixel(d, log) { let n = 0; const o = new ResizeObserver(e => { log.push("s"); if (!n++) d.style.width = "100.005px" }); o.observe(d); return o },
 frame(d, log) { let n = 0; const o = new ResizeObserver(e => { log.push("f"); if (!n++) d.style.transform = "scale(2)" }); o.observe(d); return o },
 deep3(d, log) { let p = d; const all = [d]; for (let i = 0; i < 3; i++) { p = p.appendChild(document.createElement("div")); p.style.width = "20px"; p.style.height = "9px"; all.push(p) } const o = new ResizeObserver(e => { for (const x of e) { const i = all.indexOf(x.target); log.push(i); if (all[i + 1] && !d["x" + i]) { d["x" + i] = 1; all[i + 1].style.width = 30 + i + "px" } } }); for (const x of all) o.observe(x); return o },
 thrower(d, log) { let n = 0; const o = new ResizeObserver(e => { log.push("t"); if (!n++) { d.style.width = "111px"; throw new Error("mine") } }); o.observe(d); return o },
 grow(d, log) { const t = d.appendChild(document.createElement("textarea")); t.style.cssText = "display:block;height:20px;width:90px"; d.style.height = "auto"; const o = new ResizeObserver(e => { log.push("g"); t.style.height = d.offsetHeight < 30 ? "60px" : "60px" }); o.observe(d); return o },
};
const wait = () => new Promise(r => { let n = 0; const f = () => ++n > 7 ? setTimeout(r, 20) : requestAnimationFrame(f); f() });
(async () => {
  const out = {};
  await wait();
  for (const c in cases) {
    const log = []; const d = document.createElement("div"); d.style.cssText = "width:100px;height:20px;border:0 solid"; document.body.append(d);
    const err = e => { log.push("E:" + e.message + "|" + (e.error === null ? "null" : e.error === undefined ? "undef" : e.error.name) + "|" + (e.filename ? "file" : "") + "|" + (e.lineno > 0) + e.cancelable); }; addEventListener("error", err);
    window.onerror = (m, f, l, col, x) => { log.push("on:" + typeof m + l + "," + col + "," + (x === null ? "null" : typeof x)) };
    const o = cases[c](d, log); await wait(); removeEventListener("error", err); window.onerror = null; o.disconnect(); d.remove(); d.s?.remove(); out[c] = log;
  }
  window.result = out;
})();
</script>`;

test("resize observers run, and report a loop, as in Chromium", gated, async () => {
  const [chromium, vellium] = await inBoth(page, result);
  assert.deepEqual(vellium, chromium);
});
