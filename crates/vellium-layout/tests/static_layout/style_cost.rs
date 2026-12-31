// SPDX-License-Identifier: MIT
//! A page of nested components with inline styles, whose rules use variables of
//! the root element and of the components, and what changes that reach every
//! element cost its styles.
//! `cargo test --release -p vellium-layout --test static_layout style_cost -- --ignored --nocapture --test-threads 1`
//! prints the medians, with `VELLIUM_STYLE_CASE=theme` only for one case.
use std::fmt::Write;
use std::time::{Duration, Instant};

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, FrameInput, Query},
    journal::{ElementState, Opcode},
};

use super::{BODY, Fixture, HTML, accessibility::engine, editor::Edits, query_tests::input};

/// Several hundred rules as those of a component library with utilities.
fn component_css() -> String {
    let mut css = String::new();
    for (selector, light) in [(":root", 92), (":root.dark, :root[data-theme=dark]", 24)] {
        write!(css, "{selector} {{").unwrap();
        for index in 0..200 {
            let hue = (index * 37) % 360;
            write!(css, "--c{index}: oklch(0.{light} 0.08 {hue});").unwrap();
        }
        for index in 0..20 {
            write!(css, "--r{index}: var(--c{});", index * 7).unwrap();
        }
        css += "}\n";
    }
    css += ":root { --few: 1; --many: #345; --radius: 6px; --font: sans-serif;";
    for index in 0..40 {
        write!(css, "--s{index}: {}px;", index / 4).unwrap();
    }
    css += "}
        * { box-sizing: border-box; border: 0 solid var(--c3) }
        body { margin: 0; font: 14px/1.4 var(--font); color: var(--r0); background: var(--r1) }
        .row { position: absolute; left: 0; right: 0; height: 40px; display: flex; gap: var(--s8);
            padding: var(--s16) var(--s32); border-bottom: 1px solid var(--r2) }
        .row:hover { background: var(--r3) }
        .row.active { background: color-mix(in srgb, var(--r4) 20%, transparent) }
        .main { display: flex; align-items: center; gap: var(--s8); min-width: 0; flex: 1 }
        .row .main { border-left: 2px solid var(--accent, transparent) }
        .avatar { width: 24px; height: 24px; border-radius: 12px; color: var(--c9) }
        .stack { display: flex; flex-direction: column }
        a { color: var(--many); text-decoration: none }
        a:hover { text-decoration: underline }
        .label { font-weight: 600 }
        .meta { margin: 0; color: var(--r5); font-size: 12px }
        .badge { --badge: var(--c12); background: var(--badge); border-radius: var(--radius); padding: 0 var(--s16) }
        .progress { height: 4px; width: 80px; background: var(--r6); border-radius: 2px; overflow: hidden }
        .bar { height: 100%; background: var(--many) }
        .actions { display: flex; gap: var(--s8) }
        .btn { --btn-bg: var(--c20); --btn-color: var(--c21); --btn-pad: var(--s16); cursor: pointer;
            background: var(--btn-bg); color: var(--btn-color); padding: 0 var(--btn-pad);
            border: 1px solid var(--r7); border-radius: var(--radius); display: inline-flex }
        .btn-ghost { --btn-bg: transparent; --btn-color: var(--r8) }
        .btn:hover { --btn-bg: var(--c23) }
        .icon { width: 12px; height: 12px; display: inline-block; background: currentcolor }
        .check { display: flex }
        .box { width: 12px; height: 12px; border: 1px solid var(--many) }
        .rare { opacity: var(--few) }
        .row:has(.btn:hover) { outline: 1px solid var(--r9) }
        body:has(.btn-ghost:hover) .icon { opacity: 0.9 }
        body.wide .none { color: red }
        @media (min-width: 700px) { .meta { font-size: 13px } .rare { margin-left: 4px } }
    ";
    for index in 0..150 {
        write!(
            css,
            ".text-{index} {{ color: var(--c{index}) }} .text-{index}:hover {{ color: var(--r{}) }}
            .bg-{index} {{ background-color: var(--c{index}) }}
            .m-{index} {{ margin-left: {index}px }}",
            index % 20
        )
        .unwrap();
    }
    css
}

/// Rows of 19 elements, one button of which is returned. Each row has a place of
/// its own, and with `own` a variable as well, which most rows share with others.
fn rows(edits: &mut Edits, count: usize, own: bool) -> u32 {
    let list = edits.element(BODY, "div", &[("class", "list")]);
    let mut button = 0;
    for index in 0..count {
        let class = match index % 9 {
            3 => "row active",
            5 => "row rare",
            _ => "row",
        };
        let mut top = format!("top: {}px", index * 40);
        if own {
            write!(
                top,
                "; position: absolute; --accent: var(--c{})",
                index % 12
            )
            .unwrap();
        }
        let row = edits.element(list, "div", &[("class", class), ("style", &top)]);
        let main = edits.element(row, "div", &[("class", "main")]);
        let color = format!("background-color: hsl({} 60% 50%)", index * 7 % 360);
        let avatar = edits.element(main, "span", &[("class", "avatar"), ("style", &color)]);
        let initials = edits.element(avatar, "span", &[("class", "label")]);
        edits.text(initials, "ab");
        let stack = edits.element(main, "div", &[("class", "stack")]);
        let title = edits.element(stack, "a", &[("href", "#x")]);
        let label = edits.element(title, "span", &[("class", "label")]);
        edits.text(label, "title");
        let meta = edits.element(stack, "p", &[("class", "meta")]);
        let text = format!("badge text-{}", index % 30);
        let badge = edits.element(meta, "span", &[("class", &text)]);
        edits.text(badge, "new");
        let time = edits.element(meta, "time", &[]);
        edits.text(time, "today");
        let progress = edits.element(main, "div", &[("class", "progress")]);
        let width = format!("width: {}%", index % 100);
        edits.element(progress, "div", &[("class", "bar"), ("style", &width)]);
        let actions = edits.element(row, "div", &[("class", "actions")]);
        for class in ["btn", "btn btn-ghost"] {
            let kind = edits.element(actions, "button", &[("class", class)]);
            edits.element(kind, "span", &[("class", "icon")]);
            if index == count / 2 {
                button = kind;
            }
        }
        let check = edits.element(actions, "label", &[("class", "check")]);
        edits.element(check, "span", &[("class", "box")]);
    }
    button
}

fn style_of(engine: &mut StaticDocument<'_>, frame: &FrameInput<'_>) {
    let query = Query::ComputedStyle {
        node: NodeId::from_raw(HTML),
        pseudo: None,
        property: "color",
    };
    engine.query(frame, query).unwrap();
}

#[test]
#[ignore = "prints timings"]
fn style_cost() {
    let only = std::env::var("VELLIUM_STYLE_CASE").ok();
    let runs = std::env::var("VELLIUM_STYLE_RUNS").map_or(15, |runs| runs.parse().unwrap());
    for own in [false, true] {
        measure(only.as_deref(), runs, own);
    }
}

/// The medians for the page, or with `own` for the one whose rows have a variable.
fn measure(only: Option<&str>, runs: usize, own: bool) {
    let pack = Fixture::new(&component_css()).pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let button = rows(&mut edits, 600, own);
    edits.flush(&mut [&mut engine]);
    let mut frame = input();
    engine.update_layout(&frame).unwrap();
    for name in [
        "theme", "class", "few", "many", "cursor", "color", "media", "has",
    ] {
        if only.is_some_and(|only| only != name) {
            continue;
        }
        let mut times: Vec<Duration> = Vec::new();
        for run in 0..=runs {
            let odd = run % 2 == 1;
            let pick = |a, b| if odd { a } else { b };
            match name {
                "theme" => edits.attribute(HTML, "data-theme", pick("light", "dark")),
                "class" => edits.attribute(HTML, "class", pick("", "dark")),
                "few" => edits.inline_style(HTML, "--few", pick("0.5", "0.7")),
                "many" => edits.inline_style(HTML, "--many", pick("#123", "#246")),
                "cursor" => edits.inline_style(BODY, "cursor", pick("wait", "")),
                "color" => edits.inline_style(BODY, "color", pick("#123", "")),
                "media" => frame.tick.viewport.css.width = if odd { 720.0 } else { 640.0 },
                _ => {
                    let hover = ElementState::HOVER.bits();
                    edits.record(Opcode::SetState, button, if odd { hover } else { 0 }, hover);
                }
            }
            let start = Instant::now();
            edits.flush(&mut [&mut engine]);
            style_of(&mut engine, &frame);
            let time = start.elapsed();
            // The next run starts from a page that is laid out. The first one
            // fills what is kept between runs.
            engine.update_layout(&frame).unwrap();
            if run > 0 {
                times.push(time);
            }
        }
        times.sort();
        let median = times[times.len() / 2].as_secs_f64() * 1000.0;
        println!(
            "{name:<8} {median:>8.2} ms{}",
            if own { "  own" } else { "" }
        );
    }
}
