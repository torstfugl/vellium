// SPDX-License-Identifier: MIT
// `[style]` in queries and in style sheets, on elements whose styles came from
// script in every way there is.
import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><body><style id=sheet>#x { color: red }</style><div id=root></div><script>
const ways = {
  cssText: e => { e.style.cssText = "color: red" },
  prop: e => { e.style.color = "red" },
  dash: e => { e.style["background-color"] = "red" },
  setProperty: e => e.style.setProperty("color", "red"),
  custom: e => e.style.setProperty("--a", "1"),
  attr: e => e.setAttribute("style", "color: red"),
  attrEmpty: e => e.setAttribute("style", ""),
  attrNS: e => e.setAttributeNS(null, "style", "color:red"),
  assign: e => { e.style = "color: red" },
  assignEmpty: e => { e.style = "" },
  cssTextEmpty: e => { e.style.cssText = "" },
  readOnly: e => { e.style.color; e.style.length; getComputedStyle(e).color },
  invalidText: e => { e.style.cssText = "colr: 1" },
  propEmpty: e => { e.style.color = "" },
  setThenRemove: e => { e.style.color = "red"; e.style.removeProperty("color") },
  setThenEmpty: e => { e.style.color = "red"; e.style.color = "" },
  setThenNull: e => { e.style.color = "red"; e.style.color = null },
  toggle: e => e.toggleAttribute("style"),
  toggle2: e => { e.toggleAttribute("style"); e.toggleAttribute("style") },
  attrNode: e => { const a = document.createAttribute("style"); a.value = "color:red"; e.setAttributeNode(a) },
  attrNodeValue: e => { e.setAttribute("style", "color:red"); e.getAttributeNode("style").value = "width:1px" },
  namedItem: e => { const a = document.createAttribute("style"); a.value = "color:red"; e.attributes.setNamedItem(a) },
  removeNamed: e => { e.style.color = "red"; e.attributes.removeNamedItem("style") },
  clone: e => { const c = e.cloneNode(); c.style.color = "red"; e.replaceWith(c.cloneNode()) },
  innerHTML: e => { e.innerHTML = "<b style='color:red'>x</b><i>y</i>" },
  outerHTML: e => { e.outerHTML = \`<div id="t" style="width:1px"></div>\` },
  adjacent: e => e.insertAdjacentHTML("beforeend", "<b style=''>x</b>"),
  animate: e => { e.animate([{ opacity: 0 }, { opacity: 1 }], 1000) },
  animateCommit: e => { const a = e.animate([{ opacity: 0 }, { opacity: .5 }], { duration: 1, fill: "forwards" }); a.finish(); a.commitStyles(); a.cancel() },
  removeMissing: e => e.style.removeProperty("color"),
  width: e => { e.setAttribute("width", "5") },
  important: e => e.style.setProperty("color", "red", "important"),
  badPriority: e => e.style.setProperty("color", "red", "x"),
  shorthand: e => { e.style.margin = "1px" },
  shorthandRemove: e => { e.style.margin = "1px"; e.style.removeProperty("margin") },
  cssFloat: e => { e.style.cssFloat = "left" },
  sameValue: e => { e.setAttribute("style", "color:red"); e.style.color = "red" },
  sameText: e => { e.setAttribute("style", "color :red") ; e.style.cssText = e.style.cssText },
  junkThenProp: e => { e.setAttribute("style", "junk"); e.style.color = "red" },
  junkRemove: e => { e.setAttribute("style", "junk"); e.style.removeProperty("color") },
  hidden: e => { e.hidden = true },
  upper: e => e.setAttribute("STYLE", "color:red"),
  xml: e => e.setAttributeNS("urn:x", "x:style", "color:red"),
  dataset: e => { e.dataset.style = "1" },
  objAssign: e => Object.assign(e.style, { color: "red", width: "2px" }),
  setParentRule: e => { document.getElementById("sheet").sheet.cssRules[0].style.color = "blue" },
  svg: e => { const s = document.createElementNS("http://www.w3.org/2000/svg", "svg"); const r = s.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "rect")); r.style.fill = "red"; e.append(s) },
  fragment: e => { const f = document.createDocumentFragment(); const b = f.appendChild(document.createElement("b")); b.style.color = "red"; e.append(f) },
  importNode: e => { const d = document.implementation.createHTMLDocument(""); const b = d.createElement("b"); b.style.color = "red"; e.append(document.importNode(b, true)) },
  adopt: e => { const d = document.implementation.createHTMLDocument(""); const b = d.createElement("b"); b.style.color = "red"; e.append(b) },
  parser: e => { const d = new DOMParser().parseFromString("<b style='color:red'></b>", "text/html"); e.append(d.body.firstChild) },
  template: e => { const t = document.createElement("template"); t.innerHTML = "<b style='x:y'></b>"; e.append(t.content.cloneNode(true)) },
  mathml: e => { const m = document.createElementNS("http://www.w3.org/1998/Math/MathML", "mi"); m.style && (m.style.color = "red"); m.style || m.setAttribute("style", "color:red"); e.append(m) },
  unknownNS: e => { const m = document.createElementNS("urn:x", "q"); m.setAttribute("style", "color:red"); e.append(m) },
  cssRule: e => { e.style.setProperty("COLOR", "red") },
  setPropEmpty: e => { e.style.color = "red"; e.style.setProperty("color", "") },
};
const out = {}; const root = document.getElementById("root");
const sels = ["[style]", "div[style]", "[style='']", "[style*=red]", ":not([style])", "[style='color: red;']", "[style~='red;']", "b[style], i[style]"];
for (const w in ways) {
  root.textContent = ""; const e = root.appendChild(document.createElement("div")); e.id = "t";
  const mo = new MutationObserver(() => {}); mo.observe(root, { attributes: true, subtree: true, attributeOldValue: true });
  let err = null; try { ways[w](e) } catch (x) { err = x.name }
  const t = document.getElementById("t");
  out[w] = [root.innerHTML, sels.map(s => root.querySelectorAll(s).length).join(), t?.matches("[style]"), !!t?.closest("[style]"), t?.hasAttribute("style"), t?.getAttribute("style"), t?.attributes.length, err, mo.takeRecords().map(r => r.attributeName + ":" + r.oldValue).join("|")];
}
// a rule that depends on [style]
const st = document.createElement("style"); st.textContent = "[style] { padding-left: 7px } [style*='width: 3px'] { padding-top: 5px } [style]:has([style]) { padding-right: 3px }"; document.head.append(st);
for (const w of ["prop", "cssText", "attr", "setThenRemove", "assign", "setProperty", "toggle", "toggle2"]) { root.textContent = ""; const e = root.appendChild(document.createElement("div")); e.id = "t"; const before = getComputedStyle(e).paddingLeft; ways[w](e); const after = getComputedStyle(e).paddingLeft; e.style.width = "3px"; out["css/" + w] = [before, after, getComputedStyle(e).paddingTop] }
window.result = out;</script>`;

test("selectors see the style attribute that script wrote, as in Chromium", gated, async () => {
  const [chromium, vellium] = await inBoth(page, result);
  assert.deepEqual(vellium, chromium);
});
