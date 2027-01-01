// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import * as dom from "@vellium/dom";
import { Journal } from "@vellium/dom/journal";
import { installAnimations } from "../dist/animation/index.js";
import { dispatchAnimationEvent } from "../dist/media.js";

/** A document whose engine records the animation commands and answers with `running`. */
function setup() {
  const global = {};
  const document = dom.installDOM(global, dom.bootstrapDocument(new Journal((buffer) => new DataView(buffer).getUint32(0, true) / 16), 1, 0, []));
  const commands = [], engine = { running: [] };
  dom.installDocumentBindings(global, document, {
    query(kind, id, argument) {
      if (kind === 22) commands.push({ target: id, ...JSON.parse(argument) });
      if (kind === 23) return JSON.stringify(engine.running);
      if (kind === 34) return JSON.stringify({ gone: [], changed: [] });
      if (kind === 25) return JSON.stringify({ opacity: "0.5" });
      if (kind === 4) return argument.property === "display" ? "block" : "0.5";
      return undefined;
    },
    postTask() {},
  });
  let clock;
  installAnimations(global, document, { setFrameClock: value => { clock = value; } });
  const root = document.appendChild(document.createElement("html"));
  const box = root.appendChild(document.createElement("div"));
  // The timeline belongs to the realm, so each test starts where the last one stopped.
  const origin = document.timeline.currentTime;
  const frame = async time => {
    clock.frame(origin + time);
    await settle();
  };
  return { global, document, box, commands, engine, frame, origin, clock: () => clock };
}
const settle = () => new Promise(resolve => setImmediate(resolve));

test("animate() plays from the next frame and finishes once at its end", async () => {
  const { box, frame, commands, clock, document, origin } = setup();
  const events = [];
  const animation = box.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 100, fill: "forwards", easing: "ease-in" });
  animation.onfinish = event => events.push([event.type, event.currentTime]);
  void animation.finished.then(() => events.push("finished"));
  assert.deepEqual([animation.playState, animation.pending, animation.currentTime], ["running", true, 0]);
  assert.deepEqual(commands.at(-1).keyframes.map(({ offset, css }) => [offset, css]), [[0, "opacity: 0"], [1, "opacity: 1"]]);
  assert.equal(commands.at(-1).timing.hold, 0);

  await frame(1000);
  assert.deepEqual([animation.pending, animation.startTime], [false, origin + 1000]);
  assert.equal(await animation.ready, animation);
  assert.equal(commands.at(-1).keyframes, null, "keyframes are sent once");
  assert.equal(commands.at(-1).timing.start, origin + 1000);

  await frame(1050);
  assert.equal(animation.currentTime, 50);
  assert.ok(animation.effect.getComputedTiming().progress < 0.5);
  assert.deepEqual(events, []);
  await frame(1104);
  assert.deepEqual(events, ["finished", ["finish", 100]]);
  assert.equal(animation.playState, "finished");
  assert.equal(commands.at(-1).timing.hold, 100);
  assert.deepEqual(document.getAnimations(), [animation], "a filling animation stays relevant");
  assert.equal(clock().active, false);
});

test("pause, seek, play, reverse and playbackRate follow the timing model", async () => {
  const { box, frame, origin } = setup();
  const animation = box.animate({ opacity: [0, 1] }, 100);
  await frame(0);
  await frame(40);
  animation.pause();
  assert.deepEqual([animation.playState, animation.pending], ["paused", true]);
  await frame(50);
  await frame(90);
  assert.deepEqual([animation.currentTime, animation.startTime], [50, null]);
  animation.currentTime = 20;
  animation.play();
  await frame(100);
  await frame(110);
  assert.equal(animation.currentTime, 30);
  animation.playbackRate = 2;
  assert.equal(animation.currentTime, 30);
  await frame(120);
  assert.equal(animation.currentTime, 50);
  animation.reverse();
  assert.equal(animation.playbackRate, 2, "a reversal waits for the next frame");
  await frame(130);
  assert.deepEqual([animation.currentTime, animation.playbackRate], [70, -2]);
  await frame(150);
  assert.equal(animation.currentTime, 30);
  await frame(170);
  assert.deepEqual([animation.currentTime, animation.playState], [0, "finished"]);
  assert.equal(animation.startTime, origin + 165);
});

test("cancel rejects finished, clears the effect and fires cancel at the next frame", async () => {
  const { box, frame, commands, document } = setup();
  const animation = box.animate([{ opacity: 0 }, { opacity: 1 }], 100);
  const events = [];
  animation.addEventListener("cancel", event => events.push([event.type, event.currentTime]));
  const { finished } = animation;
  await frame(0);
  animation.cancel();
  await assert.rejects(finished, { name: "AbortError" });
  assert.deepEqual([animation.playState, animation.currentTime, commands.at(-1).op], ["idle", null, "hide"]);
  await frame(16);
  assert.deepEqual(events, [["cancel", null]]);
  assert.deepEqual(document.getAnimations(), []);
});

test("finish() settles at once, and an endless animation refuses it", async () => {
  const { box } = setup();
  const animation = box.animate([{ opacity: 0 }, { opacity: 1 }], 100);
  animation.finish();
  assert.equal(await animation.finished, animation);
  assert.equal(animation.currentTime, 100);
  const endless = box.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 100, iterations: Infinity });
  assert.throws(() => endless.finish(), { name: "InvalidStateError" });
});

test("an endless animation asks for no frames of its own", async () => {
  const { box, frame, clock } = setup();
  box.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 100, iterations: Infinity });
  assert.equal(clock().active, true);
  await frame(0);
  assert.equal(clock().active, false);
});

test("a newer filling animation replaces an older one that it covers", async () => {
  const { box, frame, document } = setup();
  const options = { duration: 10, fill: "forwards" };
  const older = box.animate({ opacity: [0, 1] }, options);
  const kept = box.animate({ opacity: [0, 1] }, options);
  kept.persist();
  const newer = box.animate({ opacity: [1, 0], color: ["red", "blue"] }, options);
  await frame(0);
  await frame(20);
  assert.deepEqual([older.replaceState, kept.replaceState, newer.replaceState], ["removed", "persisted", "active"]);
  assert.deepEqual(document.getAnimations(), [kept, newer]);
});

test("keyframes are normalized, and invalid ones throw", () => {
  const { global, box } = setup();
  const effect = new global.KeyframeEffect(box, { opacity: [0, 0.5, 1], transform: "none", easing: ["ease-in", "linear"], cssFloat: "left" }, 5);
  assert.deepEqual(effect.getKeyframes(), [
    { offset: null, computedOffset: 0, easing: "ease-in", composite: "auto", opacity: "0" },
    { offset: null, computedOffset: 0.5, easing: "linear", composite: "auto", opacity: "0.5" },
    { offset: null, computedOffset: 1, easing: "ease-in", composite: "auto", opacity: "1", transform: "none", cssFloat: "left" },
  ]);
  const offsets = new global.KeyframeEffect(box, [{ offset: 0.2 }, {}, {}, { offset: 0.8 }, {}]).getKeyframes();
  assert.deepEqual(offsets.map(frame => Number(frame.computedOffset.toFixed(3))), [0.2, 0.4, 0.6, 0.8, 1]);
  for (const bad of [[{ offset: 0.5 }, { offset: 0.2 }], [{ offset: 2 }], [{ easing: "nope" }], "text"]) {
    assert.throws(() => box.animate(bad, 1), TypeError);
  }
  for (const options of [{ duration: -1 }, { iterations: NaN }, { fill: "x" }, { easing: "cubic-bezier(2,0,0,1)" }, { duration: "1s" }]) {
    assert.throws(() => box.animate([], options), TypeError);
  }
});

test("computed timing covers phases, iterations and directions", () => {
  const { global, box } = setup();
  const at = (time, timing) => {
    const animation = new global.Animation(new global.KeyframeEffect(box, null, { duration: 100, ...timing }));
    animation.currentTime = time;
    const { progress, currentIteration } = animation.effect.getComputedTiming();
    return [progress === null ? null : Number(progress.toFixed(3)), currentIteration];
  };
  assert.deepEqual(at(50, { delay: 100 }), [null, null]);
  assert.deepEqual(at(50, { delay: 100, fill: "both" }), [0, 0]);
  assert.deepEqual(at(125, { iterations: 2, direction: "alternate" }), [0.75, 1]);
  assert.deepEqual(at(250, { iterations: 2.5, fill: "both" }), [0.5, 2]);
  assert.deepEqual(at(200, { iterations: 2, fill: "forwards" }), [1, 1]);
  assert.deepEqual(at(10, { iterationStart: 0.5, iterations: Infinity }), [0.6, 0]);
  assert.deepEqual(at(30, { easing: "steps(4, end)" }), [0.25, 0]);
  assert.deepEqual(at(50, { easing: "linear(0, 0.2 50%, 1)" }), [0.2, 0]);
});

test("getAnimations() reports the engine's transitions, which script can finish", async () => {
  const { box, document, engine, commands, global, frame, origin } = setup();
  const id = (box.animate([], 1), commands.at(-1).target);
  document.getAnimations().forEach(animation => animation.cancel());
  const timing = { delay: 0, endDelay: 0, fill: "backwards", iterationStart: 0, iterations: 1, duration: 200, direction: "normal", easing: "ease" };
  engine.running = [{
    kind: "transition", name: "background-color", pseudo: null, target: id, start: origin, hold: null, timing,
    keyframes: [{ "background-color": "red" }, { "background-color": "blue" }],
  }];
  await frame(50);
  commands.length = 0;
  const [transition] = box.getAnimations();
  assert.ok(transition instanceof global.CSSTransition);
  assert.deepEqual([transition.transitionProperty, transition.playState], ["background-color", "running"]);
  assert.deepEqual(transition.effect.getKeyframes().map(frame => frame.backgroundColor), ["red", "blue"]);
  assert.equal(document.getAnimations()[0], transition, "the same transition gives the same object");
  assert.deepEqual(commands, [], "reading changes nothing");
  transition.finish();
  assert.deepEqual([commands.length, commands[0].op, commands[0].name], [1, "finish", "background-color"]);
  assert.equal(await transition.finished, transition);

  engine.running[0].start = origin + 60;
  dispatchAnimationEvent(document, { target: id, pseudo: null, type: "transitionend", name: "background-color", elapsedTime: 0.2 });
  const [next] = box.getAnimations();
  assert.notEqual(next, transition);
  const { finished } = next;
  const cancel = () => dispatchAnimationEvent(document, { target: id, pseudo: null, type: "transitioncancel", name: "background-color", elapsedTime: 0.1 });
  cancel();
  assert.deepEqual([next.playState, box.getAnimations()[0]], ["running", next], "the event is about an earlier transition");
  engine.running = [];
  assert.deepEqual(box.getAnimations(), [], "the engine has ended it before the event fires");
  cancel();
  await assert.rejects(finished, { name: "AbortError" });
  assert.equal(next.playState, "idle");
});

test("commitStyles writes the engine's values inline, also after the end", () => {
  const { box, commands } = setup();
  const animation = box.animate([{ opacity: 0 }, { opacity: 1 }], 10);
  animation.finish();
  animation.commitStyles();
  assert.equal(box.style.opacity, "0.5");
  assert.deepEqual(commands.slice(-2).map(({ op, timing }) => [op, timing?.fill, timing?.hold]), [["show", "both", 10], ["hide", undefined, undefined]]);
});

test("an event of an element behind a modal dialog goes to that element", () => {
  const { document, box, commands } = setup();
  const target = (box.animate([], 1), commands.at(-1).target);
  const dialog = box.parentNode.appendChild(document.createElement("dialog"));
  dialog.showModal();
  const seen = [];
  document.addEventListener("transitionend", event => seen.push(event.target));
  dispatchAnimationEvent(document, { target, pseudo: null, type: "transitionend", name: "opacity", elapsedTime: 1 });
  assert.deepEqual(seen, [box]);
});
