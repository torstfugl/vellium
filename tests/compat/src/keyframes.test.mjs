// SPDX-License-Identifier: MIT
// What animations show while the styles, the rules and the other animations
// around them change, against Chromium.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const start = `const log = {}, events = [];
const frame = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
const wait = async () => { await new Promise((done) => setTimeout(done, 400)); await frame(); };
const opacity = (element, pseudo) => Math.round(getComputedStyle(element, pseudo).opacity * 1e3) / 1e3;
for (const type of ["animationstart", "animationend", "animationiteration", "animationcancel"]) document.addEventListener(type, (event) => { events.push([type.slice(9), event.animationName, event.target.id].join(" ")); });
const taken = () => events.splice(0);
const finish = (work) => work.then(() => { window.result = log; }, (error) => { window.result = { failed: String(error.stack) }; });
`;
async function compare(page) {
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8>${page.replace("<script>", `<script>${start}`)}`, (driver) => result(driver, 60));
  assert.equal(seen.failed, undefined);
  for (const [name, value] of Object.entries(expected)) assert.deepEqual(seen[name], value, name);
}

const keyframes = `<style>
  @keyframes o { to { opacity: 0.2 } } @keyframes o2 { from { opacity: 0.2 } } @keyframes fade { from { opacity: 0.3 } to { opacity: 0.8 } }
  @keyframes move { to { translate: 40px 0 } } @keyframes move2 { from { translate: 10px 0 } to { translate: 20px 0 } }
  @keyframes in { from { opacity: 0; translate: 0 20px } } @keyframes tall { to { height: 120px } } .low { opacity: 0.5 }
  @keyframes red { from, 70% { color: red } } .red { animation: red 1s linear -0.9s both paused } @keyframes blue { to { color: blue } } .marked::before { content: "x" }
</style>`;

test("keyframes build on the style and on the animations below as in Chromium", gated, () => compare(`${keyframes}<div id=box></div><script>finish((async () => {
  const look = (name) => { const { translate, height } = getComputedStyle(box); log[name] = [opacity(box), translate, parseFloat(height)]; };
  const show = async (name, css) => { box.style.cssText = css; await frame(); look(name); };
  await show("both", "opacity: 0.6; animation: o 1s linear -0.5s both paused, o2 1s linear -0.25s both paused");
  await show("added", "translate: 5px 0; animation: move 1s linear -0.5s both paused, move2 1s linear -0.25s both paused; animation-composition: replace, add");
  const step = async (name, change) => { change(); look(name + " at once"); await frame(); look(name); };
  await step("start", () => { box.style.cssText = "height: 40px; animation: in 1s linear -2s both, tall 1s linear -0.5s both paused"; });
  await step("class", () => { box.className = "low"; });
  await step("height", () => { box.style.height = "60px"; });
  await step("translate", () => { box.style.translate = "3px 0"; });
  await step("no class", () => { box.className = ""; });
  const changed = async (name, css, change) => { box.style.cssText = css + "; animation: tall 1s linear both paused"; await frame(); change(); await frame(); look(name); };
  await changed("font size", "height: 1em; font-size: 20px", () => { box.style.fontSize = "30px"; });
  await changed("variable", "height: var(--h); --h: 12px", () => { box.style.setProperty("--h", "33px"); });
  await show("first", "height: 40px; animation: o 1s linear -0.5s both paused");
  await step("second", () => { box.style.animation = "o 1s linear -0.5s both paused, tall 1s linear -0.25s both paused"; });
  await step("second changed", () => { box.style.animation = "o 1s linear -0.5s both paused, tall 1s linear -0.75s both paused"; });
  await show("shown", "height: 20px; animation: fade 1s linear both paused");
  await step("hidden", () => { box.style.display = "none"; });
  await step("back", () => { box.style.display = ""; });
})());</script>`));

test("what an animated element inherits and passes on goes with the styles as in Chromium", gated, () => compare(`${keyframes}<div id=box></div><script>finish((async () => {
  const colors = async (name) => { await frame(); log[name] = [...box.querySelectorAll("p")].map((each) => getComputedStyle(each).color); };
  box.innerHTML = "<p class=red></p><div style='animation: blue 1s -0.5s linear both paused'><p class=red></p></div>";
  await colors("colors");
  box.style.color = "rgb(200, 100, 0)";
  await colors("another color");
  box.lastChild.style.animationDelay = "-0.9s";
  await colors("another color on the way");
  // What a ::before inherits goes with the animation that gave it.
  box.innerHTML = "<p class=red></p>";
  for (const [index, classes] of ["red marked", "marked", "red", "marked"].entries()) {
    box.firstChild.className = classes;
    await frame();
    log["::before " + index] = getComputedStyle(box.firstChild, "::before").color;
  }
  // An element that looks like the one before it does not start from what that shows.
  document.head.appendChild(document.createElement("style")).textContent = "#box p::after { content: 'x'; opacity: 0.9; animation: in 1s linear both } #box p { --x: 1 }";
  box.innerHTML = "<p></p><p></p><p></p>";
  await frame();
  for (const animation of document.getAnimations()) animation.finish();
  await frame();
  log.alike = [...box.querySelectorAll("p")].map((each) => opacity(each, "::after"));
})());</script>`));

test("an animation that is over goes by its new timing as in Chromium", gated, () => compare(`${keyframes}<div id=a style="animation: fade 0.1s both; animation-delay: -0.05s"></div>
  <div id=b style="animation: fade 0.1s both"></div><div id=c style="animation: fade 0.1s both"></div><div id=d style="animation: fade 0.1s both"></div><script>finish((async () => {
  const look = (name) => { log[name] = [[a, b, c, d].map((each) => [opacity(each), each.getAnimations().map(({ playState, currentTime }) => [playState, playState === "finished" ? Math.round(currentTime) : 0])]), taken()]; };
  await wait();
  look("over");
  a.style.animationDelay = "0s";
  b.style.animationDelay = "-0.05s";
  c.style.animationDuration = "0.2s";
  d.style.animationIterationCount = "2";
  await wait();
  look("still over");
  a.style.animationDelay = "0.05s";
  b.style.animationDelay = "0.001s";
  c.style.animationDuration = "0.05s";
  d.style.animationIterationCount = "1";
  await wait();
  look("still over again");
  a.style.animationDuration = "60s";
  await frame();
  log["goes on"] = [a.getAnimations()[0].playState, taken()];
})());</script>`));

test("animations follow the @keyframes rules that come, change and go as in Chromium", gated, () => compare(`<style id=sheet>@keyframes f { from { opacity: 0.2 } } .a { height: 9px; animation: f 9s linear both paused }</style>
  <div class=a id=a></div><div class=a id=b style="animation-name: late"></div><div id=host></div><script>finish((async () => {
  const look = async (name, change) => { change(); await frame(); log[name] = [[a, b].map((each) => [opacity(each), each.getAnimations().length]), taken()]; };
  const { sheet: rules } = sheet;
  await look("start", () => {});
  await look("gone", () => { rules.deleteRule(0); });
  await look("back", () => { rules.insertRule("@keyframes f { from { opacity: 0.4 } }"); });
  await look("another keyframe", () => { rules.cssRules[0].appendRule("0% { opacity: 0.6 }"); });
  await look("another rule after it", () => { document.head.appendChild(document.createElement("style")).textContent = "@keyframes f { from { opacity: 0.1 } } @keyframes late { from { opacity: 0.7 } }"; });
  await look("that taken out", () => { document.head.lastChild.remove(); });
  await look("other rules", () => { rules.insertRule(".a { width: 5px }", 1); });
})());</script>`));
