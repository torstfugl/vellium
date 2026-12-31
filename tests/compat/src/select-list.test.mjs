// SPDX-License-Identifier: MIT
// Selects and their lists against Chromium: what random keys do to the value, the
// list and the events, and what a list in Vellium does with the pointer.
//
// `VELLIUM_SELECT_SEEDS=100..200` runs other seeds than the usual few.

import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { gated, inBoth, inVellium } from "./same-page.mjs";
import { CountingDriver } from "./work-counts.mjs";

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

const words = ["Apple", "apricot", "Banana", "berry", "Cherry", "a b", "ab", "b  a", "aa", "Äpfel", "bb", "1", "12", "", "New York", "new age"];
/** A select, and keys that go to it or scripts that change it. */
function makeCase(seed) {
  const next = random(seed);
  const pick = all => all[next(all.length)];
  const maybe = (one, text) => next(one) ? "" : text;
  const plain = next(3) === 0;
  const option = () => `<option${plain ? "" : maybe(6, " disabled") + maybe(12, " hidden") + maybe(12, " style='display:none'") + maybe(9, ` label="${pick(words)}"`)}${maybe(12, " selected")}>${pick(words)}</option>`;
  const options = count => Array.from({ length: count }, option).join(plain ? "" : maybe(3, "<hr>"));
  let html = "";
  for (let part = 1 + next(4); part > 0; part--) {
    const own = options(next(8) + (next(6) ? 0 : 25));
    html += plain || next(3) ? own : `<optgroup label=${pick(["G", "a"])}${maybe(6, " disabled")}${maybe(12, " hidden")}>${own}</optgroup>`;
  }
  // What is typed goes on for a second, which is not the same time in both. So a pause comes before more of it.
  let typed = 0;
  const typing = () => typed++ < 2 ? [...typed > 1 ? ["pause"] : [], ...Array.from({ length: 1 + next(3) }, () => pick([..."aabbnc1 2"]))] : [];
  const keys = Array.from({ length: 14 }, () => next(5) ? pick(["Enter", "Enter", "F4", "Alt+ArrowDown", "Alt+ArrowUp", "Escape", "Escape", "Tab", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowUp",
    "ArrowUp", "ArrowLeft", "ArrowRight", "PageDown", "PageUp", "Home", "End", "Shift+ArrowDown", "Control+ArrowDown", ...next(4) ? [] : ["value", "none", "add", "remove", "disable"]]) : typing()).flat();
  return { seed, html: `<select>${html}</select>`, keys, at: next(6) };
}

const page = `<!doctype html><body><span id=place></span><button>b</button><script>
log = [];
for (const type of ["input", "change", "focus", "blur", "click", "keydown", "keypress"]) document.addEventListener(type, event =>
  /^(Alt|Shift|Control)$/.test(event.key) || log.push(type + (event.key ? " " + event.key : "")), true);
</script>`;
const state = `[x.selectedIndex, x.value, x.matches(":open"), document.activeElement === x, log.splice(0).join()].join("|")`;
const [first, end] = (process.env.VELLIUM_SELECT_SEEDS ?? "0..40").split("..").map(Number);
const cases = Array.from({ length: end - first }, (_, index) => makeCase(first + index));

async function play(driver, { html, keys, at }) {
  // The popup of Chromium is a page of its own, which takes a moment.
  const settle = () => driver instanceof ChromiumDriver ? sleep(60) : undefined;
  const steps = [];
  await driver.eval(`place.innerHTML = ${JSON.stringify(html)}; x = place.firstChild; x.focus(); log.length = 0`);
  const script = {
    value: `x.selectedIndex = ${at}`, none: "x.selectedIndex = -1", add: `x.insertBefore(new Option("Apfel"), x.firstChild)`,
    remove: `x.options[${at}]?.remove()`, disable: `x.options[${at}] && (x.options[${at}].disabled = true)`,
  };
  let open = false;
  for (const key of keys) {
    if (key === "pause") {
      // The clock of a headless Vellium runs ahead with each frame, and then stands still for a while.
      const start = Number(await driver.eval("performance.now()"));
      while (Number(await driver.eval("performance.now()")) < start + 1050) await sleep(100);
    }
    else if (script[key] !== undefined) await driver.eval(script[key] + "; 1");
    else {
      const [name, modifier] = key.split("+").reverse();
      await driver.press(name, modifier === undefined ? {} : { [modifier.replace("Control", "ctrl").toLowerCase()]: true });
      if (open || /^( |Enter|F4|Alt.*)$/.test(key)) await settle();
    }
    steps.push(await driver.eval(state));
    open = steps.at(-1).split("|").at(-3) === "true";
    await driver.eval("document.activeElement !== x && (x.focus(), log.length = 0); 1");
  }
  return steps;
}

test("random keys do to selects and their lists what they do in Chromium", { ...gated, timeout: 300_000 }, async () => {
  const [chromium, vellium] = await inBoth(page, async driver => {
    const all = [];
    for (const each of cases) all.push(await play(driver, each));
    return all;
  });
  const wrong = [];
  cases.forEach(({ seed, html, keys }, index) => {
    const step = chromium[index].findIndex((expected, step) => vellium[index][step] !== expected);
    if (step >= 0) wrong.push(`seed ${seed}, ${html}, after ${keys.slice(0, step + 1).join(" ")}: ${vellium[index][step]} is not ${chromium[index][step]}`);
  });
  assert.deepEqual(wrong, []);
});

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

/** The rows of the open list, by what a screen reader hears, and the one that is marked. */
const heard = async driver => {
  const { nodes, focus } = await driver.accessibilityTree();
  const control = nodes.find(node => node.id === focus);
  return { control, marked: nodes.find(node => node.id === control.activeDescendant), nodes };
};
const watched = `<!doctype html><body style="margin:20px"><p id=place></p><button id=other style="position:absolute;left:300px;top:20px">b</button><div style="height:2000px"></div><script>
log = [];
for (const type of ["input", "change", "blur", "pointerdown", "mousedown", "pointerup", "mouseup", "click", "wheel"]) addEventListener(type, event =>
  log.push(type + " " + (event.target.id || event.target.localName) + (event.type === "click" ? " " + [event.button, event.detail] : "")), true);
</script>`;
const eight = Array.from({ length: 8 }, (_, index) => `<option${index === 4 ? " disabled" : ""}>I${index}</option>`).join("");

/** What happens after the list of a select opened, by the pointer or by the keys, which went one option down. What is expected is what Chromium does with a real pointer in a window. */
const endings = {
  "a press beside it": [({ driver }) => driver.click({ x: 400, y: 300 }), "I1|false|pointerup div,mouseup div,click body 0,1", "I2|false|input x,change x,pointerup div,mouseup div"],
  "a press on another control": [({ driver, box }) => driver.click({ x: box.other[0] + 5, y: box.other[1] + 5 }), "I1|false|pointerup other,mouseup other,click body 0,1", null],
  "a press on the select": [({ driver, box }) => driver.click({ x: box.x + 5, y: box.y + 5 }), "I1|false|pointerup x,mouseup x,click x 0,1", null],
  "a press on an option": [({ driver, row }) => driver.click(row(6)), "I6|false|input x,change x,pointerup x,mouseup x,click x -1,0", "I6|false|input x,change x,pointerup x,mouseup x,click x -1,0"],
  "a press on a disabled option": [({ driver, row }) => driver.click(row(4)), "I1|true|", "I1|true|"],
  "a press that goes to another option": [async ({ driver, row }) => { await driver.down(row(5).x, row(5).y); await driver.up(row(6).x, row(6).y); }, "I6|false|input x,change x,pointerup x,mouseup x,click x -1,0", null],
  "the wheel beside it": [({ driver }) => driver.wheel(400, 300, 0, 40), "I1|false|", "I2|false|input x,change x"],
  "a small scroll": [({ driver }) => driver.eval("scrollTo(0, 10)"), "I1|true|", "I1|true|"],
  "a scroll that takes the select away": [({ driver }) => driver.eval("scrollTo(0, 500)"), "I1|false|", "I2|false|input x,change x"],
  "Escape": [({ driver }) => driver.press("Escape"), "I1|false|", "I2|false|input x,change x"],
  "Tab": [({ driver }) => driver.press("Tab"), "I3|false|input x,change x,click x -1,0", "I3|false|input x,change x,click x -1,0"],
  "the focus going": [({ driver }) => driver.eval("other.focus()"), "I1|false|blur x", "I2|false|input x,change x,blur x"],
  "disabled": [({ driver }) => driver.eval("x.disabled = true"), "I1|false|blur x", "I2|false|input x,change x,blur x"],
  "a list box": [({ driver }) => driver.eval("x.size = 4"), "I1|false|", "I1|false|"],
  "display none": [({ driver }) => driver.eval("x.style.display = 'none'"), "I1|false|blur x", "I1|false|blur x"],
  "another value": [({ driver }) => driver.eval("x.value = 'I6'"), "I6|true|", "I6|true|"],
  "no options": [({ driver }) => driver.eval("x.length = 0"), "|true|", "|true|"],
};
test("a list closes and chooses as in Chromium", { ...gated, timeout: 120_000 }, async () => {
  await inVellium(watched, async driver => {
    for (const [name, [end, byPointer, byKeys]] of Object.entries(endings)) {
      for (const [keys, expected] of [[false, byPointer], [true, byKeys]]) {
        if (expected === null) continue;
        await driver.eval(`place.innerHTML = "<select id=x>${eight.replaceAll('"', "")}</select>"; scrollTo(0, 0); x.selectedIndex = 1; x.focus(); 1`);
        await driver.waitForIdle(2);
        const box = JSON.parse(await driver.eval(`JSON.stringify((({ x, y, width, height }, other) => ({ x, y, width, height, other: [other.x, other.y] }))(x.getBoundingClientRect(), other.getBoundingClientRect()))`));
        const row = index => ({ x: box.x + 10, y: box.y + box.height + 13 + 24 * index });
        if (keys) for (const key of [" ", "ArrowDown"]) await driver.press(key);
        else await driver.click({ x: box.x + 5, y: box.y + 5 });
        await driver.move(row(3).x, row(3).y);
        await driver.eval("log.length = 0");
        await end({ driver, box, row });
        await driver.waitForIdle(3);
        assert.equal(await driver.eval(`[x.value, x.matches(":open"), log.splice(0).join()].join("|")`), expected, `${name}, ${keys ? "after keys" : "after a press"}`);
        await driver.press("Escape");
      }
    }
  });
});

test("a list is over dialogs and popovers and in its frame, whatever the page styles", gated, async () => {
  const options = "<option>I0<option>I1<option>I2";
  const html = `<!doctype html><style>* { font-size: 20px; margin: 5px } div, vellium-overlay { display: none !important }</style><body><dialog id=dialog><select id=a>${options}</select></dialog>
    <section id=panel popover><select id=b>${options}</select></section><iframe id=frame srcdoc="<select id=c>${options}</select>"></iframe>`;
  await inVellium(html, async driver => {
    const choose = async (element, frame = "[0, 0]") => {
      await driver.waitForIdle(3);
      const at = async () => JSON.parse(await driver.eval(`(({ x, y, height }, [left, top]) => JSON.stringify([x + left, y + top, height]))(${element}.getBoundingClientRect(), ${frame})`));
      const [x, y, height] = await at();
      await driver.click({ x: x + 8, y: y + height / 2 });
      assert.equal(await driver.eval(`${element}.matches(":open")`), true, element);
      await driver.press("Escape");
      await driver.click({ x: x + 8, y: y + height / 2 });
      await driver.waitForIdle(2);
      await driver.click({ x: x + 12, y: y + height + 45 });
      assert.equal(await driver.eval(`${element}.value`), "I1", element);
    };
    await driver.eval("dialog.showModal()");
    await choose("a");
    assert.equal(await driver.eval("dialog.open"), true);
    await driver.eval("dialog.close(); panel.showPopover()");
    await choose("b");
    assert.equal(await driver.eval(`panel.matches(":popover-open")`), true);
    await driver.eval("panel.hidePopover()");
    await choose("frame.contentDocument.getElementById('c')", "(box => [box.x + frame.clientLeft, box.y + frame.clientTop])(frame.getBoundingClientRect())");
  });
});

test("a press, a drag and a release choose at once", gated, async () => {
  await inVellium(watched, async driver => {
    await driver.eval(`place.innerHTML = "<select id=x>${eight.replaceAll('"', "")}</select>"; 1`);
    await driver.waitForIdle(2);
    const [x, y, , height] = (await driver.eval("(({ x, y, width, height }) => [x, y, width, height].join())(x.getBoundingClientRect())")).split(",").map(Number);
    await driver.eval("log.length = 0");
    await driver.down(x + 5, y + 5);
    await driver.move(x + 5, y + height + 30);
    await driver.up(x + 5, y + height + 13 + 48);
    assert.equal(await driver.eval(`x.value + x.matches(":open") + x.matches(":active") + log.splice(0).join()`),
      "I2falsefalsepointerdown x,mousedown x,input x,change x,pointerup x,mouseup x,click x -1,0");
    // The next press starts anew.
    await driver.click({ x: 400, y: 300 });
    assert.equal(await driver.eval("log.splice(0).join()"), "pointerdown div,mousedown div,blur x,pointerup div,mouseup div,click div 0,1");
  });
});

test("a list of thousands opens, scrolls and is typed in like a short one", { ...gated, timeout: 120_000 }, async () => {
  const work = [];
  for (const count of [200, 10_000]) {
    await inVellium(watched, async plain => {
      const driver = new CountingDriver(plain);
      await plain.eval(`place.innerHTML = "<select id=x>" + Array.from({ length: ${count} }, (_, index) => "<option>Row " + index + "</option>").join("") + "</select>"; x.focus(); 1`);
      await driver.settle();
      const steps = {
        open: driver => driver.press(" "), down: driver => driver.press("ArrowDown"), page: driver => driver.press("PageDown"), end: driver => driver.press("End"), close: driver => driver.press("Enter"),
      };
      const counts = {};
      for (const [name, step] of Object.entries(steps)) counts[name] = await driver.count(step);
      work.push(counts);
      assert.equal(await plain.eval("x.selectedIndex"), count - 1);
      await plain.press(" ");
      const { marked } = await heard(plain);
      assert.equal(marked.name, `Row ${count - 1}`);
      await plain.press("Home");
      await plain.press("Enter");
      assert.equal(await plain.eval("x.value"), "Row 0");
    });
  }
  const [short, long] = work;
  for (const step of Object.keys(short)) for (const [name, count] of Object.entries(short[step])) {
    assert.ok(long[step][name] <= count * 1.5 + 40, `${step}: ${name} is ${long[step][name]} and not ${count}`);
  }
});

test("a screen reader follows the list and chooses in it", gated, async () => {
  await inVellium(watched, async driver => {
    await driver.eval(`place.innerHTML = "<label for=x>Size</label><select id=x><optgroup label=G><option>One<option>Two</optgroup><option disabled>Off<option>Three</select>"; x.focus(); 1`);
    let { control, marked, nodes } = await heard(driver);
    assert.deepEqual([control.role, control.name, control.value, control.expanded, marked], ["ComboBox", "Size", "One", false, undefined]);
    for (const key of [" ", "ArrowDown"]) await driver.press(key);
    ({ control, marked, nodes } = await heard(driver));
    assert.deepEqual([control.expanded, marked.role, marked.name, control.value], [true, "ListBoxOption", "Two", "One"]);
    // The rows on the screen are not there a second time.
    assert.equal(nodes.filter(node => node.name === "Three").length, 1);
    await driver.press("ArrowDown");
    assert.equal((await heard(driver)).marked.name, "Three");
    await driver.press("Enter");
    ({ control, marked } = await heard(driver));
    assert.deepEqual([control.expanded, control.value, marked], [false, "Three", undefined]);
  });
});

test("suggestions follow what is typed and go to the field", gated, async () => {
  await inVellium(watched, async driver => {
    await driver.eval(`place.innerHTML = "<input id=x list=l><datalist id=l><option value=apple><option value=banana label=Yellow><option>cherry<option value=apricot disabled><option value=Pineapple>text</datalist>"; x.focus(); log.length = 0; 1`);
    const state = async () => {
      await driver.waitForIdle(3);
      const { control, marked, nodes } = await heard(driver);
      return [await driver.eval("x.value"), control.expanded, nodes.filter(node => node.role === "ListBoxOption").map(node => node.name).join(), marked?.name ?? "", await driver.eval("log.splice(0).join()")].join("|");
    };
    const steps = [];
    for (const key of ["ArrowDown", "ArrowUp", "Escape", "a", "p", "ArrowDown", "ArrowDown", "Enter", "Tab"]) {
      await driver.press(key);
      steps.push(await state());
      if (key === "Tab") break;
    }
    assert.deepEqual(steps.slice(0, -1), [
      "|true|apple,banana Yellow,cherry,Pineapple text|apple|",
      "|true|apple,banana Yellow,cherry,Pineapple text|Pineapple text|",
      "|false|||",
      "a|true|apple,banana Yellow,Pineapple text||input x",
      "ap|true|apple,Pineapple text||input x",
      "ap|true|apple,Pineapple text|apple|",
      "ap|true|apple,Pineapple text|Pineapple text|",
      "Pineapple|false|||input x,change x",
    ]);
    // The choice was told already, so the focus goes without another change.
    assert.match(steps.at(-1), /blur x$/);
    assert.doesNotMatch(steps.at(-1), /change/);
  });
});

/** A page with a script that uses unmodified packages. */
function bundled(contents) {
  const require = createRequire(import.meta.url);
  const { buildSync } = createRequire(require.resolve("vite"))("esbuild");
  const { outputFiles } = buildSync({
    stdin: { contents, resolveDir: path.dirname(require.resolve("react-dom/package.json")) },
    bundle: true, format: "iife", minify: true, write: false, define: { "process.env.NODE_ENV": '"production"' },
  });
  return `<!doctype html><meta charset=utf-8><div id=root></div><script>${outputFiles[0].text.replaceAll("</script", "<\\/script")}</script>`;
}

/** What unmodified React does with a select that is controlled, one that takes no change, and one that is not controlled. */
const reactPage = () => bundled(`
  import { createElement as h, useState } from "react";
  import { createRoot } from "react-dom/client";
  import { flushSync } from "react-dom";
  import { useForm } from "react-hook-form";
  window.log = [];
  const options = ["a", "b", "c", "d"].map(value => h("option", { key: value, value }, value.toUpperCase()));
  function Registered() {
    const { register, handleSubmit, watch, formState: { dirtyFields } } = useForm({ defaultValues: { size: "b" } });
    return h("form", { id: "form", onSubmit: handleSubmit(values => { log.push("submit " + values.size); }) },
      h("select", { id: "registered", ...register("size", { onChange: event => { log.push("registered " + event.target.value); } }) }, options),
      h("output", { id: "watched" }, watch("size") + " " + dirtyFields.size), h("button", null, "Send"));
  }
  function App() {
    const [value, setValue] = useState("b");
    const [clicks, setClicks] = useState(0);
    return h("div", { onClick: () => setClicks(clicks => clicks + 1) },
      h("select", { id: "own", value, onChange: event => { log.push("own " + event.target.value); setValue(event.target.value); } }, options), h("output", { id: "state" }, value),
      h("select", { id: "fixed", value: "c", onChange: event => { log.push("fixed " + event.target.value); } }, options),
      h("select", { id: "free", defaultValue: "d", onChange: event => { log.push("free " + event.target.value); } }, options));
  }
  flushSync(() => createRoot(document.getElementById("root")).render(h("div", null, h(App), h(Registered))));
`);
test("selects of react get and keep their values as in Chromium", gated, async () => {
  const [chromium, vellium] = await inBoth(reactPage(), async driver => {
    const steps = [];
    for (const id of ["own", "fixed", "free", "registered"]) {
      await driver.eval(`document.getElementById("${id}").focus()`);
      for (const key of ["ArrowDown", " ", "ArrowUp", "ArrowUp", "Enter", "Enter", "End", "Escape", "c"]) {
        await driver.press(key);
        if (driver instanceof ChromiumDriver) await sleep(80);
        else await driver.waitForIdle(2);
        steps.push(await driver.eval(`[${JSON.stringify(id + " " + key)}, own.value, fixed.value, free.value, state.textContent, watched.textContent, log.splice(0)].join("|")`));
      }
    }
    await driver.eval("form.requestSubmit()");
    await driver.waitForIdle(2);
    return [...steps, await driver.eval("log.join()")];
  });
  assert.deepEqual(vellium, chromium);
  assert.equal(vellium.at(-1), "submit c");
});
