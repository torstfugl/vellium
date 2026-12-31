// SPDX-License-Identifier: MIT
// Selects that show their options in the page against Chromium: what random
// presses, drags, keys and scripts do to them, and how they look.
//
// `VELLIUM_LIST_BOX_SEEDS=100..200` runs other seeds than the usual few, and
// `VELLIUM_LIST_BOX_PICTURES=folder` keeps the pictures.

import assert from "node:assert/strict";
import fs from "node:fs";
import { createRequire } from "node:module";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { gated, inBoth, inVellium } from "./same-page.mjs";

const { PNG } = createRequire(import.meta.url)("pngjs");

/** Numbers below `count` that a seed always gives in the same order. */
function random(seed) {
  let state = seed * 7919 + 13;
  const next = count => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return Math.floor((state >>> 8) / 16777216 * count);
  };
  for (let index = 0; index < 5; index++) next(2);
  return next;
}

const words = ["Apple", "apricot", "Banana", "berry", "Cherry", "a b", "ab", "bb", "1", "12", "", "New York"];
const keyNames = ["ArrowDown", "ArrowDown", "ArrowUp", "PageDown", "PageUp", "Home", "End", " ", "Enter", "ArrowLeft"];
const modifierSets = [{}, {}, {}, { shift: true }, { ctrl: true }, { ctrl: true, shift: true }];
const scripts = ["index", "none", "on", "off", "add", "addSelected", "remove", "disable", "blur", "scroll", "reset"];

function makeCase(seed) {
  const next = random(seed);
  const pick = all => all[next(all.length)];
  const maybe = (one, text) => next(one) ? "" : text;
  const plain = next(3) === 0;
  // Chromium scrolls to the corner of the window for a hidden option that a script or typing selects, so nothing does that here.
  const option = () => !plain && next(12) === 0 ? "<option hidden>zz" : `<option${plain ? "" : maybe(6, " disabled") + maybe(9, ` label="${pick(words)}"`) + maybe(10, " style='padding:4px 9px'")}${maybe(7, " selected")}>${pick(words)}</option>`;
  let html = "";
  for (let part = 1 + next(3); part > 0; part--) {
    const own = Array.from({ length: next(9) + (next(4) ? 0 : 12) }, option).join(plain ? "" : maybe(4, "<hr>"));
    html += plain || next(3) ? own : `<optgroup label=G${maybe(6, " disabled")}>${own}</optgroup>`;
  }
  const attributes = pick([" multiple", " multiple", ` multiple size=${3 + next(5)}`, ` size=${3 + next(5)}`]) + maybe(12, " disabled") + maybe(6, " style='height:60px'");
  // What Chromium has selected for good at first depends on how it parsed the options, and without any to go to it scrolls.
  html += "<option>end";
  const start = { script: "last" };
  let typed = 0;
  const steps = Array.from({ length: 14 }, () => {
    const kind = next(20);
    if (kind < 8) return { key: pick(keyNames), with: pick(modifierSets) };
    // What is typed goes on for a second, which is not the same time in both.
    if (kind === 8 && typed++ === 0) return { type: Array.from({ length: 1 + next(3) }, () => pick([..."aab1n"])).join("") };
    if (kind === 9) return { key: "a", with: { ctrl: true } };
    if (kind < 14) return { press: next(1000) / 1000, with: pick(modifierSets) };
    if (kind < 17) return { press: next(1000) / 1000, drag: Array.from({ length: 1 + next(3) }, () => next(1000) / 1000), with: pick(modifierSets) };
    const script = pick(scripts), at = next(8);
    // Chromium's anchor stays at its old index when an option comes or goes.
    return /^(add|remove)/.test(script) ? [{ script, at }, { script: "index", at }] : { script, at };
  }).flat();
  return { seed, html: `<form><select${attributes}>${html}</select><button>go</button></form>`, steps: [start, ...steps] };
}

const page = `<!doctype html><body style="margin:30px"><div id=place></div><script>
log = [];
for (const type of ["input", "change", "click", "mousedown", "mouseup", "submit", "focus", "blur"]) addEventListener(type, event => {
  if (type === "submit") event.preventDefault();
  if (event.target.localName) log.push(type + " " + (event.target.localName === "option" ? event.target.index : event.target.localName));
}, true);
state = () => [[...x.options].flatMap((option, index) => option.selected ? [index] : []).join(" "), Math.round(x.scrollTop), document.activeElement === x, x.value, log.splice(0).join()].join("|");
</script>`;
const bodies = {
  index: at => `x.options[${at}]?.hidden || (x.selectedIndex = ${at})`, none: () => "x.selectedIndex = -1", last: () => "x.selectedIndex = x.length - 1",
  on: at => `x.options[${at}]?.hidden === false && (x.options[${at}].selected = true)`, off: at => `x.options[${at}] && (x.options[${at}].selected = false)`,
  add: () => `x.insertBefore(new Option("Apfel"), x.firstChild)`, addSelected: at => `x.insertBefore(new Option("Birne", "", true, true), x.children[${at}] ?? null)`,
  remove: at => `x.options[${at}]?.remove()`, disable: at => `x.options[${at}] && (x.options[${at}].disabled ^= true)`,
  blur: () => "x.blur()", scroll: at => `x.scrollTop = ${at * 20}`, reset: () => "x.form.reset()",
};

async function play(driver, { html, steps }) {
  const settle = () => driver.nextFrames(1);
  await driver.eval(`place.innerHTML = ${JSON.stringify(html)}; x = place.querySelector("select"); log.length = 0`);
  await settle();
  const states = [await driver.eval("state()")];
  for (const step of steps) {
    if (step.key !== undefined || step.type !== undefined) {
      await driver.eval("document.activeElement !== x && (x.focus(), log.length = 0); 1");
      // Without the focus a key scrolls the page, which Chromium does step by step.
      if (await driver.eval("document.activeElement !== x")) continue;
    }
    if (step.key !== undefined) await driver.press(step.key, step.with);
    else if (step.type !== undefined) for (const char of step.type) {
      await driver.press(char);
      await settle();
    }
    else if (step.script !== undefined) await driver.eval(bodies[step.script](step.at) + "; 1");
    else {
      const [left, top, height] = JSON.parse(await driver.eval("(({ x, y, height }) => JSON.stringify([x, y, height]))(x.getBoundingClientRect())"));
      // Near an edge a drag scrolls with the time.
      const inset = height > 50 ? 23 : 2;
      const at = place => [left + 8, Math.round(top + inset + place * (height - 2 * inset)) + 0.5];
      await driver.down(...at(step.press), step.with);
      // The press can scroll a row into sight, and a hand is not faster than a frame.
      await settle();
      for (const place of step.drag ?? []) await driver.move(...at(place));
      await driver.up(...at(step.drag?.at(-1) ?? step.press), step.with);
    }
    await settle();
    states.push(await driver.eval("state()"));
  }
  return states;
}

const [first, end] = (process.env.VELLIUM_LIST_BOX_SEEDS ?? "0..40").split("..").map(Number);
test("random presses, keys and scripts do to list boxes what they do in Chromium", { ...gated, timeout: 600_000 }, async () => {
  const cases = Array.from({ length: end - first }, (_, index) => makeCase(first + index));
  const [chromium, vellium] = await inBoth(page, async driver => {
    const all = [];
    for (const each of cases) all.push(await play(driver, each));
    return all;
  }, { args: ["--disable-smooth-scrolling"] });
  const wrong = [];
  cases.forEach(({ seed, html, steps }, index) => {
    const step = chromium[index].findIndex((expected, step) => vellium[index][step] !== expected);
    if (step >= 0) wrong.push(`seed ${seed}, ${html}, after ${steps.slice(0, step).map(step => JSON.stringify(step)).join(" ")}: ${vellium[index][step]} is not ${chromium[index][step]}, and was ${chromium[index][step - 1]}`);
  });
  assert.deepEqual(wrong, []);
});

test("list boxes look as in Chromium", gated, async () => {
  const options = "<option selected>One<option>Two<option disabled>Three<option disabled selected>Four<optgroup label=Group><option selected>Five</optgroup><optgroup label=Off disabled><option>Six</optgroup>";
  const boxes = [`<select multiple size=8>${options}</select>`, `<select multiple size=8 disabled>${options}</select>`, `<select size=3>${options}</select>`, `<select size=3 style="font: 20px 'Liberation Serif'; padding: 5px; border: 3px solid red; border-radius: 9px">${options}</select>`,
    `<select multiple size=6 style="direction: rtl; width: 120px">${options}</select>`, `<select multiple class=own size=8>${options}</select>`, `<select multiple></select>`, `<select multiple size=3 style="appearance: none">${options}</select>`,
    `<select multiple size=8 style="field-sizing: content">${options}<hr><option>Last</select>`, `<select multiple style="font-family: 'Liberation Serif'"></select>`];
  const html = `<!doctype html><meta charset=utf-8><style>body { font: 16px "Liberation Sans"; margin: 10px } select { margin: 6px; font: 13px "Liberation Sans" } .own option { padding: 4px 9px; background: #eef } .own option:checked { background: green; color: yellow } .own optgroup { color: purple }</style>
    <body>${boxes.join("")}<div style="background: #222; color-scheme: dark">${boxes.join("")}</div>`;
  const places = `JSON.stringify([...document.querySelectorAll("select, select *")].map(element => { const { x, y, width, height } = element.getBoundingClientRect(); return [element.localName, x, y, width, height]; }))`;
  const [chromium, vellium] = await inBoth(html, async driver => {
    const views = [];
    for (const focus of [0, boxes.length, 5]) {
      await driver.eval(`document.querySelectorAll("select")[${focus}].focus(); 1`);
      await driver.press("ArrowDown", { ctrl: true });
      await driver.waitForIdle(3);
      views.push({ places: JSON.parse(await driver.eval(places)), png: PNG.sync.read(Buffer.from(await driver.screenshot())) });
    }
    return views;
  }, { width: 900, height: 700 });
  chromium.forEach(({ places, png }, view) => {
    places.forEach((place, index) => place.forEach((expected, side) => {
      const actual = vellium[view].places[index][side];
      assert.ok(side === 0 ? actual === expected : Math.abs(actual - expected) <= 0.1, `${place} is ${vellium[view].places[index]}`);
    }));
    const other = vellium[view].png;
    assert.deepEqual([other.width, other.height], [png.width, png.height]);
    if (process.env.VELLIUM_LIST_BOX_PICTURES) for (const [name, image] of [["chromium", png], ["vellium", other]]) fs.writeFileSync(`${process.env.VELLIUM_LIST_BOX_PICTURES}/${name}-${view}.png`, PNG.sync.write(image));
    // The scrollbars differ, as does the edge of a letter here and there.
    let box;
    places.forEach(([name, x, y, width, height], index) => {
      if (name === "select") box = [x, y, x + width, y + height];
      if (name !== "option") return;
      let [far, all] = [0, 0];
      for (let row = Math.max(Math.ceil(y), Math.ceil(box[1]) + 6); row < Math.min(y + height, box[3] - 6) - 1; row++) {
        for (let column = Math.ceil(x); column < x + width - 1; column++, all++) {
          const at = (row * png.width + column) * 4;
          if ([0, 1, 2].some(channel => Math.abs(png.data[at + channel] - other.data[at + channel]) > 64)) far++;
        }
      }
      assert.ok(far <= all * 0.05, `${far} of ${all} pixels of row ${index} differ in view ${view}`);
    });
  });
});

test("a drag over a list box tells the page when and where Chromium does", gated, async () => {
  const [chromium, vellium] = await inBoth(page, async driver => {
    const states = [];
    for (const attributes of ["multiple size=5", "size=5", "multiple size=5 disabled"]) {
      for (const [count, ...points] of [[5, 0, 2], [5, 0, 3, "beside"], [5, 2, 4], [5, 0, "blur", 3], [40, 1, 3, "below"], [5, "beside", 1]]) {
        await driver.eval(`place.innerHTML = "<select ${attributes}>" + Array.from({ length: ${count} }, (_, index) => "<option" + (index === 2 ? " disabled" : "") + ">Item " + index).join("") + "</select>"; x = place.firstChild; log.length = 0; 1`);
        await driver.waitForIdle(2);
        const at = point => point === "beside" ? [300, 60] : point === "below" ? [40, 130] : [40, 40 + 17 * point];
        let last = at(points[0]);
        await driver.down(...last);
        await driver.nextFrames(1);
        for (const point of points.slice(1)) {
          if (point === "blur") await driver.eval("x.blur()");
          else await driver.move(...last = at(point));
        }
        if (points.includes("below")) await sleep(800);
        await driver.up(...last);
        await driver.waitForIdle(2);
        states.push(`${attributes}, ${points}: ${await driver.eval("state()")}`);
      }
    }
    return states;
  });
  assert.deepEqual(vellium, chromium);
});

test("a screen reader hears of the option that the keys are on, and selects others", gated, async () => {
  await inVellium(page, async driver => {
    await driver.eval(`place.innerHTML = "<select multiple aria-label=Sizes><option>One<option>Two<option disabled>Off<option>Four</select>"; x = place.firstChild; x.focus(); 1`);
    const heard = async () => {
      const { nodes, focus } = await driver.accessibilityTree();
      const list = nodes.find(node => node.id === focus);
      return { list, active: nodes.find(node => node.id === list.activeDescendant)?.name, selected: nodes.filter(node => node.selected === true).map(node => node.name) };
    };
    let { list, active, selected } = await heard();
    assert.deepEqual([list.role, list.name, active, selected], ["ListBox", "Sizes", undefined, []]);
    await driver.press("ArrowDown");
    ({ active, selected } = await heard());
    assert.deepEqual([active, selected], ["One", ["One"]]);
    await driver.press("ArrowDown", { ctrl: true });
    ({ active, selected } = await heard());
    assert.deepEqual([active, selected], ["Two", ["One"]]);
  });
});
