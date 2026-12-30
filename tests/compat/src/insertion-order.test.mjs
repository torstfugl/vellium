// SPDX-License-Identifier: MIT
// Scripts and custom elements that change the tree while an edit puts them
// in it. Chromium puts all nodes of an edit in place before it runs a script.
import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><body><script>
const out = {}; const show = n => n === null ? null : n.id || n.data || n.localName;
const rec = o => o.takeRecords().map(r => [show(r.target), [...r.addedNodes].map(show), [...r.removedNodes].map(show), show(r.previousSibling), show(r.nextSibling)]);
const cases = {
 a_moves_before(p, s) { return [[s("p.insertBefore(document.getElementById('b'), p.firstChild)"), el("i")], p.children[1]] },
 removes_ref(p, s) { return [[s("document.getElementById('b').remove()"), el("i")], p.children[1]] },
 removes_second(p, s) { return [[s("document.getElementById('i')?.remove()"), el("i"), el("j")], p.children[1]] },
 clears(p, s) { return [[s("p.textContent = ''"), el("i")], p.children[1]] },
 inserts_before(p, s) { return [[s("document.getElementById('scr').before(el('n'))"), el("i")], p.children[1]] },
 inserts_after(p, s) { return [[s("document.getElementById('scr').after(el('n'))"), el("i")], null] },
 sees(p, s) { return [[s("window.seen = p.innerHTML.replace(/<script.*?script>/g,'S')"), el("i"), el("j")], null] },
 two(p, s) { const x = s("window.seen = (window.seen||'') + '1' + !!document.getElementById('i') + document.getElementById('scr2')?.id;"), y = s("window.seen += '2'"); y.id = "scr2"; return [[x, y, el("i")], null] },
 nested(p, s) { const d = el("d"); d.append(s("window.seen = [...p.children].map(x=>x.id).join()"), el("k")); return [[d, el("i")], p.children[1]] },
};
window.el = id => { const e = document.createElement("span"); e.id = id; return e };
const script = t => { const e = document.createElement("script"); e.id = "scr"; e.textContent = t; return e };
const ways = {
 frag(p, nodes, before) { const f = document.createDocumentFragment(); for (const n of nodes) f.appendChild(n); p.insertBefore(f, before) },
 single(p, nodes, before) { for (const n of nodes) p.insertBefore(n, before) },
 multi(p, nodes, before) { before ? before.before(...nodes) : p.append(...nodes) },
 replaceWith(p, nodes, before) { (before ?? p.lastChild).replaceWith(...nodes) },
 replaceChild(p, nodes, before) { const f = document.createDocumentFragment(); f.append(...nodes); p.replaceChild(f, before ?? p.lastChild) },
 replaceChildren(p, nodes) { p.replaceChildren(...nodes) },
};
for (const w in ways) for (const c in cases) {
  document.body.querySelector("#p")?.remove(); window.seen = undefined;
  const p = window.p = document.createElement("div"); p.id = "p"; document.body.append(p); p.append(el("a"), el("b"), el("c"));
  const [nodes, before] = cases[c](p, script); const o = new MutationObserver(()=>{}); o.observe(p, { childList: true, subtree: true });
  let err = null; try { ways[w](p, nodes, before) } catch (e) { err = e.name }
  out[w + "/" + c] = [p.innerHTML.replace(/<script.*?script>/g, "S").replace(/<span id="(.)"><\\/span>/g, "$1"), window.seen, err, rec(o)];
}
// custom elements
let log; customElements.define("x-c", class extends HTMLElement { connectedCallback() { log.push("c" + this.id + [...this.parentNode.children].map(x => x.id)); this.act?.() } disconnectedCallback() { log.push("d" + this.id); this.bye?.() } });
const ce = (id, act, bye) => { const e = document.createElement("x-c"); e.id = id; e.act = act; e.bye = bye; return e };
const ceCases = {
 ref: p => [[ce("x", () => document.getElementById("b").remove()), el("i")], p.children[1]],
 second: p => [[ce("x", () => document.getElementById("i")?.remove()), el("i")], p.children[1]],
 before: p => [[ce("x", () => document.getElementById("x").before(el("n"))), el("i")], p.children[1]],
 moved: p => { const m = ce("m", null, () => document.getElementById("b").remove()); p.append(m); return [[m, el("i")], p.children[1]] },
 focus: p => { const t = document.createElement("input"); t.id = "t"; p.append(t); t.focus(); t.onblur = () => { log.push("blur"); document.getElementById("b")?.remove() }; return [[t, el("i")], p.children[1]] },
};
for (const w in ways) for (const c in ceCases) {
  // The focused element is out of the tree by then in Chromium.
  if (w === "single" && c === "focus") continue;
  document.body.querySelector("#p")?.remove(); log = [];
  const p = window.p = document.createElement("div"); p.id = "p"; document.body.append(p); p.append(el("a"), el("b"), el("c"));
  const [nodes, before] = ceCases[c](p); log.length = 0; const o = new MutationObserver(()=>{}); o.observe(p, { childList: true, subtree: true });
  let err = null; try { ways[w](p, nodes, before) } catch (e) { err = e.name }
  out["ce/" + w + "/" + c] = [[...p.children].map(x => x.id).join(), log.slice(), err, rec(o)];
}
window.result = out;
</script>`;

test("scripts run when all nodes of an edit are in place, as in Chromium", gated, async () => {
  const [chromium, vellium] = await inBoth(page, result);
  assert.deepEqual(vellium, chromium);
});
