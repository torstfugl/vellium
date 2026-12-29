// SPDX-License-Identifier: MIT
// Custom elements that take part in forms or have states of their own,
// compared with Chromium. The callbacks run in the same order, and rules with
// :state(), :disabled and :invalid follow random changes.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const SEEDS = Number(process.env.VELLIUM_INTERNALS_SEEDS ?? 60);
const FROM = Number(process.env.VELLIUM_INTERNALS_FROM ?? 1);

const PAGE = `<!doctype html><meta charset=utf-8><style>
  fieldset { border: 0; padding: 0; margin: 0 }
  div, x-s, x-h { display: block }
  x-s { width: 10px }
  x-s:state(on) { width: 50px }
  x-s:not(:state(on)) { height: 3px }
  x-s:state(on) + x-s { height: 7px }
  x-s:state(in) ~ div { width: 70px }
  div:has(> x-s:state(in)) { height: 90px }
  x-s:state(on):state(in) x-s { min-width: 21px }
  x-s:invalid { min-height: 33px }
  x-s:valid + div { min-height: 5px }
  x-s:disabled { color: rgb(9, 9, 9) }
  x-s:enabled { background: rgb(1, 2, 3) }
  form:invalid { width: 300px }
  fieldset:invalid { max-width: 200px }
  x-h::part(inner) { width: 11px }
  x-h:state(on)::part(inner) { width: 44px }
</style><body></body><script>
  let log = [];
  customElements.define("x-s", class extends HTMLElement {
    static formAssociated = true;
    static observedAttributes = ["disabled", "form"];
    internals = this.attachInternals();
    formAssociatedCallback(form) { log.push(this.id + " form " + (form && form.id)); }
    formDisabledCallback(disabled) { log.push(this.id + " disabled " + disabled); }
    formResetCallback() { log.push(this.id + " reset"); }
    connectedCallback() { log.push(this.id + " connected"); }
    disconnectedCallback() { log.push(this.id + " disconnected"); }
    attributeChangedCallback(name) { log.push(this.id + " attribute " + name); }
  });
  customElements.define("x-h", class extends HTMLElement {
    internals = this.attachInternals();
    constructor() {
      super();
      this.attachShadow({ mode: "open" }).innerHTML =
        "<style>div { height: 5px } :host(:state(on)) div { height: 55px }</style><div part=inner></div>";
    }
  });
  let next, nodes;
  function start(seed) {
    next = below => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return (seed >>> 8) % below; };
    document.body.innerHTML = "<form id=f><fieldset id=g><div id=d></div><fieldset id=i></fieldset></fieldset></form><form id=o></form><x-h id=h></x-h>";
    nodes = ["f", "g", "d", "i", "o", "h"].map(id => document.getElementById(id));
    for (let at = 0; at < 7; at++) {
      const node = document.createElement(next(4) ? "x-s" : "div");
      node.id = "n" + at;
      place(node);
      nodes.push(node);
    }
    log = [];
  }
  function place(node) {
    const parents = nodes.filter(parent => parent.id !== "h" && !node.contains(parent));
    const parent = parents[next(parents.length)];
    parent.insertBefore(node, parent.childNodes[next(parent.childNodes.length + 1)] ?? null);
  }
  function step() {
    const custom = nodes.filter(node => node.internals);
    const node = custom[next(custom.length)];
    const { states } = node.internals;
    const name = ["on", "in", "more"][next(3)];
    switch (next(node.id === "h" ? 3 : 10)) {
      case 0: states.add(name); break;
      case 1: states.delete(name); break;
      case 2: next(3) ? states.add(name) : states.clear(); break;
      case 3: node.internals.setValidity({ customError: true }, "wrong"); break;
      case 4: node.internals.setValidity({}); break;
      case 5: node.toggleAttribute("disabled"); break;
      case 6: nodes[next(2) ? 1 : 3].toggleAttribute("disabled"); break;
      case 7: place(node); break;
      case 8: next(2) ? node.setAttribute("form", next(2) ? "o" : "none") : node.removeAttribute("form"); break;
      case 9: node.internals.setFormValue(next(3) ? name : null); node.setAttribute("name", "v"); nodes[next(2) ? 0 : 4].reset(); break;
    }
  }
  function look() {
    const box = node => {
      const style = getComputedStyle(node);
      return [node.id, style.width, style.height, style.color, style.backgroundColor].join(" ");
    };
    return [...nodes.map(box), box(nodes[5].shadowRoot.lastChild), ...log.splice(0),
      ...[nodes[0], nodes[4]].map(form => [...new FormData(form)].join(" ") + " of " + [...form.elements].map(node => node.id))];
  }
  const run = (seed, steps) => { start(seed); const looks = [look()]; for (let at = 0; at < steps; at++) { step(); looks.push(look()); } return looks; };
</script>`;

test("elements with internals behave and are styled as in Chromium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 600_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "element-internals-"));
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
    for (let seed = FROM; seed < FROM + SEEDS; seed++) {
      const [expected, actual] = await Promise.all(drivers.map(driver => driver.eval(`run(${seed}, 30)`)));
      assert.deepEqual(actual, expected, `VELLIUM_INTERNALS_FROM=${seed} VELLIUM_INTERNALS_SEEDS=1`);
    }
    const [, vellium] = drivers;
    const nodes = async change => {
      await vellium.eval(change);
      return (await vellium.accessibilityTree()).nodes.filter(node => node.name !== null).map(node => [node.role, node.name, node.checked].join(" "));
    };
    assert.deepEqual(await nodes(`document.body.innerHTML = "<x-s id=a></x-s><x-s id=b role=link aria-label=attribute></x-s>";
      for (const { internals } of [a, b]) Object.assign(internals, { role: "checkbox", ariaLabel: "internal", ariaChecked: "true" })`),
    ["CheckBox internal True", "Link attribute "]);
    assert.deepEqual(await nodes(`a.internals.ariaChecked = "false"; b.removeAttribute("role"); b.removeAttribute("aria-label")`),
      ["CheckBox internal False", "CheckBox internal True"]);
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
