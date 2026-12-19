// SPDX-License-Identifier: MIT
//! Random edits to long stacks of blocks give an engine that updates its
//! layout the same fragments as one that lays out from scratch.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query},
    render::resource_channel,
};

use super::{
    Fixture,
    editor::{Edits, sentence},
    incremental::{Random, dump},
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 15px/20px sans-serif }
    #scroll { height: 400px; overflow: auto }
    #stack > div { margin: 0 }
    .pad { padding: 3px 2px; border: 1px solid #888 }
    .rtl { direction: rtl } .scroller { height: 300px; overflow: auto }
    .nested > div > div { margin: 4px 0 }
    .aligned { text-align: -webkit-center; justify-items: end }
";

const HEIGHTS: [&str; 6] = ["19.2px", "13.333px", "0", "40px", "25.5px", "7.75px"];
const MARGINS: [&str; 6] = ["0", "-6px", "3.5px", "8px", "12.5px", "0"];

/// How the stack's parent and children differ from plain blocks.
#[derive(Clone, Copy, Debug)]
struct Variant {
    margins: bool,
    nested: bool,
    scroller: bool,
    rtl: bool,
    aligned: bool,
}

const VARIANTS: [Variant; 6] = [
    Variant {
        margins: false,
        nested: false,
        scroller: false,
        rtl: false,
        aligned: false,
    },
    Variant {
        margins: true,
        nested: false,
        scroller: false,
        rtl: false,
        aligned: false,
    },
    Variant {
        margins: true,
        nested: true,
        scroller: false,
        rtl: false,
        aligned: false,
    },
    Variant {
        margins: true,
        nested: false,
        scroller: true,
        rtl: false,
        aligned: false,
    },
    Variant {
        margins: true,
        nested: true,
        scroller: true,
        rtl: true,
        aligned: false,
    },
    Variant {
        margins: true,
        nested: true,
        scroller: false,
        rtl: false,
        aligned: true,
    },
];

fn style(random: &mut Random, variant: Variant) -> String {
    let mut style = format!("height: {}", random.pick(&HEIGHTS));
    if variant.margins {
        let (top, bottom) = (random.pick(&MARGINS), random.pick(&MARGINS));
        style += &format!("; margin: {top} 8px {bottom}");
    }
    if variant.rtl || variant.aligned {
        style += &format!("; width: {}px", 100 + random.below(200));
    }
    style
}

/// Creates one block and returns it with the Text node inside it, if any.
fn block(edits: &mut Edits, random: &mut Random, variant: Variant) -> (u32, Option<u32>) {
    let node = edits.create("div");
    let mut text = None;
    if random.below(3) == 0 {
        let inner = edits.create_text(&sentence(random.below(100), 1 + random.below(30)));
        edits.insert(node, inner, 0);
        text = Some(inner);
        if variant.margins {
            edits.attribute(node, "style", "margin: 5px 0");
        }
    } else {
        edits.attribute(node, "style", &style(random, variant));
        if variant.nested {
            for _ in 0..random.below(3) {
                let inner = edits.create("div");
                edits.attribute(inner, "style", &style(random, variant));
                edits.insert(node, inner, 0);
            }
        }
    }
    (node, text)
}

/// An engine that updates its layout and one that lays it out from scratch.
struct Engines<'pack> {
    updated: StaticDocument<'pack>,
    reference: StaticDocument<'pack>,
}

impl<'pack> Engines<'pack> {
    fn new(pack: &'pack vellium_assets::Pack) -> Self {
        let engine = |full| {
            let (send, updates) = resource_channel();
            std::mem::forget(updates);
            StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap()
                .with_visible_scrollbars(true)
                .with_full_layout(full)
        };
        Self {
            updated: engine(false),
            reference: engine(true),
        }
    }

    /// Applies the edits and checks that the update gives the fragments and
    /// box metrics of `nodes` that a fresh layout gives.
    fn check(&mut self, edits: &mut Edits, nodes: &[u32], log: &dyn Fn() -> String) {
        let frame = input();
        let Self { updated, reference } = self;
        let mut engines = [updated, reference];
        edits.flush(&mut engines);
        let mut dumps = Vec::new();
        for engine in &mut engines {
            engine.update_layout(&frame).unwrap();
            let mut text = dump(engine.snapshot().0);
            for &node in nodes {
                text += &format!(
                    "{:?}\n",
                    engine.query(&frame, Query::BoxMetrics(NodeId::from_raw(node)))
                );
            }
            dumps.push(text);
        }
        let line_counts = dumps[0].lines().count() != dumps[1].lines().count();
        let differ = dumps[0]
            .lines()
            .zip(dumps[1].lines())
            .find(|(a, b)| a != b)
            .map(|(a, b)| format!("{a}\n{b}"))
            .or(line_counts.then(|| "line counts differ".into()));
        if let Some(lines) = differ {
            panic!("an update differs from a full layout:\n{lines}\n{}", log());
        }
    }
}

fn run(seed: u64, variant: Variant) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let pack = Fixture::new(CSS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let classes = [
        variant.nested.then_some("nested"),
        variant.scroller.then_some("scroller"),
        variant.rtl.then_some("rtl"),
        variant.aligned.then_some("aligned"),
    ];
    let class = classes
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let stack = edits.element(scroll, "div", &[("id", "stack"), ("class", &class)]);
    let mut blocks: Vec<(u32, Option<u32>)> = Vec::new();
    for _ in 0..100 + random.below(150) {
        let created = block(&mut edits, &mut random, variant);
        edits.insert(stack, created.0, 0);
        blocks.push(created);
    }
    let mut log = vec![format!("{variant:?} with {} blocks", blocks.len())];
    for step in 0..40 {
        for _ in 0..=random.below(2) {
            let index = random.below(blocks.len());
            let (node, text) = blocks[index];
            match random.below(7) {
                0..=2 => {
                    log.push(format!("style {node}"));
                    let value = style(&mut random, variant);
                    edits.attribute(node, "style", &value);
                }
                3 => {
                    let created = block(&mut edits, &mut random, variant);
                    log.push(format!("insert {} before {node}", created.0));
                    edits.insert(stack, created.0, node);
                    blocks.insert(index, created);
                }
                4 if blocks.len() > 1 => {
                    log.push(format!("remove {node}"));
                    edits.remove(stack, node);
                    blocks.remove(index);
                }
                5 => {
                    let class = ["", "pad"][random.below(2)];
                    log.push(format!("class {node} = {class:?}"));
                    edits.attribute(node, "class", class);
                }
                _ => {
                    if let Some(text) = text {
                        log.push(format!("text {text}"));
                        edits.set_text(text, &sentence(random.below(100), 1 + random.below(30)));
                    }
                }
            }
        }
        engines.check(&mut edits, &[scroll, stack], &|| {
            format!("seed {seed}, step {step}\n{}", log.join("\n"))
        });
    }
}

#[test]
fn random_edits_to_block_stacks_match_a_full_layout() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..1".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse().unwrap()..to.parse().unwrap() {
        for variant in VARIANTS {
            run(seed, variant);
        }
    }
}

/// Blocks inserted and removed again and again across a long stack.
#[test]
fn edits_across_long_stacks_match_a_full_layout() {
    let pack = Fixture::new(CSS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let stack = edits.element(scroll, "div", &[("id", "stack"), ("class", "nested")]);
    let mut random = Random(7);
    let variant = VARIANTS[2];
    let mut blocks: Vec<u32> = (0..300)
        .map(|_| {
            let (node, _) = block(&mut edits, &mut random, variant);
            edits.insert(stack, node, 0);
            node
        })
        .collect();
    let mut log = Vec::new();
    for step in 0..400 {
        let index = random.below(blocks.len());
        if step % 2 == 0 {
            let (node, _) = block(&mut edits, &mut random, variant);
            log.push(format!("insert {node} at {index}"));
            edits.insert(stack, node, blocks[index]);
            blocks.insert(index, node);
        } else {
            log.push(format!("remove {} at {index}", blocks[index]));
            edits.remove(stack, blocks.remove(index));
        }
        engines.check(&mut edits, &[scroll, stack], &|| {
            format!("step {step}\n{}", log.join("\n"))
        });
    }
}

/// Blocks that margins collapse through, alone and in runs, with negative
/// and mixed margins, among others and at the ends of a long stack.
#[test]
fn collapsed_through_blocks_in_long_stacks_match_a_full_layout() {
    const CSS: &str = "
        body { margin: 0; font: 15px/20px sans-serif }
        .border { border: 1px solid; padding: 2px 0 }
        .scroller { height: 300px; overflow: auto; padding: 5px 0 7px }
    ";
    const EMPTY: [&str; 5] = [
        "margin: 3px 0 -5px",
        "margin: -4px 0 6px",
        "margin: 0",
        "margin: 12px 0 2px",
        "margin: -8px 0 -2px",
    ];
    let pack = Fixture::new(CSS).pack();
    for (class, first_empty) in [
        ("", true),
        ("", false),
        ("scroller", false),
        ("border", true),
    ] {
        let mut engines = Engines::new(&pack);
        let mut edits = Edits::new();
        let stack = edits.element(super::BODY, "div", &[("class", class)]);
        let mut random = Random(11);
        let empty = |index: usize| {
            matches!(index % 29, 0 | 1 | 27 | 28) && (index > 0 || first_empty) || index == 249
        };
        let mut blocks = Vec::new();
        for index in 0..250 {
            let style = if empty(index) {
                random.pick(&EMPTY).to_owned()
            } else {
                format!("height: {}; margin: 5px 0 7px", random.pick(&HEIGHTS))
            };
            blocks.push(edits.element(stack, "div", &[("style", &style)]));
        }
        let mut log = vec![format!("{class:?} first empty {first_empty}")];
        engines.check(&mut edits, &[stack], &|| log.join("\n"));
        for step in 0..60 {
            let index = random.below(blocks.len());
            match random.below(3) {
                0 => {
                    let style = if random.below(2) == 0 {
                        "height: 10px".to_owned()
                    } else {
                        random.pick(&EMPTY).to_owned()
                    };
                    log.push(format!("style {} = {style}", blocks[index]));
                    edits.attribute(blocks[index], "style", &style);
                }
                1 => {
                    let near = random.below(blocks.len());
                    let node = edits.create("div");
                    edits.attribute(node, "style", random.pick(&EMPTY));
                    log.push(format!("insert {node} at {near}"));
                    edits.insert(stack, node, blocks[near]);
                    blocks.insert(near, node);
                }
                _ => {
                    log.push(format!("remove {} at {index}", blocks[index]));
                    edits.remove(stack, blocks.remove(index));
                }
            }
            engines.check(&mut edits, &[stack], &|| {
                format!("step {step}\n{}", log.join("\n"))
            });
        }
    }
}

/// A stack of paragraphs in a scroll container, and the Text node in each.
fn paragraphs(edits: &mut Edits, count: usize) -> (u32, Vec<u32>, Vec<u32>) {
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let mut nodes = Vec::new();
    let mut texts = Vec::new();
    for index in 0..count {
        let p = edits.element(scroll, "p", &[]);
        texts.push(edits.text(p, &sentence(index, 4)));
        nodes.push(p);
    }
    (scroll, nodes, texts)
}

const PARAGRAPHS: &str = "
    body { margin: 0; font: 15px/20px sans-serif }
    #scroll { height: 480px; overflow: auto }
    p { margin: 0 0 8px }
";

/// The counts of an edit in a flat stack: every sibling is asked again and
/// answers from its cache.
#[test]
fn counts_the_layout_work_of_an_edit() {
    let pack = Fixture::new(PARAGRAPHS).pack();
    let (send, updates) = resource_channel();
    std::mem::forget(updates);
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    let mut edits = Edits::new();
    let (_, _, texts) = paragraphs(&mut edits, 100);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    edits.set_text(texts[50], &sentence(1, 120));
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    let counts = engine.layout_counts();
    assert!(counts.taffy_calls >= 100, "{counts}");
    assert!(counts.taffy_cache_hits >= 99, "{counts}");
    assert!((1..20).contains(&counts.layouts_recomputed), "{counts}");
    assert!(counts.boxes_visited >= 50, "{counts}");
}
