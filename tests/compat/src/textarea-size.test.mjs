// SPDX-License-Identifier: MIT
// The sizes a script reads from a textarea, down to one with no width, which
// is how fields that grow with their text measure it.
import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><body style="margin: 0"><script>
  const long = "The quick brown fox jumps over the lazy dog and " + "supercalifragilistic".repeat(3) + " again\\n\\nnew line";
  const values = { long, short: "a b", empty: "" };
  const styles = {
    padded: "padding: 3px 5px",
    bare: "padding: 0",
    hidden: "overflow: hidden; padding: 2px",
    right: "padding: 0 9px 7px 0",
    rtl: "direction: rtl; padding: 0 5px 0 9px",
    high: "height: 3000px; padding: 2px",
    flat: "height: 0; overflow: hidden",
    lines: "white-space: pre; padding: 4px",
    bars: "overflow: scroll",
    thin: "scrollbar-width: none",
    border: "border: 3px solid; padding: 1px; box-sizing: border-box",
  };
  const result = {};
  for (const [name, style] of Object.entries(styles)) {
    for (const [value, text] of Object.entries(values)) {
      for (const width of [0, 1, 5, 14, 15, 16, 17.5, 20, 25, 30, 45, 60, 80, 100, 150.25, 200]) {
        const area = document.createElement("textarea");
        area.style.cssText = "display: block; resize: none; border: 0; height: 60px; font: 15px/20px 'Liberation Sans';" + style + ";width:" + width + "px";
        area.value = text;
        document.body.append(area);
        result[name + " " + value + " " + width] = [area.offsetWidth, area.offsetHeight, area.clientWidth, area.clientHeight, area.scrollWidth, area.scrollHeight];
        area.remove();
      }
    }
  }
  window.result = result;
</script>`;

test("textareas have Chromium's sizes at any width", gated, async () => {
  const [chromium, vellium] = await inBoth(page, result);
  assert.deepEqual(vellium, chromium);
});
