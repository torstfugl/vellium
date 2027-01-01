// SPDX-License-Identifier: MIT
// Animations that a style ties to a scroll, with `animation-timeline` and the
// properties around it, against Chromium.
//
// `VELLIUM_CSS_TIMELINE_SEEDS=100..200` runs other random pages than the usual few.

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { gated, inBoth, inCounted, result } from "./same-page.mjs";

const start = `const log = {}, events = [];
const frame = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
const round = (value) => { const at = Math.round(value * 1e3) / 1e3; return at === 0 ? 0 : at; };
const shown = (value) => typeof value === "number" ? round(value) : value instanceof CSSUnitValue ? round(value.value) + value.unit :
  Array.isArray(value) ? value.map(shown) : value?.rangeName ? value.rangeName + " " + value.offset : value;
const attempt = (what) => { try { return shown(what()); } catch (error) { return error.name; } };
const timing = (effect) => { const { duration, activeDuration, endTime, localTime, progress, currentIteration, delay, endDelay, fill, iterations } = effect.getComputedTiming();
  return [duration, activeDuration, endTime, localTime, progress, currentIteration, delay, endDelay, fill, iterations]; };
const described = (timeline) => timeline === null ? null : [String(timeline), timeline.axis, timeline.source?.id || timeline.source?.localName, timeline.subject?.id,
  timeline.currentTime, timeline.startOffset, timeline.endOffset];
const state = (animation) => shown([animation.animationName, animation.playState, animation.pending, animation.currentTime, animation.startTime, animation.rangeStart, animation.rangeEnd,
  timing(animation.effect), described(animation.timeline)]);
const states = (element) => element.getAnimations().map(state);
const opacity = (element, pseudo) => getComputedStyle(element, pseudo).opacity * 1;
for (const type of ["animationstart", "animationend", "animationiteration", "animationcancel"]) document.addEventListener(type, (event) => {
  events.push([type.slice(9), event.animationName, round(event.elapsedTime), event.target.id, event.pseudoElement].filter((part) => part !== "").join(" "));
});
const taken = () => events.splice(0);
const finish = (work) => work.then(() => { window.result = log; }, (error) => { window.result = { failed: String(error.stack) }; });
`;

/** Chromium rounds lengths to 64ths of a pixel on the way, so numbers can differ in the last digit. */
function close(expected, seen) {
  if (Array.isArray(expected)) return Array.isArray(seen) && expected.length === seen.length && expected.every((each, at) => close(each, seen[at]));
  if (typeof expected === "number") return typeof seen === "number" && Math.abs(expected - seen) < 0.003;
  if (expected === seen) return true;
  if (typeof expected !== "string" || typeof seen !== "string") return false;
  const number = /-?\d+\.?\d*(?:e-?\d+)?/g;
  const [a, b] = [expected, seen].map((text) => (text.match(number) ?? []).map(Number));
  return expected.replace(number, "#") === seen.replace(number, "#") && a.every((each, at) => Math.abs(each - b[at]) < 0.03);
}
function same(expected, seen) {
  assert.equal(expected.failed, undefined);
  assert.equal(seen.failed, undefined);
  for (const [name, value] of Object.entries(expected)) if (!close(value, seen[name])) assert.deepEqual(seen[name], value, name);
}
const compare = async (page, options) => same(...await inBoth(`<!doctype html><meta charset=utf-8>${page.replace("<script>", `<script>${start}`)}`, (driver) => result(driver, 60), options));

const scroller = `<style>
  body { margin: 0; font: 15px/20px "Liberation Sans" } .scroller { width: 200px; height: 100px; overflow: auto; position: relative }
  #content { height: 500px; width: 700px; position: relative } #subject { position: absolute; top: 150px; left: 20px; width: 50px; height: 40px }
  @keyframes fade { from { opacity: 0.2 } to { opacity: 0.8 } }
  @keyframes mid { 0% { opacity: 0.1 } 40% { opacity: 0.9 } 100% { opacity: 0.3 } }
  @keyframes half { 50% { opacity: 0.5 } }
  @keyframes inout { entry 0% { opacity: 0 } entry 100% { opacity: 0.9 } exit 0% { opacity: 0.7 } exit 100% { opacity: 0.1 } }
  @keyframes past { entry -30% { opacity: 0.1 } exit 140% { opacity: 0.9 } }
  @keyframes move { to { translate: 40px 0 } }
</style>`;
const around = `${scroller}<div id=scroller class=scroller><div id=content><div id=subject></div></div></div>`;
const flowing = `${scroller}<div id=scroller class=scroller><div style="height: 150px"></div><div id=subject style="position: static"></div><div style="height: 400px; width: 230px"></div></div>`;

test("the timeline properties have the values and the computed values of Chromium's", gated, () => compare(`<div id=box></div><script>
  const values = {
    "animation-timeline": ["auto", "none", "--a", "a", "scroll()", "scroll(root)", "scroll(self block)", "scroll(nearest inline)", "scroll(y root)", "scroll(x)", "view()", "view(block)",
      "view(inline auto)", "view(10px)", "view(10px x)", "view(x 10px 20px)", "view(auto auto)", "view(5% 5%)", "view(1em)", "auto, none, --a, scroll()", "view(x y)", "scroll(1px)", "initial",
      "AUTO", "--A", "view(calc(1px + 2%))", "scroll(self), view()"],
    "animation-range": ["normal", "normal normal", "entry", "entry exit", "entry 10% exit 20%", "10%", "10px 20px", "entry 0%", "entry 0% exit 100%", "cover 0% cover 100%", "contain 20%",
      "10% normal", "normal 20%", "entry, exit", "foo", "entry-crossing exit-crossing", "scroll", "entry calc(1px + 1%)", "1em", "entry 50% normal", "normal exit", "entry 100%", "20% entry"],
    "animation-range-start": ["normal", "entry", "entry 0%", "entry 100%", "exit 20px", "20px", "foo", "1em", "calc(10% + 1px)", "scroll 3%"],
    "animation-range-end": ["normal", "entry", "entry 0%", "entry 100%", "exit 20px"],
    "scroll-timeline": ["none", "--a", "--a x", "--a block", "--a, --b y", "x", "--a x y", "a", "none x", "x --a"],
    "scroll-timeline-name": ["none", "--a", "--a, --b", "a", "auto"], "scroll-timeline-axis": ["block", "x", "x, y", "foo"],
    "view-timeline": ["none", "--a", "--a x", "--a x 10px", "--a 10px x", "--a 10px 20px", "--a auto", "--a, --b inline 3px", "--a block 0px", "--a 1em"],
    "view-timeline-name": ["none", "--a, --b"], "view-timeline-axis": ["inline", "block, x"],
    "view-timeline-inset": ["auto", "10px", "10px 10px", "10px 20px", "auto 10px", "5%", "1em", "10px, auto", "-5px", "calc(1px + 10%)", "10px auto"],
    "timeline-scope": ["none", "--a", "--a, --b", "all", "a", "--a --b", "none, --a"],
    "animation-duration": ["auto", "0s", "1s", "auto, 2s"],
  };
  for (const [name, all] of Object.entries(values)) for (const value of all) {
    box.style.cssText = name + ": " + value;
    log[name + ": " + value] = [CSS.supports(name, value), box.style.cssText, box.style.getPropertyValue(name), getComputedStyle(box).getPropertyValue(name)];
  }
  const computed = (css, ...names) => { box.style.cssText = css; log[css] = names.map((name) => getComputedStyle(box).getPropertyValue(name)); };
  computed("animation-timeline: scroll(); animation-range: entry; animation: a 1s", "animation-timeline", "animation-range", "animation");
  computed("animation: a 1s; animation-timeline: scroll()", "animation-duration", "animation");
  computed("animation-name: a, b; animation-timeline: scroll(), view()", "animation-timeline", "animation");
  computed("", "animation", "animation-duration");
  computed("font-size: 20px; view-timeline-inset: 2em; animation-range: 1em 2em; animation-timeline: view(1em)", "view-timeline-inset", "animation-range", "animation-timeline");
  const sheet = document.head.appendChild(document.createElement("style"));
  for (const rules of ["entry 0% { opacity: 0 } exit 100% { opacity: 1 }", "entry 0%, 50% { opacity: 0 }", "entry { opacity: 0 } 20% { opacity: 1 }", "cover -10% { opacity: 0 } contain 120% { opacity: 0.5 }",
    "120% { opacity: 0 }", "foo 10% { opacity: 0 } scroll 10% { opacity: 1 }", "entry 10px { opacity: 0 }", "ENTRY 10% { opacity: 0 }"]) {
    sheet.textContent = "@keyframes k { " + rules + " }";
    log[rules] = [...sheet.sheet.cssRules[0].cssRules].map((rule) => rule.keyText);
  }
  // A page that asks first gets the same answers in both.
  sheet.textContent = "@supports (animation-timeline: view()) { #box { width: 11px } } @supports not (animation-range: entry) { #box { width: 12px } }" +
    "@supports (animation-timeline: scroll()) and (timeline-scope: --a) { #box { height: 13px } }";
  box.style.cssText = "";
  log.supports = [getComputedStyle(box).width, getComputedStyle(box).height, CSS.supports("(view-timeline: --a) and (scroll-timeline: --b)")];
  window.result = log;
</script>`));

test("an animation on a timeline of a style goes, ends and changes as in Chromium", gated, () => compare(`${around}<script>finish((async () => {
  const look = () => [opacity(subject), states(subject), taken()];
  const go = async (name, css, steps) => {
    scroller.scrollTop = 0;
    subject.style.cssText = css;
    await frame();
    log[name] = look();
    for (const [index, top] of steps.entries()) {
      scroller.scrollTop = top;
      await frame();
      log[name + " " + index + " at " + top] = look();
    }
    subject.style.cssText = "";
    await frame();
    log[name + " gone"] = taken();
  };
  const view = (animation, rest = "") => "animation: " + animation + "; animation-timeline: view();" + rest;
  await go("entry", view("fade linear", "animation-range: entry"), [60, 70, 80, 89, 90, 91, 120, 80, 55, 0, 90, 200, 0, 200, 70]);
  await go("entry for 1s", view("fade 1s linear both", "animation-range: entry"), [60, 70, 120, 80, 0]);
  await go("three times", view("fade 1s linear 3"), [60, 100, 120, 150, 180, 100, 300, 120]);
  await go("there and back", view("fade linear 2.5 alternate both"), [60, 100, 120, 150, 180, 300, 120]);
  await go("later", view("fade 1s linear 1s both"), [60, 100, 120, 150, 180, 300]);
  await go("earlier", view("fade 1s linear -0.5s"), [60, 100, 120, 150, 180, 300]);
  await go("earlier, filling", view("fade 500ms ease -100ms both"), [20, 40, 50, 60, 100, 300]);
  await go("no time", view("fade 0s linear"), [60, 100, 120]);
  await go("for ever", view("fade linear infinite"), [60, 100, 120]);
  await go("eased", view("fade both"), [60, 100, 120]);
  await go("reversed", view("fade reverse"), [60, 100, 120, 200]);
  await go("a part of the scroll", "animation: fade 1s linear 2; animation-timeline: scroll(); animation-range: 20% 80%", [60, 90, 100, 120, 200, 300, 9999]);
  const step = async (name, css) => { Object.assign(subject.style, css); await frame(); log[name] = look(); };
  await step("none", { cssText: "animation: fade 1s linear; animation-timeline: none" });
  scroller.scrollTop = 100;
  await step("none to scroll()", { animationTimeline: "scroll()" });
  await step("back to none", { animationTimeline: "none" });
  await step("scroll() again", { animationTimeline: "scroll()" });
  subject.style.cssText = "";
  await frame();
  await step("range", { cssText: "animation: fade 1s linear; animation-timeline: scroll(); animation-range: 10% 50%" });
  await step("duration", { animationDuration: "auto" });
  await step("iterations", { animationIterationCount: "2" });
  await step("fill", { animationFillMode: "both" });
  await step("paused", { animationPlayState: "paused" });
  scroller.scrollTop = 120;
  await step("running", { animationPlayState: "running" });
  // What a script sets stays when the style changes.
  const [animation] = subject.getAnimations();
  animation.rangeStart = "0%";
  await step("range of a script", {});
  await step("range of both", { animationRange: "20% 60%" });
  animation.timeline = null;
  await step("timeline of a script", { animationTimeline: "view()" });
  subject.style.cssText = "animation: fade 1s linear";
  await frame();
  await step("from the clock", { animationTimeline: "scroll()" });
})());</script>`));

test("each timeline looks for its scroller, its subject and its name as in Chromium", gated, () => compare(`${scroller}<style>
    .a { animation: fade linear both } .part::before { content: "x"; display: block; height: 20px; animation: fade linear both; animation-timeline: var(--from) }
  </style><div style="height: 30px"></div>
  <div id=scroller class=scroller><div id=content><div id=subject>
    <div id=block class=a style="width: 20px; height: 10px"></div><svg width=50 height=50 viewBox="0 0 25 25"><g transform="translate(3.5 4.5)"><rect id=shape class=a x=3 y=6 width=10 height=10></rect></g></svg>
    <div id=fixed class=a style="position: fixed; top: 0; left: 300px; height: 20px">f</div><div id=contents class=a style="display: contents">c</div><span id=text class=a>inline</span>
  </div></div><div style="width: 100px; height: 60px; overflow: auto" id=inner><div style="height: 200px"><div id=outside class=a style="position: absolute; top: 10px; height: 20px">abs</div></div></div></div>
  <div style="height: 900px"></div><script>finish((async () => {
  const look = async (name, ...elements) => {
    for (const at of [0, 100]) {
      scroller.scrollTo(at / 2, at);
      scrollTo(0, at);
      await frame();
      log[name + " at " + at] = elements.map((element) => [opacity(element), element.getAnimations({ subtree: true }).filter((each) => each.effect.target === element)
        .map((each) => [each.effect.pseudoElement, each.playState, shown(each.currentTime), shown(described(each.timeline))])]);
    }
  };
  const every = [block, shape, fixed, contents, text, outside];
  for (const timeline of ["view()", "scroll()", "view(inline)", "scroll(root)", "scroll(self)"]) {
    for (const element of every) element.style.animationTimeline = timeline;
    await look(timeline, ...every);
  }
  for (const element of every) element.style.animation = "none";
  block.style.cssText = "width: 20px; height: 10px; animation: fade linear both; animation-timeline: --from";
  const holders = { scroller, content, subject, inner }, own = Object.fromEntries(Object.entries(holders).map(([id, element]) => [id, element.style.cssText]));
  const named = async (name, styles) => {
    for (const [id, element] of Object.entries(holders)) element.style.cssText = own[id] + ";" + (styles[id] ?? "");
    await look(name, block);
  };
  const scrolls = "scroll-timeline: --from", views = "view-timeline: --from", scope = "timeline-scope: --from";
  await named("both on one", { subject: views + " x;" + scrolls });
  await named("both on a scroller", { scroller: views + ";" + scrolls });
  await named("twice", { scroller: "scroll-timeline: --from y, --from x" });
  await named("its own scope", { scroller: scrolls + " y;" + scope });
  await named("a scope between", { scroller: scrolls + " y", subject: scope });
  await named("a nearer one", { scroller: scrolls + " y", subject: views });
  await named("a nearer one with a scope", { scroller: scrolls, subject: views + ";" + scope });
  await named("one beside it", { content: scope, inner: scrolls });
  await named("one beside it with two", { scroller: scope, inner: scrolls, subject: "" });
  await named("no longer", {});
  block.style.animation = "none";
  for (const from of ["scroll()", "view()", "scroll(self)", "--from", "view(x)"]) {
    subject.className = "part";
    subject.style.cssText = views + "; --from: " + from;
    await look("::before with " + from, subject);
  }
  subject.className = "";
  scroller.className += " part";
  for (const from of ["scroll()", "view()"]) { scroller.style.setProperty("--from", from); await look("::before of the scroller with " + from, scroller); }
})());</script>`));

test("ranges, insets and keyframes of a range are where Chromium has them", gated, () => compare(`${flowing}<script>finish((async () => {
  const look = () => [opacity(subject), getComputedStyle(subject).translate, parseFloat(getComputedStyle(subject).width), ...subject.getAnimations().flatMap((animation) => {
    const { progress, duration, endTime } = animation.effect.getComputedTiming();
    return shown([animation.playState, progress, animation.currentTime, animation.startTime, duration, endTime, described(animation.timeline)]); })];
  const go = async (css, tops = [0, 100]) => {
    subject.style.cssText = "position: static;" + css;
    for (const top of tops) {
      scroller.scrollTop = top;
      await frame();
      log[css + " at " + top] = look();
    }
  };
  for (const range of ["scroll", "scroll 10% scroll 50%", "entry scroll", "contain 0% scroll 100%", "entry", "exit-crossing 10% 90%", "entry calc(10% + 25px) exit -10px", "-20px 5em"]) {
    await go("animation: inout linear both; animation-timeline: view(); animation-range: " + range, [0, 100, 300]);
    await go("padding: 3px; border: 2px solid; animation: mid linear; animation-timeline: view(x 10% 20px); animation-range: " + range);
  }
  for (const fill of ["both", "none", "backwards", "forwards"]) for (const name of ["fade", "mid", "half", "inout"]) {
    await go("animation: " + name + " linear 0s " + fill + "; animation-timeline: view()", [0, 120, 300]);
  }
  for (const range of ["cover 20% cover 20%", "exit entry", "scroll 50% scroll 50%"]) for (const timeline of ["view()", "scroll()"]) for (const name of ["inout", "past", "mid"]) {
    await go("animation: " + name + " linear both; animation-range: " + range + "; animation-timeline: " + timeline);
  }
  for (const easing of ["ease", "linear", "steps(4)"]) for (const range of ["entry", "normal -23px"]) for (const fill of ["both", "forwards"]) {
    await go("animation: move " + easing + " 1.5 alternate " + fill + "; animation-timeline: view(); animation-range: " + range, [0, 80, 120, 500]);
  }
  for (const range of ["normal", "normal -5px", "20% 40%", "cover 30px"]) await go("animation: past linear both; animation-range: " + range + "; animation-timeline: scroll(root)", [0]);
  scroller.style.overflow = "hidden scroll";
  await go("animation: past linear both; animation-timeline: scroll(x)");
  for (const size of ["height: 0", "width: 0; height: 0"]) for (const range of ["entry", "exit", "contain", "entry 20px exit 30px"]) {
    await go(size + "; animation: fade linear both; animation-timeline: view(); animation-range: " + range);
  }
})());</script>`));

test("what sticks, and what is in something that does, has the ranges of Chromium's", gated, () => compare(`${scroller}<div id=scroller class=scroller></div><script>finish((async () => {
  const names = ["cover", "entry", "contain", "exit", "entry-crossing", "exit-crossing"];
  for (const name of names) document.styleSheets[0].insertRule("@keyframes of-" + name + " { to { opacity: 0.5 } }");
  const ranges = async (element, axis = "", inset = "") => {
    element.style.animation = names.map((name) => "of-" + name + " linear both").join();
    element.style.animationTimeline = names.map(() => "view(" + axis + " " + inset + ")").join();
    element.style.animationRange = names.join();
    await frame();
    const animations = element.getAnimations(), { startOffset, endOffset } = animations[0]?.timeline ?? {};
    const seen = [startOffset, endOffset, ...animations.flatMap((each) => [each.startTime, each.effect.getComputedTiming().endTime])];
    element.style.animation = "";
    return shown(seen);
  };
  const inside = (lead, style, content = "", outer = "", size = "width: 50px; height: 40px") => { scroller.innerHTML = '<div style="height: ' + lead + 'px"></div><div style="height: 500px"><div style="height: 300px;' + outer +
    '"><div style="height: 60px"></div><div id=sticky style="' + size + ";position: sticky;" + style + '">' + content + '</div></div></div><div style="height: 400px"></div>'; };
  for (const place of ["top: 0", "top: 10px", "bottom: 0", "bottom: 20px", "top: -20px", "bottom: 10px; top: 5px", "top: 80px", "top: 5px; margin: 7px 0 13px"]) for (const lead of [30, 150]) {
    inside(lead, place, '<div id=child style="height: 10px; margin-top: 10px"></div>');
    for (const top of [0, 250]) {
      scroller.scrollTop = top;
      log[place + " after " + lead + " at " + top] = [await ranges(sticky), await ranges(child), sticky.getBoundingClientRect().top];
    }
  }
  for (const inset of ["10px", "-10px", "30% 5px"]) for (const place of ["top: 0", "bottom: 0"]) { inside(150, place); log[place + " with " + inset] = await ranges(sticky, "", inset); }
  for (const [name, ...parts] of [["tall", "top: 0", "", "", "width: 50px; height: 140px"], ["filling", "top: 0", "", "", "width: 50px; height: 100px"], ["filling from the end", "bottom: 0", "", "", "width: 50px; height: 100px"], ["nested", "top: 0", "", "position: sticky; top: 30px"], ["across", "left: 0"]]) {
    inside(150, ...parts);
    log[name] = [await ranges(sticky), await ranges(sticky, "x")];
  }
  // Close to the size of the view it matters what it sticks to.
  scroller.style.cssText = "box-sizing: border-box; padding: 7px";
  for (const height of [88, 95, 99, 102]) for (const place of ["top: 0", "bottom: 0", "top: 4px; margin: 6px"]) { inside(150, place, "", "", "width: 50px; height: " + height + "px"); log[height + " " + place] = await ranges(sticky); }
  scroller.style.cssText = "padding: 9px";
  scroller.innerHTML = '<div id=sticky style="width: 50px; height: 40px; position: sticky; top: 0"></div><div style="height: 400px"></div>';
  log.padded = await ranges(sticky);
})());</script>`));

test("text and boxes in both directions are subjects as in Chromium", gated, () => compare(`${scroller}<style>
    .scroller { padding: 5px } p { margin: 0 } .v { animation: fade linear both; animation-timeline: view() } .far { height: 300px; width: 900px }
  </style><div class=scroller><div class=far></div><p>some <span id=a1 class=v>word</span> more</p><p><b id=a2 class=v>bold words that wrap around more than one line of this narrow box</b></p>
    <p style="padding: 6px; border: 2px solid; margin: 4px">an <a id=a3 class=v><i style="display: inline-block; height: 30px; width: 20px"></i></a></p>
    <p>x<br>y <span id=a4 style="position: relative; top: 7px; left: 5px" class=v>w</span></p><div><div>a</div>text <span id=a5 class=v style="padding: 3px; border: 1px solid">span</span></div>
    <div style="display: flex"><span id=a6 class=v>item</span></div><p>a<span id=a7 class=v></span></p><div class=far></div></div>
  <div class=scroller style="direction: rtl; overflow: scroll"><div class=far></div><div>x</div><span id=a8 class=v>text</span><div id=a9 class=v style="width: 40px">block</div><div class=far></div></div>
  <script>finish((async () => {
  const all = [...document.querySelectorAll(".v")];
  for (const axis of ["block", "inline"]) for (const at of [0, 180, 330]) {
    for (const element of document.querySelectorAll(".scroller")) element.scrollTo(element.style.direction === "rtl" ? -at : at, at);
    for (const element of all) element.style.animationTimeline = "view(" + axis + ")";
    await frame();
    for (const element of all) log[axis + " " + element.id + " at " + at] = [opacity(element), shown(described(element.getAnimations()[0].timeline))];
  }
})());</script>`));

test("edits, moves and what is hidden leave timelines as in Chromium", gated, () => compare(`${flowing}<div id=other class=scroller><div style="height: 300px"></div></div><div style="height: 900px"></div><script>const moving = document.getElementById("subject");
finish((async () => {
  const subject = moving, look = (name) => { log[name] = [opacity(subject), subject.getAnimations().map((each) => shown([each.playState, each.currentTime, described(each.timeline)])), taken()]; };
  const step = async (name, what) => { what(); await frame(); look(name); };
  subject.style.cssText = "position: static; animation: inout linear both; animation-timeline: view()";
  scroller.scrollTop = 70;
  await step("first", () => {});
  await step("taller", () => { scroller.style.height = "140px"; });
  await step("pushed down", () => { scroller.firstElementChild.style.height = "190px"; });
  await step("larger", () => { subject.style.height = "90px"; });
  await step("scroller hidden", () => { scroller.style.display = "none"; });
  await step("scroller back", () => { scroller.style.display = ""; });
  await step("hidden", () => { subject.style.display = "none"; });
  await step("back", () => { subject.style.display = ""; });
  await step("no scroller", () => { scroller.style.overflow = "visible"; });
  await step("a scroller again", () => { scroller.style.overflow = ""; });
  await step("moved", () => { other.append(subject); });
  other.scrollTop = 260;
  await step("scrolled there", () => {});
  await step("out", () => { subject.remove(); });
  await step("in", () => { scroller.append(subject); });
  await step("keyframes", () => { document.styleSheets[0].deleteRule([...document.styleSheets[0].cssRules].findIndex((rule) => rule.name === "inout")); });
  await step("new keyframes", () => { document.styleSheets[0].insertRule("@keyframes inout { from { opacity: 0.4 } to { opacity: 0.6 } }"); });
  await step("scroll(root)", () => { subject.style.animationTimeline = "scroll(root)"; });
  await step("page scrolled", () => { scrollTo(0, 200); });
  await step("named, without one", () => { subject.style.animationTimeline = "--from"; });
  await step("named", () => { scroller.style.scrollTimeline = "--from"; });
  await step("named across", () => { scroller.style.scrollTimelineAxis = "x"; scroller.scrollLeft = 11; });
  await step("another name", () => { scroller.style.scrollTimelineName = "--other"; });
  await step("a second", () => { subject.style.cssText = "position: static; animation: inout linear both, move linear both; animation-timeline: scroll(), view()"; });
  log.translate = getComputedStyle(subject).translate;
  // A script that looks at the time in every frame does not keep the animation from moving.
  const timeline = subject.getAnimations()[0].timeline, seen = [];
  for (let index = 1; index < 6; index++) {
    await new Promise((done) => requestAnimationFrame(done));
    seen.push(shown([timeline.currentTime, opacity(subject)]));
    scroller.scrollTop = index * 20;
  }
  log.each = seen;
})());</script>`));

test("a timeline that is taken in comes and goes with the boxes of its name as in Chromium", gated, () => compare(`${scroller}<style>.named { scroll-timeline: --from }</style>
  <div style="timeline-scope: --from"><div id=box style="animation: fade linear both; animation-timeline: --from"></div>
  <div class="scroller named" id=one><div style="height: 250px"></div></div><div class="scroller named" id=two><div style="height: 250px"></div></div></div><script>finish((async () => {
  const [one, two] = document.querySelectorAll(".named");
  const step = async (name, what) => { what(); await frame(); log[name] = [opacity(box), shown(described(box.getAnimations()[0].timeline))]; };
  one.scrollTop = 75;
  two.scrollTop = 30;
  await step("two", () => {});
  await step("one", () => { two.style.display = "none"; });
  await step("two again", () => { two.style.display = ""; });
  await step("the other", () => { one.style.cssText = "display: none; color: red"; });
  await step("neither", () => { two.style.display = "none"; });
  await step("the first", () => { one.style.cssText = ""; });
  await step("without a box", () => { one.style.display = "contents"; });
  await step("taken out", () => { one.remove(); two.style.display = ""; });
  await step("two in the other", () => { two.append(one); one.style.display = ""; });
})());</script>`));

test("a rule for reduced motion takes its place in turn as in Chromium", gated, () => compare(`${around}<style>
    @media (prefers-reduced-motion: no-preference) { #subject { animation: fade linear both; animation-timeline: scroll() } } @media (prefers-reduced-motion: reduce) { #subject { opacity: 0.7 } }
  </style><script>finish((async () => {
  scroller.scrollTop = 200;
  await frame();
  log.look = [matchMedia("(prefers-reduced-motion: reduce)").matches, opacity(subject), states(subject)];
})());</script>`));

test("animations on timelines build on the style and on each other as in Chromium", gated, () => compare(`${scroller}<style>
    @keyframes o { to { opacity: 0.2 } } @keyframes o2 { from { opacity: 0.2 } }
    @keyframes in { from { opacity: 0; translate: 0 20px } } @keyframes tall { to { height: 120px } } .low { opacity: 0.5 } :root { overflow-anchor: none }
  </style><div id=box></div><div style="height: 1480px"></div><script>finish((async () => {
  const look = (name) => { const { translate, height } = getComputedStyle(box); log[name] = [opacity(box), translate, parseFloat(height)]; };
  for (const [name, both] of Object.entries({ over: "o linear both, o2 linear both", under: "o2 linear both, o linear both" })) {
    box.style.cssText = "opacity: 0.6; animation: " + both + "; animation-timeline: scroll(root)";
    for (const top of [0, 300, 900]) { scrollTo(0, top); await frame(); look(name + " at " + top); }
  }
  const step = async (name, change) => { change(); if (name !== "start") look(name + " at once"); await frame(); look(name); };
  scrollTo(0, 400);
  await step("start", () => { box.style.cssText = "height: 40px; animation: in linear both, tall linear both; animation-timeline: scroll(root)"; });
  await step("class", () => { box.className = "low"; });
  await step("height", () => { box.style.height = "60px"; });
  await step("translate", () => { box.style.translate = "3px 0"; });
  await step("no class", () => { box.className = ""; });
  box.style.cssText = "height: 20px; animation: fade linear both; animation-timeline: scroll(root)";
  await frame();
  look("shown");
  box.style.display = "none";
  look("hidden at once");
  await frame();
  look("hidden");
  box.style.display = "";
  await frame();
  look("back");
})());</script>`));

/** What pages do with it: a bar for how far one has read, a header that shrinks, images that come in, parallax, shadows of a list, dots of a carousel. */
const patterns = `<style>
  body { margin: 0; font: 15px/20px "Liberation Sans" } p { margin: 12px 20px } * { overflow-anchor: none }
  #progress { position: fixed; top: 0; left: 0; width: 100%; height: 6px; background: #c33; transform-origin: 0 0; z-index: 3; animation: grow linear; animation-timeline: scroll(root) }
  @keyframes grow { from { transform: scaleX(0) } to { transform: scaleX(1) } }
  header { position: sticky; top: 0; background: #246; height: 90px; z-index: 2; animation: shrink linear both; animation-timeline: scroll(); animation-range: 0 150px }
  @keyframes shrink { to { height: 40px; background: #123; font-size: 11px } }
  .image { width: 200px; height: 120px; margin: 20px; background: #4a8; animation: reveal linear both; animation-timeline: view(); animation-range: entry 0% cover 40% }
  @keyframes reveal { from { opacity: 0; transform: translateY(40px) scale(0.8) } to { opacity: 1; transform: none } }
  .card { width: 200px; height: 80px; margin: 20px; background: #a6c; animation: in linear both, out linear both; animation-timeline: view(); animation-range: entry, exit }
  @keyframes in { from { opacity: 0; translate: -50px 0 } } @keyframes out { to { opacity: 0; translate: 50px 0 } }
  .hero { height: 220px; overflow: hidden; position: relative } .hero div { position: absolute; inset: -60px 0; background: #fc8; animation: parallax linear both; animation-timeline: view() }
  @keyframes parallax { from { transform: translateY(-60px) } to { transform: translateY(60px) } }
  .list { width: 260px; height: 120px; overflow: auto; position: relative; margin: 20px; scroll-timeline: --list }
  .list::before, .list::after { content: ""; display: block; position: sticky; height: 12px; animation: show linear both; animation-timeline: --list }
  .list::before { top: 0; background: linear-gradient(#0008, #0000); animation-range: 0 30px }
  .list::after { bottom: 0; background: linear-gradient(#0000, #0008); animation-direction: reverse; animation-range: calc(100% - 30px) 100% } @keyframes show { from { opacity: 0 } to { opacity: 1 } }
  .row { width: 400px; overflow-x: auto; white-space: nowrap; margin: 20px; scroll-timeline: --row inline }
  .row i { display: inline-block; width: 150px; height: 60px; margin: 5px; background: #9bd; animation: tilt linear both; animation-timeline: view(inline) }
  @keyframes tilt { entry 0%, exit 100% { scale: 0.6 } entry 100%, exit 0% { scale: 1 } }
  .wrap { timeline-scope: --row } .dot { width: 30px; height: 30px; margin: 0 20px; background: #06c; animation: move linear both; animation-timeline: --row } @keyframes move { to { transform: translateX(300px) } }
</style><div id=progress></div><header>Title</header><p>Some text above.</p><div class=hero><div></div></div><div class=image></div><div class=card></div>
<div class=list id=list><p>a</p><p>b</p><p>c</p><p>d</p><p>e</p><p>f</p><p>g</p></div>
<div class=wrap><div class=row id=row><i></i><i></i><i></i><i></i><i></i></div><div class=dot></div></div><div class=wrap style="direction: rtl"><div class=row id=back><i></i><i></i><i></i><i></i></div><div class=dot></div></div>
<div class=image></div><div class=card></div><div class=image></div><p>Some text below.</p><div style="height: 500px"></div>`;

test("the patterns that pages make with scroll timelines look as in Chromium", gated, () => compare(`${patterns}<script>finish((async () => {
  const all = [...document.querySelectorAll("#progress, header, .image, .card, .hero div, .list, .row i, .dot")];
  for (const [top, within, across] of [[0, 0, 0], [60, 10, 40], [200, 25, 180], [420, 90, 300], [700, 9999, 9999], [300, 0, 20], [9999, 0, 0], [40, 0, 0]]) {
    scrollTo(0, top);
    list.scrollTop = within;
    row.scrollLeft = across;
    back.scrollLeft = -across;
    await frame();
    await frame();
    log["at " + top] = all.map((element) => { const { left, top, width, height } = element.getBoundingClientRect(), { opacity, backgroundColor } = getComputedStyle(element);
      return [left, top, width, height].map((each) => Math.round(each * 10) / 10).concat(opacity * 1, backgroundColor, ["::before", "::after"].map((part) => getComputedStyle(element, part).opacity * 1)); });
  }
})());</script>`));

test("the scroll shadows of MUI's data grid show as in Chromium", gated, () => compare(`<style>body { margin: 0 }
    @keyframes reveal { from { opacity: 0 } to { opacity: 1 } } @keyframes detect { from, to { --scrollable: " " } }
    .area { width: 200px; height: 100px; display: flex; flex-direction: column; animation: detect; animation-timeline: --area; animation-fill-mode: none; overflow: auto; scrollbar-width: thin; scroll-timeline: --area block }
    .area::before, .area::after { content: ""; flex-shrink: 0; position: sticky; height: 4px; animation: reveal linear both; animation-timeline: --area; --shown: var(--scrollable) visible; --hidden: hidden;
      visibility: var(--shown, var(--hidden)) }
    .area::before { top: 0; animation-range: 0 4px } .area::after { bottom: 0; animation-direction: reverse; animation-range: calc(100% - 4px) 100% } .area div { flex-shrink: 0 }
  </style><div class=area><div style="height: 300px"></div></div><div class=area><div style="height: 30px"></div></div><script>finish((async () => {
  const [long, short] = document.querySelectorAll(".area");
  const step = async (name, what) => {
    what();
    await frame();
    await frame();
    log[name] = [long, short].map((area) => [getComputedStyle(area).getPropertyValue("--scrollable"), ...["::before", "::after"].flatMap((part) => [opacity(area, part), getComputedStyle(area, part).visibility])]);
  };
  await step("start", () => {});
  for (const top of [2, 50, 9999, 201]) await step("at " + top, () => { long.scrollTop = top; });
  await step("other sizes", () => { long.firstChild.style.height = "20px"; short.firstChild.style.height = "200px"; });
  await step("scrolled there", () => { short.scrollTop = 50; });
  await step("back", () => { long.firstChild.style.height = "200px"; short.firstChild.style.height = "20px"; });
  await step("hidden", () => { long.style.display = "none"; });
  await step("shown", () => { long.style.display = ""; });
})());</script>`));

test("a scroll only touches what a style animates with it, as much on a longer page", { ...gated, timeout: 180_000 }, async () => {
  const page = (size, style) => `<!doctype html><style>@keyframes fade { from { opacity: 0.2 } } @keyframes grow { from { transform: scaleX(0) } } @keyframes come { entry 0% { opacity: 0 } entry 100% { opacity: 1 } }
    #bar { position: fixed; top: 0; width: 100px; height: 9px; background: red } ${style}</style><div id=bar></div><div id=text></div><script>
    text.innerHTML = Array.from({ length: ${size} }, (_, i) => "<p" + (i === 5 ? " id=five" : i === 9 ? " id=nine" : "") + ">Line " + i + " of the page.</p>").join("");</script>`;
  const few = "#bar { animation: grow linear both; animation-timeline: scroll(root) } #five { animation: fade linear both; animation-timeline: view() }";
  const kinds = { none: "", few, all: `${few} p { animation: come linear both; animation-timeline: view() }` };
  const atMost = { none: { restyled: 0, laidOut: 0 }, few: { restyled: 40, laidOut: 20 }, all: { restyled: 220, laidOut: 70 } };
  for (const [kind, style] of Object.entries(kinds)) {
    const work = [];
    for (const size of [1500, 5000]) {
      await inCounted(page(size, style), async (counting) => {
        await counting.settle();
        const still = await counting.count(() => new Promise((resolve) => setTimeout(resolve, 400)));
        const each = (step) => counting.count(async (driver) => {
          for (let index = 1; index <= 10; index++) {
            await driver.eval(step(index));
            await driver.waitForIdle(3);
          }
        });
        const scroll = (from) => each((index) => `scrollTo(0, ${from + index * 20})`);
        // The first ones also give what is animated a layer.
        await scroll(0);
        const scrolled = await scroll(200), edited = await each((index) => `nine.textContent = "Text ${index % 10}"`);
        const told = `${kind} of ${size}: ${JSON.stringify({ still, scrolled, edited })}`;
        assert.deepEqual([still.frames, still.restyled, still.laidOut, still.visited, still.items], [0, 0, 0, 0, 0], told);
        for (const [name, most] of Object.entries(atMost[kind])) assert.ok(scrolled[name] <= most, told);
        work.push({ scrolled, edited });
      });
    }
    for (const what of ["scrolled", "edited"]) for (const name of ["restyled", "laidOut", "visited"]) {
      assert.ok(work[1][what][name] <= work[0][what][name] + 20, `${kind} ${what}, ${name}: ${work.map((each) => each[what][name])}`);
    }
  }
});

const [first, end] = (process.env.VELLIUM_CSS_TIMELINE_SEEDS ?? "101..125").split("..").map(Number);
test("random pages with timelines look as in Chromium through scrolls and edits", { ...gated, timeout: 300_000 }, async () => {
  const page = fs.readFileSync(new URL("css-timelines-random-page.js", import.meta.url), "utf8");
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8><body><script>${start}const FROM = ${first}, TO = ${end};\n${page}</script>`, (driver) => result(driver, 120));
  assert.equal(expected.failed, undefined);
  assert.equal(seen.failed, undefined);
  const different = [];
  for (const [seed, steps] of Object.entries(expected)) {
    const index = steps.findIndex(([, once, again], at) => {
      const [, now, later] = seen[seed][at];
      return !close(now, later) || !close(once, now) && !close(again, now);
    });
    if (index < 0) continue;
    const [theirs, ours] = [steps[index], seen[seed][index]], without = (all, others) => all.filter((each) => !others.some((other) => close(other, each)));
    different.push([seed, steps.slice(1, index + 1).map((step) => step[0]), without(theirs[2], ours[1]), without(ours[1], theirs[2]), without(ours[2], ours[1])]);
  }
  assert.deepEqual(different, [], "pages that differ: the steps, Chromium's, Vellium's, and what it only shows once everything is styled again");
});
