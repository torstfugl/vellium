// SPDX-License-Identifier: MIT
// Selects against Chromium: the size of closed ones, list boxes and fields.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth } from "./same-page.mjs";

test("closed selects, list boxes and fields have the size and the baseline that Chromium gives them", gated, async () => {
  const fonts = ["Liberation Sans", "Liberation Serif", "Liberation Mono"];
  const controls = style => `<select ${style}><option>Aag<option>b</select><input value=a size=3 ${style}><input type=button value=a ${style}><button ${style}>a</button><select size=3 ${style}><option>a</select><textarea rows=2 cols=3 ${style}></textarea>`;
  const rows = fonts.flatMap(font => [9, 11, 13.3333, 14, 16, 19, 23, 30, 40, 47, 64, 80].map(size => controls(`style="font: ${size}px '${font}'"`)));
  rows.push(`<select><optgroup label=Ggggggggggggg><option>abc<option>abcdef</optgroup><option>ab</select>`, `<select style="text-transform: uppercase"><option>abcdef<option style="text-transform: none">xabcdefg</select>`,
    `<select><option label="">empty label</select>`, `<select><option>a<option hidden>much longer</select>`, `<select size=4><option>a<option hidden>much longer<option>b</select>`, `<select style="line-height: 40px"><option>a</select>`);
  const html = `<!doctype html><meta charset=utf-8><style>div { font: 16px "Liberation Sans" }</style><body>` + rows.map(row => `<div>x${row}</div>`).join("");
  const [chromium, vellium] = await inBoth(html, async driver => JSON.parse(await driver.eval(`JSON.stringify([...document.querySelectorAll("div > *")].map(element => {
    const box = element.getBoundingClientRect(), line = element.parentNode.getBoundingClientRect();
    return [element.outerHTML.slice(0, 90), box.y - line.y, box.width, box.height, line.height];
  }))`)));
  chromium.forEach((box, index) => box.forEach((expected, side) => {
    const actual = vellium[index][side];
    assert.ok(side === 0 ? actual === expected : Math.abs(actual - expected) <= 0.1, `${box} is ${vellium[index]}`);
  }));
});
