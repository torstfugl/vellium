// SPDX-License-Identifier: MIT
// Date, time, color and file inputs against Chromium: the size of the closed
// control, what random keys do to its fields and its picker, and what its
// popup does with the pointer.
//
// `VELLIUM_DATE_SEEDS=100..200` runs other seeds than the usual few.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import { createRequire } from "node:module";
import path from "node:path";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { gated, inBoth, inVellium } from "./same-page.mjs";
import { CountingDriver } from "./work-counts.mjs";

const types = ["date", "time", "month", "week", "datetime-local"];
const values = {
  date: "2024-05-06", time: "13:45", month: "2024-09", week: "2024-W05", "datetime-local": "2024-05-06T13:45", color: "#ff8000", file: "",
};
const styles = [
  "",
  "input{width:220px;height:36px;padding:6px 12px;border:1px solid #888;border-radius:6px;font:14px 'Liberation Sans'}",
  "input{box-sizing:border-box;padding:.5rem;width:100%;border:0}body{width:300px}",
  `::-webkit-datetime-edit{padding:4px}::-webkit-datetime-edit-month-field{padding:0 6px}::-webkit-calendar-picker-indicator{margin:3px}
   ::-webkit-color-swatch-wrapper{padding:0}::file-selector-button{border:0;padding:8px 12px;margin-right:12px}`,
];

test("closed controls have the size and the place on their line that Chromium gives them", gated, async () => {
  const html = `<!doctype html><meta charset=utf-8><style>body{margin:10px;font:16px "Liberation Sans"}</style><style id=look></style>` +
    Object.entries(values).map(([type, value]) => `<div>x<input type=${type}>y</div><div>x<input type=${type} value="${value}">y</div>`).join("");
  const [chromium, vellium] = await inBoth(html, async driver => {
    const all = [];
    for (const style of styles) {
      await driver.eval(`document.getElementById("look").textContent = ${JSON.stringify(style)}; 1`);
      await driver.waitForIdle(3);
      all.push(JSON.parse(await driver.eval(`JSON.stringify([...document.querySelectorAll("input")].map(input => {
        const box = input.getBoundingClientRect(), line = input.parentNode.getBoundingClientRect();
        return [input.type, box.x, box.y - line.y, box.width, box.height, line.height];
      }))`)));
    }
    return all;
  });
  chromium.forEach((boxes, style) => boxes.forEach((box, index) => box.forEach((expected, side) => {
    const actual = vellium[style][index][side];
    if (side === 0) return assert.equal(actual, expected);
    // Chromium rounds the width of the fields up.
    const near = Math.abs(actual - expected) <= (side === 3 ? 1 : 0.1);
    assert.ok(near, `style ${style}: ${box} is ${vellium[style][index]}`);
  })));
});

test("CSS.supports tells of the parts that author styles reach", gated, async () => {
  const parts = ["-webkit-slider-thumb", "file-selector-button", "-webkit-file-upload-button", "-webkit-calendar-picker-indicator", "-webkit-datetime-edit",
    "-webkit-datetime-edit-fields-wrapper", "-webkit-datetime-edit-text", ...["year", "month", "week", "day", "hour", "minute", "second", "millisecond", "ampm"]
      .map(name => `-webkit-datetime-edit-${name}-field`), "-webkit-color-swatch", "-webkit-color-swatch-wrapper", "-webkit-datetime-edit-made-up"];
  const [chromium, vellium] = await inBoth("<!doctype html><body>", driver =>
    driver.eval(`${JSON.stringify(parts)}.filter(part => CSS.supports("selector(::" + part + ")")).join()`));
  assert.equal(vellium, chromium);
});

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

const two = number => String(number).padStart(2, "0");
/** An input, keys that go to it, and a value that a script writes now and then. */
function makeCase(seed) {
  const next = random(seed);
  const pick = all => all[next(all.length)];
  const type = pick(types);
  const near = next(2) === 1;
  const year = () => pick([2023, 2024, 2024, 2024, 2025]);
  const month = () => two(near ? pick([5, 5, 6]) : 1 + next(12));
  const day = () => two(near ? 10 + next(4) : 1 + next(28));
  const time = () => `${two(near ? pick([9, 9, 10, 13]) : next(24))}:${two(near ? pick([0, 15, 30]) : next(60))}` + (next(8) ? "" : ":" + two(next(60)));
  const value = () => ({
    date: () => `${year()}-${month()}-${day()}`, time, month: () => `${year()}-${month()}`,
    week: () => `${year()}-W${two(near ? 10 + next(3) : 1 + next(52))}`, "datetime-local": () => `${year()}-${month()}-${day()}T${time()}`,
  })[type]();
  const clocked = type.includes("time");
  const attributes = [next(3) && `value="${value()}"`, !next(3) && `min="${value()}"`, !next(3) && `max="${value()}"`,
    !next(3) && `step="${pick(clocked ? ["1", "0.5", "30", "900", "3600", "7200", "60", "any", "600", "5400", "90"] : ["1", "2", "3", "7", "any"])}"`,
    !next(8) && "required", !next(14) && "readonly"].filter(Boolean);
  const keys = Array.from({ length: 14 }, () => pick(["ArrowUp", "ArrowUp", "ArrowDown", "ArrowDown", "ArrowLeft", "ArrowRight", "ArrowRight", "Backspace",
    "Delete", "Tab", "Shift+Tab", ..."01234567890121", "a", "p", "m", "j", ...next(6) ? [] : ["min", "value", "empty", "reset", "type"]]));
  return { seed, html: `<input type=${type} ${attributes.join(" ")}>`, type, keys, written: value() };
}

const page = `<!doctype html><body><form id=form><button type=button>a</button><span id=place></span><button type=button>b</button></form><script>
log = [];
for (const type of ["input", "change", "focus", "blur"]) document.addEventListener(type, event => log.push(type + " " + event.target.value), true);
</script>`;
const state = `(() => {
  const flags = ["badInput", "valueMissing", "rangeUnderflow", "rangeOverflow", "stepMismatch"].filter(flag => x.validity[flag]);
  return [x.value, document.activeElement === x, flags, x.matches(":invalid"), log.splice(0)].join("|");
})()`;
const [first, end] = (process.env.VELLIUM_DATE_SEEDS ?? "0..30").split("..").map(Number);
const cases = Array.from({ length: end - first }, (_, index) => makeCase(first + index));

async function play(driver, { html, type, keys, written }) {
  const steps = [];
  await driver.eval(`place.innerHTML = ${JSON.stringify(html)}; x = place.firstChild; x.focus(); log.length = 0`);
  const script = {
    min: `x.min = "${written}"`, value: `x.value = "${written}"`, empty: `x.value = ""`, reset: "form.reset()", type: `x.type = "text"; x.type = "${type}"`,
  };
  for (const key of keys) {
    if (script[key] !== undefined) await driver.eval(script[key] + "; 1");
    else await driver.press(key.replace("Shift+", ""), key.startsWith("Shift+") ? { shift: true } : {});
    steps.push(await driver.eval(state));
    await driver.eval("document.activeElement !== x && (x.focus(), log.length = 0); 1");
  }
  return steps;
}

test("random keys leave the values and the events in date inputs that Chromium has", { ...gated, timeout: 300_000 }, async () => {
  const run = async driver => {
    const all = [];
    for (const each of cases) all.push(await play(driver, each));
    return all;
  };
  const [chromium, vellium] = await inBoth(page, run);
  cases.forEach(({ seed, html, keys }, index) => chromium[index].forEach((expected, step) =>
    assert.equal(vellium[index][step], expected, `seed ${seed}, ${html}, after ${keys.slice(0, step + 1).join(" ")}`)));
});

/** Each opens the picker, and has only keys whose effect does not go by the time of day. */
const picked = [
  ["<input type=date value=2024-05-15>", "ArrowRight ArrowDown PageDown PageUp Home Home End End ArrowUp Enter"],
  ["<input type=date value=2024-05-15>", "ArrowLeft Escape Escape"],
  ["<input type=date value=2024-05-12 min=2024-05-10 max=2024-06-05>", "ArrowLeft ArrowLeft ArrowLeft ArrowUp PageDown End ArrowDown Enter"],
  ["<input type=date value=2024-05-12 step=3>", "ArrowRight ArrowDown PageDown Enter"],
  ["<input type=month value=2024-05>", "ArrowRight ArrowDown PageDown Home Home End ArrowUp Enter"],
  ["<input type=week value=2024-W10>", "PageDown PageDown ArrowLeft Home End End PageUp Enter"],
  ["<input type=time value=13:30>", "ArrowDown ArrowUp ArrowUp ArrowRight ArrowDown Home End ArrowRight ArrowDown Escape Escape"],
  ["<input type=time value=10:15 step=900>", "ArrowRight ArrowDown ArrowDown ArrowDown ArrowRight ArrowDown Enter"],
  ["<input type=datetime-local value=2024-05-06T10:11>", "ArrowRight ArrowDown Home Enter"],
];
test("the keys in a picker do what they do in Chromium", { ...gated, timeout: 180_000 }, async () => {
  const [chromium, vellium] = await inBoth(page, async driver => {
    // The popup of Chromium is a page of its own, which takes a moment.
    const settle = () => driver instanceof ChromiumDriver ? sleep(200) : undefined;
    const all = [];
    for (const [html, keys] of picked) {
      await driver.eval(`place.innerHTML = ${JSON.stringify(html)}; x = place.firstChild; x.focus(); log.length = 0`);
      const steps = [];
      for (const key of [" ", ...keys.split(" ")]) {
        await driver.press(key);
        await settle();
        steps.push(await driver.eval(state));
      }
      all.push(steps);
    }
    return all;
  });
  picked.forEach(([html, keys], index) => chromium[index].forEach((expected, step) =>
    assert.equal(vellium[index][step], expected, `${html}, after ${keys.split(" ").slice(0, step).join(" ")}`)));
});

/** What unmodified React does with an input that is controlled, one that takes no change, and one that is not controlled. */
const reactPage = () => {
  const require = createRequire(import.meta.url);
  const { buildSync } = createRequire(require.resolve("vite"))("esbuild");
  const contents = `
    import { createElement as h, useState } from "react";
    import { createRoot } from "react-dom/client";
    import { flushSync } from "react-dom";
    window.log = [];
    const types = ${JSON.stringify(values)};
    function Field({ type, first }) {
      const [value, setValue] = useState(first);
      const onChange = event => { log.push(type + " " + event.target.value); setValue(event.target.value); };
      const fixed = event => { log.push("fixed " + event.target.value); };
      return h("p", null, h("input", { type, value, onChange, id: type, required: true }), h("output", { id: type + "-state" }, value),
        h("input", { type, value: first, onChange: fixed, id: type + "-fixed" }), h("input", { type, defaultValue: first, onChange, id: type + "-free" }));
    }
    flushSync(() => createRoot(document.getElementById("root")).render(Object.entries(types).filter(([type]) => type !== "file")
      .map(([type, first]) => h(Field, { key: type, type, first }))));
  `;
  const { outputFiles } = buildSync({
    stdin: { contents, resolveDir: path.dirname(require.resolve("react-dom/package.json")) },
    bundle: true, format: "iife", minify: true, write: false, define: { "process.env.NODE_ENV": '"production"' },
  });
  return `<!doctype html><meta charset=utf-8><div id=root></div><script>${outputFiles[0].text.replaceAll("</script", "<\\/script")}</script>`;
};
test("inputs of react get and keep their values as in Chromium", gated, async () => {
  const [chromium, vellium] = await inBoth(reactPage(), async driver => {
    const steps = [];
    for (const type of types) {
      for (const kind of ["", "-fixed", "-free"]) {
        await driver.eval(`document.getElementById("${type + kind}").focus()`);
        for (const key of ["ArrowUp", "ArrowRight", "ArrowDown", "Backspace", "1", "ArrowRight", "2"]) {
          await driver.press(key);
          steps.push(await driver.eval(`[${JSON.stringify(type + kind + " " + key)}, document.getElementById("${type + kind}").value,
            document.getElementById("${type}-state").textContent, log.splice(0)].join("|")`));
        }
      }
    }
    return steps;
  });
  assert.deepEqual(vellium, chromium);
});

test("a screen reader finds the names, values and fields that Chromium gives", gated, async () => {
  const html = `<!doctype html><body><label for=a>Day</label><input type=date id=a value=2024-05-06><input type=time id=b aria-label=When>
    <input type=month id=c value=2024-05 disabled><input type=color id=d value=#ff8000 title=Paint><input type=file id=e><input type=file multiple id=f aria-label=Up>`;
  // Chromium gives a field the label of its input as well, twice, which says nothing.
  const roles = { Date: "DateInput", InputTime: "TimeInput", DateTime: "DateTimeInput", ColorWell: "ColorWell", spinbutton: "SpinButton", button: "Button" };
  const [chromium, vellium] = await inBoth(html, async driver => {
    await driver.eval("document.getElementById('a').focus()");
    if (driver instanceof ChromiumDriver) {
      const session = await driver._page.context().newCDPSession(driver._page);
      const { nodes } = await session.send("Accessibility.getFullAXTree");
      const of = (node, name) => node.properties?.find(property => property.name === name)?.value.value;
      return nodes.filter(node => !node.ignored && roles[node.role.value] !== undefined).map(node => {
        const role = roles[node.role.value];
        const words = node.name?.value ?? "";
        const half = words.slice(0, words.length / 2);
        const value = role === "SpinButton" ? String(node.value?.value || "") : node.value?.value ?? "";
        return [role, words === `${half} ${half}` || words === half + " " + half.trim() ? half : words, value, of(node, "disabled") === true, of(node, "focused") === true].join("|");
      }).sort();
    }
    const tree = await driver.accessibilityTree();
    return tree.nodes.filter(node => Object.values(roles).includes(node.role)).map(node => {
      const value = node.role === "SpinButton" ? String(node.numericValue ?? "") : node.value ?? "";
      return [node.role, node.label ?? node.name ?? "", value, node.disabled, tree.focus === node.id].join("|");
    }).sort();
  });
  assert.deepEqual(vellium, chromium);
});

test("a screen reader follows the focus from field to field", gated, async () => {
  await inVellium("<!doctype html><body><input type=date value=2024-05-06>", async driver => {
    await driver.eval("document.querySelector('input').focus()");
    const names = [];
    for (const key of [null, "ArrowRight", "7", "ArrowLeft", "Tab"]) {
      if (key !== null) await driver.press(key);
      const { nodes, focus } = await driver.accessibilityTree();
      names.push(nodes.find(node => node.id === focus).name);
    }
    assert.deepEqual(names, ["Month", "Day", "Year", "Day", "Year"]);
  });
});

const popup = `(() => { const { x: left, y: top, width, height } = x.getBoundingClientRect(); return [left, top, width, height].join(); })()`;
test("a popup takes the pointer from the page until a press beside it", gated, async () => {
  await inVellium(page, async driver => {
    const open = async html => {
      await driver.eval(`place.innerHTML = ${JSON.stringify(html)}; x = place.firstChild; 1`);
      await driver.waitForIdle(3);
      const [left, top, width, height] = (await driver.eval(popup)).split(",").map(Number);
      await driver.click({ x: html.includes("color") ? left + 20 : left + width - 10, y: top + height / 2 });
      await driver.eval("log.length = 0");
      return (x, y) => ({ x: left + x, y: top + height + y });
    };
    const result = () => driver.eval(`x.value + "|" + log.splice(0).join()`);
    await driver.eval(`for (const type of ["mousedown", "mouseup", "click", "mousemove", "keydown", "wheel"]) document.addEventListener(type, () => log.push(type), true); 1`);

    let at = await open("<input type=date value=2024-05-15>");
    // The third day of the first row, which is still April.
    await driver.click(at(81, 89));
    assert.equal(await result(), "2024-04-30|input 2024-04-30,change 2024-04-30");
    at = await open("<input type=date value=2024-05-15>");
    await driver.click(at(40, 260));
    assert.equal(await result(), "|input ,change ");

    at = await open("<input type=time value=13:30>");
    await driver.click(at(30, 58));
    assert.equal(await result(), "14:30|input 14:30");
    await driver.press("Enter");
    assert.equal(await result(), "14:30|change 14:30");

    at = await open("<input type=color value=#ff8000>");
    await driver.click(at(117, 70));
    assert.equal(await result(), "#806040|input #806040");
    await driver.click(at(1, 137));
    assert.equal(await result(), "#040404|input #040404");
    await driver.press("Escape");
    assert.equal(await result(), "#ff8000|input #ff8000");
    await driver.click(at(400, 100));
    assert.match(await result(), /^#ff8000\|.*mousedown.*blur.*mouseup/);
  });
});

test("a file input takes files from the dialog and from a drop", gated, async () => {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "file-input-"));
  const [one, two] = ["one.txt", "two.txt"].map(name => path.join(work, name));
  for (const file of [one, two]) fs.writeFileSync(file, path.basename(file));
  try {
    await inVellium(page, async driver => {
      const has = async (expected, message) => {
        for (let tries = 0; tries < 100 && await driver.eval("[...x.files].map(file => file.name).join()") !== expected; tries++) await sleep(20);
        assert.equal(await driver.eval("[...x.files].map(file => file.name).join() + '|' + log.splice(0).filter(each => !/focus|blur/.test(each)).join()"), message);
      };
      await driver.eval(`place.innerHTML = "<input type=file>"; x = place.firstChild; 1`);
      await driver.waitForIdle(3);
      const [left, top, width, height] = (await driver.eval(popup)).split(",").map(Number);
      await driver.request("fileDialog.queue", { kind: "open", path: one });
      await driver.click({ x: left + 10, y: top + height / 2 });
      await has("one.txt", "one.txt|input C:\\fakepath\\one.txt,change C:\\fakepath\\one.txt");
      // As in Chromium, an input for one file refuses two.
      await driver.dropFiles(left + width - 10, top + height / 2, [two, one]);
      await has("one.txt", "one.txt|");
      await driver.dropFiles(left + width - 10, top + height / 2, [two]);
      await has("two.txt", "two.txt|input C:\\fakepath\\two.txt,change C:\\fakepath\\two.txt");
      await driver.eval("x.multiple = true");
      await driver.dropFiles(left + width - 10, top + height / 2, [two, one]);
      await has("two.txt,one.txt", "two.txt,one.txt|input C:\\fakepath\\two.txt,change C:\\fakepath\\two.txt");
      const named = (await driver.accessibilityTree()).nodes.find(node => node.role === "Button" && node.value === "2 files");
      assert.ok(named, "the input says how many files it has");
    });
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
});

test("a date input in a long page costs what it does in a short one", gated, async () => {
  const work = await Promise.all([200, 2000].map(count => inVellium("<!doctype html><body>", async plain => {
    const driver = new CountingDriver(plain);
    await plain.eval(`document.body.innerHTML = "<p>Some words</p>".repeat(${count}); 1`);
    await driver.settle();
    const steps = {
      add: driver => driver.eval(`x = document.createElement("input"); x.type = "date"; document.querySelectorAll("p")[2].append(x)`),
      focus: driver => driver.eval("x.focus()"),
      digit: driver => driver.press("5"),
      step: driver => driver.press("ArrowUp"),
      open: driver => driver.press(" "),
      close: driver => driver.press("Escape"),
    };
    const done = {};
    for (const [name, step] of Object.entries(steps)) {
      const { restyled, laidOut, shaped } = await driver.count(step);
      done[name] = { restyled, laidOut, shaped };
    }
    return done;
  }, { env: { VELLIUM_ENGINE_TIMINGS: "1" } })));
  // Closing it lays the long list out as closing any popover does.
  for (const [name, { restyled, laidOut, shaped }] of Object.entries(work[1])) {
    const small = work[0][name];
    assert.ok(restyled <= small.restyled + 2 && (name === "close" || laidOut <= small.laidOut + 6) && shaped <= small.shaped + 2, `${name}: ${JSON.stringify([small, work[1][name]])}`);
  }
});
