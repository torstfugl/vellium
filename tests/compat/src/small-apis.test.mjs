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

test("links have the parts of their address", gated, () => compare(`<body><map name=m><area id=area href="/a/b?c#d" shape=rect coords="0,0,1,1" alt=x></map><script>${start}
const parts = ["href", "origin", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"];
const all = (link) => parts.map((part) => link[part]);
const link = document.createElement("a");
const addresses = ["https://user:pass@example.com:8080/a/b%20c?q=1&r#frag", "https://example.com", "//other.test/x", "mailto:a@b.test?subject=x", "data:text/plain,x", "javascript:void 0", "file:///etc/x", "blob:https://example.com/1", "http://[::1]:80/", "HTTP://EXAMPLE.com:80/../x/./y", "ftp://x.test:21/", "http://a:99999/", "tel:123", "https://ex\\u00e4mple.test/\\u00fc?\\u00fc#\\u00fc", "  https://example.com/ "];
log.parts = addresses.map((href) => { link.setAttribute("href", href); return [...all(link), String(link)]; });
link.removeAttribute("href");
log.none = [...all(link), String(link), (link.pathname = "x", link.hasAttribute("href")), (link.hash = "x", link.outerHTML)];
const values = { protocol: ["http", "ftp:", "mailto", "1x", "https:80"], username: ["me", "a b", ""], password: ["p@:", ""], host: ["x.test:9", "x.test", "", "x.test:70000", "x.test:0"], hostname: ["y.test", "y.test:5", ""], port: ["", "81", "443", "x", "90x", "70000"], pathname: ["p/q", "/x y", "", "?"], search: ["", "a=1", "?b#c"], hash: ["", "#", "x y", "#z"] };
log.setters = Object.entries(values).flatMap(([part, list]) => list.flatMap((value) => ["https://user@example.com:8080/a?b#c", ...part === "protocol" ? [] : ["mailto:a@b.test"]].map((href) => { link.href = href; link[part] = value; return part + " " + value + " " + link.getAttribute("href"); })));
log.origin = (link.href = "https://a.test/", link.origin = "https://b.test", link.href);
log.area = [area.pathname, area.search, area.hash, String(area) === area.href, area.shape, area.coords, area.alt, area.constructor.name, (area.hash = "z", area.getAttribute("href") === area.href)];
link.innerHTML = "a <b>b</b>";
log.text = [link.text, (link.text = "<i>", link.innerHTML), link.type, link.hreflang, link.shape, link.coords];
link.rel = "noopener x";
log.rel = [link.relList.length, link.relList.contains("x"), (link.relList.add("y"), link.rel), link.relList === link.relList, link.relList.supports("NOOPENER"), link.relList.supports("nofollow"), document.createElement("link").relList.supports("stylesheet"), attempt(() => document.body.classList.supports("x"))];
const base = document.head.appendChild(document.createElement("base"));
base.href = "https://base.test/dir/";
link.setAttribute("href", "x?y");
log.base = all(link);
window.result = log;
</script>`));

test("windows, documents, elements and events have the older members of Chromium", gated, () => compare(`<!doctype html><html dir=RTL><head><script>${start}
log.running = [document.currentScript.localName, document.currentScript === document.scripts[0]];
</script><script id=second nonce=abc>
const mine = document.currentScript;
log.second = [mine.id, mine.nonce, mine.getAttribute("nonce")];
Promise.resolve().then(() => log.second.push(document.currentScript));
const inner = document.createElement("script");
inner.id = "third";
inner.textContent = "log.third = document.currentScript?.id";
document.head.append(inner);
log.second.push(document.currentScript?.id);
</script></head><body><p id=no translate=no><b><i id=yes translate=yes><u id=odd translate=x></u></i></b></p><svg><g id=g nonce=q></g></svg><iframe id=frame name=inside></iframe><script type=module>
log.module = document.currentScript;
log.nonces = [g.nonce, (no.nonce = "q", no.nonce), no.getAttribute("nonce"), (no.setAttribute("nonce", "z"), no.nonce), no.cloneNode().nonce, document.createElementNS("http://www.w3.org/2000/svg", "a").nonce];
log.translate = [no, no.firstChild, yes, odd].map((element) => element.translate).concat((odd.translate = false, odd.getAttribute("translate")), (odd.translate = 1, odd.outerHTML));
log.dir = [document.dir, (document.dir = "x", document.dir), (document.dir = "ltr", document.documentElement.getAttribute("dir"))];
log.name = [name, (name = 5, name), (window.name = null, name), typeof closed, closed, "event" in window, window.event];
const { contentWindow } = frame;
log.frame = [contentWindow.name, contentWindow.closed, (contentWindow.name = "other", frame.name), contentWindow.name, (frame.name = "third", contentWindow.name)];
log.sheets = [typeof StyleSheet, attempt(() => new StyleSheet()), new CSSStyleSheet() instanceof StyleSheet, Object.getPrototypeOf(CSSStyleSheet) === StyleSheet, "disabled" in StyleSheet.prototype, "cssRules" in StyleSheet.prototype];
log.product = navigator.product;
const wheel = (init) => { const event = new WheelEvent("wheel", init); return [event.deltaX, event.deltaY, event.wheelDelta, event.wheelDeltaX, event.wheelDeltaY]; };
log.wheel = [{}, { deltaY: 100 }, { deltaX: 5, deltaY: 100 }, { deltaY: 10.7 }, { wheelDeltaY: 120, deltaY: 1 }, { wheelDeltaX: 120 }, { deltaX: 7, deltaMode: 1 }].map(wheel);
log.capabilities = [new MouseEvent("x").sourceCapabilities, new InputDeviceCapabilities().firesTouchEvents, new MouseEvent("x", { sourceCapabilities: new InputDeviceCapabilities({ firesTouchEvents: true }) }).sourceCapabilities.firesTouchEvents];
log.restoration = [history.scrollRestoration, (history.scrollRestoration = "manual", history.scrollRestoration), (history.scrollRestoration = "x", history.scrollRestoration), (history.pushState(1, ""), history.scrollRestoration)];
window.result = log;
</script>`));

test("wheels and presses tell what they came from", gated, () => compare(`<body style="margin:0;height:3000px"><script>${start}
for (const type of ["mousedown", "mouseup", "click", "pointerdown", "pointerup", "keydown", "keyup", "input", "wheel", "contextmenu"]) addEventListener(type, (event) => { (log[type] ??= []).push(event.sourceCapabilities === undefined ? "none" : event.sourceCapabilities?.firesTouchEvents ?? null, window.event === event, type === "wheel" && [event.wheelDelta, event.wheelDeltaX, event.wheelDeltaY].map(Math.sign)); });
</script>`, async (driver) => {
  await driver.click({ x: 20, y: 20 });
  await driver.contextClick({ x: 20, y: 20 });
  await driver.press("a");
  await driver.wheel(20, 20, 0, 53);
  await driver.wheel(20, 20, 53, 0);
  await driver.nextFrames(2);
  return JSON.parse(await driver.eval("JSON.stringify(log)"));
}));

test("history brings back the scroll, unless the page does", gated, () => compare(`<body style="height:5000px"><script>${start}
const frame = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
const back = async (delta) => { const heard = new Promise((resolve) => addEventListener("popstate", () => resolve(scrollY), { once: true })); history.go(delta); const at = await heard; await frame(); return [at, scrollY, history.state, history.scrollRestoration]; };
finish((async () => {
  await frame();
  history.replaceState("first", "");
  scrollTo(0, 100);
  history.pushState("second", "");
  scrollTo(0, 700);
  log.back = await back(-1);
  scrollTo(0, 200);
  log.forward = await back(1);
  log.backAgain = await back(-1);
  history.scrollRestoration = "manual";
  history.pushState("third", "");
  scrollTo(0, 900);
  log.manual = await back(-1);
  log.manualForward = await back(1);
})());
</script>`));

test("images know where they are", gated, () => compare(`<body style="margin:10px;height:3000px"><style>img { width: 20px; height: 20px }</style><img id=a><div style="overflow:scroll;height:100px;width:200px;margin:7.6px" id=box><div style="height:80px"></div><img id=b style="margin:3px"><div style="height:500px"></div></div><img id=c><div style="position:fixed;left:33px;top:44px"><img id=d></div><img id=e style="display:none"><script>${start}
const all = () => [a, b, c, d, e].map(({ x, y }) => [x, y]);
log.first = all();
box.scrollTop = 30;
log.box = all();
scrollTo(0, 60);
log.page = all();
log.made = [new Image().x, new Image().y];
window.result = log;
</script>`));

test("submitting a form of a dialog closes it", gated, () => compare(`<body><dialog id=dialog><form method=dialog id=form><button id=yes value=yes></button><button id=plain></button><input type=submit id=no value=no formmethod=get></form></dialog><form id=other></form><script>${start}
const events = [];
addEventListener("submit", (event) => { events.push("submit " + event.submitter?.id); if (event.submitter === no) event.preventDefault(); }, true);
dialog.addEventListener("close", () => events.push("close " + dialog.returnValue));
const run = async (what) => { events.length = 0; dialog.returnValue = "old"; dialog.open || dialog.showModal(); const answer = attempt(what); await wait(20); return [answer, dialog.open, dialog.returnValue, ...events]; };
finish((async () => {
  log.press = await run(() => yes.click());
  log.plain = await run(() => plain.click());
  log.request = await run(() => form.requestSubmit(yes));
  log.submit = await run(() => form.submit());
  log.canceled = await run(() => no.click());
  log.apart = [document.createElement("form").submit(), typeof other.submit];
})());
</script>`));
