// SPDX-License-Identifier: MIT

import { installTiming } from "./index.js";

const events = [];
const note = (value) => events.push(value);

export function install(host) {
  return installTiming(globalThis, host);
}

export function seed() {
  Promise.resolve().then(() => note("startup promise"));
  queueMicrotask(() => note("startup microtask"));

  setTimeout(() => {
    note("timer one");
    Promise.resolve().then(() => note("timer microtask"));
  }, 5);
  setTimeout(() => note("timer two"), 5);
  clearTimeout(setTimeout(() => note("unexpected timer"), 1));

  const channel = new MessageChannel();
  const message = { text: "first" };
  channel.port1.postMessage(message);
  message.text = "mutated after send";
  channel.port1.postMessage({ text: "second" });
  channel.port2.onmessage = ({ data }) => {
    note(data.text);
    queueMicrotask(() => note(data.text + " microtask"));
  };

  let cancel;
  requestAnimationFrame((time) => {
    note("frame one " + time);
    queueMicrotask(() => {
      note("frame microtask");
      cancelAnimationFrame(cancel);
    });
    requestAnimationFrame((next) => note("next frame " + next));
  });
  cancel = requestAnimationFrame(() => note("unexpected frame"));
  requestAnimationFrame((time) => note("frame two " + time));
}

let postOverdue;

/** Two timers that are due before the task that is posted last, as in a long task. */
export function seedOverdue() {
  const post = (text, then) => {
    const { port1, port2 } = new MessageChannel();
    port2.onmessage = () => { note(text); then?.(); };
    port1.postMessage(null);
  };
  setTimeout(() => { note("timer"); post("from timer"); }, 5);
  setTimeout(() => note("next timer"), 6);
  postOverdue = () => post("task", () => post("from task", () => post("last")));
}

export function finishOverdue() { postOverdue(); }

export function seedPriorities() {
  const task = (text, options) => scheduler.postTask(() => note(text), options);
  const yielding = (text, options) => scheduler.postTask(async () => {
    note(text);
    await scheduler.yield();
    note(text + " yielded");
  }, options);
  const up = new TaskController({ priority: "background" }), down = new TaskController(), gone = new TaskController();
  scheduler.postTask(() => { note("background"); gone.abort(); }, { priority: "background" });
  task("moved down", { signal: down.signal });
  task("moved up", { signal: up.signal });
  const { port1, port2 } = new MessageChannel();
  port2.onmessage = () => note("message");
  port1.postMessage(null);
  setTimeout(() => note("timer"), 0);
  yielding("visible");
  yielding("blocking", { priority: "user-blocking" });
  up.setPriority("user-blocking");
  down.setPriority("background");
  task("gone", { signal: gone.signal, delay: 20 }).catch(error => note(error.name));
  task("delayed", { delay: 30 });
  setTimeout(() => note("timer 31"), 31);
  task("delayed blocking", { delay: 30, priority: "user-blocking" });
}

export function seedNesting() {
  const repeat = setInterval(() => {
    note("interval");
    clearTimeout(repeat);
  }, 1);
  let depth = 0;
  function nested() {
    note(++depth);
    if (depth < 7) setTimeout(nested, 0);
  }
  setTimeout(nested, 0);
}

export function seedFailures() {
  setTimeout(() => {
    queueMicrotask(() => note("throwing task microtask"));
    throw Error("timer error");
  }, 0);
  setTimeout(() => note("timer after error"), 0);
  requestAnimationFrame(() => { throw Error("frame error"); });
  requestAnimationFrame(() => note("frame after error"));
}

const idleLog = (name) => (deadline) => {
  note(`${name} ${deadline.timeRemaining()} ${deadline.didTimeout}`);
  queueMicrotask(() => note(`${name} microtask`));
};

export function seedIdle() {
  requestIdleCallback(idleLog("first"));
  cancelIdleCallback(requestIdleCallback(idleLog("cancelled")));
  requestIdleCallback((deadline) => {
    idleLog("second")(deadline);
    requestIdleCallback(idleLog("next period"));
  });
}

export function seedIdleTimeout() {
  requestIdleCallback(idleLog("timed out"), { timeout: 10 });
  setTimeout(() => note("timer"), 4);
}

export function drain() {
  return events.splice(0).join("|");
}
