// SPDX-License-Identifier: MIT
// Random pages with timelines from styles for css-timelines.test.mjs, one for
// each number from FROM to TO. It logs what shows after each of eight edits.

const keyframes = `
  @keyframes fade { from { opacity: 0.2 } to { opacity: 0.8 } }
  @keyframes mid { 0% { opacity: 0.1 } 40% { opacity: 0.9; animation-timing-function: ease-in } 100% { opacity: 0.3 } }
  @keyframes half { 50% { opacity: 0.5 } }
  @keyframes wide { from { width: 20px } to { width: 90px } }
  @keyframes tall { to { height: 120px } }
  @keyframes move { to { translate: 40px 0 } }
  @keyframes inout { entry 0% { opacity: 0 } entry 100% { opacity: 1 } exit 0% { opacity: 1 } exit 100% { opacity: 0 } }
  @keyframes odd { cover 20% { opacity: 0.2; width: 30px } 50% { opacity: 0.6 } contain 80% { width: 70px } }
  @keyframes past { entry -30% { opacity: 0.1 } exit 140% { opacity: 0.9 } }`;
document.head.appendChild(document.createElement("style")).textContent = `${keyframes} body { margin: 0; font: 15px/20px "Liberation Sans" } .box { overflow-anchor: none }`;
const kinds = [...keyframes.matchAll(/@keyframes (\w+)/g)].map((match) => match[1]);

function numbers(seed) {
  let state = seed * 7919 + 13;
  const next = (count) => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return Math.floor((state >>> 8) / 16777216 * count);
  };
  for (let index = 0; index < 5; index++) next(2);
  return next;
}

async function run(seed) {
  const next = numbers(seed), pick = (...all) => all[next(all.length)], chance = (part) => next(100) < part;
  // Sizes that go with the scroll change how far it goes, which each settles in its own steps.
  const used = chance(20) ? kinds : kinds.filter((kind) => !["wide", "tall", "odd"].includes(kind));
  const names = ["--a", "--b"], axis = () => pick("block", "inline", "x", "y"), size = () => 20 + next(160) + "px";
  const length = () => pick(next(260) - 50 + "px", next(140) - 20 + "%", next(10) + "em", "calc(" + next(60) + "% + " + next(30) + "px)");
  const timeline = () => pick("scroll()", "scroll()", "view()", "view()", "view()", "scroll(" + pick("nearest", "self", "root") + " " + axis() + ")", "view(" + axis() + ")",
    "view(" + axis() + " " + pick("10px", "10% 20px", "auto 5%", "-10px") + ")", pick(...names), pick(...names), pick(...names), "none", "auto");
  // Chromium does not look at the range "scroll" again when only how far one can scroll changes.
  const range = () => pick("normal", "normal", "entry", "exit", "contain", "cover", "entry 20% contain 80%", "cover " + length(), "entry " + length() + " exit " + length(), length() + " " + length(),
    "entry-crossing", "exit-crossing 10% 90%", "normal " + length());
  // One that goes by the clock would be somewhere else in each.
  const scrolled = (timeline) => timeline === "auto" ? "scroll()" : timeline;
  const animation = () => {
    const count = pick(1, 1, 1, 2), all = [];
    while (all.length < count) {
      const kind = pick(...used);
      if (!all.includes(kind)) all.push(kind);
    }
    return "animation:" + all.map((kind) => kind + " " + pick("linear", "linear", "ease", "steps(4)") + " " + pick("", "", "1s", "200ms 50ms", "1s 2", "3", "1.5 alternate", "reverse", "500ms -100ms") + " " +
      pick("both", "both", "none", "forwards", "backwards")).join() + ";animation-timeline:" + all.map(() => scrolled(timeline())).join() + ";animation-range:" + all.map(range).join() +
      (chance(15) ? ";animation-composition:add" : "");
  };
  const naming = () => pick("", "", "scroll-timeline:" + pick(...names) + " " + axis(), "view-timeline:" + pick(...names) + " " + axis() + pick("", " 10px", " 5% auto"), "timeline-scope:" + pick("--a", "--b", "--a,--b"));
  const all = [], scrollers = [], root = document.body.appendChild(document.createElement("div"));
  root.style.cssText = "width:400px;" + naming();
  const box = (parent, style) => {
    const element = parent.appendChild(document.createElement("div"));
    element.className = "box";
    element.style.cssText = style;
    all.push(element);
    return element;
  };
  const fill = (parent, depth) => {
    for (let left = 2 + next(3); left > 0; left--) {
      if (depth < 2 && chance(45)) {
        const scroller = box(parent, "width:" + (80 + next(200)) + "px;height:" + (60 + next(140)) + "px;overflow:" + pick("auto", "scroll", "hidden", "visible") + ";padding:" + next(9) + "px;border:" + next(4) +
          "px solid;direction:" + pick("ltr", "ltr", "ltr", "rtl") + ";position:" + pick("static", "relative") + ";" + naming() + (chance(20) ? ";" + animation() : ""));
        scrollers.push(scroller);
        box(scroller, "width:" + next(400) + "px;height:" + next(200) + "px");
        fill(scroller, depth + 1);
        box(scroller, "width:" + next(400) + "px;height:" + next(300) + "px");
      } else {
        const element = box(parent, "width:" + size() + ";height:" + size() + ";margin:" + next(12) + "px;" + pick("", "", "", "position:relative;top:5px", "position:absolute", "position:sticky;top:0", "",
          "transform:rotate(20deg)", "padding:3px;border:2px solid") + ";" + naming() + ";" + (chance(75) ? animation() : ""));
        if (chance(30)) element.textContent = "text";
      }
    }
  };
  fill(root, 0);
  const see = () => all.flatMap((element, index) => {
    const { opacity, width, height, translate } = getComputedStyle(element), animations = element.getAnimations();
    if (animations.length === 0 && opacity === "1") return [];
    return [[index, opacity * 1, parseFloat(width), parseFloat(height), translate, ...animations.map(({ animationName, playState, currentTime, startTime, effect, rangeStart, timeline }) => shown([
      animationName, playState, currentTime, startTime, effect.getComputedTiming().progress, rangeStart,
      timeline && [timeline.currentTime, timeline.source && all.indexOf(timeline.source), timeline.startOffset ?? null, timeline.endOffset ?? null]]))]];
  });
  const mover = () => scrollers.length > 0 ? pick(...scrollers) : document.scrollingElement;
  const scroll = () => { const scroller = mover(); scroller.scrollTo((scroller.style.direction === "rtl" ? -1 : 1) * next(400), next(400)); };
  const edits = [
    scroll, scroll, () => mover().scrollTo(0, 9999), () => { for (const scroller of scrollers) scroller.scrollTop = next(300); },
    () => { pick(...all).style.height = size(); }, () => { const { style } = pick(...all); style.display = style.display === "none" ? "" : "none"; },
    () => { pick(...all).style.animationTimeline = scrolled(timeline()); }, () => { pick(...all).style.animationRange = range(); }, () => { mover().style.overflow = pick("auto", "visible", "hidden"); },
    () => { pick(...all).style.scrollTimeline = pick("none", "--a", "--b x"); }, () => { pick(...all).style.viewTimeline = pick("none", "--a", "--b x"); },
    () => { pick(root, ...all).style.timelineScope = pick("none", "--a", "--b"); }, () => { pick(...all).remove(); },
    () => { const element = pick(...all), to = pick(root, ...scrollers); if (!element.contains(to)) to.append(element); },
    () => { pick(...all).style.cssText += ";" + animation(); }, () => { pick(...all).style.animationPlayState = pick("paused", "running"); },
  ];
  // What shows, and what does once everything is styled and measured again. Chromium can leave out an animation until then.
  const look = async (name) => {
    await frame();
    await frame();
    const seen = see();
    root.style.setProperty("--again", name + steps.length);
    root.style.paddingLeft = "9px";
    await frame();
    root.style.paddingLeft = "";
    await frame();
    await frame();
    steps.push([name, seen, see()]);
  };
  const steps = [];
  await look("start");
  for (let index = 0; index < 8; index++) {
    const edit = pick(...edits);
    edit();
    await look(String(edit).slice(6));
  }
  root.remove();
  scrollTo(0, 0);
  return steps;
}
finish((async () => { for (let seed = FROM; seed < TO; seed++) log[seed] = await run(seed); })());
