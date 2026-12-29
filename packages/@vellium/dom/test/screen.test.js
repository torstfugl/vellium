// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { dispatchScreenChange, installDOM, installPlatform, notifyWindowResize } from "@vellium/dom";

function setup(windowPlacement) {
  const global = { innerWidth: 800, innerHeight: 600, pageXOffset: 0, pageYOffset: 40, reportError: assert.fail };
  const document = installDOM(global);
  installPlatform(global, document, { os: "linux", arch: "x86_64", windowPlacement, postTask() {} });
  return { global, document };
}

test("the window and its screen have the sides that the host tells", async () => {
  let sides = [100, 50, 816, 640, 0, 0, 1920, 1080];
  const { global, document } = setup(() => sides);
  const { screen } = global;
  assert.deepEqual([global.screenX, global.screenTop, global.outerWidth, global.outerHeight], [100, 50, 816, 640]);
  assert.deepEqual([screen.width, screen.availHeight, screen.colorDepth, screen.orientation.type], [1920, 1080, 24, "landscape-primary"]);
  assert(screen instanceof global.Screen && screen instanceof global.EventTarget);
  assert.throws(() => new global.Screen(), TypeError);
  await assert.rejects(screen.orientation.lock("portrait"), { name: "NotSupportedError" });

  const seen = [];
  screen.onchange = () => seen.push("screen");
  screen.orientation.onchange = () => seen.push(screen.orientation.type);
  sides = [0, 0, 816, 640, 1920, 0, 2560, 1440];
  dispatchScreenChange(document);
  sides = [0, 0, 816, 640, 0, 0, 1080, 1920];
  dispatchScreenChange(document);
  assert.deepEqual(seen, ["screen", "screen", "portrait-primary"]);

  global.screenX = 7;
  assert.equal(global.screenX, 7, "a page can put its own value in its place");
});

test("a page without a window has a screen of its own size", () => {
  const { global } = setup();
  assert.deepEqual([global.outerWidth, global.outerHeight, global.screen.width, global.screen.height], [800, 600, 800, 600]);
});

test("visualViewport follows the window", () => {
  const { global } = setup();
  const { visualViewport } = global;
  assert.deepEqual([visualViewport.scale, visualViewport.offsetTop, visualViewport.pageTop], [1, 0, 40]);
  const seen = [];
  global.addEventListener("resize", () => seen.push("window"));
  visualViewport.onresize = event => seen.push(event.target === visualViewport);
  notifyWindowResize(global);
  assert.deepEqual(seen, ["window", true]);
});
