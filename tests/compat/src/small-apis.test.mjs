// SPDX-License-Identifier: MIT
// Smaller APIs that libraries look for: the collections of a document, element
// members, registered properties, locks, activation and storage.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const compare = async (page, use = result) => {
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8>${page}`, use);
  assert.equal(expected.failed, undefined);
  for (const name of Object.keys(expected)) assert.deepEqual(seen[name], expected[name], name);
};
const start = `const log = {};
const attempt = (what) => { try { return what(); } catch (error) { return error.name + ": " + error.message; } };
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const finish = (work) => work.then(() => { window.result = log; }, (error) => { window.result = { failed: String(error.stack) }; });
`;

test("documents and elements have the small members of Chromium", gated, () => compare(`<body><form name=one><input></form><img name=pic id=pic><a href="#x" id=link>a</a><a name=old>b</a><map><area href=y></map>
<div id=outer spellcheck=false><p id=inner part="a  b a">text</p><p spellcheck id=other></p></div><svg><a href=z></a></svg><script>${start}
const ids = (list) => [String(list), list.length, ...Array.from(list, (each) => each.id || each.localName)];
log.collections = [ids(document.images), ids(document.links), ids(document.forms), ids(document.anchors), ids(document.scripts), document.images === document.images, document.forms.one === document.forms[0], document.images.pic?.id];
document.body.append(new Image());
log.live = document.images.length;
log.spellcheck = [inner.spellcheck, other.spellcheck, link.spellcheck, (inner.spellcheck = true, inner.getAttribute("spellcheck")), (inner.spellcheck = 0, inner.outerHTML)];
log.part = [String(inner.part), inner.part.length, inner.part === inner.part, (inner.part.add("c"), inner.getAttribute("part")), (inner.part = "d e", inner.part.contains("e")), link.part.value, inner.part.constructor.name];
log.matches = [inner.webkitMatchesSelector("div > p"), inner.webkitMatchesSelector("svg"), attempt(() => inner.webkitMatchesSelector("[")).split(":")[0]];
const event = document.createEvent("BeforeUnloadEvent");
event.initEvent("beforeunload", false, true);
log.event = [event instanceof BeforeUnloadEvent, event.returnValue, (event.returnValue = "stay", event.returnValue), event.defaultPrevented, attempt(() => new BeforeUnloadEvent("x")).split(":")[0], event.cancelable];
log.navigator = [String(navigator.userActivation), navigator.userActivation.hasBeenActive, navigator.userActivation.isActive, navigator.userActivation === navigator.userActivation, String(navigator.storage), String(navigator.locks)];
finish((async () => {
  const { quota, usage } = await navigator.storage.estimate();
  log.storage = [quota > 1e6, usage >= 0, typeof await navigator.storage.persisted()];
})());
</script>`));

test("a press activates the page", gated, () => compare(`<style>body { margin: 0 }</style><button style="width:100px;height:50px">press</button><script>
document.querySelector("button").onclick = () => { window.result = { active: [navigator.userActivation.hasBeenActive, navigator.userActivation.isActive] }; };</script>`, async (driver) => {
  await driver.waitForSelector("button");
  await driver.click({ x: 20, y: 20 });
  return result(driver);
}));

test("registered properties have their types, first values and transitions", gated, () => compare(`<style>
  #box { --size: 2em; --plain: 2em; font-size: 10px; width: var(--size) } #box span { --shade: nonsense; color: var(--shade) } #slow { transition: --turn 100s linear; --turn: 0deg }
  </style><div id=box><span id=inner>a</span></div><div id=slow></div><script>${start}
const value = (element, name) => getComputedStyle(element).getPropertyValue(name);
log.before = [value(box, "--size"), value(inner, "--size"), value(inner, "--shade")];
log.answers = [
  attempt(() => CSS.registerProperty({ name: "--size", syntax: "<length>", inherits: false, initialValue: "3px" })),
  attempt(() => CSS.registerProperty({ name: "--shade", syntax: "<color>", inherits: true, initialValue: "rgb(1, 2, 3)" })),
  attempt(() => CSS.registerProperty({ name: "--turn", syntax: "<angle>", inherits: false, initialValue: "0deg" })),
  attempt(() => CSS.registerProperty({ name: "--any", inherits: true })),
  attempt(() => CSS.registerProperty({ name: "--size", syntax: "<length>", inherits: false, initialValue: "3px" })),
  attempt(() => CSS.registerProperty({ name: "size", syntax: "*", inherits: false })), attempt(() => CSS.registerProperty({ name: "--a", syntax: "<nothing>", inherits: false, initialValue: "1" })),
  attempt(() => CSS.registerProperty({ name: "--b", syntax: "<length>", inherits: false })), attempt(() => CSS.registerProperty({ name: "--c", syntax: "<length>", inherits: false, initialValue: "red" })),
  attempt(() => CSS.registerProperty({ name: "--d", syntax: "<length>", inherits: false, initialValue: "2em" })).split(":")[0], attempt(() => CSS.registerProperty({ name: "--e", syntax: "*" })),
  attempt(() => CSS.registerProperty({ inherits: true })), attempt(() => CSS.registerProperty()),
];
log.after = [value(box, "--size"), value(inner, "--size"), value(box, "--plain"), value(inner, "--shade"), value(inner, "color"), box.getBoundingClientRect().width, value(document.body, "--turn")];
box.style.setProperty("--size", "5px");
log.changed = [value(box, "--size"), box.getBoundingClientRect().width];
finish((async () => {
  value(slow, "--turn");
  slow.style.setProperty("--turn", "100deg");
  log.transition = [value(slow, "--turn") !== "100deg", slow.getAnimations().length];
})());
</script>`));

test("locks are given in turn, also to workers", gated, () => compare(`<script>${start}
const lines = [];
const hold = (name, ...options) => { let release; const promise = navigator.locks.request(name, ...options, (lock) => new Promise((resolve) => { release = resolve; lines.push("has " + name + " " + lock?.mode); })); return { promise, release: (value) => release(value) }; };
const query = async () => { const { held, pending } = await navigator.locks.query(); return [held, pending].map((all) => all.map(({ name, mode, clientId }) => name + " " + mode + " " + typeof clientId).sort()); };
const why = (promise) => promise.then((value) => ["fine", value], (error) => [error.name, error.message]);
finish((async () => {
  const a = hold("a"), b = hold("a");
  await wait(50);
  lines.push(await query());
  a.release("answer");
  lines.push(await a.promise);
  await wait(50);
  b.release();
  await b.promise;
  const shared = [hold("s", { mode: "shared" }), hold("s", { mode: "shared" }), hold("s"), hold("s", { mode: "shared" })];
  await wait(50);
  lines.push(await query());
  shared[0].release(); shared[1].release();
  await wait(50);
  lines.push(await query());
  shared[2].release();
  await wait(50);
  shared[3].release();
  await wait(50);
  const kept = hold("k");
  await wait(50);
  lines.push(await navigator.locks.request("k", { ifAvailable: true }, (lock) => String(lock)), await navigator.locks.request("free", { ifAvailable: true }, (lock) => String(lock) + lock.name));
  const controller = new AbortController();
  const waiting = why(navigator.locks.request("k", { signal: controller.signal }, () => "never"));
  controller.abort();
  lines.push(await waiting);
  const stolen = why(kept.promise);
  lines.push(await navigator.locks.request("k", { steal: true }, () => "thief"), await stolen);
  lines.push(await why(navigator.locks.request("e", () => { throw new RangeError("mine"); })), await query());
  lines.push(await why(navigator.locks.request("-x", () => 1)), await why(navigator.locks.request("x", { steal: true, ifAvailable: true }, () => 1)), await why(navigator.locks.request("x", { steal: true, mode: "shared" }, () => 1)),
    await why(navigator.locks.request("x", { mode: "odd" }, () => 1)), (await why(navigator.locks.request("x")))[0], (await why(navigator.locks.request("x", 5)))[0]);
  const worker = new Worker(URL.createObjectURL(new Blob(["navigator.locks.request('w', () => { postMessage('has'); return new Promise((resolve) => { onmessage = resolve; }); })"])));
  await new Promise((resolve) => { worker.onmessage = resolve; });
  const after = hold("w");
  await wait(50);
  lines.push(await query());
  worker.postMessage("go");
  await wait(100);
  after.release();
  await after.promise;
  const last = new Worker(URL.createObjectURL(new Blob(["navigator.locks.request('t', () => { postMessage('has'); return new Promise(() => {}); })"])));
  await new Promise((resolve) => { last.onmessage = resolve; });
  const freed = hold("t");
  await wait(50);
  lines.push("the worker has it");
  last.terminate();
  await wait(300);
  freed.release("free again");
  lines.push(await freed.promise);
  log.lines = lines;
})());
</script>`));
