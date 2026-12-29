// SPDX-License-Identifier: MIT
//! A page whose rules take their colors and sizes from variables on the root,
//! and what it costs to switch them.
//! `cargo test --release -p vellium-layout --test static_layout theme_cost -- --ignored --nocapture --test-threads 1`
//! prints the medians, with `VELLIUM_THEME_CASE=keystroke` only for one case.
use std::fmt::Write;
use std::time::{Duration, Instant};

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query},
};

use super::{
    BODY, Fixture, HTML,
    accessibility::engine,
    editor::{Edits, sentence},
    query_tests::input,
};

/// About 300 variables that switch with an attribute on the root, and rules
/// for text, inline elements and components that use some of them.
pub(super) fn theme_css() -> String {
    let mut css = String::new();
    for (selector, light) in [(":root", 92), (":root[data-theme=dark]", 24)] {
        write!(css, "{selector} {{").unwrap();
        for index in 0..240 {
            let hue = (index * 37) % 360;
            write!(css, "--c{index}: oklch(0.{light} 0.08 {hue});").unwrap();
        }
        for index in 0..40 {
            write!(css, "--s{index}: {}px;", index / 4).unwrap();
        }
        for index in 0..20 {
            let from = index * 3;
            write!(
                css,
                "--m{index}: color-mix(in oklch, var(--c{from}) 70%, var(--c{}));",
                from + 1
            )
            .unwrap();
        }
        css += "}\n";
    }
    css += "
        * { box-sizing: border-box; border-color: var(--c3) }
        body { margin: 0; font: 15px/1.5 sans-serif; color: var(--c0); background: var(--c1) }
        p { margin: 0 0 var(--s32); padding: 0 var(--s8) }
        .lead { color: var(--m0); font-size: 17px }
        .note { background: color-mix(in oklch, var(--c4) 12%, transparent); border-left: 3px solid var(--c5) }
        .quote { border-left: 3px solid var(--m2); font-style: italic }
        .active { background: var(--c9) }
        strong { color: var(--m3); font-weight: 600 }
        em { color: color-mix(in srgb, var(--c6) 80%, currentcolor) }
        a { color: var(--c7); text-decoration: underline; text-decoration-color: var(--m4) }
        a:hover { color: var(--c8) }
        code { font-family: monospace; font-size: 13px; background: var(--c10); border-radius: var(--s8); padding: 0 var(--s16) }
        .tag { background: linear-gradient(var(--c11), color-mix(in oklch, var(--c11) 60%, var(--c1))); border-radius: 4px; padding: 0 4px }
        mark { background-color: var(--m5); color: var(--c12) }
        body.wide .none { color: red }
    ";
    for index in 0..240 {
        write!(
            css,
            ".u{index} {{ color: var(--c{index}); border-color: color-mix(in srgb, var(--c{index}) 40%, transparent) }}
            .u{index}:hover {{ background-color: var(--m{}) }}",
            index % 20
        )
        .unwrap();
    }
    css
}

/// Puts `count` paragraphs in the body and returns the text in the middle.
pub(super) fn paragraphs(edits: &mut Edits, count: usize) -> u32 {
    const KINDS: [&str; 8] = ["", "", "lead", "", "note", "", "quote", "note u7"];
    let editor = edits.element(BODY, "div", &[("class", "editor")]);
    let mut middle = 0;
    for index in 0..count {
        let p = match KINDS[index % 8] {
            "" => edits.element(editor, "p", &[]),
            class => edits.element(editor, "p", &[("class", class)]),
        };
        let text = edits.text(p, &sentence(index, 5));
        if index == count / 2 {
            middle = text;
        }
        for part in 0..3 + index % 2 {
            let (tag, class) = match (index + part * 3) % 7 {
                0 => ("strong", None),
                1 => ("em", None),
                2 => ("a", None),
                3 => ("code", None),
                4 => ("span", Some("tag")),
                5 => ("mark", None),
                _ => ("span", Some("u12")),
            };
            let inline = match (tag, class) {
                ("a", _) => edits.element(p, "a", &[("href", "#x")]),
                (tag, Some(class)) => edits.element(p, tag, &[("class", class)]),
                (tag, None) => edits.element(p, tag, &[]),
            };
            edits.text(inline, &sentence(index + part, 2));
            edits.text(p, " and ");
        }
    }
    middle
}

fn style_of(engine: &mut StaticDocument<'_>, node: u32) {
    let query = Query::ComputedStyle {
        node: NodeId::from_raw(node),
        pseudo: None,
        property: "color",
    };
    engine.query(&input(), query).unwrap();
}

fn median(samples: &mut [Duration]) -> f64 {
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1000.0
}

#[test]
#[ignore = "prints timings"]
fn theme_cost() {
    let only = std::env::var("VELLIUM_THEME_CASE").ok();
    let runs = std::env::var("VELLIUM_THEME_RUNS").map_or(11, |runs| runs.parse().unwrap());
    let wanted = |name: &str| only.as_ref().is_none_or(|only| only == name);
    let pack = Fixture::new(&theme_css()).pack();
    let frame = input();
    if wanted("load") {
        let (mut styled, mut all) = (Vec::new(), Vec::new());
        for _ in 0..runs.min(5) {
            let mut engine = engine(&pack);
            let mut edits = Edits::new();
            paragraphs(&mut edits, 10_000);
            edits.flush(&mut [&mut engine]);
            let start = Instant::now();
            style_of(&mut engine, HTML);
            styled.push(start.elapsed());
            engine.update_layout(&frame).unwrap();
            all.push(start.elapsed());
        }
        let (styled, all) = (median(&mut styled), median(&mut all));
        println!("load       style {styled:>8.2} ms  with layout {all:>8.2} ms");
    }
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let text = paragraphs(&mut edits, 10_000);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    for name in ["theme", "used", "unused", "class", "keystroke"] {
        if !wanted(name) {
            continue;
        }
        let (mut styled, mut all) = (Vec::new(), Vec::new());
        for run in 0..runs + 1 {
            let odd = run % 2 == 1;
            match name {
                "theme" => {
                    let theme = if odd { "light" } else { "dark" };
                    edits.attribute(HTML, "data-theme", theme);
                }
                "used" => {
                    let color = if odd { "#123" } else { "#246" };
                    edits.inline_style(HTML, "--c6", color);
                }
                "unused" => {
                    let color = if odd { "#123" } else { "#246" };
                    edits.inline_style(HTML, "--c200", color);
                }
                "class" => edits.attribute(BODY, "class", if odd { "wide" } else { "" }),
                _ => edits.set_text(text, &sentence(run, 5)),
            }
            let start = Instant::now();
            edits.flush(&mut [&mut engine]);
            style_of(&mut engine, HTML);
            let style = start.elapsed();
            if std::env::var_os("VELLIUM_THEME_STYLE").is_none() {
                engine.update_layout(&frame).unwrap();
            }
            // The first run fills what is kept between runs.
            if run > 0 {
                styled.push(style);
                all.push(start.elapsed());
            }
        }
        let (styled, all) = (median(&mut styled), median(&mut all));
        println!("{name:<10} style {styled:>8.2} ms  with layout {all:>8.2} ms");
    }
}
