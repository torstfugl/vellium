// SPDX-License-Identifier: MIT
// What a form does while a user fills it in, compared with Chromium: the
// events, the focus, the messages and what :valid and its like match.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const PAGE = `<!doctype html><meta charset=utf-8><style>body { margin: 20px; font: 16px sans-serif }</style><body></body><script>
  const pseudo = [":required", ":optional", ":valid", ":invalid", ":in-range", ":out-of-range", ":user-valid", ":user-invalid"];
  const matched = node => pseudo.filter(name => node.matches(name)).join(" ");
  let log = [];
  function reset() {
    document.body.innerHTML = '<form id=form><p><input id=name required minlength=3 pattern="[a-z]+" title="Lower case"></p>' +
      '<p><input id=count type=number min=2 max=9 name=n></p><p><select id=list required><option value="">pick</option><option>x</option></select></p>' +
      '<p><input id=mail type=email></p><p><textarea id=text maxlength=5 minlength=2></textarea></p>' +
      '<button id=go>Go</button><button id=skip formnovalidate>Skip</button></form>';
    for (const type of ["invalid", "submit", "input", "change"]) form.addEventListener(type, event => {
      log.push(type + ":" + event.target.id + (event.submitter ? " by " + event.submitter.id : ""));
      if (type === "submit") event.preventDefault();
    }, true);
  }
  const byId = id => document.getElementById(id);
  function look() {
    const ids = ["form", "name", "count", "list", "mail", "text"];
    return { log: log.splice(0), focus: document.activeElement.id, bad: byId("count").validity.badInput,
      states: ids.map(id => id + matched(byId(id))), messages: ids.slice(1).map(id => byId(id).validationMessage) };
  }
  function middle(id) {
    const { x, y, width, height } = byId(id).getBoundingClientRect();
    return { x: x + width / 2, y: y + height / 2 };
  }
</script>`;

const press = id => async driver => driver.click(await driver.eval(`middle("${id}")`));
const type = (id, text) => async driver => { await driver.eval(`byId("${id}").focus()`); await driver.type(text); };
const steps = {
  "submitting an empty form": press("go"),
  "typing too little": type("name", "ab"),
  "leaving the field": driver => driver.press("Tab"),
  "typing a number out of range": driver => driver.type("1"),
  "Enter in a field": driver => driver.press("Enter"),
  "a script sets a value": driver => driver.eval(`byId("name").value = "abc"`),
  "correcting the number": async driver => { await driver.eval(`byId("count").focus()`); await driver.press("Backspace"); await driver.type("5"); },
  "typing no address": type("mail", "x"),
  "a short text": type("text", "q"),
  "submitting with some of it wrong": press("go"),
  "a script chooses": driver => driver.eval(`byId("list").value = "x"; byId("mail").value = "a@b"`),
  "submitting with one thing wrong": press("go"),
  "a longer text": type("text", "rs"),
  "submitting": press("go"),
  "submitting without a check": async driver => { await driver.eval(`byId("name").value = ""`); await press("skip")(driver); },
  "a reset": driver => driver.eval("form.reset()"),
  "typing no number": type("count", "-"),
  "a script asks for a report": driver => driver.eval("log.push(String(form.reportValidity()))"),
};
const controls = ["text", "checkbox", "radio", "file", "number", "date", "color", "range", "email", "hidden", "submit", "button", "reset", "image", "time"]
  .flatMap(type => [`<input type=${type}>`, `<input type=${type} required>`])
  .concat("<button>", "<button type=button>", "<select>", "<select required>", "<textarea>", "<textarea required>", "<fieldset>", "<form>",
    "<output>", "<div>", "<option>", "<input type=number min=1 value=0>", "<input type=number min=1 value=3>", "<input type=text min=1>",
    "<input type=number min=1 disabled>", "<input type=number min=1 value=0 readonly>", "<input readonly>", "<textarea readonly>", "<select disabled>",
    "<form><input required></form>", "<fieldset><input required></fieldset>", "<fieldset disabled><input required></fieldset>");

test("a form checks what the user enters as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 120_000,
}, async t => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "form-validation-"));
  const drivers = [];
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, PAGE);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    await t.test("what the selectors match", async () => {
      for (const html of controls) {
        const [expected, actual] = await Promise.all(drivers.map(driver =>
          driver.eval(`document.body.innerHTML = ${JSON.stringify(html)}; matched(document.body.firstChild)`)));
        assert.equal(actual, expected, html);
      }
    });
    for (const driver of drivers) {
      await driver.eval("reset()");
      // A click finds what the last frame shows.
      await driver.waitForIdle(3);
    }
    for (const [name, step] of Object.entries(steps)) {
      await t.test(name, async () => {
        const [expected, actual] = await Promise.all(drivers.map(async driver => {
          await step(driver);
          await driver.waitForIdle(3);
          return driver.eval("look()");
        }));
        assert.deepEqual(actual, expected);
      });
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
