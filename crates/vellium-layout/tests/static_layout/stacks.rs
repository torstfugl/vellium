// SPDX-License-Identifier: MIT
//! Random edits to long stacks of blocks give an engine that updates its
//! layout the same fragments as one that lays out from scratch, and one
//! that lays the stacks out in segments the fragments of a flat layout.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use vellium_layout::{LayoutCounts, StackFallback, StaticDocument};
use vellium_types::{
    NodeId, Point,
    engine::{DocumentEngine, Query, QueryValue},
    render::resource_channel,
};

use super::{
    Fixture,
    editor::{Edits, sentence},
    incremental::{Random, dump, dump_resolved},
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

/// Engines that update their layout and lay it out from scratch, with
/// segments and with flat stacks.
struct Engines<'pack> {
    updated: StaticDocument<'pack>,
    reference: StaticDocument<'pack>,
    flat: StaticDocument<'pack>,
    flat_reference: StaticDocument<'pack>,
    /// More queries whose answers each check compares.
    queries: Vec<Query<'static>>,
    /// The accessibility trees, once a check projects them.
    accessibility: Option<[vellium_types::a11y::A11yNodeIds; 4]>,
    /// Whether a stack that is flat can stay so where a new one has segments, as it
    /// does while it has the same children. The numbers are those of a flat one then.
    stays_flat: bool,
}

impl<'pack> Engines<'pack> {
    fn new(pack: &'pack vellium_assets::Pack) -> Self {
        let engine = |full, segments| {
            let (send, updates) = resource_channel();
            std::mem::forget(updates);
            StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap()
                .with_visible_scrollbars(true)
                .with_full_layout(full)
                .with_stack_segments(segments)
        };
        Self {
            // Its fragments come in two steps.
            updated: engine(false, true).with_late_fragments(true),
            reference: engine(true, true),
            flat: engine(false, false),
            flat_reference: engine(true, false),
            queries: Vec::new(),
            accessibility: None,
            stays_flat: false,
        }
    }

    /// Applies the edits and checks the layouts against each other, with the
    /// box metrics of `nodes`: an update gives what a fresh layout gives, and
    /// segments give a flat layout's numbers but for float rounding.
    fn check(
        &mut self,
        edits: &mut Edits,
        nodes: &[u32],
        points: &[Point],
        log: &dyn Fn() -> String,
    ) {
        let frame = input();
        let Self {
            updated,
            reference,
            flat,
            flat_reference,
            queries,
            accessibility,
            stays_flat,
        } = self;
        let mut engines = [updated, reference, flat, flat_reference];
        edits.flush(&mut engines);
        let mut dumps = Vec::new();
        let mut raw = Vec::new();
        let mut rejected = Vec::new();
        for engine in &mut engines {
            engine.update_layout(&frame).unwrap();
            rejected.push(engine.layout_counts().stacks_rejected.iter().sum::<u64>());
            engine.make_late_fragments(None).unwrap();
            raw.push(dump(engine.snapshot().0));
            let mut text = dump_resolved(engine.snapshot().0);
            for &node in nodes {
                text += &format!(
                    "{:?}\n",
                    engine.query(&frame, Query::BoxMetrics(NodeId::from_raw(node)))
                );
            }
            for query in queries.iter() {
                text += &format!("{query:?}: {:?}\n", engine.query(&frame, *query));
            }
            let (tree, mirror) = engine.snapshot();
            let (hit, properties) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
            for &point in points {
                let hits = vellium_paint::hit_test_tree_all(&hit, &properties, point);
                text += &format!("hits at {point:?}: {hits:?}\n");
            }
            dumps.push(text);
        }
        if let Some(ids) = accessibility {
            for ((engine, ids), text) in engines.iter_mut().zip(ids).zip(&mut dumps) {
                let document = engine
                    .project_accessibility(vellium_types::DocumentId::ROOT, ids, Default::default())
                    .unwrap();
                for (id, node) in document.nodes {
                    *text += &format!("{id:?} {node:?}\n");
                }
            }
        }
        let differ = |a: &str, b: &str, same: fn(&str, &str) -> bool| {
            let line = a.lines().count() != b.lines().count();
            a.lines()
                .zip(b.lines())
                .find(|(a, b)| !same(a, b))
                .map(|(a, b)| format!("{a}\n{b}"))
                .or(line.then(|| "line counts differ".into()))
        };
        let stays_flat = *stays_flat && rejected[0] > rejected[1];
        for (a, b, what) in [(0, 1, "segments"), (2, 3, "flat stacks")] {
            if stays_flat && a == 0 {
                continue;
            }
            if let Some(lines) = differ(&raw[a], &raw[b], |a, b| a == b)
                .or_else(|| differ(&dumps[a], &dumps[b], |a, b| a == b))
            {
                panic!(
                    "an update differs from a full layout with {what}:\n{lines}\n{}",
                    log()
                );
            }
        }
        if let Some(lines) = differ(&dumps[0], &dumps[2], close) {
            panic!("segments differ from a flat layout:\n{lines}\n{}", log());
        }
    }
}

/// Whether two dumps agree, with numbers within 1/64 px. Box metrics, which
/// are rounded to whole pixels, may round apart by one.
fn close(a: &str, b: &str) -> bool {
    let metrics = a.starts_with("Ok(BoxMetrics") && b.starts_with("Ok(BoxMetrics");
    within(a, b, if metrics { 1.0 } else { 1.0 / 64.0 })
}

/// Whether two texts are the same but for numbers within `limit`.
pub(super) fn within(a: &str, b: &str, limit: f64) -> bool {
    fn tokens(text: &str) -> Vec<(bool, &str)> {
        let bytes = text.as_bytes();
        let mut tokens = Vec::new();
        let mut start = 0;
        let mut index = 0;
        while index < bytes.len() {
            let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
            let number = digit(index) || bytes[index] == b'-' && digit(index + 1);
            let after_word =
                index > 0 && (bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
            if number && !after_word {
                tokens.push((false, &text[start..index]));
                let begin = index;
                index += 1;
                while index < bytes.len()
                    && (bytes[index].is_ascii_digit()
                        || bytes[index] == b'.'
                        || bytes[index] == b'e'
                        || bytes[index] == b'-' && bytes[index - 1] == b'e')
                {
                    index += 1;
                }
                tokens.push((true, &text[begin..index]));
                start = index;
            } else {
                index += 1;
            }
        }
        tokens.push((false, &text[start..]));
        tokens
    }
    let (a, b) = (tokens(a), tokens(b));
    a.len() == b.len()
        && a.iter().zip(&b).all(|(&(number, a), &(_, b))| {
            if !number || a == b {
                return a == b;
            }
            match (a.parse::<f64>(), b.parse::<f64>()) {
                (Ok(a), Ok(b)) => (a - b).abs() <= limit,
                _ => false,
            }
        })
}

/// Places to hit test, away from whole pixels where segments and a flat
/// layout may round a box's edge apart.
fn hit_points(random: &mut Random) -> Vec<Point> {
    (0..8)
        .map(|_| Point {
            x: random.below(640) as f32 + 0.5,
            y: random.below(400) as f32 + 0.5,
        })
        .collect()
}

const POSITIONS: [&str; 7] = [
    "position: relative; top: 3px; height: 10px",
    "position: sticky; top: 0; height: 10px",
    "position: absolute; height: 10px",
    "position: absolute; height: 10px; bottom: 5px; left: 9px; width: 30px",
    "position: fixed; height: 10px; top: 50px; width: 30px",
    "height: 50%",
    "float: left; height: 30px; width: 40px",
];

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
    let stacks = [
        edits.element(scroll, "div", &[("id", "stack"), ("class", &class)]),
        edits.element(scroll, "div", &[("class", &class)]),
    ];
    // Each item, with the Text node inside it, or itself when it is text.
    let mut blocks: [Vec<(u32, Option<u32>)>; 2] = [Vec::new(), Vec::new()];
    for (index, &stack) in stacks.iter().enumerate() {
        for _ in 0..100 + random.below(80) {
            let created = block(&mut edits, &mut random, variant);
            edits.insert(stack, created.0, 0);
            blocks[index].push(created);
        }
    }
    // A long stack inside an item of the first.
    let holder = edits.element(stacks[0], "div", &[]);
    let inner: Vec<u32> = (0..130)
        .map(|index| {
            let style = format!("height: {}", HEIGHTS[index % HEIGHTS.len()]);
            edits.element(holder, "div", &[("style", &style)])
        })
        .collect();
    let mut log = vec![format!(
        "{variant:?} with {} and {} blocks",
        blocks[0].len(),
        blocks[1].len()
    )];
    let watched = [scroll, stacks[0], stacks[1], holder];
    for step in 0..40 {
        for _ in 0..=random.below(2) {
            let which = random.below(2);
            let (stack, items) = (stacks[which], &mut blocks[which]);
            let index = random.below(items.len());
            let (node, text) = items[index];
            let is_text = text == Some(node);
            match random.below(11) {
                0..=2 if !is_text => {
                    log.push(format!("style {node}"));
                    let value = style(&mut random, variant);
                    edits.attribute(node, "style", &value);
                }
                3 => {
                    let created = block(&mut edits, &mut random, variant);
                    log.push(format!("insert {} before {node}", created.0));
                    edits.insert(stack, created.0, node);
                    items.insert(index, created);
                }
                4 if items.len() > 1 => {
                    log.push(format!("remove {node}"));
                    edits.remove(stack, node);
                    items.remove(index);
                }
                5 if !is_text => {
                    let class = ["", "pad"][random.below(2)];
                    log.push(format!("class {node} = {class:?}"));
                    edits.attribute(node, "class", class);
                }
                6 if items.len() > 1 => {
                    let item = items.remove(index);
                    let other = &mut blocks[1 - which];
                    let at = random.below(other.len());
                    log.push(format!("move {node} to the other stack at {at}"));
                    edits.remove(stack, node);
                    edits.insert(stacks[1 - which], node, other[at].0);
                    other.insert(at, item);
                }
                7 => {
                    let text = edits.create_text(&sentence(random.below(100), 3));
                    log.push(format!("text item {text} before {node}"));
                    edits.insert(stack, text, node);
                    items.insert(index, (text, Some(text)));
                }
                8 if !is_text => {
                    let value = random.pick(&POSITIONS);
                    log.push(format!("style {node} = {value}"));
                    edits.attribute(node, "style", value);
                }
                9 => {
                    let node = random.pick(&inner);
                    let value = format!("height: {}", random.pick(&HEIGHTS));
                    log.push(format!("inner style {node} = {value}"));
                    edits.attribute(node, "style", &value);
                }
                _ => {
                    if let Some(text) = text {
                        log.push(format!("text {text}"));
                        edits.set_text(text, &sentence(random.below(100), 1 + random.below(30)));
                    }
                }
            }
        }
        let points = hit_points(&mut random);
        engines.check(&mut edits, &watched, &points, &|| {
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

/// Blocks inserted and removed again and again across a long stack, at the
/// first and last places of segments among others.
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
        // Segments end at about one place in 20, so these reach many ends.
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
        engines.check(&mut edits, &[scroll, stack], &[], &|| {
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
        engines.check(&mut edits, &[stack], &[], &|| log.join("\n"));
        if !first_empty {
            let counts = engines.updated.layout_counts();
            assert!(
                counts.stacks_segmented == 1 && counts.rejected(StackFallback::CollapseCase) == 0,
                "{class:?}: {counts}"
            );
        }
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
            engines.check(&mut edits, &[stack], &[], &|| {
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

/// An edit inside one paragraph of a long stack lays out one path of
/// segments, and so does an insert near the start of the stack.
#[test]
fn an_edit_lays_out_one_path_of_segments() {
    const BLOCKS: usize = 5000;
    // Leaves of about 32 paragraphs, and one level above them.
    const DEPTH: u64 = 2;
    let pack = Fixture::new(PARAGRAPHS).pack();
    let engine = |segments| {
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap()
            .with_visible_scrollbars(true)
            .with_stack_segments(segments)
    };
    let (mut segmented, mut flat) = (engine(true), engine(false));
    let mut edits = Edits::new();
    let (scroll, nodes, texts) = paragraphs(&mut edits, BLOCKS);
    fn update<'p>(
        edits: &mut Edits,
        segmented: &mut StaticDocument<'p>,
        flat: &mut StaticDocument<'p>,
    ) -> (LayoutCounts, LayoutCounts) {
        let frame = input();
        edits.flush(&mut [segmented, flat]);
        // Far down such a stack, f32 steps are wider than the 1/64 px that
        // segments and a flat layout are compared within elsewhere.
        segmented.update_layout(&frame).unwrap();
        flat.update_layout(&frame).unwrap();
        (segmented.layout_counts(), flat.layout_counts())
    }
    let (opened, _) = update(&mut edits, &mut segmented, &mut flat);
    assert_eq!(opened.stacks_segmented, 1, "{opened}");
    // The paragraphs past the edited one's leaf segment, of at most 32,
    // whose fragments stay as they are.
    let later: std::collections::HashSet<_> = nodes[BLOCKS / 2 + 32..]
        .iter()
        .chain(&texts[BLOCKS / 2 + 32..])
        .map(|&node| NodeId::from_raw(node))
        .collect();
    for run in 0..4 {
        edits.set_text(texts[BLOCKS / 2], &sentence(run, [120, 4][run % 2]));
        let seen = segmented.snapshot().0.nodes.seen();
        let (counts, flat) = update(&mut edits, &mut segmented, &mut flat);
        let tree = segmented.snapshot().0;
        let changed = tree.nodes.changes_since(seen).expect("a short change log");
        assert!(
            changed
                .iter()
                .filter_map(|id| tree.nodes.get(id))
                .all(|fragment| !later.contains(&fragment.owner)),
            "{counts}"
        );
        // The groups after the paragraph's at each level, the path of groups,
        // and the paragraph's own fragments.
        assert!(
            counts.fragments_changed <= 32 * DEPTH + DEPTH + 40,
            "{counts}"
        );
        assert!(counts.boxes_visited <= 32 * (DEPTH + 1) + 8, "{counts}");
        // Two questions to each of up to 32 boxes at each level, and the
        // paragraph's own boxes.
        assert!(counts.taffy_calls <= 2 * 32 * (DEPTH + 1) + 8, "{counts}");
        assert!(counts.segments_recomputed <= 2 * DEPTH, "{counts}");
        assert!(counts.layouts_recomputed <= 8, "{counts}");
        assert!(flat.taffy_calls >= BLOCKS as u64, "{flat}");
    }
    let p = edits.create("p");
    let text = edits.create_text(&sentence(1, 4));
    edits.insert(p, text, 0);
    edits.insert(scroll, p, nodes[5]);
    let (counts, _) = update(&mut edits, &mut segmented, &mut flat);
    // The paragraph's leaf splits in two, and each level above gets a new
    // segment. The leaves after it keep their layouts.
    assert!(counts.segments_recomputed <= 4 * (DEPTH + 1), "{counts}");
    assert!(counts.taffy_calls <= 4 * 32 * (DEPTH + 1) + 8, "{counts}");
    edits.remove(scroll, p);
    let (counts, _) = update(&mut edits, &mut segmented, &mut flat);
    assert!(counts.segments_recomputed <= 4 * (DEPTH + 1), "{counts}");
}

/// A few children that could be placed differently in segments, by themselves or
/// by what is inside them, stand apart. With more of them a stack is laid out flat,
/// for a counted reason.
#[test]
fn stacks_fall_back_for_what_segments_cannot_hold() {
    fn expect(
        engines: &mut Engines<'_>,
        edits: &mut Edits,
        scroll: u32,
        step: &str,
        reason: Option<StackFallback>,
    ) -> LayoutCounts {
        engines.check(edits, &[scroll], &[], &|| step.into());
        let counts = engines.updated.layout_counts();
        let rejected: u64 = counts.stacks_rejected.iter().sum();
        match reason {
            Some(reason) => {
                assert!(
                    counts.rejected(reason) == 1 && rejected == 1,
                    "{step}: {counts}"
                );
            }
            None => assert_eq!(rejected, 0, "{step}: {counts}"),
        }
        counts
    }
    let pack = Fixture::new(PARAGRAPHS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let (scroll, mut nodes, _) = paragraphs(&mut edits, 130);
    let opened = expect(&mut engines, &mut edits, scroll, "open", None);
    assert_eq!(opened.stacks_segmented, 1);
    // Segments stay down to 128 children, and come back from there.
    while nodes.len() > 128 {
        edits.remove(scroll, nodes.pop().unwrap());
    }
    let counts = expect(&mut engines, &mut edits, scroll, "128", None);
    assert_eq!(counts.stacks_segmented, 1);
    edits.remove(scroll, nodes.pop().unwrap());
    expect(
        &mut engines,
        &mut edits,
        scroll,
        "127",
        Some(StackFallback::FewChildren),
    );
    while nodes.len() < 128 {
        nodes.push(edits.element(scroll, "p", &[]));
    }
    let counts = expect(&mut engines, &mut edits, scroll, "128", None);
    assert_eq!(counts.stacks_segmented, 1);
    let own = [
        ("position: absolute", StackFallback::ChildPosition),
        ("height: 50%", StackFallback::PercentUnderDefinite),
    ];
    for (style, reason) in own {
        for (last, expected) in [(75, None), (76, Some(reason)), (75, None), (59, None)] {
            for (index, &node) in nodes.iter().enumerate().take(77).skip(60) {
                edits.attribute(node, "style", if index <= last { style } else { "" });
            }
            // The stack gets segments again with the children's styles.
            let counts = expect(&mut engines, &mut edits, scroll, style, expected);
            assert!(expected.is_some() || counts.stacks_segmented > 0, "{style}");
        }
    }
    let inside = [
        ("position: sticky; top: 0", StackFallback::SubtreeSticky),
        ("position: absolute", StackFallback::SubtreeStaticPosition),
        (
            "position: absolute; top: 4px",
            StackFallback::SubtreeOutOfFlow,
        ),
        ("position: fixed; top: 4px", StackFallback::SubtreeOutOfFlow),
    ];
    for (style, reason) in inside {
        let style = format!("display: block; {style}");
        let mut spans = Vec::new();
        for (count, expected) in [(1, None), (16, None), (17, Some(reason)), (0, None)] {
            while spans.len() < count {
                let node = nodes[40 + spans.len()];
                spans.push((node, edits.element(node, "span", &[("style", &style)])));
            }
            for (node, span) in spans.drain(count..) {
                edits.remove(node, span);
            }
            let counts = expect(&mut engines, &mut edits, scroll, &style, expected);
            assert!(expected.is_some() || counts.stacks_segmented > 0, "{style}");
        }
    }
    // A box on a line of the stack itself takes percentages of its height, so
    // the line stands apart.
    let line = edits.element(
        scroll,
        "span",
        &[("style", "display: inline-block; height: 9px")],
    );
    expect(&mut engines, &mut edits, scroll, "a line", None);
    edits.attribute(line, "style", "display: inline-block; height: 50%");
    expect(
        &mut engines,
        &mut edits,
        scroll,
        "a percentage on a line",
        None,
    );
    // So does a relative inline box there.
    edits.attribute(line, "style", "position: relative; top: 5px");
    edits.text(line, "moved");
    expect(&mut engines, &mut edits, scroll, "a moved text", None);
    edits.attribute(line, "style", "position: relative; top: 5%");
    expect(
        &mut engines,
        &mut edits,
        scroll,
        "a moved text by a percentage",
        None,
    );
    edits.remove(scroll, line);
    expect(&mut engines, &mut edits, scroll, "without the line", None);
    // A child that places such a box itself keeps it in its group's space.
    edits.attribute(nodes[40], "style", "position: relative");
    let span = edits.element(
        nodes[40],
        "span",
        &[("style", "display: block; position: absolute; top: 4px")],
    );
    expect(&mut engines, &mut edits, scroll, "placed inside", None);
    edits.remove(nodes[40], span);
    edits.attribute(nodes[40], "style", "");
    edits.attribute(scroll, "style", "display: flex; flex-direction: column");
    expect(
        &mut engines,
        &mut edits,
        scroll,
        "flex",
        Some(StackFallback::NotBlock),
    );
    // A stack that becomes a table drops its segments, and with them the
    // edges its scroll overflow was read from.
    edits.attribute(scroll, "style", "");
    expect(&mut engines, &mut edits, scroll, "block", None);
    edits.attribute(scroll, "style", "display: table; padding-bottom: 30px");
    expect(
        &mut engines,
        &mut edits,
        scroll,
        "table",
        Some(StackFallback::ExcludedKind),
    );
}

/// Items stand apart from the segments of a stack and go back into them, at its
/// start and between floats and empty blocks, also beside a legend.
#[test]
fn items_that_stand_apart_come_and_go_as_in_a_flat_stack() {
    const STYLES: [&str; 9] = [
        "",
        "position: absolute; width: 30px; height: 10px",
        "position: fixed; top: 9px; width: 30px; height: 10px",
        "position: sticky; top: 3px",
        "height: 10%",
        "float: left; width: 40px; height: 30px",
        "float: left; width: 40px; height: 10%",
        "margin: 3px 0 9px; height: 0; overflow: visible",
        "margin: -8px 0 2px; height: 0",
    ];
    let pack = Fixture::new(PARAGRAPHS).pack();
    let seeds = std::env::var("VELLIUM_APART_SEEDS").unwrap_or_else(|_| "0..6".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let mut steps = [0, 0];
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut engines = Engines::new(&pack);
        engines.stays_flat = true;
        let mut edits = Edits::new();
        let tag = random.pick(&["div", "div", "fieldset"]);
        let stack = edits.element(super::BODY, tag, &[]);
        let legend = (tag == "fieldset").then(|| edits.element(stack, "legend", &[]));
        let count = random.pick(&[130, 200, 700]);
        let mut nodes: Vec<u32> = (0..count)
            .map(|index| {
                let node = edits.element(stack, "div", &[]);
                edits.text(node, &sentence(index, 3));
                node
            })
            .collect();
        let mut log = format!("seed {seed}, <{tag}> of {count}\n");
        for step in 0..30 {
            // Most of them are near the start or beside each other.
            let near = random.below(nodes.len());
            for _ in 0..1 + random.below(3) {
                let index = match random.below(3) {
                    0 => random.below(4),
                    _ => (near + random.below(4)).min(nodes.len() - 1),
                };
                let style = random.pick(&STYLES);
                match random.below(8) {
                    0 => {
                        let node = edits.create("div");
                        edits.attribute(node, "style", style);
                        if random.below(3) == 0 {
                            edits.text(node, "new");
                        }
                        edits.insert(stack, node, nodes[index]);
                        nodes.insert(index, node);
                        log += &format!("{step}: {node} before {index} '{style}'\n");
                    }
                    1 => {
                        edits.remove(stack, nodes.remove(index));
                        log += &format!("{step}: remove {index}\n");
                    }
                    2 => {
                        let around = legend.filter(|_| random.below(2) == 0);
                        let around = around.unwrap_or(nodes[index]);
                        let inner = edits.element(around, "div", &[("style", style)]);
                        edits.text(inner, "inner");
                        log += &format!("{step}: {inner} in {around} '{style}'\n");
                    }
                    3 => {
                        edits.text(nodes[index], "words");
                        log += &format!("{step}: text in {index}\n");
                    }
                    _ => {
                        edits.attribute(nodes[index], "style", style);
                        log += &format!("{step}: {index} '{style}'\n");
                    }
                }
            }
            engines.check(&mut edits, &[stack], &hit_points(&mut random), &|| {
                log.clone()
            });
            let counts = engines.updated.layout_counts();
            steps[usize::from(counts.stacks_segmented > 0)] += 1;
        }
    }
    let [others, segmented] = steps;
    assert!(segmented > others / 2, "{steps:?}");
}

/// Blocks in a relative inline box move with it, also in segments, and reach
/// further into the scroll container's overflow.
#[test]
fn a_relative_inline_box_around_a_long_stack_moves_it() {
    let pack = Fixture::new(PARAGRAPHS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let around = edits.element(scroll, "span", &[]);
    let mut texts = Vec::new();
    for seed in 0..140 {
        let block = edits.element(around, "div", &[]);
        texts.push(edits.text(block, &sentence(seed, 5)));
    }
    let mut heights = Vec::new();
    for (step, style) in [
        "position: relative",
        "position: relative; top: 30px; left: 7px",
        "position: relative; top: 30px; left: 7px",
        "",
        "position: relative; top: 30px",
    ]
    .into_iter()
    .enumerate()
    {
        edits.attribute(around, "style", style);
        edits.set_text(texts[70], &sentence(step, 6));
        engines.check(&mut edits, &[scroll], &[], &|| format!("{step} {style}"));
        let counts = engines.updated.layout_counts();
        assert_eq!(counts.stacks_rejected.iter().sum::<u64>(), 0, "{counts}");
        let metrics = Query::BoxMetrics(NodeId::from_raw(scroll));
        let QueryValue::BoxMetrics(metrics) = engines.updated.query(&input(), metrics).unwrap()
        else {
            panic!("box metrics")
        };
        heights.push(metrics.scroll_height);
    }
    let still = heights[0];
    assert_eq!(heights, [still, still + 30, still + 30, still, still + 30]);
}

/// The padding of an inline box in percent is of the width of the block around
/// it, also where that has many children.
#[test]
fn inline_boxes_with_padding_in_percent_in_a_long_stack() {
    let pack = Fixture::new(PARAGRAPHS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    for seed in 0..140 {
        let inline = edits.element(scroll, "span", &[("style", "padding-top: 5%")]);
        edits.text(inline, &sentence(seed, 2));
        let block = edits.element(scroll, "div", &[]);
        edits.text(block, &sentence(seed, 3));
    }
    engines.check(&mut edits, &[scroll], &[], &String::new);
    let counts = engines.updated.layout_counts();
    assert_ne!(counts.segments_built, 0, "{counts}");
}

/// A stack that falls back keeps its flat layout through edits that leave its
/// children as they are, without being grouped again each time.
#[test]
fn stacks_stay_flat_while_their_children_stay() {
    let pack = Fixture::new(PARAGRAPHS).pack();
    let cases = [
        ("", StackFallback::CollapseCase),
        (
            "margin-top: -2000px; height: 10px; width: 3000px",
            StackFallback::UnreachableChild,
        ),
        (
            "margin: -2000px 0 2000px; height: 10px; width: 3000px",
            StackFallback::UnreachableChild,
        ),
    ];
    for (style, reason) in cases {
        let mut engines = Engines::new(&pack);
        let mut edits = Edits::new();
        let (scroll, nodes, texts) = paragraphs(&mut edits, 130);
        let first = edits.create("div");
        edits.attribute(first, "style", style);
        edits.insert(scroll, first, nodes[0]);
        engines.check(&mut edits, &[scroll], &[], &|| style.into());
        for run in 0..4 {
            edits.set_text(texts[60], &sentence(run, [40, 4][run % 2]));
            engines.check(&mut edits, &[scroll], &[], &|| format!("{style} {run}"));
            let counts = engines.updated.layout_counts();
            assert!(
                counts.rejected(reason) == 1 && counts.segments_built == 0,
                "{style} {run}: {counts}"
            );
        }
    }
}

/// Empty blocks with negative margins can end above the start of their segment.
/// What comes after them moves up as far as it does in Chromium.
#[test]
fn negative_margins_move_what_follows_a_segment_up() {
    let pack = Fixture::new("div > div { display: flow-root; margin-top: -6px }").pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let stack = edits.element(super::BODY, "div", &[]);
    let blocks: Vec<_> = (0..200)
        .map(|index| {
            let style = if index < 100 { "height: 20px" } else { "" };
            edits.element(stack, "div", &[("style", style)])
        })
        .collect();
    engines.check(&mut edits, &[], &[], &|| "open".into());
    for (style, height) in [
        ("", 806),
        ("height: 700px", 1506),
        ("height: 700px; margin: 0", 1512),
    ] {
        edits.attribute(blocks[150], "style", style);
        engines.check(&mut edits, &[], &[], &|| style.into());
        let metrics = Query::BoxMetrics(NodeId::from_raw(stack));
        let QueryValue::BoxMetrics(metrics) = engines.updated.query(&input(), metrics).unwrap()
        else {
            panic!("box metrics")
        };
        let counts = engines.updated.layout_counts();
        assert_eq!(metrics.offset_height, height, "{style}");
        assert_eq!(
            counts.rejected(StackFallback::CollapseCase),
            1,
            "{style}: {counts}"
        );
    }
}

/// Text that changes deep in an item, in the update that builds the stack's
/// own box again, is painted although its segment keeps its layout.
#[test]
fn edits_inside_a_stack_that_is_built_again_reach_the_fragments() {
    let pack = Fixture::new(PARAGRAPHS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let (scroll, nodes, _) = paragraphs(&mut edits, 1500);
    let outer = edits.element(nodes[700], "div", &[]);
    let inner = edits.element(outer, "div", &[]);
    let text = edits.text(inner, "one");
    engines.check(&mut edits, &[], &[], &|| "open".into());
    for (step, value) in ["two", "six", "ten"].into_iter().enumerate() {
        edits.set_text(text, value);
        edits.text(scroll, "a line of the stack itself");
        engines.check(&mut edits, &[], &[], &|| format!("step {step}"));
    }
}

/// Cards moved between two long columns, as on a kanban board, while one
/// column now and then falls back to a flat layout and back.
#[test]
fn moves_between_two_stacks_match_a_full_layout() {
    const CSS: &str = "
        body { margin: 0; display: flex; gap: 10px; font: 15px/20px sans-serif }
        .column { width: 200px } .column > div { margin: 4px 0 }
    ";
    let pack = Fixture::new(CSS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let columns = [0, 1].map(|_| edits.element(super::BODY, "div", &[("class", "column")]));
    let mut random = Random(5);
    let mut cards: [Vec<u32>; 2] = columns.map(|column| {
        (0..150)
            .map(|index| {
                let height = format!("height: {}", HEIGHTS[index % 2 * 3]);
                edits.element(column, "div", &[("style", &height)])
            })
            .collect()
    });
    let mut log = Vec::new();
    for step in 0..120 {
        for _ in 0..=random.below(3) {
            let from = random.below(2);
            let index = random.below(cards[from].len());
            let mut card = cards[from].remove(index);
            edits.remove(columns[from], card);
            let to = random.below(2);
            let at = random.below(cards[to].len() + 1);
            // A card deleted from one column and another added to the other
            // free and take boxes in the same update.
            if random.below(2) == 0 {
                card = edits.create("div");
                edits.attribute(card, "style", "height: 13.333px");
                log.push(format!("delete from {from}, add {card} to {to} at {at}"));
            } else {
                log.push(format!("move {card} from {from} to {to} at {at}"));
            }
            let before = cards[to].get(at).copied().unwrap_or(0);
            edits.insert(columns[to], card, before);
            cards[to].insert(at, card);
        }
        if random.below(4) == 0 {
            let column = random.below(2);
            let card = cards[column][random.below(cards[column].len())];
            let style = ["position: absolute", "height: 7.75px"][random.below(2)];
            log.push(format!("style {card} = {style}"));
            edits.attribute(card, "style", style);
        }
        engines.check(&mut edits, &columns, &[], &|| {
            format!("step {step}\n{}", log.join("\n"))
        });
    }
}

/// The editing host's paragraphs stay in segments, with no fallback. An
/// edit inside one of them visits a path of segments, while a selection
/// visits the paragraphs it paints.
fn stays_segmented(engines: &Engines<'_>, edit: bool) {
    let counts = engines.updated.layout_counts();
    assert_eq!(counts.stacks_rejected.iter().sum::<u64>(), 0, "{counts}");
    assert!(!edit || counts.boxes_visited < 120, "{counts}");
}

/// Typing, Enter, Backspace, selections and a composition in a long
/// editable stack give what a flat one gives: the fragments, the caret, the
/// selection's rects, the IME area, hits and the accessibility tree.
#[test]
fn editing_a_long_editable_stack_matches_a_flat_one() {
    use vellium_types::journal::{FOCUS_PREVENT_SCROLL, Opcode};
    const BLOCKS: usize = 300;
    let pack = Fixture::new(PARAGRAPHS).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let host = edits.element(scroll, "div", &[("contenteditable", "true")]);
    let mut nodes = Vec::new();
    let mut texts = Vec::new();
    for index in 0..BLOCKS {
        let p = edits.element(host, "p", &[]);
        texts.push(edits.text(p, &sentence(index, 4 + index % 9)));
        nodes.push(p);
    }
    engines.check(&mut edits, &[scroll, host], &[], &|| "open".into());
    let counts = engines.updated.layout_counts();
    assert_eq!(counts.stacks_segmented, 1, "{counts}");
    assert_eq!(counts.stacks_rejected.iter().sum::<u64>(), 0, "{counts}");
    edits.record(Opcode::Focus, host, FOCUS_PREVENT_SCROLL, 0);
    let at = BLOCKS / 2;
    let (p, text) = (nodes[at], texts[at]);
    engines.queries = vec![
        Query::CaretRect(NodeId::from_raw(text), 2),
        Query::TextRects {
            node: NodeId::from_raw(text),
            start_utf16: 1,
            end_utf16: 9,
        },
        Query::BoundingRect(NodeId::from_raw(p)),
        Query::ClientRects(NodeId::from_raw(nodes[BLOCKS - 1])),
        Query::FocusScroll(NodeId::from_raw(p)),
    ];
    engines.accessibility = Some(Default::default());
    let select = |edits: &mut Edits,
                  anchor: (u32, u32),
                  focus: (u32, u32),
                  composition: Option<[u32; 2]>| {
        edits.select_in(host, anchor, focus, anchor == focus, composition);
    };
    select(&mut edits, (text, 3), (text, 3), None);
    engines.check(&mut edits, &[scroll, host, p], &[], &|| "caret".into());
    // The scroller brings the caret into view, so the points below fall on
    // the paragraphs around it.
    let reveal = Query::RevealCaret {
        host: NodeId::from_raw(host),
        focus: (NodeId::from_raw(text), 3),
    };
    let frame = input();
    for engine in [
        &mut engines.updated,
        &mut engines.reference,
        &mut engines.flat,
        &mut engines.flat_reference,
    ] {
        engine.query(&frame, reveal).unwrap();
    }
    let points: Vec<_> = (0..12)
        .map(|index| Point {
            x: 20.5 + index as f32 * 40.0,
            y: 10.5 + index as f32 * 37.0,
        })
        .collect();
    engines
        .queries
        .extend(points.iter().map(|&point| Query::CaretAtHit {
            hit: NodeId::from_raw(host),
            point,
        }));
    engines
        .queries
        .extend(points.iter().map(|&point| Query::ElementFromPoint(point)));
    engines.check(&mut edits, &[scroll, host, p], &points, &|| {
        "revealed".into()
    });
    stays_segmented(&engines, false);
    let typed = format!("{} typed", sentence(at, 4 + at % 9));
    edits.set_text(text, &typed);
    let end = typed.encode_utf16().count() as u32;
    select(&mut edits, (text, end), (text, end), None);
    engines.check(&mut edits, &[scroll, host, p], &points, &|| "type".into());
    stays_segmented(&engines, true);
    // Enter splits the paragraph, and Backspace joins it again.
    let split = edits.create("p");
    let rest = edits.create_text("typed");
    edits.insert(split, rest, 0);
    edits.insert(host, split, nodes[at + 1]);
    edits.set_text(text, &sentence(at, 4 + at % 9));
    select(&mut edits, (rest, 0), (rest, 0), None);
    engines.check(&mut edits, &[scroll, host, p, split], &points, &|| {
        "enter".into()
    });
    stays_segmented(&engines, true);
    edits.remove(host, split);
    edits.set_text(text, &typed);
    select(&mut edits, (text, end - 5), (text, end - 5), None);
    engines.check(&mut edits, &[scroll, host, p], &points, &|| {
        "backspace".into()
    });
    stays_segmented(&engines, true);
    select(&mut edits, (texts[at - 1], 2), (texts[at + 1], 4), None);
    engines.check(&mut edits, &[scroll, host, p], &points, &|| {
        "select three".into()
    });
    stays_segmented(&engines, false);
    select(&mut edits, (texts[20], 1), (texts[260], 3), None);
    engines.check(&mut edits, &[scroll, host, p], &points, &|| {
        "select many".into()
    });
    stays_segmented(&engines, false);
    select(&mut edits, (text, end), (text, end), Some([end - 5, end]));
    engines.check(&mut edits, &[scroll, host, p], &points, &|| {
        "compose".into()
    });
    stays_segmented(&engines, false);
    edits.set_text(text, &format!("{typed} more"));
    select(&mut edits, (text, end + 5), (text, end + 5), None);
    engines.check(&mut edits, &[scroll, host, p], &points, &|| "commit".into());
    stays_segmented(&engines, true);
    let ime = engines.updated.snapshot().0.ime_area;
    assert!(
        ime.is_some_and(|area| area.origin.y > 0.0 && area.origin.y < 480.0),
        "{ime:?}"
    );
}

/// How a segmented layout rounds at one display scale.
#[derive(Debug, Default, PartialEq)]
struct Rounding {
    /// Resolved positions 1 and 2 ulp from the exact sum of their terms.
    ulps: [u32; 2],
    /// Items whose offsetTop and offsetLeft round one pixel away from the
    /// exact offset rounded once.
    offset: [u32; 2],
}

/// At a fractional display scale, where a 1px border is not a whole number
/// of CSS pixels, a resolved position adds its group offsets and its own
/// position in f32. It stays within 2 ulp of the exact sum of those terms,
/// the lines and the sizes stay those of a flat layout, and offsetTop and
/// offsetLeft round one pixel away from the exact offset only where it sits
/// within a few ulp of a half pixel. At scale 1 every term is exact and
/// nothing differs. The counts are exact, so a new difference fails.
#[test]
fn segments_round_within_2_ulp_at_fractional_scales() {
    const HEIGHTS: [&str; 4] = ["23px", "19.5px", "13.25px", "25.5px"];
    const SANS: &[u8] = include_bytes!(
        "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2"
    );
    // A bundled font, so lines wrap the same on every platform.
    let pack = Fixture::new(
        "@font-face { font-family: RoundingSans; src: url(/sans.woff2) }
         body { margin: 0; font: 15px/20px RoundingSans }
         #list { position: relative; margin: 36px 0 0 424.5px; width: 408px }
         #list > div { margin: 0; border-bottom: 1px solid }",
    )
    .pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut edits = Edits::new();
    let list = edits.element(super::BODY, "div", &[("id", "list")]);
    let mut items = Vec::new();
    for index in 0..2000 {
        let item = edits.element(list, "div", &[]);
        if index % 5 == 0 {
            edits.text(item, &sentence(index, 3 + index % 40));
        } else {
            edits.attribute(item, "style", &format!("height: {}", HEIGHTS[index % 4]));
        }
        items.push(item);
    }
    let engine = |segments| {
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap()
            .with_stack_segments(segments)
    };
    let mut engines = [true, false, true, false, true, false].map(engine);
    edits.flush(&mut engines.each_mut().map(|engine| engine));
    let measure = |scale: f64, engines: &mut [StaticDocument<'_>]| {
        use vellium_types::fragment::{FragmentContent, FragmentKind};
        let mut frame = input();
        frame.tick.viewport.scale = scale;
        frame.tick.viewport.device = [
            (f64::from(super::VIEWPORT.width) * scale) as u32,
            (f64::from(super::VIEWPORT.height) * scale) as u32,
        ];
        for engine in engines.iter_mut() {
            engine.update_layout(&frame).unwrap();
        }
        let [segmented, flat] = engines else {
            unreachable!()
        };
        assert!(segmented.layout_counts().stacks_segmented > 0);
        let lines = |engine: &StaticDocument<'_>| {
            let tree = engine.snapshot().0;
            let lines: Vec<_> = tree
                .nodes
                .values()
                .filter(|f| f.kind == FragmentKind::Line)
                .map(|f| f.owner)
                .collect();
            lines
        };
        assert_eq!(lines(segmented), lines(flat), "lines at {scale}");
        let ulp = |value: f64| {
            let value = (value.abs() as f32).max(f32::MIN_POSITIVE);
            f64::from(f32::from_bits(value.to_bits() + 1) - value)
        };
        let mut rounding = Rounding::default();
        let mut exact_boxes = std::collections::HashMap::new();
        let tree = segmented.snapshot().0;
        for fragment in tree.nodes.values() {
            if fragment.kind == FragmentKind::Group
                || matches!(fragment.content, FragmentContent::Text(_))
            {
                continue;
            }
            let mut exact = [
                f64::from(fragment.border_box.origin.x),
                f64::from(fragment.border_box.origin.y),
            ];
            let mut parent = fragment.parent;
            while let Some(above) = parent.and_then(|id| tree.nodes.get(&id)) {
                if above.kind == FragmentKind::Group {
                    exact[0] += f64::from(above.border_box.origin.x);
                    exact[1] += f64::from(above.border_box.origin.y);
                }
                parent = above.parent;
            }
            let resolved = tree.resolve(fragment.id, fragment.border_box).origin;
            for (exact, resolved) in exact.into_iter().zip([resolved.x, resolved.y]) {
                let apart = (exact - f64::from(resolved)).abs() / ulp(exact);
                assert!(
                    apart <= 2.0,
                    "{fragment:?} at {scale}: {exact} and {resolved}"
                );
                if apart > 0.0 {
                    rounding.ulps[usize::from(apart > 1.0)] += 1;
                }
            }
            if fragment.kind == FragmentKind::Box {
                exact_boxes.entry(fragment.owner).or_insert(exact);
            }
        }
        let origin = exact_boxes[&NodeId::from_raw(list)];
        let ask = |engine: &mut StaticDocument<'_>, node| {
            let QueryValue::BoxMetrics(metrics) =
                engine.query(&frame, Query::BoxMetrics(node)).unwrap()
            else {
                panic!("box metrics")
            };
            metrics
        };
        for &item in &items {
            let node = NodeId::from_raw(item);
            let (a, b) = (ask(segmented, node), ask(flat, node));
            assert_eq!(a.offset_parent, b.offset_parent);
            assert_eq!(
                [
                    a.offset_width,
                    a.offset_height,
                    a.client_width,
                    a.client_height
                ],
                [
                    b.offset_width,
                    b.offset_height,
                    b.client_width,
                    b.client_height
                ],
                "item {item} at {scale}"
            );
            let exact = exact_boxes[&node];
            for (axis, got) in [a.offset_left, a.offset_top].into_iter().enumerate() {
                let offset = exact[axis] - origin[axis];
                if f64::from(got) != offset.round() {
                    let half = (offset - offset.floor() - 0.5).abs();
                    assert!(
                        (f64::from(got) - offset.round()).abs() == 1.0
                            && half <= 4.0 * ulp(exact[axis]),
                        "item {item} at {scale}: {got} for {offset}"
                    );
                    rounding.offset[1 - axis] += 1;
                }
            }
        }
        rounding
    };
    let (one, rest) = engines.split_at_mut(2);
    let (quarter, half) = rest.split_at_mut(2);
    let at = [
        measure(1.0, one),
        measure(1.25, quarter),
        measure(1.5, half),
    ];
    assert_eq!(at[0], Rounding::default(), "scale 1");
    assert_eq!(
        at[1],
        Rounding {
            ulps: [2711, 0],
            offset: [1, 0]
        },
        "scale 1.25"
    );
    assert_eq!(
        at[2],
        Rounding {
            ulps: [2619, 0],
            offset: [5, 0]
        },
        "scale 1.5"
    );
}

/// A group's ink overflow covers the shadows, outlines and glyphs of the
/// blocks below it, and has no bounds while one of them is transformed. An
/// update gives the ink a fresh layout gives.
#[test]
fn group_ink_covers_what_the_blocks_below_paint() {
    use vellium_types::{Rect, fragment::FragmentKind};
    let css = format!(
        "{PARAGRAPHS} @keyframes slide {{ from {{ transform: none }} to {{ transform: translateY(9000px) }} }}"
    );
    let pack = Fixture::new(&css).pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    // Enough paragraphs for two levels of groups.
    let (_, nodes, _) = paragraphs(&mut edits, 1200);
    let target = nodes[600];
    // The paragraph's box in the document, and the ink of each group above
    // it there, innermost first.
    let inks = |engines: &Engines<'_>, target: u32| {
        let tree = engines.updated.snapshot().0;
        let fragment = tree
            .nodes
            .values()
            .find(|f| f.owner == NodeId::from_raw(target) && f.kind == FragmentKind::Box)
            .expect("the paragraph's box");
        let mut groups = Vec::new();
        let mut parent = fragment.parent;
        while let Some(group) = parent.map(|id| &tree.nodes[&id])
            && group.kind == FragmentKind::Group
        {
            let at = tree.resolve(group.id, group.border_box).origin;
            groups.push(group.ink_overflow().map(|ink| Rect {
                origin: at.offset(ink.origin),
                size: ink.size,
            }));
            parent = group.parent;
        }
        assert!(groups.len() >= 2, "{groups:?}");
        (tree.resolve(fragment.id, fragment.border_box), groups)
    };
    let covers = |ink: Option<Rect>, rect: Rect| {
        ink.is_some_and(|ink| {
            ink.origin.x <= rect.origin.x
                && ink.origin.y <= rect.origin.y
                && ink.max_x() >= rect.max_x()
                && ink.max_y() >= rect.max_y()
        })
    };
    engines.check(&mut edits, &[], &[], &String::new);
    let (block, groups) = inks(&engines, target);
    assert!(groups.iter().all(|&ink| covers(ink, block)), "{groups:?}");
    // Each style, with what it paints given the paragraph's box.
    type Ink = fn(Rect) -> Option<Rect>;
    let steps: [(&str, Ink); 5] = [
        ("box-shadow: 0 40px 10px 5px red", |b| {
            Some(Rect::new(
                b.origin.x - 25.0,
                b.origin.y + 15.0,
                b.size.width + 50.0,
                b.size.height + 50.0,
            ))
        }),
        ("outline: 30px solid red; outline-offset: 10px", |b| {
            Some(Rect::new(
                b.origin.x - 40.0,
                b.origin.y - 40.0,
                b.size.width + 80.0,
                b.size.height + 80.0,
            ))
        }),
        ("transform: translateX(5px)", |_| None),
        ("", |b| Some(b)),
        // A compositor animation moves the block once its delay ends.
        ("animation: slide 1s linear 5s infinite", |_| None),
    ];
    for (style, expected) in steps {
        edits.attribute(target, "style", style);
        engines.check(&mut edits, &[], &[], &|| style.to_string());
        let (block, groups) = inks(&engines, target);
        for ink in groups {
            match expected(block) {
                Some(paint) => assert!(covers(ink, paint), "{style}: {ink:?} {paint:?}"),
                None => assert_eq!(ink, None, "{style}"),
            }
        }
    }
    // An embedded document keeps its place in the frame.
    let other = nodes[200];
    let frame = edits.element(other, "iframe", &[]);
    engines.check(&mut edits, &[], &[], &|| "iframe".to_string());
    assert!(inks(&engines, other).1.iter().all(Option::is_none));
    edits.remove(other, frame);
    engines.check(&mut edits, &[], &[], &|| "no iframe".to_string());
    let (block, groups) = inks(&engines, other);
    assert!(groups.iter().all(|&ink| covers(ink, block)), "{groups:?}");
}

/// Each way a block paints past its box keeps its group in the frame when the
/// block sits just past the reach of the scroller's view and paints into it.
/// The same group with only its blocks' boxes for ink is left out, which
/// shows that the case decides.
#[test]
fn culled_paint_keeps_groups_whose_ink_reaches_the_view() {
    use vellium_paint::{ProjectionCache, SelectionPaint, build_window_frame_with_overlays};
    use vellium_types::{
        DocumentId, Rect,
        fragment::{FragmentKind, FragmentTree, MirrorRead},
        journal::Opcode,
        render::{DebugOverlays, FrameFocus, ResourceSeq},
    };
    type Style = fn(&mut Edits, u32);
    // How far above its box each case paints, and how it does.
    let cases: [(&str, f32, Style); 6] = [
        ("filter", 200.0, |edits, p| {
            edits.attribute(p, "style", "filter: drop-shadow(0 -200px 0 red)")
        }),
        ("backdrop-filter", 200.0, |edits, p| {
            edits.attribute(p, "style", "backdrop-filter: blur(2px)")
        }),
        // A fixed box out of the stack keeps it from being grouped, so the
        // block holds it.
        ("fixed", 200.0, |edits, p| {
            edits.attribute(p, "style", "contain: layout");
            let fixed = edits.element(p, "span", &[("style", "position: fixed; top: -200px")]);
            edits.text(fixed, "fixed");
        }),
        ("svg", 200.0, |edits, p| {
            const SVG: &str = "http://www.w3.org/2000/svg";
            let svg = edits.element_in(
                SVG,
                p,
                "svg",
                &[
                    ("width", "40"),
                    ("height", "20"),
                    ("style", "overflow: visible"),
                ],
            );
            edits.element_in(
                SVG,
                svg,
                "path",
                &[
                    ("d", "M0 0 L40 20"),
                    ("stroke", "red"),
                    ("stroke-width", "8"),
                    ("transform", "translate(0 -200)"),
                ],
            );
        }),
        ("glyphs", 40.0, |edits, p| {
            edits.attribute(p, "style", "font: 60px/1px sans-serif")
        }),
        ("text-shadow", 200.0, |edits, p| {
            edits.attribute(p, "style", "text-shadow: 0 -200px red")
        }),
    ];
    let paint = |tree: &FragmentTree, mirror: &dyn MirrorRead| {
        build_window_frame_with_overlays(
            DocumentId::ROOT,
            tree,
            mirror,
            ResourceSeq(0),
            1.0,
            Default::default(),
            SelectionPaint {
                focus: FrameFocus::default(),
                caret_visible: true,
            },
            DebugOverlays::NONE,
            &mut ProjectionCache::default(),
        )
        .unwrap()
        .display_list
    };
    let pack = Fixture::new(PARAGRAPHS).pack();
    for (case, reach, style) in cases {
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap();
        let mut edits = Edits::new();
        let (scroll, nodes, _) = paragraphs(&mut edits, 400);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        // The first block of the group that holds block 64.
        let target = {
            let tree = engine.snapshot().0;
            let block = tree
                .nodes
                .values()
                .find(|f| f.owner == NodeId::from_raw(nodes[64]) && f.kind == FragmentKind::Box)
                .expect("block 64");
            let group = &tree.nodes[&block.parent.unwrap()];
            tree.nodes[&group.children[0]].owner.raw()
        };
        style(&mut edits, target);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let group = |tree: &FragmentTree| {
            let block = tree
                .nodes
                .values()
                .find(|f| f.owner == NodeId::from_raw(target) && f.kind == FragmentKind::Box)
                .expect("the paragraph's box");
            let group = &tree.nodes[&block.parent.unwrap()];
            assert_eq!(group.kind, FragmentKind::Group, "{case}");
            assert_eq!(group.children[0], block.id, "{case}: first in its group");
            group.id
        };
        // The view's reach ends half the case's ink above the group.
        let (tree, _) = engine.snapshot();
        let top = tree
            .resolve(group(tree), tree.nodes[&group(tree)].border_box)
            .origin
            .y;
        let offset = top - reach / 2.0 - 2.0 * 480.0;
        edits.record(Opcode::ScrollTo, scroll, 0, offset.to_bits());
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let (tree, mirror) = engine.snapshot();
        let id = group(tree);
        let mut below = vec![id];
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            below.extend(&tree.nodes[&id].children);
            pending.extend(&tree.nodes[&id].children);
        }
        let painted = |list: &[vellium_paint::DisplayItem]| {
            list.iter()
                .filter(|item| below.contains(&item.id.0))
                .map(|item| format!("{item:?}"))
                .collect::<Vec<_>>()
        };
        let mut unbounded = tree.clone();
        let mut boxes = tree.clone();
        for fragment in tree
            .nodes
            .values()
            .filter(|f| f.kind == FragmentKind::Group)
        {
            unbounded
                .nodes
                .get_mut(&fragment.id)
                .unwrap()
                .set_ink_overflow(None);
        }
        let size = tree.nodes[&id].border_box.size;
        boxes
            .nodes
            .get_mut(&id)
            .unwrap()
            .set_ink_overflow(Some(Rect {
                origin: Point::default(),
                size,
            }));
        let full = paint(&unbounded, mirror);
        let culled = paint(tree, mirror);
        assert!(culled.len() < full.len(), "{case}: paint culls");
        assert!(!painted(&full).is_empty(), "{case}");
        assert_eq!(painted(&culled), painted(&full), "{case}");
        assert!(
            painted(&paint(&boxes, mirror)).is_empty(),
            "{case}: the case decides"
        );
    }
}

/// Text right in a long stack is in a segment itself, with no block around
/// it.
#[test]
fn text_between_the_blocks_of_a_long_stack_is_where_a_flat_layout_puts_it() {
    let pack = Fixture::new("body { margin: 8px }").pack();
    let mut engines = Engines::new(&pack);
    let mut edits = Edits::new();
    let stack = edits.element(super::BODY, "div", &[]);
    let mut texts = Vec::new();
    for index in 0..200 {
        if index % 20 == 15 {
            texts.push(edits.text(stack, "text in the stack"));
        }
        edits.element(stack, "div", &[("style", "height: 7px")]);
    }
    for &text in &texts {
        let node = NodeId::from_raw(text);
        engines.queries.push(Query::CaretRect(node, 4));
        engines.queries.push(Query::TextRects {
            node,
            start_utf16: 0,
            end_utf16: 7,
        });
    }
    for y in 0..40 {
        engines.queries.push(Query::CaretAtHit {
            hit: NodeId::from_raw(stack),
            point: Point {
                x: 30.5,
                y: y as f32 * 11.0 + 9.5,
            },
        });
    }
    engines.accessibility = Some(Default::default());
    engines.check(&mut edits, &[stack], &[], &|| "built".into());
    assert_eq!(engines.updated.layout_counts().stacks_segmented, 1);
    let added = edits.create("div");
    edits.attribute(added, "style", "height: 9px");
    edits.insert(stack, added, texts[2]);
    engines.check(&mut edits, &[stack], &[], &|| "an insert".into());
}

/// A segment is as high as its items reach, also where the last of them has
/// margins and no height, which does not overflow a flat stack.
#[test]
fn a_flat_item_at_the_end_of_a_segment_does_not_overflow() {
    const CSS: &str = "
        body { margin: 0; font: 15px/20px sans-serif }
        #stack { height: 30px }
    ";
    let pack = Fixture::new(CSS).pack();
    for last in [
        "display: table; margin-top: 16px",
        "height: 10px; position: relative; top: -40px",
        "display: flow-root; margin-top: 16px; transform: translateY(5px)",
    ] {
        let mut engines = Engines::new(&pack);
        let mut edits = Edits::new();
        let stack = edits.element(super::BODY, "div", &[("id", "stack")]);
        for _ in 0..200 {
            edits.element(stack, "div", &[("style", "height: 10px")]);
        }
        edits.element(stack, "div", &[("style", last)]);
        engines.check(&mut edits, &[stack], &[], &|| last.to_owned());
        let counts = engines.updated.layout_counts();
        assert_eq!(counts.stacks_segmented, 1, "{last}: {counts}");
    }
}

/// The heights are Chromium's, and the same as in a short list.
#[test]
fn a_block_in_a_long_stack_is_limited_by_the_height_of_its_container() {
    let pack = Fixture::new(CSS).pack();
    for count in [5, 130] {
        for (height, limit, expected) in [
            ("height: 12px", "max-height: stretch", 12.0),
            ("height: 50px", "min-height: stretch", 50.0),
            ("", "max-height: stretch", 20.0),
        ] {
            let (send, _updates) = resource_channel();
            let url = "https://app.test/index.html".parse().unwrap();
            let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
            let mut edits = Edits::new();
            let stack = edits.element(super::BODY, "div", &[("style", height)]);
            let mut blocks = Vec::new();
            for index in 0..count {
                let style = if index == count / 2 { limit } else { "" };
                let block = edits.element(stack, "div", &[("style", style)]);
                edits.text(block, "a");
                blocks.push(block);
            }
            edits.flush(&mut [&mut engine]);
            let query = Query::BoundingRect(NodeId::from_raw(blocks[count / 2]));
            let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
                panic!("a rect");
            };
            assert_eq!(rect.size.height, expected, "{count} blocks, {limit}");
        }
    }
}
