// SPDX-License-Identifier: MIT
// <video> and <audio> behave as in Chromium with sources that it cannot play:
// the same events, states, promises and boxes.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><meta charset=utf-8><style>body { margin: 0 } #boxes { font-size: 0 } video, audio { vertical-align: top }</style>
<div id=boxes>
<video></video><video width=200></video><video height=90></video><video style="width:100px;height:90px;border:2px solid"></video>
<video src=nothing.xyz><p>No video</p></video><audio></audio><audio controls></audio><video hidden></video><div style="width:120px"><video style="width:100%"></video></div>
<video id=poster poster="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='60' height='90'/%3E"></video><video id=broken poster="nothing.png"></video>
<video poster="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='60' height='90'/%3E" width=30></video></div>
<video id=parsed><source src=a.xyz type="video/xyz"><source src=b.xyz>Fallback</video>
<script>${String.raw`
const all = "loadstart suspend abort error emptied stalled loadedmetadata loadeddata canplay canplaythrough playing waiting seeking seeked ended durationchange timeupdate progress play pause ratechange volumechange".split(" ");
const result = {};
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const state = (media) => [media.networkState, media.readyState, media.paused, media.error?.code ?? null, media.currentSrc.split("/").pop()].join(" ");
async function run(name, act) {
  const lines = result[name] = [], media = document.createElement("video");
  for (const type of all) media.addEventListener(type, (event) => lines.push(type + " " + state(media) + " " + event.bubbles + event.isTrusted));
  const source = (attributes) => {
    const source = document.createElement("source");
    Object.assign(source, attributes);
    source.addEventListener("error", (event) => lines.push("source error " + source.src.split("/").pop() + " " + state(media) + " " + event.bubbles));
    return source;
  };
  const play = () => { media.play().then(() => lines.push("plays"), (error) => lines.push("rejected " + error.name)); };
  await act(media, { note: (line) => lines.push(line), source, play });
  await wait(150);
  lines.push("in the end " + state(media));
}
const attempt = (what) => { try { return String(what()); } catch (error) { return error.name + " " + error.message; } };
(async () => {
  await new Promise((resolve) => addEventListener("load", resolve));
  result.boxes = [...document.querySelectorAll("#boxes video, #boxes audio")].map((each) => {
    const { x, y, width, height } = each.getBoundingClientRect(), style = getComputedStyle(each);
    return [x, y, width, height, style.display, style.objectFit].join(" ");
  });
  result.text = [document.querySelector("#boxes").innerText.trim(), parsed.networkState];
  await run("a source that is no video", (media) => { media.src = "data:text/plain,none"; });
  await run("an empty source", (media) => { media.src = ""; });
  await run("play with a source", (media, { play }) => { media.src = "data:text/plain,none"; play(); });
  await run("play after the error", async (media, { play, note }) => { media.src = "data:text/plain,none"; await wait(100); note("--"); play(); });
  await run("play without a source", (media, { play }) => play());
  await run("play and then a source", async (media, { play }) => { play(); await wait(50); media.src = "data:text/plain,none"; });
  await run("sources of types that do not play", (media, { source, play }) => { media.append(source({ src: "a.xyz", type: "video/xyz" }), source({ src: "b.xyz", type: "video/abc" })); });
  await run("play with such sources", (media, { source, play }) => { media.append(source({ src: "a.xyz", type: "video/xyz" }), source({ src: "b.xyz", type: "video/abc" })); play(); });
  await run("a source without an address", (media, { source }) => { media.append(source({})); });
  await run("one more source", async (media, { source, note }) => {
    media.append(source({ src: "a.xyz", type: "video/xyz" }));
    await wait(100);
    note("--");
    media.append(source({ src: "b.xyz", type: "video/xyz" }));
  });
  await run("load again", async (media, { note }) => { media.src = "data:text/plain,none"; await wait(100); note("--"); media.load(); });
  await run("load of nothing", (media) => { media.load(); });
  await run("another source", async (media, { note }) => { media.src = "data:text/plain,none"; await wait(100); note("--"); media.src = "data:text/plain,other"; });
  await run("pause", async (media, { play, note }) => { media.pause(); await wait(50); note("--"); play(); media.pause(); });
  await run("volume and rate", async (media, { note }) => {
    media.volume = 0.5; media.volume = 0.5; media.muted = true; media.playbackRate = 2; media.defaultPlaybackRate = 3;
    note([media.volume, media.muted, media.defaultMuted, media.playbackRate].join());
    note(attempt(() => { media.volume = 2; }));
    note(attempt(() => { media.volume = NaN; }));
    media.currentTime = 5;
    note(media.currentTime);
  });
  const video = document.createElement("video"), audio = new Audio("a.mp3");
  result.members = [video, audio, new Audio()].map((media) => [String(media), media instanceof HTMLMediaElement, media instanceof HTMLAudioElement, media.canPlayType("video/xyz"), media.canPlayType(""),
    media.preload, media.autoplay, media.loop, media.controls, media.crossOrigin, media.duration, media.ended, media.seeking, media.buffered.length, media.seekable.length, media.played.length,
    media.HAVE_ENOUGH_DATA, media.NETWORK_NO_SOURCE, media.videoWidth, media.width, media.poster, media.playsInline, media.defaultPlaybackRate, media.src.split("/").pop(), media.hasAttribute("preload"), media.isConnected]);
  video.width = 50; video.playsInline = true; video.crossOrigin = "nonsense"; video.preload = "none"; video.loop = true;
  result.attributes = [video.outerHTML, video.crossOrigin, video.width, attempt(() => video.buffered.start(0)), attempt(() => Audio()).split(" ")[0]];
  window.result = result;
})();
`}</script>`;

test("a <video> that nothing plays is as in Chromium", gated, async () => {
  const [expected, seen] = await inBoth(page, result, { width: 800, height: 1000 });
  for (const name of Object.keys(expected)) assert.deepEqual(seen[name], expected[name], name);
});
