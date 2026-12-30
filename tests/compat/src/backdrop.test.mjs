// SPDX-License-Identifier: MIT
// `::backdrop` of dialogs and popovers: its style, its place, what a click on
// it hits, and its pixels.
import assert from "node:assert/strict";
import test from "node:test";
import { PNG } from "pngjs";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><meta charset=utf-8><style id=sheet></style><style>
  html, body { margin: 0; height: 100% } dialog, [popover] { border: 0; padding: 0; width: 100px; height: 40px; background: #8cf }
  #around { margin: 40px; transform: scale(.5) translate(5px, 5px); opacity: .5; overflow: hidden }
</style><body><div id=around></div><script>
  const cases = {
    plain: "", color: "::backdrop { background: rgba(255, 0, 0, .5) }", inherits: "dialog { color: red } dialog::backdrop { background: currentcolor }",
    every: "*, ::before, ::after, ::backdrop { --x: 1 } *::backdrop { background: lime }", class: ".a::backdrop { background: blue }",
    small: "::backdrop { inset: auto; width: 50px; height: 60px; background: blue }", inset: "::backdrop { top: 20px; left: 10%; background: blue }",
    hidden: "::backdrop { display: none }", absolute: "::backdrop { position: absolute; background: blue }", modal: "dialog:modal::backdrop { background: blue }",
    dialog: "dialog { transform: rotate(5deg); opacity: .5; overflow: hidden; filter: blur(1px) }",
  };
  const properties = ["display", "position", "top", "right", "bottom", "left", "width", "height", "backgroundColor", "color", "pointerEvents", "opacity"];
  const read = element => {
    const style = getComputedStyle(element, "::backdrop"), { x, y, width, height } = element.getBoundingClientRect();
    return { style: properties.map(name => style[name]), rect: [x, y, width, height].map(value => Math.round(value * 100) / 100),
      // Chromium makes the page behind a modal dialog inert, so only the dialog counts.
      hits: [[5, 5], [320, 240], [600, 30], [30, 440]].map(([x, y]) => document.elementFromPoint(x, y) === element) };
  };
  const result = {};
  for (const parent of [document.body, around]) for (const [name, css] of Object.entries(cases)) for (const way of ["show", "showModal", "popover"]) {
    // Without a backdrop, only a popover leaves the page behind it to be hit.
    if (name === "hidden" && way !== "popover" || name === "dialog" && parent === around) continue;
    sheet.textContent = css;
    const dialog = parent.appendChild(document.createElement("dialog"));
    dialog.className = "a";
    if (way === "popover") { dialog.popover = "manual"; dialog.showPopover(); } else dialog[way]();
    if (way !== "show" || parent !== around) result[[parent.id, name, way].join(" ")] = read(dialog);
    if (way === "show") dialog.close(); else if (way === "popover") dialog.hidePopover(); else dialog.close();
    result[[parent.id, name, way, "closed"].join(" ")] = getComputedStyle(dialog, "::backdrop").width;
    dialog.remove();
  }
  sheet.textContent = "::backdrop { background: rgba(0, 0, 255, .6) }";
  const last = around.appendChild(document.createElement("dialog"));
  const over = document.body.appendChild(document.createElement("div"));
  over.popover = "manual";
  over.style.cssText = "margin: 20px; background: red";
  const style = document.head.appendChild(document.createElement("style"));
  style.textContent = "#over::backdrop { inset: auto; width: 300px; height: 30px; background: lime }";
  over.id = "over";
  last.showModal();
  over.showPopover();
  window.clicks = [];
  document.addEventListener("click", event => clicks.push(event.target.localName + event.target.id));
  window.result = result;
</script>`;

test("backdrops have Chromium's styles, places and hits", gated, async () => {
  const [chromium, vellium] = await inBoth(page, result);
  assert.deepEqual(vellium, chromium);
});

test("backdrops are drawn below their elements in the top layer and take the clicks", gated, async () => {
  const [chromium, vellium] = await inBoth(page, async (driver) => {
    await result(driver);
    for (const [x, y] of [[620, 460], [10, 10], [320, 240], [60, 40]]) await driver.click({ x, y });
    await driver.waitForIdle();
    const png = PNG.sync.read(await driver.screenshot());
    const pixels = [[620, 460], [10, 5], [320, 240], [60, 40], [250, 25], [310, 25], [320, 200]].map(([x, y]) => {
      const at = (y * png.width + x) * 4;
      return [...png.data.subarray(at, at + 3)];
    });
    return { clicks: JSON.parse(await driver.eval("JSON.stringify(clicks)")), pixels };
  });
  assert.deepEqual(vellium, chromium);
});
