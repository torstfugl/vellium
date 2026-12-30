// SPDX-License-Identifier: MIT
// Each scenario returns what it saw. tests/compat/src/at-rules.test.mjs runs
// them in Chromium and in Vellium and compares the lines.
const wait = (time) => new Promise((resolve) => setTimeout(resolve, time));
const host = document.getElementById("host");
let lines = [];
const note = (label, ...values) => lines.push([label, ...values].join(" "));
const style = (element, names, pseudo) => names.split(" ")
  .map((name) => `${name}:${getComputedStyle(element, pseudo).getPropertyValue(name)}`).join(" ");
/** The properties that transition, in a fixed order. */
const running = (root = document) => root.getAnimations()
  .map((animation) => (animation.effect.pseudoElement ?? "") + (animation.transitionProperty ?? animation.animationName)).sort().join();
const seek = (time, root = document) => {
  for (const animation of root.getAnimations()) { animation.pause(); animation.currentTime = time; }
};
const finish = async (root = document) => {
  for (const animation of root.getAnimations()) animation.finish();
  await wait(50);
};
const box = (element) => {
  const { x, y, width, height } = element.getBoundingClientRect();
  return [x, y, width, height].map(Math.round).join();
};
function add(className, tag = "div") {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = "text";
  host.append(element);
  return element;
}
function sheet(css, parent = document.head) {
  const element = document.createElement("style");
  element.textContent = css;
  parent.append(element);
  return element;
}

const scenarios = {
  async popover() {
    for (const element of [popover, tailwind]) {
      const all = "opacity display overlay";
      note("closed", style(element, all));
      element.showPopover();
      note("open", style(element, all), running());
      seek(150);
      note("half", style(element, all), box(element));
      await finish();
      note("shown", style(element, all), running(), box(element));
      element.hidePopover();
      note("hide", style(element, all), running(), element.matches(":popover-open"));
      seek(75);
      note("quarter", style(element, all), style(element, "position"), box(element));
      element.showPopover();
      note("again", style(element, all), running());
      await finish();
      element.hidePopover();
      seek(299);
      note("last", style(element, "display overlay"));
      await finish();
      note("gone", style(element, all), running());
    }
  },
  async dialog() {
    const all = "opacity display overlay position";
    dialog.showModal();
    note("modal", style(dialog, all), running());
    await finish();
    note("shown", style(dialog, all), box(dialog));
    dialog.close();
    note("close", style(dialog, all), running(), box(dialog), dialog.matches(":modal"));
    seek(150);
    note("half", style(dialog, all), box(dialog));
    await finish();
    note("gone", style(dialog, "display overlay"), running());
    dialog.show();
    note("show", style(dialog, all), running());
    await finish();
    dialog.close();
    note("close", style(dialog, all), running());
    await finish();
  },
  async events() {
    const types = ["transitionrun", "transitionend", "transitioncancel"];
    const seen = [];
    const listen = (event) => seen.push(`${event.type} ${event.target.id || event.target.className} ${event.propertyName}`);
    for (const type of types) document.addEventListener(type, listen);
    const flush = (label) => note(label, seen.splice(0).sort().join());
    popover.showPopover();
    await wait(400);
    flush("open");
    popover.hidePopover();
    await wait(400);
    flush("hide");
    dialog.showModal();
    await wait(400);
    dialog.close();
    await wait(400);
    flush("dialog");
    const element = add("short");
    getComputedStyle(element).opacity;
    element.classList.add("hidden");
    await wait(300);
    flush("a transition of display that ends first");
    note("", style(element, "display opacity"));
    // One outside of an open modal dialog gets its own events.
    const other = add("weak");
    dialog.showModal();
    getComputedStyle(other).opacity;
    other.style.opacity = "0";
    await wait(400);
    flush("behind a modal");
    dialog.close();
    await wait(400);
    for (const type of types) document.removeEventListener(type, listen);
  },
  async starts() {
    const before = add("pseudo");
    note("::before", style(before, "color", "::before"), running());
    seek(150);
    note("half", style(before, "color", "::before"));
    before.style.display = "none";
    note("hidden", running());
    before.style.display = "";
    note("back", style(before, "color", "::before"), running());
    host.textContent = "";

    const outer = add("");
    outer.style.display = "none";
    const child = document.createElement("span");
    child.className = "child";
    outer.append(child);
    note("in a hidden element", style(child, "color"), running());
    outer.style.display = "block";
    note("shown", style(child, "color"), running());
    seek(150);
    note("half", style(child, "color"));
    outer.style.display = "none";
    note("hidden", style(child, "color"), running());
    host.textContent = "";

    for (const name of ["weak", "media", "none", "custom", "starting:translate-y-4 transition-all"]) {
      const element = add(name);
      note(name, style(element, "opacity transform"), running());
      seek(150);
      note("half", style(element, "opacity"));
      await finish();
      const last = add("");
      note("settled", style(element, "opacity"), running());
      last.after(element);
      note("moved", style(element, "opacity"), running());
      await finish();
      const more = sheet(".unrelated { color: red }");
      note("a new sheet", style(element, "opacity"), running());
      more.remove();
      host.textContent = "";
    }

    const element = add("keyframes");
    seek(299);
    note("keyframes", style(element, "display"));
    host.textContent = "";

    const root = add("").attachShadow({ mode: "open" });
    root.innerHTML = `<style>
      p { opacity: 1; transition: opacity .3s linear; @starting-style { opacity: .5 } }
      :host { opacity: .8; transition: opacity .3s linear; @starting-style { opacity: .2 } }
    </style><p>text</p>`;
    const inner = root.querySelector("p");
    note("shadow", style(inner, "opacity"), style(root.host, "opacity"), running(root), running());
    seek(150, root);
    note("half", style(inner, "opacity"));
    host.textContent = "";
  },
  async imports() {
    const target = add("target");
    const seen = [];
    async function load(label, css, place = document.head) {
      const element = document.createElement("style");
      element.onload = () => seen.push("load");
      element.onerror = () => seen.push("error");
      element.textContent = css;
      place.append(element);
      await wait(100);
      note(label, seen.splice(0).join(), style(target, "color background-image").replace(location.origin, ""));
      return element;
    }
    const path = (url) => new URL(url).pathname;
    const list = (rules, depth) => {
      for (const rule of rules) {
        note(depth, rule.constructor.name, rule.cssText.replace(/\s+/g, " "));
        if (rule.styleSheet) {
          note(depth, path(rule.styleSheet.href), rule.styleSheet.ownerRule === rule, rule.styleSheet.parentStyleSheet === rule.parentStyleSheet);
          list(rule.styleSheet.cssRules, `${depth}>`);
        }
      }
    };
    const sheets = [
      ["one", `@import "css/red.css";`],
      ["own rules win", `@import "css/red.css"; .target { color: olive }`],
      ["the last import wins", `@import "css/red.css"; @import "css/navy.css"; @import "css/red.css";`],
      ["layers", `@layer base, top; @import "css/red.css" layer(top); @import "css/navy.css" layer(base);`],
      ["layers in order", `@import "css/red.css" layer(top); @import "css/navy.css" layer(base);`],
      ["media", `@import "css/red.css" print; @import "css/navy.css" screen and (min-width: 1px);`],
      ["supports", `@import "css/red.css" supports(display: grid); @import "css/navy.css" supports(display: nonsense);`],
      ["nested, with relative addresses", `@import url(css/nested.css);`],
      ["a circle", `@import "css/circle.css";`],
      ["missing", `@import "css/missing.css"; .target { color: teal }`],
      ["not at the start", `.target { color: teal } @import "css/red.css";`],
    ];
    sheets.push(
      ["a scope around the style element", `@import "css/scope.css";`, host],
      ["a scope that is the head", `@import "css/scope.css";`],
    );
    for (const [label, css, place] of sheets) {
      const element = await load(label, css, place);
      list(element.sheet.cssRules, ">");
      element.remove();
      await wait(20);
    }
    const element = await load("empty", "");
    element.sheet.insertRule(`@import "css/red.css" layer(a.b) supports(display: grid) screen`);
    await wait(100);
    const [rule] = element.sheet.cssRules;
    note("inserted", style(target, "color"), rule.href, rule.layerName, rule.supportsText, rule.media.mediaText);
    rule.media.mediaText = "print";
    note("print", style(target, "color"));
    element.remove();
    for (const href of ["css/nested.css", "css/missing.css"]) {
      const link = document.createElement("link");
      link.rel = "stylesheet";
      link.onload = () => seen.push("load");
      link.onerror = () => seen.push("error");
      link.href = href;
      document.head.append(link);
      await wait(100);
      note(href, seen.splice(0).join(), style(target, "color"));
      link.remove();
    }
    const constructed = new CSSStyleSheet();
    constructed.replaceSync(`@import "css/red.css"; .target { color: gray }`);
    note("constructed", constructed.cssRules.length);
    try { constructed.insertRule(`@import "css/red.css"`); } catch (error) { note(error.name); }
    host.textContent = "";
  },
  /** Random trees with random rules in `@scope`, before and after edits. */
  async scope() {
    let state = 1;
    const random = (below) => {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      return (state >>> 0) % below;
    };
    const pick = (list) => list[random(list.length)];
    const properties = ["width", "height", "min-width", "min-height", "max-width", "max-height", "top", "left", "right", "bottom"];
    const classes = ["", "a", "b", "c", "d", "a b", "c d", "a c"];
    const simple = () => pick(["*", "div", "span", ".a", ".b", ".c", ".d", ":first-child", ":nth-child(2)", ":not(.a)"]);
    const selector = (most = 1) => {
      let text = simple();
      for (let count = random(most + 1); count > 0; count--) text += pick([" > ", " ", "+", "~"]) + simple();
      return text;
    };
    const inner = () => pick([
      () => ":scope", () => `:scope > ${selector()}`, () => `:scope ${selector()}`, () => `& ${selector()}`, () => "&",
      () => `${selector()} :scope`, () => `:scope${pick([".a", ":first-child", ":not(.b)"])}`, () => `> ${selector()}`, () => selector(2),
    ])();
    const bounds = () => pick(["", `(${selector()}, ${selector()})`, `(${selector()})`, `(${selector()})`]) +
      (random(2) ? "" : ` to (${pick([selector(), `:scope > ${selector()}`, `> ${selector()}`, `${selector()}, ${selector()}`])})`);
    const wrappers = [
      (rule) => `@scope ${bounds()} { @scope ${bounds()} { ${rule} } }`,
      (rule) => `@scope ${bounds()} { @media screen { ${rule} } }`,
      (rule) => `${selector()} { @scope ${bounds()} { ${rule} } }`,
      (rule) => `@layer l${random(3)} { @scope ${bounds()} { ${rule} } }`,
      (rule) => `@scope ${bounds()} { ${rule} }`,
      (rule) => `@scope ${bounds()} { ${rule} }`,
    ];
    const [from, to] = window.scopeSeeds;
    for (let seed = from; seed < to; seed++) {
      state = Math.imul(seed + 1, 2654435761) | 1;
      const root = add("");
      const nodes = [root];
      for (let index = 0; index < 22; index++) {
        const element = document.createElement(pick(["div", "span"]));
        element.className = pick(classes);
        nodes[random(Math.min(nodes.length, 9))].append(element);
        nodes.push(element);
      }
      const rules = Array.from({ length: 14 }, (_, index) => {
        const rule = `{ ${pick(properties)}: ${index + 1}px }`;
        return random(8) === 0 ? selector() + rule : pick(wrappers)(inner() + rule);
      });
      const element = sheet(rules.join("\n"), pick([host, host, root, document.head]));
      root.style.display = "none";
      const read = () => nodes.slice(1).map((node) => {
        const css = getComputedStyle(node);
        return properties.map((name) => parseInt(css.getPropertyValue(name)) || 0).join(".");
      }).join(" ");
      note(seed, read());
      for (let edit = 0; edit < 4; edit++) {
        const node = nodes[1 + random(22)], target = nodes[1 + random(22)];
        if (random(3)) node.className = pick(classes);
        else if (!node.contains(target)) target.append(node);
      }
      note(seed, "edited", read());
      element.remove();
      host.textContent = "";
    }
  },
};

window.run = async (name) => {
  lines = [];
  try { await scenarios[name](); } catch (error) { note("failed", error, error.stack); }
  host.textContent = "";
  return lines;
};
