// SPDX-License-Identifier: MIT
// Details that component libraries build on, a page each. The page puts what
// it finds in `window.result`, and Chromium has to find the same.
import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const pages = new URL("library-details/", import.meta.url);

for (const name of fs.readdirSync(pages)) {
  test(`${name.replace(".html", "")} is as in Chromium`, gated, async () => {
    const [chromium, vellium] = await inBoth(fs.readFileSync(new URL(name, pages), "utf8"), result, { width: 800, height: 600 });
    assert.deepEqual(vellium, chromium);
  });
}
