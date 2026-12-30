// SPDX-License-Identifier: MIT
// Small capitals of fonts that have some of the features for them.

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const font = fs.readFileSync(new URL("../fonts/capitals.ttf", import.meta.url));
const features = ["smcp", "c2sc", "pcap", "c2pc", "unic"];

/** The font without some of its features, which get a name that nothing asks for. */
function without(tags) {
  const copy = Buffer.from(font);
  for (const tag of tags) {
    const at = copy.indexOf(tag, "latin1");
    assert.ok(at > 0 && copy.indexOf(tag, at + 1, "latin1") === -1, tag);
    copy.write("~", at + 3, "latin1");
  }
  return copy.toString("base64");
}

test("small capitals come from the features that Chromium takes", gated, async () => {
  const fonts = Array.from({ length: 2 ** features.length }, (_, set) => {
    const missing = features.filter((_, index) => (set >> index & 1) === 0);
    return [features.filter((tag) => !missing.includes(tag)).join(" ") || "none", without(missing)];
  });
  const [chromium, vellium] = await inBoth(`<!doctype html><script>(async () => {
    const result = {};
    const text = "a1B1 1Ab1";
    for (const [name, data] of ${JSON.stringify(fonts)}) {
      const face = new FontFace(name, "url(data:font/ttf;base64," + data + ")");
      document.fonts.add(await face.load());
      for (const caps of ["small-caps", "all-small-caps", "petite-caps", "all-petite-caps", "unicase"]) {
        for (const more of ["", "font-synthesis-small-caps: none", "font-feature-settings: 'smcp' 0"]) {
          const line = document.createElement("div");
          line.style.cssText = "white-space: pre; font: 100px '" + name + "'; font-variant-caps: " + caps + ";" + more;
          line.textContent = text;
          document.body.append(line);
          const range = document.createRange();
          result[[name, caps, more]] = Array.from(text, (_, at) => {
            range.setStart(line.firstChild, at);
            range.setEnd(line.firstChild, at + 1);
            return Math.round(range.getBoundingClientRect().width * 10) / 10;
          }).join(" ");
          line.remove();
        }
      }
    }
    window.result = result;
  })()</script><body>`, result);
  assert.equal(Object.keys(chromium).length, 480);
  assert.equal(chromium["smcp,small-caps,"], "61 61 46 61 51 61 46 61 60");
  assert.deepEqual(vellium, chromium);
});
