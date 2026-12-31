// SPDX-License-Identifier: MIT
// What <video> and <audio> do without a layout. The compat test `media`
// compares events, states and boxes with Chromium.

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";

const global = {};
const document = installDOM(global);
const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

test("nothing plays, and the element says why", async () => {
  const video = document.createElement("video"), log = [];
  for (const type of ["loadstart", "error"]) video.addEventListener(type, () => log.push(type));
  assert.equal(video.canPlayType("video/mp4"), "");
  video.src = "a.mp4";
  await assert.rejects(video.play(), { name: "NotSupportedError" });
  assert.deepEqual([log, video.error.code, video.networkState, video.readyState], [["loadstart", "error"], 4, 3, 0]);
  await assert.rejects(video.play(), { name: "NotSupportedError" });
});

test("sources are told in turn, wherever the element is and however they came", async () => {
  const video = document.createElement("video"), log = [];
  video.addEventListener("error", (event) => log.push(event.target.localName), true);
  for (const src of ["a", "b"]) {
    const source = document.createElement("source");
    source.addEventListener("error", () => log.push(src));
    source.src = src;
    video.append(source);
  }
  await settled();
  assert.deepEqual(log, ["source", "a", "source", "b"]);
  assert.equal(video.error, null);
});

test("Audio makes an <audio>", () => {
  const audio = new global.Audio("a.mp3");
  assert.ok(audio instanceof global.HTMLAudioElement && audio instanceof global.Audio);
  assert.deepEqual([audio.getAttribute("src"), audio.preload], ["a.mp3", "auto"]);
});
