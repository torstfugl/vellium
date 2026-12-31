// SPDX-License-Identifier: MIT
// Animations that go by a ScrollTimeline or a ViewTimeline, against Chromium.
//
// `VELLIUM_TIMELINE_SEEDS=100..200` runs other random pages than the usual few.

import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { gated, inBoth, inCounted, result } from "./same-page.mjs";

const start = `const log = {};
const frame = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
// Six digits, as CSS writes them.
const round = (value) => { const at = Math.round(value * 1e3) / 1e3; return at === 0 ? 0 : at; };
const shown = (value) => typeof value === "number" ? round(value) : value instanceof CSSUnitValue ? round(value.value) + value.unit :
  Array.isArray(value) ? value.map(shown) : value;
const attempt = (what) => { try { return shown(what()); } catch (error) { return error.name; } };
const timing = (effect) => { const { duration, activeDuration, endTime, localTime, progress, currentIteration, delay, endDelay, fill } = effect.getComputedTiming();
  return [duration, activeDuration, endTime, localTime, progress, currentIteration, delay, endDelay, fill]; };
const state = (animation) => shown([animation.playState, animation.pending, animation.currentTime, animation.startTime, animation.overallProgress,
  getComputedStyle(animation.effect.target).opacity * 1, ...animation.playState === "idle" ? [] : [timing(animation.effect)]]);
const finish = (work) => work.then(() => { window.result = log; }, (error) => { window.result = { failed: String(error.stack) }; });
`;
/** Chromium rounds lengths to 64ths of a pixel on the way, so percentages can differ in the last digit. */
function close(expected, seen) {
  if (Array.isArray(expected)) return Array.isArray(seen) && expected.length === seen.length && expected.every((each, at) => close(each, seen[at]));
  if (typeof expected === "number") return Math.abs(expected - seen) < 0.002;
  const unit = /^-?[\d.]+(percent|px)$/.exec(expected)?.[1];
  return expected === seen || unit !== undefined && String(seen).endsWith(unit) && Math.abs(parseFloat(expected) - parseFloat(seen)) < 0.02;
}
function same(name, expected, seen) {
  if (!close(expected, seen)) assert.deepEqual(seen, expected, name);
}
async function compare(page) {
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8>${page}`, result);
  assert.equal(expected.failed, undefined);
  assert.equal(seen.failed, undefined);
  for (const [name, value] of Object.entries(expected)) same(name, value, seen[name]);
}

const scroller = `<style>
  body { margin: 0 } #scroller { width: 200px; height: 100px; overflow: auto; position: relative; padding: 7px; border: 3px solid }
  #content { height: 500px; width: 700px; position: relative } #subject { position: absolute; top: 150px; left: 20px; width: 50px; height: 40px }
</style><div id=scroller><div id=content><div id=subject></div></div></div><div id=box>box</div>`;

test("scroll and view timelines have the members and the errors of Chromium's", gated, () => compare(`${scroller}<script>${start}
finish((async () => {
  const timelines = {
    scroll: () => new ScrollTimeline({ source: scroller }), inline: () => new ScrollTimeline({ source: scroller, axis: "inline" }),
    page: () => new ScrollTimeline(), none: () => new ScrollTimeline({ source: null }), still: () => new ScrollTimeline({ source: box }),
    axis: () => new ScrollTimeline({ axis: "z" }), source: () => new ScrollTimeline({ source: 3 }),
    view: () => new ViewTimeline({ subject }), "view x": () => new ViewTimeline({ subject, axis: "x" }), empty: () => new ViewTimeline(), missing: () => new ViewTimeline({}),
    ...Object.fromEntries(["10px", "10% 20px", "auto", "auto 5px", "1em", "foo", "1px 2px 3px"].map((inset) => ["inset " + inset, () => new ViewTimeline({ subject, inset })])),
    values: () => new ViewTimeline({ subject, inset: [CSS.px(10), CSS.px(4)] }),
  };
  for (const at of [0, 100, 9999]) {
    scroller.scrollTo(at / 2, at);
    await frame();
    for (const [name, make] of Object.entries(timelines)) log[name + " at " + at] = attempt(() => {
      const timeline = make();
      return [String(timeline), timeline.axis, timeline.source?.localName, timeline.currentTime, timeline.duration, timeline.startOffset, timeline.endOffset, timeline.subject?.id];
    });
  }
  // The time stays the same until the next frame.
  const timeline = new ScrollTimeline({ source: scroller });
  const times = [timeline.currentTime];
  scroller.scrollTop = 100;
  times.push(timeline.currentTime);
  await frame();
  log.times = shown([...times, timeline.currentTime]);
  const range = (rangeStart, rangeEnd) => attempt(() => {
    const animation = box.animate({ opacity: [0, 1] }, { timeline, rangeStart, rangeEnd });
    const ends = [animation.rangeStart, animation.rangeEnd].map((end) => typeof end === "string" ? end : [end.rangeName, end.offset]);
    animation.cancel();
    return ends;
  });
  for (const ends of [[], ["normal", "20px"], ["entry", "exit"], ["entry 10%", "cover 20px"], ["foo", "20px"], ["20", "0"], ["contain foo"], [CSS.px(4), CSS.percent(5)],
    [{ rangeName: "cover", offset: CSS.percent(5) }, { rangeName: "exit" }]]) log["range " + JSON.stringify(ends)] = range(...ends);
  for (const options of [{ iterations: Infinity }, { delay: 5 }, { duration: CSS.percent(5) }, { duration: 100, delay: 5 }]) {
    log["effect " + JSON.stringify(options)] = attempt(() => { box.animate({ opacity: [0, 1] }, { timeline, ...options }).cancel(); });
  }
  const animation = box.animate({ opacity: [0, 1] }, { timeline }), timed = box.animate({ opacity: [0, 1] }, 1000);
  scroller.animate({ opacity: [0, 1] }, { timeline });
  log.listed = scroller.getAnimations().length;
  await frame();
  for (const value of [5, CSS.ms(5), CSS.percent(5), CSS.px(5)]) {
    log["set " + String(value)] = [animation, timed].map((each) => attempt(() => { each.currentTime = value; return each.currentTime; }));
  }
  log.clock = [document.timeline.duration, typeof document.timeline.currentTime];
  log.values = [CSS.px(96).to("in"), CSS.s(1).to("ms"), new CSSUnitValue(1, "Q"), CSS.percent(100 / 3), CSS.number(2), CSS.px(1e-7)].map(String);
  log.wrong = [() => CSS.px(1).to("s"), () => CSS.px(1).to("foo"), () => new CSSUnitValue(1, "foo"), () => CSS.px("a"), () => new CSSNumericValue()].map(attempt);
})());</script>`));

test("animations finish, turn and change timelines with the scroll as in Chromium", gated, () => compare(`${scroller}<script>${start}
finish((async () => {
  const timeline = new ScrollTimeline({ source: scroller }), view = new ViewTimeline({ subject });
  const animation = box.animate({ opacity: [0, 1] }, { timeline }), events = [];
  log.first = state(animation);
  animation.onfinish = (event) => events.push(shown([event.type, event.currentTime, event.timelineTime]));
  animation.finished.then(() => events.push("finished"));
  for (const at of [0, 100, 9999, 0, 9999, 200]) {
    scroller.scrollTop = at;
    await frame();
    log["at " + at + " " + events.length] = state(animation);
  }
  const step = async (name, what) => { log[name] = attempt(what); await frame(); log[name + " later"] = state(animation); };
  await step("pause", () => animation.pause());
  scroller.scrollTop = 150;
  await step("scrolled", () => {});
  await step("play", () => animation.play());
  await step("rate", () => { animation.playbackRate = 2; });
  await step("update", () => animation.updatePlaybackRate(1));
  await step("reverse", () => animation.reverse());
  await step("time", () => { animation.currentTime = CSS.percent(30); });
  scroller.scrollTop = 250;
  await step("scrolled again", () => {});
  await step("range", () => { animation.rangeStart = "10%"; animation.rangeEnd = "300px"; });
  await step("view", () => { animation.timeline = view; });
  await step("entry", () => { animation.rangeStart = "entry"; animation.rangeEnd = "exit 50%"; animation.play(); });
  await step("moved", () => { subject.style.top = "250px"; });
  await step("hidden", () => { subject.style.display = "none"; });
  await step("back", () => { subject.style.display = ""; });
  await step("longer", () => animation.effect.updateTiming({ duration: 100, delay: 100, iterations: 3, direction: "alternate" }));
  await step("finish", () => animation.finish());
  await step("cancel", () => animation.cancel());
  scroller.style.height = "160px";
  await frame();
  await step("held in another layout", () => { animation.currentTime = CSS.percent(40); });
  await step("again", () => animation.play());
  log.events = events;
})());</script>`));

test("what motion ties to a scroll moves as in Chromium", gated, async () => {
  const motion = fileURLToPath(new URL("../../../node_modules/motion/dist", import.meta.url));
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8>${scroller}<div id=bar style="width:200px;height:9px"></div><script src="motion/motion.js"></script><script>${start}
  finish((async () => {
    const { animate, scroll } = Motion;
    const stops = [
      scroll(animate(bar, { opacity: [0.2, 1] }, { ease: "linear" }), { container: scroller }),
      scroll(animate(bar, { transform: ["none", "translateX(100px)"] }, { ease: "linear" }), { container: scroller, axis: "x" }),
      scroll(animate(subject, { opacity: [0.1, 0.9] }, { ease: "linear" }), { container: scroller, target: subject }),
      scroll(animate(box, { opacity: [1, 0.5, 0.8] }, { ease: "linear" }), { container: scroller, target: subject, offset: ["start end", "end end"] }),
      scroll(animate(box, { transform: ["none", "scale(0.5)"] }, { ease: "linear" }), { container: scroller, target: subject, offset: ["end start", "start end"] }),
      scroll(animate(content, { opacity: [1, 0.5] }, { ease: "linear" }), { container: scroller, target: subject, offset: ["0.3 0.2", "end 0.1"] }),
    ];
    const look = (name) => { log[name] = [bar, subject, box, content].map((each) => { const { opacity, transform } = getComputedStyle(each);
      return [round(opacity), transform === "none" ? null : transform.slice(7, -1).split(", ").map(Number).map(round), each.getAnimations().map((one) => [one.timeline?.constructor.name, one.playState])]; }); };
    for (const at of [0, 60, 150, 260, 9999, 90]) {
      scroller.scrollTo(at * 1.3, at);
      await frame();
      await frame();
      look("at " + at);
    }
    for (const stop of stops) stop();
    await frame();
    look("stopped");
  })());</script>`, result, { folders: { motion } });
  assert.equal(expected.failed, undefined);
  assert.equal(seen.failed, undefined);
  for (const [name, value] of Object.entries(expected)) same(name, value, seen[name]);
});

test("a scroll with a timeline only touches what it animates, and a page at rest does nothing", { ...gated, timeout: 120_000 }, async () => {
  const page = (size) => `<!doctype html><style>#bar { position: fixed; top: 0; width: 100px; height: 9px; background: red }</style><div id=bar></div>
    <div id=text></div><script>
    text.innerHTML = Array.from({ length: ${size} }, (_, i) => "<p" + (i === 5 ? " id=five" : "") + ">Line " + i + " of the page.</p>").join("");
    bar.animate({ opacity: [0.2, 1] }, { timeline: new ScrollTimeline(), fill: "both" });
    five.animate({ transform: ["none", "translateX(50px)"] }, { timeline: new ViewTimeline({ subject: five }), fill: "both" });
  </script>`;
  const work = [];
  for (const size of [1500, 5000]) {
    await inCounted(page(size), async (counting) => {
      await counting.settle();
      const still = await counting.count(() => new Promise((resolve) => setTimeout(resolve, 500)));
      const scroll = (from) => counting.count(async (driver) => {
        for (let step = 1; step <= 10; step++) {
          await driver.eval(`scrollTo(0, ${from + step * 20})`);
          await driver.waitForIdle(3);
        }
      });
      // The first ones also give what is animated a layer.
      await scroll(0);
      const scrolled = await scroll(200);
      assert.deepEqual([still.frames, still.restyled, still.laidOut, still.visited, still.items], [0, 0, 0, 0, 0], `${size} at rest: ${JSON.stringify(still)}`);
      // As an animation that goes by the clock does in a frame.
      assert.ok(scrolled.restyled <= 70 && scrolled.laidOut <= 30 && scrolled.visited <= 370, `${size} scrolled: ${JSON.stringify(scrolled)}`);
      work.push(scrolled);
    });
  }
  // As much on a longer page.
  for (const name of ["restyled", "laidOut", "visited"]) assert.ok(work[1][name] <= work[0][name], `${name}: ${work.map((each) => each[name])}`);
});

const [first, end] = (process.env.VELLIUM_TIMELINE_SEEDS ?? "0..40").split("..").map(Number);
test("random animations on random scrollers show what they do in Chromium", { ...gated, timeout: 300_000 }, async () => {
  const [expected, seen] = await inBoth(`<!doctype html><style>body { margin: 0 }</style><body><script>${start}
  async function run(seed) {
    const place = document.body.appendChild(document.createElement("div"));
    let state32 = seed * 7919 + 13;
    const next = (count) => { state32 = Math.imul(state32 ^ state32 >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0; return Math.floor((state32 >>> 8) / 16777216 * count); };
    for (let index = 0; index < 5; index++) next(2);
    const pick = (...all) => all[next(all.length)], chance = (part) => next(100) < part;
    const size = () => 20 + next(200), length = () => pick(next(300) - 50 + "px", next(140) - 20 + "%");
    const around = "width:" + (60 + next(200)) + "px;height:" + (60 + next(150)) + "px;overflow:" + pick("auto", "scroll", "hidden") + ";padding:" + next(12) + "px;border:" + next(5) +
      "px solid;direction:" + pick("ltr", "ltr", "rtl") + ";overflow-anchor:none;position:" + pick("static", "relative");
    const inner = "width:" + size() + "px;height:" + size() + "px;margin:" + next(30) + "px;" +
      pick("", "", "position:relative;left:9px;top:5px", "transform:translate(9px,30px) rotate(20deg)", "padding:3px;border:2px solid");
    place.innerHTML = '<div style="' + around + '"><div style="width:' + next(500) + "px;height:" + next(400) + 'px"></div><section' + (chance(30) ? " style=position:relative" : "") +
      "><div class=subject style='" + inner + "'></div></section><div style='width:" + next(500) + "px;height:" + next(400) + "px'></div></div><div>box</div>";
    const [scroller, box] = place.children, subject = scroller.querySelector(".subject");
    const scroll = () => scroller.scrollTo((scroller.style.direction === "rtl" ? -1 : 1) * next(600), next(700));
    const timeline = () => { const axis = pick("block", "inline", "x", "y");
      return chance(40) ? new ScrollTimeline({ source: scroller, axis }) : new ViewTimeline({ subject, axis, inset: pick("auto", "auto", "10px", "5% 12px", "-8px auto") }); };
    const name = () => pick("", "cover ", "contain ", "entry ", "exit ", "entry-crossing ", "exit-crossing ", "scroll ");
    const range = () => pick("normal", name() + length(), name() + length(), name() + length());
    // Another layout moves an animation whose time is set in two steps in Chromium, first for the size and then for the offset.
    // There an effect that does not fill can also stay or go when it is held right at its end.
    let held = false;
    const hold = () => { held = true; animation.effect.updateTiming({ fill: "both" }); };
    const timed = () => ({ duration: pick(100, 1000), delay: pick(0, 0, 50, -30), endDelay: pick(0, 0, 40), iterations: pick(1, 1, 2, 2.5, 0.5), iterationStart: pick(0, 0, 0.25),
      direction: pick("normal", "reverse", "alternate", "alternate-reverse"), fill: held ? "both" : pick("both", "both", "none", "forwards", "backwards"), easing: pick("linear", "linear", "ease-in", "steps(3)") });
    const options = () => chance(50) ? timed() : { fill: pick("both", "none", "forwards", "backwards"), iterations: pick(1, 1, 2) };
    scroll();
    await frame();
    const target = pick(box, box, subject);
    const animation = target.animate(pick([{ opacity: 0.1 }, { opacity: 0.9 }], [{ opacity: 0.2 }, { opacity: 0.8, offset: 0.3 }, { opacity: 0.4 }]),
      { ...options(), timeline: timeline(), rangeStart: range(), rangeEnd: range() });
    const steps = [], times = () => attempt(() => { const { timeline } = animation;
      return [state(animation), timeline.currentTime, timeline.startOffset ?? null, timeline.endOffset ?? null, timeline.source === scroller, scroller.scrollLeft, scroller.scrollTop]; });
    const resize = () => { const height = 60 + next(150) + "px"; if (!held) pick(subject, scroller).style.height = height; };
    const call = [
      () => scroll(), () => scroll(), () => scroll(), () => scroll(), () => scroller.scrollTo(0, 0), () => scroller.scrollTo(scroller.style.direction === "rtl" ? -9999 : 9999, 9999),
      () => { hold(); animation.pause(); }, () => animation.play(), () => animation.reverse(), () => { animation.playbackRate = pick(1, 2, held ? 1 : -1, 0.5); }, 
      () => { animation.rangeStart = range(); }, () => { animation.rangeEnd = range(); }, () => animation.effect.updateTiming(timed()),
      resize, resize, () => { animation.timeline = timeline(); },
      () => { held = true; animation.currentTime = CSS.percent(next(140) - 20); }, () => { held = true; animation.startTime = CSS.percent(next(100) - 20); },
      () => { hold(); animation.finish(); }, () => animation.cancel(),
    ];
    await frame();
    steps.push(["start", times()]);
    for (let index = 0; index < 8; index++) {
      const each = pick(...call), error = attempt(each);
      await frame();
      steps.push([String(each).slice(6), typeof error === "string" ? error : null, times()]);
    }
    animation.cancel();
    return [around + " | " + inner, ...steps];
  }
  finish(Promise.all(Array.from({ length: ${end - first} }, async (_, index) => { log[${first} + index] = await run(${first} + index); })));</script>`, result, { width: 800, height: 600 });
  assert.equal(expected.failed, undefined);
  assert.equal(seen.failed, undefined);
  for (const [seed, steps] of Object.entries(expected)) {
    for (const [index, step] of steps.entries()) {
      // How one leaves an effect without a length depends on where it was before, which Chromium keeps in more places.
      if (step.at(-1)[0]?.at(-1)?.[0] === "0percent") break;
      same(`seed ${seed}, step ${index}: ${steps.slice(0, index).map((each) => each[0]).join("; ")}`, step, seen[seed][index]);
    }
  }
});
