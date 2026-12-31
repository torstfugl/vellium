// SPDX-License-Identifier: MIT
//! New styles on the body element, in place of a new layout of the page.
//! `cargo test --release -p vellium-layout --test static_layout page_style -- --ignored --nocapture`
//! prints what they cost.
use std::time::{Duration, Instant};

use vellium_layout::StaticDocument;
use vellium_types::{
    Size,
    engine::{DocumentEngine, ScrollbarTheme},
    render::resource_channel,
};

use super::{
    BODY, Fixture, HTML,
    accessibility::engine,
    editor::{Edits, sentence},
    incremental::{Random, dump},
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 15px/1.5 sans-serif }
    p { margin: 0 0 8px } .side { display: flex }";

/// Puts blocks right in the body or in an element in it, which it returns.
fn page(edits: &mut Edits, blocks: usize, wrapped: bool) -> u32 {
    let parent = if wrapped {
        let around = edits.create("div");
        edits.insert(BODY, around, 0);
        around
    } else {
        BODY
    };
    for index in 0..blocks {
        let block = edits.create("p");
        let text = edits.create_text(&sentence(index, 9));
        edits.insert(block, text, 0);
        edits.insert(parent, block, 0);
    }
    parent
}

/// Blocks right in the body keep their layout, as in any other element.
#[test]
fn a_new_style_for_the_body_lays_out_only_the_body() {
    let pack = Fixture::new(CSS).pack();
    let work = |blocks: usize, name: &str, value: &str| {
        let mut updated = engine(&pack);
        let mut reference = engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        page(&mut edits, blocks, false);
        let frame = input();
        let mut work = 0;
        for value in ["", value, ""] {
            edits.inline_style(BODY, name, value);
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&frame).unwrap();
            reference.update_layout(&frame).unwrap();
            let counts = updated.layout_counts();
            work = counts.layouts_recomputed + counts.boxes_visited;
            let shown = dump(updated.snapshot().0);
            assert_eq!(shown, dump(reference.snapshot().0), "{name}: {value}");
        }
        work
    };
    for (name, value) in [
        ("background-color", "red"),
        ("user-select", "none"),
        ("opacity", "0.5"),
        ("padding-top", "5px"),
    ] {
        let few = work(20, name, value);
        assert!(few < 40, "{name}: {few}");
        assert!(work(400, name, value) < few + 40, "{name}");
    }
}

/// A window of another size lays its text out in new lines, and makes neither
/// boxes nor glyphs again.
#[test]
fn a_new_window_size_shapes_no_text() {
    let pack = Fixture::new(&format!(
        "{CSS} code {{ padding: 0 2px }} i {{ position: relative; left: 3% }}"
    ))
    .pack();
    let mut updated = engine(&pack);
    let mut reference = engine(&pack).with_full_layout(true);
    let mut edits = Edits::new();
    let around = page(&mut edits, 50, true);
    let block = edits.element(around, "p", &[]);
    let code = edits.element(block, "code", &[]);
    edits.text(code, &sentence(1, 30));
    // Its place depends on the width however the lines wrap.
    let moved = edits.element(block, "i", &[]);
    edits.text(moved, "moved");
    edits.flush(&mut [&mut updated, &mut reference]);
    let mut frame = input();
    for width in [640.0, 120.0, 121.0, 640.0, 643.0] {
        frame.tick.viewport.css.width = width;
        updated.update_layout(&frame).unwrap();
        reference.update_layout(&frame).unwrap();
        let shown = dump(updated.snapshot().0);
        assert_eq!(shown, dump(reference.snapshot().0), "{width}");
    }
    let counts = updated.layout_counts();
    assert_eq!(counts.paragraphs_shaped, 0);
    // Most lines wrap where they did, so the text on them keeps its fragments.
    let nodes = updated.snapshot().0.nodes.len() as u64;
    assert!(counts.fragments_changed < nodes * 3 / 4);
    assert!(reference.layout_counts().paragraphs_shaped > 0);
}

/// What no size or place depends on reaches the elements inside without a
/// layout, and what nothing paints with reaches no fragment either.
#[test]
fn inherited_colors_lay_out_nothing() {
    let pack = Fixture::new(CSS).pack();
    for (name, value, paints) in [
        ("color", "red", true),
        ("cursor", "wait", true),
        ("pointer-events", "none", true),
        ("--unused", "1px", false),
    ] {
        let mut updated = engine(&pack);
        let mut reference = engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        let around = page(&mut edits, 100, true);
        let frame = input();
        for value in ["", value, ""] {
            edits.inline_style(around, name, value);
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&frame).unwrap();
            reference.update_layout(&frame).unwrap();
            let shown = dump(updated.snapshot().0);
            assert_eq!(shown, dump(reference.snapshot().0), "{name}: {value}");
        }
        let counts = updated.layout_counts();
        assert_eq!(counts.layouts_recomputed, 0, "{name}");
        assert_eq!(counts.paragraphs_shaped, 0, "{name}");
        // The lines around the text stay as they are.
        let changed = if paints { 201 } else { 0 };
        assert_eq!(counts.fragments_changed, changed, "{name}");
    }
}

/// Highlights are painted over text with the colors around it.
#[test]
fn highlighted_text_takes_new_colors() {
    let css = "
        ::selection { color: var(--ink); background-color: var(--mark) }
        .in { background-color: rgb(1 2 3 / 20%); padding: 0 2px }";
    let pack = Fixture::new(&format!("{CSS}{css}")).pack();
    let mut updated = engine(&pack);
    let mut reference = engine(&pack).with_full_layout(true);
    let mut edits = Edits::new();
    let around = edits.element(BODY, "div", &[]);
    let mut texts = Vec::new();
    for index in 0..6 {
        let block = edits.element(around, "p", &[]);
        let start = edits.create_text(&sentence(index, 9));
        edits.insert(block, start, 0);
        let inside = edits.element(block, "span", &[("class", "in")]);
        let end = edits.create_text(&sentence(index + 3, 5));
        edits.insert(inside, end, 0);
        texts.push([start, end]);
    }
    let frame = input();
    let mut step = |edits: &mut Edits, what: &str| {
        edits.flush(&mut [&mut updated, &mut reference]);
        updated.update_layout(&frame).unwrap();
        reference.update_layout(&frame).unwrap();
        let shown = dump(updated.snapshot().0);
        assert_eq!(shown, dump(reference.snapshot().0), "{what}");
    };
    edits.select((texts[1][0], 3), (texts[3][1], 4));
    step(&mut edits, "selected");
    for (name, value) in [
        ("color", "green"),
        ("--mark", "yellow"),
        ("--ink", "red"),
        ("cursor", "wait"),
        ("--mark", ""),
        ("color", ""),
    ] {
        edits.inline_style(around, name, value);
        step(&mut edits, &format!("{name}: {value}"));
    }
    edits.inline_style(around, "color", "blue");
    edits.select((texts[2][1], 1), (texts[4][0], 2));
    step(&mut edits, "both");
}

/// The text and the box in it keep their own colors, so only the inline element
/// around them is painted in another way.
#[test]
fn inline_boxes_take_new_colors_around_others_that_have_their_own() {
    let css = ".line { border-bottom: 2px solid } .own { color: green }";
    let pack = Fixture::new(&format!("{CSS}{css}")).pack();
    for inner in ["b", "button"] {
        let mut updated = engine(&pack);
        let mut reference = engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        let block = edits.element(BODY, "p", &[]);
        let line = edits.element(block, "span", &[("class", "line")]);
        let own = edits.element(line, inner, &[("class", "own")]);
        edits.text(own, "word");
        let frame = input();
        for color in ["", "red", "blue", ""] {
            edits.inline_style(line, "color", color);
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&frame).unwrap();
            reference.update_layout(&frame).unwrap();
            let shown = dump(updated.snapshot().0);
            assert_eq!(shown, dump(reference.snapshot().0), "{inner}: {color}");
        }
    }
}

/// The body gives the viewport its background and `overflow`, and can have the
/// rules for its scrollbars. `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds.
#[test]
fn styles_of_the_body_reach_the_viewport() {
    const VALUES: [(&str, &[&str]); 21] = [
        ("background-color", &["red", "transparent"]),
        ("background-image", &["linear-gradient(red, blue)"]),
        ("overflow", &["hidden", "scroll", "clip"]),
        ("overflow-x", &["auto", "scroll"]),
        ("contain", &["paint", "layout"]),
        ("display", &["flex", "none", "contents", "flow-root"]),
        ("position", &["relative", "absolute"]),
        ("float", &["left"]),
        ("direction", &["rtl"]),
        ("margin", &["20px", "-5px"]),
        ("padding", &["9px"]),
        ("width", &["300px", "1200px"]),
        ("height", &["100%", "40px"]),
        ("transform", &["translateY(30px)", "scale(2)"]),
        ("scrollbar-width", &["thin", "none"]),
        ("scrollbar-gutter", &["stable"]),
        ("color", &["green"]),
        ("cursor", &["pointer"]),
        ("pointer-events", &["none"]),
        ("opacity", &["0.5"]),
        ("user-select", &["none"]),
    ];
    let css = "
        .bars::-webkit-scrollbar { width: 9px; height: 7px; background: currentcolor }
        .out { position: absolute; bottom: 0; width: 30px; height: 30px }
        @media (width < 500px) { html { font-size: 20px } }
        @media (height < 100px) { .out { height: 50vh } }";
    let pack = Fixture::new(&format!("{CSS}{css}")).pack();
    let mut kept = 0;
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..24".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed * 7919 + 1);
        let mut frame = input();
        if seed % 3 == 2 {
            frame.media.scrollbars.theme = ScrollbarTheme::MacOverlay;
        }
        let mut updated = engine(&pack);
        let mut reference = engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        let blocks = random.pick(&[3, 16, 80, 300]);
        let around = page(&mut edits, blocks, seed % 2 == 0);
        if blocks == 300 && random.below(3) == 0 {
            // No segment can hold what goes up like this at its start.
            let up = edits.create("div");
            edits.attribute(up, "style", "height: 5px; margin: -30px 0 3px");
            edits.insert(around, up, 0);
            for index in 0..40 {
                let after = edits.element(around, "p", &[]);
                edits.text(after, &sentence(index, 3));
            }
        }
        edits.element(BODY, "div", &[("class", "out")]);
        let mut log = String::new();
        for _ in 0..30 {
            if random.below(4) == 0 {
                let css = Size {
                    width: random.pick(&[640.0, 400.0, 555.5]),
                    height: random.pick(&[480.0, 90.0, 2000.0]),
                };
                log += &format!("viewport {css:?}\n");
                frame.tick.viewport.css = css;
            }
            for _ in 0..=random.below(2) {
                let node = if random.below(6) == 0 { HTML } else { BODY };
                if random.below(12) == 0 {
                    let class = random.pick(&["bars", "side", ""]);
                    edits.attribute(node, "class", class);
                    log += &format!("{node} class {class}\n");
                    continue;
                }
                let (name, values) = match random.below(4) {
                    // As menus lock the page.
                    0 => ("overflow", &["hidden"][..]),
                    _ => random.pick(&VALUES),
                };
                let value = if random.below(2) == 0 {
                    ""
                } else {
                    random.pick(values)
                };
                edits.inline_style(node, name, value);
                log += &format!("{node} {name}: {value}\n");
            }
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&frame).unwrap();
            reference.update_layout(&frame).unwrap();
            let shown = dump(updated.snapshot().0);
            let expected = dump(reference.snapshot().0);
            let apart = shown.lines().zip(expected.lines()).find(|(a, b)| a != b);
            assert!(shown == expected, "seed {seed}\n{log}{apart:#?}");
            let work = |of: &StaticDocument<'_>| of.layout_counts().boxes_visited;
            kept += usize::from(work(&updated) * 2 < work(&reference));
        }
    }
    assert!(kept > 40, "{kept}");
}

/// A menu that locks the page takes its scrollbar away and gives the body a margin
/// of the same width. That lays out no line anew, nor does the way back, for which
/// the first lines tell that the page needs the scrollbar.
#[test]
fn a_locked_page_keeps_its_layout() {
    let pack = Fixture::new(CSS).pack();
    let frame = input();
    for (blocks, wrapped) in [(1000, true), (1000, false), (4000, true)] {
        let mut updated = engine(&pack);
        let mut reference = engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        page(&mut edits, blocks, wrapped);
        for step in ["load", "lock", "unlock", "lock", "unlock"] {
            if step != "load" {
                let on = step == "lock";
                let styles = [
                    ("overflow", "hidden"),
                    ("margin-right", "15px"),
                    ("pointer-events", "none"),
                    ("position", "relative"),
                ];
                // Another position gives the body a new box, with a look at each child.
                for (name, value) in styles.into_iter().take(3 + usize::from(wrapped)) {
                    edits.inline_style(BODY, name, if on { value } else { "" });
                }
            }
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&frame).unwrap();
            reference.update_layout(&frame).unwrap();
            let shown = dump(updated.snapshot().0);
            let expected = dump(reference.snapshot().0);
            assert!(shown == expected, "{blocks} blocks, {wrapped}: {step}");
            let counts = updated.layout_counts();
            let laid_out = counts.layouts_recomputed + counts.segments_recomputed;
            let most = match step {
                "load" => u64::MAX,
                "lock" => 40,
                // The probe goes a little past the window.
                _ => 250,
            };
            assert!(laid_out < most, "{blocks} blocks, {step}: {counts}");
        }
    }
}

#[test]
#[ignore = "prints timings"]
fn body_style_cost() {
    let pack = Fixture::new(CSS).pack();
    let frame = input();
    for blocks in [1000, 10000] {
        for (place, wrapped, on_body) in [
            ("body, blocks in it", false, true),
            ("body, blocks in a div", true, true),
            ("div with the blocks", true, false),
        ] {
            let (send, updates) = resource_channel();
            let url = "https://app.test/index.html".parse().unwrap();
            let mut engine = StaticDocument::from_pack(&pack, url, send)
                .unwrap()
                .with_visible_scrollbars(true);
            let mut edits = Edits::new();
            let around = page(&mut edits, blocks, wrapped);
            let node = if on_body { BODY } else { around };
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
            println!("{blocks} blocks, {place}");
            for (name, values) in [
                ("color", ["red", "blue"]),
                ("background-color", ["red", "blue"]),
                ("cursor", ["grabbing", "auto"]),
                ("user-select", ["none", "auto"]),
                ("--own", ["1px", "2px"]),
                ("opacity", ["0.9", "0.8"]),
                ("padding-top", ["1px", "2px"]),
                ("class", ["unknown", "other"]),
            ] {
                let mut samples: Vec<Duration> = (0..10)
                    .map(|run| {
                        if name == "class" {
                            edits.attribute(node, name, values[run % 2]);
                        } else {
                            edits.inline_style(node, name, values[run % 2]);
                        }
                        let start = Instant::now();
                        edits.flush(&mut [&mut engine]);
                        engine.update_layout(&frame).unwrap();
                        let elapsed = start.elapsed();
                        while updates.try_recv().is_ok() {}
                        elapsed
                    })
                    .collect();
                samples.sort();
                let counts = engine.layout_counts();
                println!(
                    "  {name:<17} {:>8.2} ms  laid out {:>5}  shaped {:>5}  visited {:>5}  changed {:>5}",
                    samples[5].as_secs_f64() * 1000.0,
                    counts.layouts_recomputed + counts.segments_recomputed,
                    counts.paragraphs_shaped,
                    counts.boxes_visited,
                    counts.fragments_changed,
                );
                if name != "class" {
                    edits.inline_style(node, name, "");
                }
            }
        }
    }
}

/// Hidden blocks that each have their own height, as in an editor that shows a
/// part of a long document, with rules that use variables.
#[test]
#[ignore = "prints timings"]
fn hidden_blocks_style_cost() {
    use std::fmt::Write;
    let mut css = String::from(CSS);
    css += ":root {";
    for index in 0..450 {
        write!(css, "--v{index}: {index}px;").unwrap();
    }
    css += "--ink: oklch(0.4 0.1 200) }";
    let frame = input();
    for (name, rule) in [
        ("plain", ""),
        ("a color", "background-color: var(--ink);"),
        (
            "a gradient",
            "background-image: repeating-linear-gradient(to bottom, transparent 0,
            transparent 8px, color-mix(in oklch, var(--ink) 12%, transparent) 8px,
            color-mix(in oklch, var(--ink) 12%, transparent) 18px, transparent 18px,
            transparent 26px);",
        ),
    ] {
        let rules =
            format!("{css} p {{ margin: 0 0 8px; contain: layout style; {rule} display: none }}");
        let pack = Fixture::new(&rules).pack();
        let mut engine = engine(&pack);
        let mut edits = Edits::new();
        let around = edits.create("div");
        edits.insert(BODY, around, 0);
        for index in 0..10_000 {
            let block = edits.create("p");
            edits.inline_style(block, "height", &format!("{}.{index}px", index % 90));
            edits.insert(around, block, 0);
        }
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        for (property, values) in [("cursor", ["grabbing", "auto"]), ("--own", ["1px", "2px"])] {
            let mut samples: Vec<Duration> = (0..11)
                .map(|run| {
                    edits.inline_style(around, property, values[run % 2]);
                    let start = Instant::now();
                    edits.flush(&mut [&mut engine]);
                    engine.update_layout(&frame).unwrap();
                    start.elapsed()
                })
                .collect();
            samples.sort();
            println!(
                "{name:<12} {property:<8} {:>8.2} ms",
                samples[5].as_secs_f64() * 1000.0
            );
        }
    }
}
