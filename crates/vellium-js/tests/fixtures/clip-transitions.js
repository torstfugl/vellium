// SPDX-License-Identifier: MIT
// Switches overflow between auto, scroll, hidden and clip, alone and nested,
// and reports scrollTop, scrollLeft and a child's position after each step.
// clip-transitions.json holds what Chromium reports for the same script.
(() => {
  const style = document.createElement("style");
  style.textContent = `.o { position: absolute; left: 0; top: 0; width: 100px; height: 100px; scrollbar-width: none; overflow-anchor: none }
    .c { width: 300px; height: 300px; position: relative }
    .m { position: absolute; left: 150px; top: 200px; width: 10px; height: 10px }
    .i { position: relative; width: 60px; height: 60px; scrollbar-width: none; overflow-anchor: none }`;
  document.head.appendChild(style);
  const root = document.body.appendChild(document.createElement("div"));
  const modes = ["auto", "scroll", "hidden", "clip"];
  const position = (element) => {
    const box = element.getBoundingClientRect();
    return [box.x, box.y];
  };
  const fresh = (html) => {
    root.innerHTML = html;
  };
  const simple = (from, to) => {
    fresh('<div class="o" id="o"><div class="c"><div class="m" id="m"></div></div></div>');
    const o = document.getElementById("o");
    const m = document.getElementById("m");
    const out = [];
    const snap = () => out.push([o.scrollTop, o.scrollLeft, ...position(m)]);
    o.style.overflow = from;
    o.scrollTop = 40;
    o.scrollLeft = 30;
    snap();
    o.style.overflow = to;
    snap();
    o.scrollTop = 20;
    o.scrollLeft = 10;
    snap();
    o.style.overflow = from;
    snap();
    o.scrollTop = 25;
    snap();
    return out;
  };
  const clipInScroller = (to) => {
    fresh(`<div class="o" id="o" style="overflow:auto"><div class="c"><div class="i" id="i"
      style="overflow:clip;position:absolute;top:120px;left:20px"><div class="c" style="width:200px;height:200px">
      <div class="m" id="m" style="left:30px;top:70px"></div></div></div></div></div>`);
    const o = document.getElementById("o");
    const i = document.getElementById("i");
    const m = document.getElementById("m");
    const out = [];
    const snap = () => out.push([o.scrollTop, i.scrollTop, i.scrollLeft, ...position(m)]);
    o.scrollTop = 50;
    snap();
    i.style.overflow = to;
    i.scrollTop = 15;
    i.scrollLeft = 5;
    snap();
    i.style.overflow = "clip";
    snap();
    o.scrollTop = 10;
    snap();
    return out;
  };
  const scrollerInClip = (a, b) => {
    fresh(`<div class="o" id="o" style="overflow:clip"><div class="c"><div class="i" id="i"
      style="overflow:auto;position:absolute;top:20px;left:20px"><div class="c" style="width:200px;height:200px">
      <div class="m" id="m" style="left:30px;top:70px"></div></div></div></div></div>`);
    const o = document.getElementById("o");
    const i = document.getElementById("i");
    const m = document.getElementById("m");
    const out = [];
    const snap = () => out.push([o.scrollTop, i.scrollTop, i.scrollLeft, ...position(m)]);
    i.scrollTop = 30;
    i.scrollLeft = 12;
    snap();
    o.style.overflow = a;
    o.scrollTop = 25;
    snap();
    i.style.overflow = b;
    snap();
    i.style.overflow = "auto";
    snap();
    o.style.overflow = "clip";
    snap();
    return out;
  };
  const result = {};
  for (const from of modes) {
    for (const to of modes) {
      if (from !== to) result[`${from}>${to}`] = simple(from, to);
    }
  }
  for (const to of modes) result[`clipInScroller>${to}`] = clipInScroller(to);
  for (const a of modes) {
    for (const b of modes) result[`scrollerInClip ${a} ${b}`] = scrollerInClip(a, b);
  }
  return result;
})()
