#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Lays random pages out in Chromium and in Vellium, as new pages without any
// edit, and compares the rect, client size and scroll size of each element.
//
//   cargo test --release -p vellium-layout --test static_layout --no-run
//   node src/new-pages.mjs --test <the static_layout binary> --seeds 0..2000
//     --reduce 50        make the 50 smallest differing pages smaller
//     --seconds 50       for at most this long
//     --only float,flex  use only these kinds of styles
//     --text             compare the rect of each character too
//     --hits             compare the elements at points in rows, which --only list wants
//     --pages file       compare the pages in a file, one JSON tree in each line:
//                        texts, and elements as [tag, style, children, attributes]
//     --out file         write the differing pages, small if --reduce is given
//
// `--record file` alone puts what Chromium measures into the cases that
// `pages::cases_measure_as_in_chromium` reads, one in each line with `html`.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";

import { chromium } from "playwright-core";

import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";

/** What boxes with `--q: <index>` get from a container. */
const CONTAINER_RULES = [
  ["(width < 200px)", "width: 50px"],
  ["(width >= 300px)", "display: flex"],
  ["(height > 60px)", "padding: 6px"],
  ["a (min-width: 100px)", "display: none"],
  ["(aspect-ratio > 2)", "width: 50cqw"],
  ["(orientation: portrait)", "height: 40px"],
  ["not (width > 250px)", "display: grid"],
  ["(100px <= width <= 400px)", "text-indent: 20px"],
  ["(width > 10em) and (height > 3em)", "margin: 5px"],
  ["(width > 300px) or (height < 50px)", "position: absolute"],
  ["b (width > 50cqw)", "width: 30cqi; height: 20cqb"],
  ["(inline-size > 180px)", "container-type: inline-size; width: 60%"],
  ["(block-size <= 100px)", "display: inline-block; height: 10cqmax"],
  ["a, (width > 150px)", "container-type: normal; padding-left: 10cqmin"],
];
/** What the markers of boxes with `--m: <index>` get. */
const MARKER_RULES = [
  "font-size: 24px",
  "font-size: 8px; color: red",
  "content: 'xy '",
  "content: counter(list-item) ') '",
  "content: ''",
  "font: bold 13px 'Liberation Mono'",
  "letter-spacing: 3px",
  "line-height: 40px",
  "content: none",
  "text-transform: uppercase",
];
/** `pages::check_cases` has the same. */
const POSITION_TRY_RULES = `@position-try --x { position-area: bottom right; margin: 3px; width: 60px }
@position-try --y { inset: auto; top: anchor(bottom); right: anchor(right); width: 80px; min-height: 30px }`;
const CSS = `body { margin: 0; overflow: hidden; font: 15px/20px "Liberation Sans" }
${POSITION_TRY_RULES}
${CONTAINER_RULES.map(([query, style], index) => `@container ${query} { [style*="--q: ${index};"] { ${style.replace(/;|$/g, " !important$&")} } }`).join("\n")}
${MARKER_RULES.map((style, index) => `[style*="--m: ${index}"]::marker { ${style} }`).join("\n")}`;
/** Where `--hits` looks, as `pages::hits` does. */
const HIT_STEPS = [3, 13];
const VIEWPORT = { width: 640, height: 480 };
const FIELDS = ["x", "y", "width", "height", "clientWidth", "clientHeight", "scrollWidth", "scrollHeight"];
/** Lengths in Chromium are multiples of 1/64, so sums differ a little. */
const RECT_TOLERANCE = 0.2;
/** They also round the place of each glyph in a line. */
const TEXT_TOLERANCE = 0.5;

function random(seed) {
  let state = (seed + 0x9e3779b9) | 0;
  const next = () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const pick = (list) => list[Math.floor(next() * list.length)];
  return { next, pick, chance: (p) => next() < p, int: (from, to) => from + Math.floor(next() * (to - from + 1)) };
}

/** A page with a container can crash Chromium, and the kinds for text have texts of their own. */
const ONLY_WHEN_ASKED = ["container", "tabs", "clamp", "wrap", "caption", "breaks", "lines", "subgrid", "anchor", "shape", "blocks", "fieldset", "field", "limits", "fit", "list", "hyphens"];

/** Kinds of styles. Each gives the declarations one box gets of it. */
const KINDS = {
  size(r) {
    const length = (max) => r.pick([`${r.int(4, max)}px`, `${r.int(4, max)}.${r.int(1, 9)}px`, `${r.pick([20, 33.3, 50, 75, 100, 120])}%`]);
    const out = [];
    if (r.chance(0.45)) out.push(`width: ${length(260)}`);
    if (r.chance(0.35)) out.push(`height: ${length(140)}`);
    if (r.chance(0.12)) out.push(`min-width: ${length(120)}`);
    if (r.chance(0.12)) out.push(`max-width: ${length(160)}`);
    if (r.chance(0.1)) out.push(`${r.pick(["min", "max"])}-width: ${r.pick(["min", "max", "fit"])}-content`);
    if (r.chance(0.1)) out.push(`min-height: ${length(80)}`);
    if (r.chance(0.1)) out.push(`max-height: ${length(80)}`);
    if (r.chance(0.08)) out.push(`width: ${r.pick(["min-content", "max-content", "fit-content"])}`);
    if (r.chance(0.2)) out.push("box-sizing: border-box");
    return out;
  },
  limits(r) {
    const out = [];
    const keyword = () => r.pick(["min-content", "max-content", "fit-content", ...(r.chance(0.2) ? ["stretch"] : [])]);
    if (r.chance(0.35)) out.push(`min-height: ${keyword()}`);
    if (r.chance(0.35)) out.push(`max-height: ${keyword()}`);
    if (r.chance(0.08)) out.push(`min-width: ${keyword()}`);
    if (r.chance(0.08)) out.push(`max-width: ${keyword()}`);
    if (r.chance(0.4)) out.push(`height: ${r.pick([r.int(0, 30), r.int(30, 150)])}${r.pick(["px", "px", "%"])}`);
    return out;
  },
  /** Boxes that stretch, that are as large as their text or that say how large what is in them is. */
  fit(r) {
    const out = [];
    const size = () => r.pick(["none", "auto none", `${r.int(0, 80)}px`, `auto ${r.int(0, 80)}.5px`]);
    if (r.chance(0.3)) out.push(`width: ${r.pick(["stretch", "-webkit-fill-available"])}`);
    if (r.chance(0.12)) out.push("height: stretch");
    if (r.chance(0.5)) out.push("field-sizing: content");
    if (r.chance(0.12)) out.push(`contain: ${r.pick(["size", "size", "inline-size", "strict"])}`);
    if (r.chance(0.2)) out.push(`contain-intrinsic-size: ${size()} ${size()}`);
    if (r.chance(0.05)) out.push(`contain-intrinsic-${r.pick(["width", "block-size"])}: ${size()}`);
    return out;
  },
  edges(r) {
    const out = [];
    const length = () => `${r.int(0, 14)}${r.pick(["", "", ".5"])}px`;
    if (r.chance(0.3)) out.push(`padding: ${length()} ${length()}`);
    if (r.chance(0.08)) out.push(`padding-${r.pick(["top", "left", "bottom"])}: ${r.int(2, 12)}%`);
    if (r.chance(0.2)) out.push(`border: ${r.int(1, 4)}px solid`);
    return out;
  },
  margin(r) {
    const out = [];
    const length = () => `${r.pick([r.int(0, 20), r.int(0, 20), -r.int(1, 12)])}px`;
    if (r.chance(0.35)) out.push(`margin: ${length()} ${r.pick([length(), length(), "auto"])}`);
    if (r.chance(0.2)) out.push(`margin-${r.pick(["top", "bottom", "left", "right"])}: ${r.pick([length(), `${r.int(2, 15)}%`])}`);
    return out;
  },
  rtl: (r) => (r.chance(0.3) ? ["direction: rtl"] : []),
  flex(r) {
    if (r.chance(0.6)) return FLEX_ITEM(r);
    const out = [`display: ${r.pick(["flex", "flex", "flex", "inline-flex"])}`];
    if (r.chance(0.6)) out.push(`flex-direction: ${r.pick(["row-reverse", "column", "column", "column-reverse"])}`);
    if (r.chance(0.35)) out.push(`flex-wrap: ${r.pick(["wrap", "wrap", "wrap-reverse"])}`);
    if (r.chance(0.3)) out.push(`gap: ${r.int(1, 12)}px`);
    if (r.chance(0.35)) out.push(`justify-content: ${r.pick(["center", "flex-end", "space-between", "space-around", "space-evenly", "end"])}`);
    if (r.chance(0.35)) out.push(`align-items: ${r.pick(["center", "flex-end", "flex-start", "baseline"])}`);
    if (r.chance(0.15)) out.push(`align-content: ${r.pick(["center", "flex-end", "space-between", "flex-start"])}`);
    return out.concat(FLEX_ITEM(r));
  },
  grid(r) {
    const out = [];
    if (r.chance(0.4)) {
      const track = () => r.pick(["1fr", "2fr", "auto", `${r.int(10, 90)}px`, "30%", "minmax(0, 1fr)", "minmax(40px, 1fr)", "min-content"]);
      out.push(`display: ${r.pick(["grid", "grid", "grid", "inline-grid"])}`);
      if (r.chance(0.8)) out.push(`grid-template-columns: ${Array.from({ length: r.int(1, 3) }, track).join(" ")}`);
      if (r.chance(0.25)) out.push(`grid-template-rows: ${Array.from({ length: r.int(1, 2) }, track).join(" ")}`);
      if (r.chance(0.3)) out.push(`gap: ${r.int(1, 12)}px`);
      if (r.chance(0.2)) out.push(`justify-items: ${r.pick(["center", "end", "start"])}`);
      if (r.chance(0.2)) out.push(`align-items: ${r.pick(["center", "end", "start", "baseline"])}`);
      if (r.chance(0.12)) out.push(`justify-content: ${r.pick(["center", "end", "space-between"])}`);
      if (r.chance(0.12)) out.push(`align-content: ${r.pick(["center", "end", "space-between"])}`);
    }
    if (r.chance(0.12)) out.push(`grid-column: ${r.pick(["span 2", "2", "1 / -1"])}`);
    if (r.chance(0.08)) out.push(`justify-self: ${r.pick(["center", "end"])}`);
    return out;
  },
  /** Grids in each other, with the tracks of the outer ones. */
  subgrid(r) {
    const out = [];
    const track = () => r.pick(["1fr", "2fr", "auto", "auto", `${r.int(10, 90)}px`, "20%", "minmax(0, 1fr)", "minmax(40px, 1fr)", "min-content", "max-content", "fit-content(60px)", "minmax(10px, auto)"]);
    const name = () => r.pick(["a", "b", "c"]);
    const names = () => (r.chance(0.4) ? `[${name()}]` : "");
    const tracks = (count) => Array.from({ length: count }, () => `${names()} ${track()}`).join(" ") + ` ${names()}`;
    const lines = () => r.pick(["", "", "", `[${name()}] [] [${name()}]`, `[${name()}]`, `repeat(auto-fill, [${name()}] [${name()}])`, `repeat(2, [${name()}]) [b]`]);
    if (r.chance(0.75)) {
      out.push(`display: ${r.pick(["grid", "grid", "grid", "grid", "inline-grid"])}`);
      for (const axis of ["columns", "rows"]) {
        if (r.chance(0.6)) out.push(`grid-template-${axis}: subgrid ${lines()}`.trim());
        else if (r.chance(0.7)) out.push(`grid-template-${axis}: ${r.chance(0.1) ? "repeat(auto-fill, 40px)" : tracks(r.int(1, 4))}`);
      }
      if (r.chance(0.1)) out.push(`grid-template-areas: ${r.pick(["'a b' 'a c'", "'a a b'", "'. a' 'b b'"])}`);
      if (r.chance(0.35)) out.push(`gap: ${r.pick([`${r.int(1, 16)}px`, `${r.int(1, 16)}px ${r.int(1, 16)}px`, "normal", "5%"])}`);
      if (r.chance(0.15)) out.push(`grid-auto-flow: ${r.pick(["column", "dense", "column dense"])}`);
      if (r.chance(0.15)) out.push(`grid-auto-${r.pick(["rows", "columns"])}: ${track()}`);
      if (r.chance(0.2)) out.push(`justify-items: ${r.pick(["center", "end", "start"])}`);
      if (r.chance(0.2)) out.push(`align-items: ${r.pick(["center", "end", "start", "baseline"])}`);
      if (r.chance(0.12)) out.push(`justify-content: ${r.pick(["center", "end", "space-between", "space-evenly"])}`);
      if (r.chance(0.12)) out.push(`align-content: ${r.pick(["center", "end", "space-between"])}`);
    }
    const place = () => r.pick(["span 2", "span 2", "span 3", "2", "1 / -1", "1 / 4", "1 / 3", "2 / 4", "-2", "a", "b", "a / c", "span b", "5"]);
    if (r.chance(0.45)) out.push(`grid-column: ${place()}`);
    if (r.chance(0.35)) out.push(`grid-row: ${place()}`);
    if (r.chance(0.05)) out.push(`contain: ${r.pick(["layout", "paint", "style", "inline-size"])}`);
    if (r.chance(0.08)) out.push(`justify-self: ${r.pick(["center", "end"])}`);
    if (r.chance(0.08)) out.push(`align-self: ${r.pick(["center", "end", "baseline"])}`);
    return out;
  },
  /** Anchors, and out-of-flow boxes beside them. */
  anchor(r) {
    const out = [];
    const name = () => r.pick(["--a", "--a", "--b"]);
    const own = () => r.pick(["", "", "", `${name()} `]);
    if (r.chance(0.4)) out.push(`anchor-name: ${r.pick([name(), name(), "--a, --b"])}`);
    if (r.chance(0.06)) out.push(`anchor-scope: ${r.pick(["--a", "--b", "all"])}`);
    if (!r.chance(0.45)) return r.chance(0.25) ? [...out, "position: relative"] : out;
    out.push(`position: ${r.pick(["absolute", "absolute", "absolute", "fixed"])}`);
    if (r.chance(0.92)) out.push(`position-anchor: ${name()}`);
    const area = () => r.pick(["top", "right", "bottom", "left", "center", "top left", "bottom right", "bottom span-right", "span-left top", "span-all", "span-all bottom", "start", "end", "block-end span-inline-end", "inline-start", "x-start y-end", "self-end", "center right", "start end"]);
    const place = (side) => {
      const horizontal = side === "left" || side === "right";
      const at = r.pick([...(horizontal ? ["left", "right"] : ["top", "bottom"]), "start", "end", "center", "inside", "outside", "self-start", "30%", "120%"]);
      const anchor = `anchor(${own()}${at}${r.pick(["", "", ", 7px", ", 10%"])})`;
      return r.pick([anchor, anchor, `calc(${anchor} + ${r.int(-9, 9)}px)`, `max(${anchor}, 5%)`]);
    };
    const size = () => {
      const anchor = `anchor-size(${own()}${r.pick(["", "width", "height", "inline", "self-block"])}${r.pick(["", "", ", 33px"])})`;
      return r.pick([anchor, `calc(${anchor} * 1.5)`, `min(${anchor}, 60px)`]).replace("anchor-size(, ", "anchor-size(width, ");
    };
    if (r.chance(0.5)) out.push(`position-area: ${area()}`);
    for (const side of ["top", "left", "right", "bottom"]) if (r.chance(0.28)) out.push(`${side}: ${r.chance(0.75) ? place(side) : r.pick(["0", "9px", "10%"])}`);
    if (r.chance(0.2)) out.push(`${r.pick(["width", "height", "min-width", "max-height"])}: ${size()}`);
    if (r.chance(0.08)) out.push(`margin-${r.pick(["top", "left"])}: ${size()}`);
    if (r.chance(0.08)) out.push("justify-self: anchor-center", `left: ${r.pick(["0", place("left")])}`, "right: 0");
    if (r.chance(0.08)) out.push("align-self: anchor-center", `top: ${r.pick(["0", place("top")])}`, "bottom: 0");
    if (out.some((one) => one.startsWith("position-area")) && r.chance(0.2)) out.push(`${r.pick(["justify", "align"])}-self: ${r.pick(["center", "end", "start", "stretch", "safe end", "unsafe end"])}`);
    if (r.chance(0.35)) {
      const fallback = () => r.pick(["flip-block", "flip-inline", "flip-block flip-inline", "flip-start", area(), "--x", "--y", "--y flip-inline"]);
      out.push(`position-try-fallbacks: ${Array.from({ length: r.int(1, 3) }, fallback).join(", ")}`);
      if (r.chance(0.2)) out.push(`position-try-order: ${r.pick(["most-width", "most-height", "most-inline-size", "most-block-size"])}`);
    }
    return out;
  },
  float(r) {
    const out = [];
    if (r.chance(0.3)) out.push(`float: ${r.pick(["left", "left", "right", "inline-start", "inline-end"])}`);
    if (r.chance(0.1)) out.push(`clear: ${r.pick(["left", "right", "both", "inline-start"])}`);
    if (r.chance(0.08)) out.push("display: flow-root");
    return out;
  },
  /** Floats that lines go around, with what gives their shape its size. */
  shape(r) {
    const length = (max) => r.pick([`${r.int(0, max)}px`, `${r.int(0, max)}px`, `${r.int(0, 90)}%`]);
    const point = () => `${r.pick([length(90), length(90), "left", "center", "right"])} ${r.pick([length(90), length(90), "top", "center", "bottom"])}`;
    const radius = () => r.pick([length(60), length(60), "closest-side", "farthest-side"]);
    const at = () => (r.chance(0.5) ? ` at ${point()}` : "");
    const round = () => (r.chance(0.5) ? ` round ${length(30)}${r.pick(["", ` ${length(50)}`, ` / ${length(20)}`])}` : "");
    const shapes = [
      () => `circle(${r.pick(["", radius()])}${at()})`,
      () => `ellipse(${r.pick(["", `${radius()} ${radius()}`])}${at()})`,
      () => `inset(${length(40)} ${length(40)}${round()})`,
      () => `xywh(${length(20)} ${length(20)} ${length(90)} ${length(90)}${round()})`,
      () => `polygon(${r.pick(["", "evenodd, "])}${Array.from({ length: r.int(1, 6) }, () => `${length(110)} ${length(110)}`).join(", ")})`,
      () => `path("M${r.int(0, 60)} ${r.int(0, 60)}Q${r.int(0, 110)} ${r.int(0, 110)} ${r.int(0, 110)} ${r.int(0, 110)}L${r.int(0, 110)} ${r.int(0, 110)}Z")`,
    ];
    const out = [];
    if (r.chance(0.35)) {
      out.push(`float: ${r.pick(["left", "left", "right"])}`);
      const box = r.pick(["margin-box", "border-box", "padding-box", "content-box"]);
      const shape = r.pick(shapes)();
      out.push(`shape-outside: ${r.pick([shape, shape, shape, `${shape} ${box}`, box])}`);
      if (r.chance(0.4)) out.push(`shape-margin: ${length(20)}`);
      if (r.chance(0.35)) out.push(`border-radius: ${length(60)}${r.pick(["", ` ${length(60)}`, ` / ${length(40)}`])}`);
      if (r.chance(0.7)) out.push(`width: ${r.int(20, 120)}px`, `height: ${r.int(20, 120)}px`);
    }
    return out;
  },
  position(r) {
    if (!r.chance(0.35)) return [];
    const kind = r.pick(["relative", "relative", "absolute", "absolute", "sticky"]);
    const out = [`position: ${kind}`];
    for (const side of ["top", "left", "right", "bottom"]) {
      if (r.chance(0.35)) out.push(`${side}: ${r.pick([`${r.int(-10, 40)}px`, `${r.int(0, 30)}px`, "10%", "0"])}`);
    }
    return out;
  },
  inline(r) {
    const out = [];
    if (r.chance(0.45)) out.push(`display: ${r.pick(["inline", "inline", "inline-block", "inline-block", "inline-flex"])}`);
    if (r.chance(0.2)) out.push(`vertical-align: ${r.pick(["top", "middle", "bottom", "text-top", "text-bottom", "sub", "super", "4px", "-20%"])}`);
    if (r.chance(0.1)) out.push(`font-size: ${r.pick([10, 12.5, 20, 28])}px`);
    if (r.chance(0.12)) out.push(`line-height: ${r.pick(["1", "1.5", "normal", "12px", "30px"])}`);
    if (r.chance(0.08)) out.push(`white-space: ${r.pick(["nowrap", "pre-wrap", "pre"])}`);
    if (r.chance(0.12)) out.push(`text-align: ${r.pick(["center", "right", "end"])}`);
    return out;
  },
  scroll(r) {
    const out = [];
    if (r.chance(0.35)) out.push(`overflow: ${r.pick(["auto", "auto", "auto", "scroll", "hidden", "hidden auto", "auto hidden", "clip"])}`);
    if (r.chance(0.1)) out.push(`scrollbar-gutter: ${r.pick(["stable", "stable both-edges"])}`);
    if (r.chance(0.06)) out.push(`scrollbar-width: ${r.pick(["thin", "none"])}`);
    return out;
  },
  ratio: (r) => (r.chance(0.25) ? [`aspect-ratio: ${r.pick(["1", "16 / 9", "2 / 3", "3"])}`] : []),
  transform: (r) => (r.chance(0.2) ? [`transform: ${r.pick(["translate(10px, 6px)", "translateX(-50%)", "scale(0.5)", "scale(1.5)", "rotate(90deg)", "rotate(20deg)"])}`] : []),
  table: () => [],
  container(r) {
    const out = [];
    if (r.chance(0.35)) out.push(`container-type: ${r.pick(["inline-size", "inline-size", "size"])}`);
    if (r.chance(0.2)) out.push(`container-name: ${r.pick(["a", "b", "a b"])}`);
    if (r.chance(0.45)) out.push(`--q: ${r.int(0, CONTAINER_RULES.length - 1)}`);
    const unit = () => `${r.pick([5, 10, 33.3, 50, 100])}${r.pick(["cqw", "cqw", "cqi", "cqh", "cqb", "cqmin", "cqmax"])}`;
    if (r.chance(0.3)) out.push(`${r.pick(["width", "width", "height", "max-width", "margin-left", "gap"])}: ${unit()}`);
    if (r.chance(0.1)) out.push(`border-left: ${r.pick(["2cqi", "1cqw", "calc(3px + 2cqmin)"])} solid`);
    return out;
  },
  tabs(r) {
    const out = [];
    if (r.chance(0.7)) out.push(`white-space: ${r.pick(["pre", "pre-wrap", "pre-wrap", "break-spaces", "pre-line", "normal"])}`);
    if (r.chance(0.5)) out.push(`tab-size: ${r.pick([0, 1, 2, 3, 4, 2.5, "10px", "33.3px", "2em"])}`);
    return out;
  },
  clamp(r) {
    if (!r.chance(0.4)) return [];
    const out = ["display: -webkit-box", "-webkit-box-orient: vertical", `-webkit-line-clamp: ${r.int(1, 4)}`];
    if (r.chance(0.8)) out.push("overflow: hidden");
    return out;
  },
  wrap: (r) => (r.chance(0.5) ? [`text-wrap: ${r.pick(["balance", "balance", "pretty", "stable"])}`] : []),
  caption(r) {
    return r.chance(0.3) ? ["caption-side: bottom"] : [];
  },
  /** Where lines may break. */
  breaks(r) {
    const out = [];
    if (r.chance(0.2)) out.push(`overflow-wrap: ${r.pick(["anywhere", "break-word"])}`);
    if (r.chance(0.2)) out.push(`word-break: ${r.pick(["break-all", "keep-all", "break-word"])}`);
    if (r.chance(0.15)) out.push(`line-break: ${r.pick(["anywhere", "loose", "normal", "strict"])}`);
    if (r.chance(0.15)) out.push(`hyphens: ${r.pick(["none", "manual"])}`);
    if (r.chance(0.15)) out.push(`white-space: ${r.pick(["nowrap", "pre-wrap", "pre", "pre-line", "break-spaces"])}`);
    return out;
  },
  /** Has the kinds for text use blocks and tables as well, though no blocks in a span. */
  blocks: () => [],
  /** Has fieldsets with a legend among the boxes. */
  fieldset: () => [],
  /** Has fields and buttons among the boxes. */
  field: (r) => (r.chance(0.2) ? [`width: ${r.pick(["100%", "50%", "calc(50% + 10px)", "min-content"])}`] : []),
  /** Lists among the boxes, and what makes their markers. */
  list(r) {
    const out = [];
    const svg = () => encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="${r.int(3, 20)}" height="${r.int(3, 30)}"/>`);
    const image = () => r.pick(["linear-gradient(red, blue)", "linear-gradient(red, blue)"]);
    if (r.chance(0.35)) out.push(`list-style-type: ${r.pick(["disc", "circle", "square", "decimal", "decimal", "lower-roman", "upper-alpha", "disclosure-open", "disclosure-closed", "'- '", "'ab'", "none"])}`);
    if (r.chance(0.06)) out.push(`list-style-image: ${image()}`);
    if (r.chance(0.25)) out.push(`list-style-position: ${r.pick(["inside", "inside", "outside"])}`);
    if (r.chance(0.12)) out.push(`--m: ${r.int(0, MARKER_RULES.length - 1)}`);
    if (r.chance(0.12)) out.push(`font-size: ${r.pick([0, 6, 10, 12.5, 14, 17, 21.3, 28, 40])}px`);
    if (r.chance(0.12)) out.push(`line-height: ${r.pick(["1", "1.5", "normal", "12px", "33px"])}`);
    if (r.chance(0.06)) out.push(`display: ${r.pick(["list-item", "list-item", "inline-block", "flex"])}`);
    if (r.chance(0.06)) out.push(r.pick(["text-align: center", "text-align: right", "text-indent: 17px", "letter-spacing: 2px", "white-space: pre", "overflow: hidden", "text-transform: uppercase"]));
    return out;
  },
  /** Where words are hyphenated, with words and languages of their own. */
  hyphens(r) {
    const out = [];
    if (r.chance(0.6)) out.push(`hyphens: ${r.pick(["auto", "auto", "auto", "auto", "manual", "none"])}`);
    if (r.chance(0.1)) out.push(`hyphenate-limit-chars: ${r.pick(["auto", "8", "5 3", "5 2 4", "auto auto 5", "7 4 3"])}`);
    if (r.chance(0.08)) out.push(`hyphenate-character: ${r.pick(["auto", "'-'", "'=='", "''"])}`);
    if (r.chance(0.35)) out.push(`width: ${r.pick([`${r.int(1, 200)}px`, `${r.int(30, 120)}.${r.int(1, 9)}px`, "min-content", "fit-content"])}`);
    if (r.chance(0.1)) out.push(`text-transform: ${r.pick(["lowercase", "capitalize"])}`);
    return out;
  },
  /** How lines are placed and spaced. */
  lines(r) {
    const out = [];
    if (r.chance(0.2)) out.push(`text-indent: ${r.pick(["12px", "-9px", "10%", "15px hanging", "15px each-line", "11px hanging each-line"])}`);
    if (r.chance(0.3)) out.push(`text-align: ${r.pick(["center", "right", "end", "justify", "justify"])}`);
    if (r.chance(0.15)) out.push(`text-align-last: ${r.pick(["center", "right", "justify", "start"])}`);
    if (r.chance(0.12)) out.push(`letter-spacing: ${r.pick(["1px", "2.5px", "-0.5px", "0.1em"])}`);
    if (r.chance(0.1)) out.push(`font-variant-caps: ${r.pick(["small-caps", "small-caps", "all-small-caps", "unicase"])}`);
    if (r.chance(0.12)) out.push(`word-spacing: ${r.pick(["3px", "7.5px", "-1px"])}`);
    if (r.chance(0.1)) out.push(`font-family: ${r.pick(["Liberation Mono", "Liberation Serif", "DejaVu Sans"])}`);
    return out;
  },
};

function FLEX_ITEM(r) {
  const out = [];
  if (r.chance(0.3)) out.push(`flex: ${r.pick(["1", "none", "0 1 auto", "2 1 0", "1 1 40px", "1 0 auto"])}`);
  if (r.chance(0.15)) out.push(`align-self: ${r.pick(["center", "flex-end", "stretch", "flex-start", "baseline"])}`);
  if (r.chance(0.08)) out.push("min-width: 0");
  if (r.chance(0.08)) out.push(`order: ${r.int(-1, 2)}`);
  return out;
}

const WORDS = "a of the note keeps every block in order while typing continues again".split(" ");
/** What comes between words, for the kinds of styles that care. */
const TABS = [" ", " ", "\t", "\t", "\t\t", "\n", " \t", "\t "];
const BREAKING = "well-known self-made/other extra\u00adordi\u00adnary (see) \"quoted\" 3.14 50% a.b.c https://example.com/path?x=1&y=2 漢字かな、交じり。 カッー한국어 no\u00a0break zero\u200bwidth word\u2014dash … I’m".split(" ");
const HYPHENATED = "preparation association international Extraordinary understanding (paragraphs) typographical, \u201cconsiderations\u201d self-contained representation responsibility's communication\u2014justification development information2 caf\u00e9teria na\u00efvely asso\u00adciation available menneskerettigheter kj\u00f8leskapsd\u00f8r utviklingsmilj\u00f8 \u00d8stlandssendingen sammenhengende arbeidsgiveravgift s\u00e6rskilt informasjonskapsler attende".split(" ");
const LANGUAGES = ["en", "en", "en-US", "en-GB", "nb", "nn", "no", "fi", ""];
const HEBREW = "שלום עולם".split(" ");

export function generate(seed, only) {
  const r = random(seed);
  const names = Object.keys(KINDS).filter((name) => (only ? only.includes(name) : !ONLY_WHEN_ASKED.includes(name)));
  const kinds = only ? names : names.filter((name) => name === "size" || r.chance(0.35));
  const words = kinds.includes("hyphens") ? [...WORDS, ...HYPHENATED, ...HYPHENATED] : kinds.includes("breaks") ? [...WORDS, ...BREAKING, ...BREAKING, ...(kinds.includes("rtl") ? HEBREW : [])] : WORDS;
  const most = kinds.some((kind) => ["clamp", "wrap", "breaks", "lines", "tabs", "hyphens"].includes(kind)) ? 25 : 7;
  const text = () => {
    let out = r.pick(words);
    for (let count = r.int(0, most - 1); count > 0; count--) out += (kinds.includes("tabs") ? r.pick(TABS) : " ") + r.pick(words);
    return out + r.pick(["", "", " "]);
  };
  const style = () => kinds.flatMap((kind) => KINDS[kind](r)).join("; ").replace(/(--q: \d+)$/, "$1;");
  const spans = () => (kinds.includes("caption") ? ["rowspan", "colspan"].filter(() => r.chance(0.15)).map((name) => [name, "2"]) : []);
  const table = (depth) => [
    "table",
    [style(), r.chance(0.3) ? "border-spacing: 0" : "", r.chance(0.2) ? "table-layout: fixed" : ""].filter(Boolean).join("; "),
    [...(kinds.includes("caption") ? Array.from({ length: r.pick([1, 1, 1, 2]) }, () => ["caption", style().replace(/display: [^;]*/g, ""), content(depth + 2)]) : []), ["tbody", "", Array.from({ length: r.int(1, 3) }, () => ["tr", "", Array.from({ length: r.int(1, 3) }, () => ["td", style().replace(/display: [^;]*/g, ""), content(depth + 2), spans()])])]],
  ];
  const field = () => {
    const tag = r.pick(["input", "input", "textarea", "button"]);
    return [tag, style(), tag === "button" ? [text()] : [], tag === "input" ? [["value", r.pick(["", "text"])]] : []];
  };
  const fieldset = (depth) => {
    const legend = ["legend", style(), content(depth + 2), r.chance(0.2) ? [["align", r.pick(["center", "right"])]] : []];
    const inside = content(depth + 1);
    inside.splice(r.chance(0.8) ? 0 : inside.length, 0, legend);
    return ["fieldset", style(), inside];
  };
  const list = (depth) => {
    const items = Array.from({ length: r.int(1, 4) }, () => ["li", style(), content(depth + 2), r.chance(0.08) ? [["value", String(r.pick([-3, 0, 9, 120]))]] : []]);
    return [r.pick(["ul", "ol"]), `${r.chance(0.3) ? "margin: 0; " : ""}${style()}`, items, r.chance(0.1) ? [["start", "8"]] : []];
  };
  // Text kinds have more text and no blocks among it.
  const inText = most === 25 && !kinds.includes("blocks");
  const language = (depth) => (kinds.includes("hyphens") && r.chance(depth ? 0.2 : 0.9) ? [["lang", r.pick(LANGUAGES)]] : []);
  const node = (depth, inSpan) => {
    if (inSpan) return ["span", style(), content(depth + 1, true), language(depth)];
    if (inText) return [depth ? "span" : "div", style(), content(depth + 1), language(depth)];
    if (kinds.includes("table") && depth < 3 && r.chance(0.25)) return table(depth);
    if (kinds.includes("field") && r.chance(0.25)) return field();
    if (kinds.includes("fieldset") && r.chance(0.3)) return fieldset(depth);
    if (kinds.includes("list") && depth < 3 && r.chance(depth ? 0.4 : 0.9)) return list(depth);
    if (kinds.includes("fit") && depth && r.chance(0.35)) {
      return r.chance(0.6) ? ["textarea", `font: inherit; ${style()}`, r.chance(0.8) ? [text()] : []] : ["canvas", style(), [], [["width", "40"], ["height", "30"]]];
    }
    const tag = r.pick(["div", "div", "div", "div", "span", "p"]);
    return [tag, style(), content(depth + 1, tag === "span" && kinds.includes("blocks"))];
  };
  const content = (depth, inSpan) => {
    const count = depth > 3 ? 0 : r.pick([0, 1, 1, 2, 2, 3, 4]);
    const out = [];
    for (let i = 0; i < count; i++) out.push(r.chance(0.25) ? text() : node(depth, inSpan));
    if (count === 0 && r.chance(0.5)) out.push(text());
    return out;
  };
  return [node(0), ...(r.chance(0.5) ? [node(0)] : [])];
}

/** What Chromium measures, and nothing for a page that crashes it, as a few with containers do. */
async function measureChromium(browser, pages, text) {
  const tab = await browser.newPage({ viewport: VIEWPORT });
  try {
    await tab.setContent(`<!doctype html><style>${CSS}</style><body>`);
    return await measurePages(tab, pages, text, options.hits);
  } catch (error) {
    if (!/crashed/i.test(String(error))) throw error;
    if (pages.length === 1) return [null];
    const half = Math.ceil(pages.length / 2);
    return [...(await measureChromium(browser, pages.slice(0, half), text)), ...(await measureChromium(browser, pages.slice(half), text))];
  } finally {
    await tab.close();
  }
}

/** For each page a list with the eight fields of each element. */
async function measurePages(tab, pages, text, hits) {
  const out = [];
  for (let at = 0; at < pages.length; at += 400) {
    out.push(
      ...(await tab.evaluate(([pages, text, hits]) => {
        const texts = [];
        const build = (parent, children, nodes) => {
          for (const child of children) {
            if (typeof child === "string") {
              const node = document.createTextNode(child);
              parent.append(node);
              texts.push(node);
              continue;
            }
            const element = document.createElement(child[0]);
            element.setAttribute("style", child[1]);
            for (const [name, value] of child[3] ?? []) element.setAttribute(name, value);
            nodes.push(element);
            build(element, child[2], nodes);
            parent.append(element);
          }
        };
        const range = document.createRange();
        const characters = (node) => {
          const out = [];
          let at = 0;
          for (const char of node.data) {
            range.setStart(node, at);
            range.setEnd(node, (at += char.length));
            const rect = [...range.getClientRects()].at(-1);
            out.push(...(rect ? [rect.x, rect.y, rect.width, rect.height] : [0, 0, -1, 0]));
          }
          return out;
        };
        return pages.map((page) => {
          document.body.replaceChildren();
          texts.length = 0;
          document.body.offsetWidth;
          const nodes = [];
          const all = document.createDocumentFragment();
          build(all, page, nodes);
          document.body.append(all);
          const boxes = nodes.map((e) => {
            const rect = e.getBoundingClientRect();
            return [rect.x, rect.y, rect.width, rect.height, e.clientWidth, e.clientHeight, e.scrollWidth, e.scrollHeight];
          });
          const measured = text ? [...boxes, ...texts.map(characters)] : boxes;
          if (hits) {
            const at = [];
            for (let y = 0; y < innerHeight; y += hits[1]) {
              for (let x = 0; x < innerWidth; x += hits[0]) at.push(nodes.indexOf(document.elementFromPoint(x, y)));
            }
            measured.push(at);
          }
          return measured;
        });
      }, [pages.slice(at, at + 400), text, hits && HIT_STEPS])),
    );
  }
  return out;
}

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-pages-"));

async function measureVellium(binary, pages) {
  const file = path.join(scratch, "pages");
  fs.writeFileSync(file, pages.map((page) => JSON.stringify(page)).join("\n"));
  await new Promise((resolve, reject) => {
    const child = spawn(binary, ["--ignored", "--exact", "pages::measures_pages"], {
      env: { ...process.env, VELLIUM_PAGES: file, VELLIUM_PAGES_CSS: CSS, ...(options.text && { VELLIUM_PAGES_TEXT: "1" }), ...(options.hits && { VELLIUM_PAGES_HITS: HIT_STEPS.join() }) },
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 600_000,
    });
    let log = "";
    child.stdout.on("data", (data) => (log += data));
    child.stderr.on("data", (data) => (log += data));
    child.on("exit", (code) => (code === 0 ? resolve() : reject(new Error(log.slice(-2000)))));
  });
  return fs.readFileSync(`${file}.out`, "utf8").trimEnd().split("\n").map((line) => JSON.parse(line));
}

const elementsIn = (nodes) => nodes.reduce((sum, node) => sum + (typeof node === "string" ? 0 : 1 + elementsIn(node[2])), 0);

/** The fields that differ, as `[element, field, Chromium's value, ours]`. */
function differences(theirs, ours, page) {
  if (!theirs) return [];
  if (!ours) return [[0, "panic", 0, 0]];
  const out = [];
  const elements = elementsIn(page);
  theirs.forEach((values, element) => {
    if (options.hits && element === theirs.length - 1) {
      const off = (at) => values[at] !== ours[element][at];
      const columns = Math.ceil(VIEWPORT.width / HIT_STEPS[0]);
      // Edges are rounded in other ways, so one point is no difference.
      const wrong = values.findIndex((_, at) => at % columns && off(at) && off(at - 1));
      if (wrong >= 0) out.push([values[wrong], `hit ${(wrong % columns) * HIT_STEPS[0]} ${Math.floor(wrong / columns) * HIT_STEPS[1]}`, values[wrong], ours[element][wrong]]);
      return;
    }
    if (element >= elements) {
      values.forEach((value, i) => {
        const found = ours[element][i];
        // What has no width, as the space where a line wraps, has no place.
        const width = i - (i % 4) + 2;
        if (i % 4 === 3 || (values[width] <= 0 && ours[element][width] <= 0)) return;
        if (Math.abs(value - found) > TEXT_TOLERANCE) out.push([element, `character ${i >> 2} ${"xywh"[i % 4]}`, value, found]);
      });
      return;
    }
    let moved = false;
    values.forEach((value, field) => {
      const found = ours[element][field];
      const off = Math.abs(value - found);
      // Chromium rounds the two edges of a box, so a size can be one more.
      const wrong = field < 4 ? off > RECT_TOLERANCE : off > 1;
      if (field < 4) moved ||= wrong;
      if (wrong) out.push([element, FIELDS[field], value, found]);
    });
  });
  return out;
}

/** Every page that is one step smaller. */
function* smaller(page) {
  const paths = [];
  const visit = (children, at) =>
    children.forEach((child, index) => {
      paths.push([...at, index]);
      if (typeof child !== "string") visit(child[2], [...at, index]);
    });
  visit(page, []);
  const edit = (at, change) => {
    const copy = structuredClone(page);
    let list = copy;
    for (const index of at.slice(0, -1)) list = list[index][2];
    change(list, at.at(-1));
    return copy;
  };
  for (const at of paths) {
    yield edit(at, (list, i) => list.splice(i, 1));
    yield edit(at, (list, i) => typeof list[i] !== "string" && list.splice(i, 1, ...list[i][2]));
    let node;
    edit(at, (list, i) => (node = list[i]));
    if (typeof node === "string") {
      const words = node.trim().split(" ");
      if (words.length > 1) {
        yield edit(at, (list, i) => (list[i] = words.slice(1).join(" ")));
        yield edit(at, (list, i) => (list[i] = words.slice(0, -1).join(" ")));
      }
      if (node !== node.trim()) yield edit(at, (list, i) => (list[i] = node.trim()));
      continue;
    }
    if (node[0] === "p" || node[0] === "span") yield edit(at, (list, i) => (list[i][0] = "div"));
    for (const k of (node[3] ?? []).keys()) yield edit(at, (list, i) => list[i][3].splice(k, 1));
    const styles = node[1].split("; ").filter(Boolean);
    for (let k = 0; k < styles.length; k++) {
      yield edit(at, (list, i) => (list[i][1] = styles.toSpliced(k, 1).join("; ")));
      const rounded = styles[k].replace(/(\d+)\.\d+/g, "$1");
      const tens = styles[k].replace(/\b(\d*)[1-9](px|%)/g, (_, rest, unit) => `${rest || 1}0${unit}`);
      for (const value of new Set([rounded, tens])) {
        if (value !== styles[k]) yield edit(at, (list, i) => (list[i][1] = styles.with(k, value).join("; ")));
      }
    }
  }
}

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** Candidates of one page that are tried together. */
const WINDOW = 16;

/** Makes all pages small at once, as each start of Vellium takes a while. */
async function reduce(compare, pages) {
  // Where to go on in the smaller pages, and how many failed in a row.
  const at = pages.map(() => 0);
  const failed = pages.map(() => 0);
  const deadline = Date.now() + Number(options.seconds) * 1000;
  while (Date.now() < deadline) {
    const candidates = [];
    pages.forEach((page, index) => {
      const all = [...smaller(page.tree)].filter((next) => !same(next, page.tree));
      if (failed[index] >= all.length) return;
      for (let k = 0; k < Math.min(WINDOW, all.length); k++) candidates.push([index, all[(at[index] + k) % all.length]]);
    });
    if (!candidates.length) break;
    const found = await compare(candidates.map(([, tree]) => tree));
    const taken = new Set();
    candidates.forEach(([index, tree], i) => {
      if (taken.has(index)) return;
      if (!found[i].length || kindOf(found[i]) !== kindOf(pages[index].found)) {
        at[index]++;
        failed[index]++;
        return;
      }
      taken.add(index);
      failed[index] = 0;
      pages[index] = { ...pages[index], tree, found: found[i] };
    });
  }
  return pages;
}

/** Whether a box is misplaced, or only its scrollbars or scroll size differ. */
function kindOf(found) {
  const fields = found.map(([, field]) => field);
  if (fields[0] === "panic") return "panic";
  if (fields.includes("width") || fields.includes("height")) return "size";
  if (fields.includes("x") || fields.includes("y")) return "place";
  if (fields.some((field) => field.startsWith("character"))) return "text";
  if (fields.every((field) => field.startsWith("hit"))) return "hit";
  return fields.some((field) => field.startsWith("client")) ? "client" : "scroll";
}

const html = (nodes) =>
  nodes.map((node) => (typeof node === "string" ? node : `<${node[0]}${node[1] && ` style="${node[1]}"`}${(node[3] ?? []).map(([name, value]) => ` ${name}="${value}"`).join("")}>${html(node[2])}</${node[0]}>`)).join("");

const { values: options } = parseArgs({
  options: {
    test: { type: "string" },
    seeds: { type: "string", default: "0..1000" },
    reduce: { type: "string", default: "0" },
    seconds: { type: "string", default: "50" },
    only: { type: "string" },
    text: { type: "boolean", default: false },
    hits: { type: "boolean", default: false },
    pages: { type: "string" },
    out: { type: "string" },
    record: { type: "string" },
  },
});
const browser = await chromium.launch({ ...chromiumRenderOptions(), executablePath: findChromiumPath() });
try {
  if (options.record) {
    const tab = await browser.newPage({ viewport: VIEWPORT });
    const cases = fs.readFileSync(options.record, "utf8").trim().split("\n").map((line) => JSON.parse(line));
    fs.writeFileSync(options.record, (await recordCases(tab, cases)).map((line) => JSON.stringify(line)).join("\n") + "\n");
    process.exitCode = 0;
  } else await compareAll();
} finally {
  await browser.close();
  fs.rmSync(scratch, { recursive: true });
}

/** A case can have rules of its own in `css`. */
async function recordCases(tab, cases) {
  const groups = Map.groupBy(cases, ({ css }) => css ?? "");
  const recorded = new Map();
  for (const [css, group] of groups) {
    await tab.setContent(`<!doctype html><style>${CSS}${css}</style><body>`);
    (await recordGroup(tab, group)).forEach((one, i) => recorded.set(group[i], one));
  }
  return cases.map((one) => recorded.get(one));
}

async function recordGroup(tab, cases) {
  const trees = await tab.evaluate((cases) => {
    const read = (parent) => [...parent.childNodes].map((node) => (node.nodeType === 3 ? node.data : [node.localName, node.getAttribute("style") ?? "", read(node), [...node.attributes].filter(({ name }) => name !== "style").map(({ name, value }) => [name, value])]));
    return cases.map(({ html }) => {
      const body = document.createElement("template");
      body.innerHTML = html;
      return read(body.content);
    });
  }, cases);
  const measured = await measurePages(tab, trees, true);
  return cases.map((one, i) => ({ ...one, boxes: measured[i].map((values) => values.map((value) => Math.round(value * 100) / 100)) }));
}

async function compareAll() {
  const compare = async (trees) => {
    if (!trees.length) return [];
    const [theirs, ours] = await Promise.all([measureChromium(browser, trees, options.text), measureVellium(options.test, trees)]);
    return trees.map((_, i) => differences(theirs[i], ours[i], trees[i]));
  };
  const [from, to] = options.seeds.split("..").map(Number);
  const pages = options.pages
    ? fs.readFileSync(options.pages, "utf8").trim().split("\n").map((line, seed) => ({ seed, tree: JSON.parse(line) }))
    : Array.from({ length: to - from }, (_, i) => ({ seed: from + i, tree: generate(from + i, options.only?.split(",")) }));
  const found = await compare(pages.map((page) => page.tree));
  let wrong = pages.map((page, i) => ({ ...page, found: found[i] })).filter((page) => page.found.length);
  console.log(`${browser.version()}: ${wrong.length} of ${pages.length} pages differ (${((100 * wrong.length) / pages.length).toFixed(2)}%)`);
  // The smallest pages first, as they take the least time.
  wrong.sort((a, b) => JSON.stringify(a.tree).length - JSON.stringify(b.tree).length);
  if (Number(options.reduce)) wrong = await reduce(compare, wrong.slice(0, Number(options.reduce)));
  if (options.out) {
    fs.writeFileSync(options.out, wrong.map((page) => JSON.stringify({ ...page, kind: kindOf(page.found), html: html(page.tree) })).join("\n") + "\n");
  }
}
