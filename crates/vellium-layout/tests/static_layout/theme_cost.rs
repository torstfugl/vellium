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
    incremental::{Random, dump},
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

/// Variables and colors that switch on the root element, the body or any other
/// reach what uses them as they do in a page laid out anew after each edit.
/// `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds.
#[test]
fn switched_variables_match_a_full_layout() {
    const EDITS: [(&str, &[&str]); 22] = [
        ("--c0", &["red", "teal"]),
        ("--c1", &["transparent", "olive"]),
        ("--c3", &["red", "currentcolor"]),
        ("--c4", &["blue"]),
        ("--c6", &["green", "transparent"]),
        ("--c200", &["green"]),
        ("--s8", &["7px", "0px"]),
        ("color", &["red", "var(--c5)"]),
        ("cursor", &["wait"]),
        ("caret-color", &["red"]),
        ("scrollbar-color", &["currentcolor blue"]),
        ("background-color", &["currentcolor", "red"]),
        ("color-scheme", &["dark"]),
        ("font-size", &["18px"]),
        (
            "background-image",
            &[
                "linear-gradient(red, var(--c4))",
                "radial-gradient(blue, 20%, lime)",
                "linear-gradient(teal, 9px, currentcolor)",
            ],
        ),
        ("border-left-color", &["red", "transparent", "var(--c6)"]),
        ("border-top", &["2px solid", "2px solid var(--c4)"]),
        ("outline", &["2px solid red", "2px solid var(--c4)"]),
        ("outline-color", &["blue", "var(--c6)"]),
        ("text-decoration-line", &["underline", "none"]),
        ("text-decoration-color", &["red", "var(--c4)"]),
        ("display", &["inline-block", "contents"]),
    ];
    let css = format!(
        "{}
        .bars::-webkit-scrollbar {{ width: 9px; background: currentcolor }}
        .bars::-webkit-scrollbar-thumb {{ background: var(--c4) }}
        .marked::before {{ content: 'm'; color: var(--c6) }}
        .hidden {{ display: none }}
        ::selection {{ background: var(--c4) }}",
        theme_css()
    );
    let pack = Fixture::new(&css).pack();
    let others = std::env::var("VELLIUM_LAYOUT_SEEDS").ok();
    // These need new scrollbars for a color of the root element or the body.
    let more: &[u64] = if others.is_some() {
        &[]
    } else {
        &[101, 180, 329]
    };
    let seeds = others.unwrap_or_else(|| "0..24".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let mut kept = 0;
    let seeds = from.parse::<u64>().unwrap()..to.parse().unwrap();
    for seed in seeds.chain(more.iter().copied()) {
        let mut random = Random(seed * 7919 + 1);
        let frame = input();
        let mut updated = engine(&pack);
        let mut reference = engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        let text = paragraphs(&mut edits, random.pick(&[4, 30]));
        if random.below(3) == 0 {
            edits.text(BODY, "right in the body");
        }
        if random.below(2) == 0 {
            edits.select((text, 1), (text, 6));
        }
        let mut elements: Vec<u32> = edits.tags.keys().copied().collect();
        elements.sort_unstable();
        let mut log = String::new();
        for _ in 0..20 {
            for _ in 0..=random.below(3) {
                let node = match random.below(6) {
                    0..=2 => HTML,
                    3 => BODY,
                    _ => elements[random.below(elements.len())],
                };
                match random.below(5) {
                    0 => {
                        let theme = random.pick(&["dark", "light"]);
                        edits.attribute(HTML, "data-theme", theme);
                        writeln!(log, "theme {theme}").unwrap();
                    }
                    1 => {
                        let class = random.pick(&["", "wide", "bars", "marked", "u9", "hidden"]);
                        edits.attribute(node, "class", class);
                        writeln!(log, "{node} class {class}").unwrap();
                    }
                    _ => {
                        let (name, values) = random.pick(&EDITS);
                        if name == "display" && node <= BODY {
                            continue;
                        }
                        let value = match random.below(3) {
                            0 => "",
                            _ => random.pick(values),
                        };
                        edits.inline_style(node, name, value);
                        writeln!(log, "{node} {name}: {value}").unwrap();
                    }
                }
            }
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&frame).unwrap();
            reference.update_layout(&frame).unwrap();
            let shown = dump(updated.snapshot().0);
            assert_eq!(shown, dump(reference.snapshot().0), "seed {seed}\n{log}");
            kept += usize::from(updated.layout_counts().layouts_recomputed == 0);
        }
    }
    assert!(kept > 40, "{kept}");
}

/// A variable that switches on the root element lays out nothing where only
/// colors use it.
#[test]
fn a_variable_on_the_root_lays_out_nothing() {
    let pack = Fixture::new(&format!("{} em {{ color: var(--c100) }}", theme_css())).pack();
    let mut updated = engine(&pack);
    let mut edits = Edits::new();
    paragraphs(&mut edits, 40);
    edits.flush(&mut [&mut updated]);
    updated.update_layout(&input()).unwrap();
    for (name, paints) in [("--c100", true), ("--c200", false)] {
        edits.inline_style(HTML, name, "red");
        edits.flush(&mut [&mut updated]);
        updated.update_layout(&input()).unwrap();
        let counts = updated.layout_counts();
        assert_eq!(counts.layouts_recomputed, 0, "{name}");
        assert_eq!(counts.paragraphs_shaped, 0, "{name}");
        // The viewport, the root element and the body are looked at in any case.
        assert_eq!(counts.fragments_changed > 3, paints, "{name}: {counts}");
    }
}
