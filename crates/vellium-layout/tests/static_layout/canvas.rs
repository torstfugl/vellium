// SPDX-License-Identifier: MIT
//! A canvas of cards under a transform that pans and zooms, as in a
//! whiteboard. For what a frame costs, run
//! `cargo test --release -p vellium-layout --test static_layout canvas_cost -- --ignored --nocapture`.
use std::{
    collections::HashSet,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

use vellium_layout::StaticDocument;
use vellium_paint::ProjectionCache;
use vellium_types::{
    engine::DocumentEngine,
    journal::{ElementState, Opcode},
    render::{GlyphKey, ResourceKey, ResourceMessage, ResourceUpdate, resource_channel},
};

use super::{
    BODY, Fixture,
    accessibility::{self, Client},
    editor::{Edits, sentence},
    incremental::Random,
    query_tests::input,
    rebuild_tests::paint,
};

const CSS: &str = "
    body { margin: 0; font: 14px/18px sans-serif }
    #view { position: absolute; inset: 0; overflow: hidden }
    #canvas { position: absolute; top: 0; left: 0; transform-origin: 0 0 }
    .card { position: absolute; width: 180px; padding: 8px; border: 1px solid #99a }
    h3, p { margin: 0 0 6px }
";

struct Board {
    edits: Edits,
    canvas: u32,
    cards: Vec<u32>,
    /// Whether a transform places the cards, or their `left` and `top`.
    transforms: bool,
}

impl Board {
    fn new(cards: usize, transforms: bool) -> Self {
        let mut edits = Edits::new();
        let view = edits.element(BODY, "div", &[("id", "view")]);
        let canvas = edits.element(view, "div", &[("id", "canvas")]);
        let mut board = Self {
            edits,
            canvas,
            cards: Vec::new(),
            transforms,
        };
        for index in 0..cards {
            let edits = &mut board.edits;
            let card = edits.element(canvas, "div", &[("class", "card")]);
            let title = edits.element(card, "h3", &[]);
            edits.text(title, &sentence(index, 3));
            let text = edits.element(card, "p", &[]);
            edits.text(text, &sentence(index + 5, 12));
            let button = edits.element(card, "button", &[]);
            edits.text(button, "Open");
            board.cards.push(card);
            let [x, y] = [index % 30 * 200, index / 30 * 160];
            board.place(index, x as f32, y as f32);
        }
        board
    }

    fn place(&mut self, card: usize, x: f32, y: f32) {
        let node = self.cards[card];
        if self.transforms {
            let value = format!("translate({x}px, {y}px)");
            self.edits.inline_style(node, "transform", &value);
        } else {
            self.edits.inline_style(node, "left", &format!("{x}px"));
            self.edits.inline_style(node, "top", &format!("{y}px"));
        }
    }

    fn view(&mut self, x: f32, y: f32, scale: f32) {
        let value = format!("translate({x}px, {y}px) scale({scale})");
        self.edits.inline_style(self.canvas, "transform", &value);
    }
}

fn measure(cards: usize, transforms: bool) {
    let pack = Fixture::new(CSS).pack();
    let (send, updates) = resource_channel();
    let mut engine: StaticDocument<'_> =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap()
            .with_visible_scrollbars(true);
    let mut board = Board::new(cards, transforms);
    let mut client = Client::new();
    let mut cache = ProjectionCache::default();
    let frame = input();
    let how = if transforms { "transform" } else { "left, top" };
    let mut time = |name: &str,
                    frames: usize,
                    board: &mut Board,
                    edit: &dyn Fn(usize, &mut Board)| {
        let mut samples = [const { Vec::<Duration>::new() }; 3];
        let mut sent = 0;
        for step in 0..frames {
            edit(step, board);
            let start = Instant::now();
            board.edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
            samples[0].push(start.elapsed());
            while updates.try_recv().is_ok() {}
            let start = Instant::now();
            paint(&engine, &mut cache);
            samples[1].push(start.elapsed());
            let start = Instant::now();
            sent = client.take(&mut engine).0.len();
            samples[2].push(start.elapsed());
        }
        let median = samples.map(|mut samples| {
            samples.sort();
            samples[frames / 2].as_secs_f64() * 1000.0
        });
        let [layout, paint, accessibility] = median;
        println!(
            "{cards:>5} cards by {how} {name:<12} {layout:>7.3} / {paint:>7.3} / {accessibility:>7.3} ms, {sent} nodes"
        );
    };
    time("first", 1, &mut board, &|_, _| {});
    time("pan at 1", 40, &mut board, &|step, board| {
        board.view(step as f32 * -7.0, step as f32 * -3.0, 1.0);
    });
    time("zoom out", 40, &mut board, &|step, board| {
        board.view(0.0, 0.0, 1.0 - 0.01 * (step + 1) as f32);
    });
    time("pan at 0.6", 40, &mut board, &|step, board| {
        board.view(step as f32 * -7.0, step as f32 * -3.0, 0.6);
    });
    time("move a card", 40, &mut board, &|step, board| {
        board.place(35, 1000.0 + step as f32 * 3.0, 170.0 + step as f32);
    });
}

#[test]
#[ignore = "prints timings"]
fn canvas_cost() {
    for transforms in [false, true] {
        for cards in [60, 600] {
            measure(cards, transforms);
        }
    }
}

/// What can move a card or what is in it.
const TRANSFORMS: [&str; 14] = [
    "none",
    "translate(30px, 12px)",
    "translate(-10%, 40%) scale(1.5)",
    "scale(0.4, 1.2)",
    "scale(-1, 1)",
    "scale(0)",
    "rotate(20deg)",
    "rotate(0deg)",
    "rotate(180deg)",
    "skewX(12deg)",
    "translate3d(5px, 6px, 0)",
    "translateZ(20px)",
    "rotateY(40deg)",
    "matrix(0.5, 0, 0, 0.5, 11, 7)",
];

const STYLES: [(&str, &[&str]); 12] = [
    ("overflow", &["visible", "auto", "hidden"]),
    ("height", &["auto", "40px"]),
    (
        "position",
        &["static", "relative", "sticky", "absolute", "fixed"],
    ),
    ("top", &["auto", "5px", "30px"]),
    (
        "display",
        &[
            "block",
            "inline",
            "inline-block",
            "contents",
            "table",
            "none",
        ],
    ),
    ("perspective", &["none", "300px"]),
    ("transform-style", &["flat", "preserve-3d"]),
    ("transform-origin", &["0 0", "50% 50%", "20px 90%"]),
    ("transform-box", &["border-box", "content-box"]),
    ("will-change", &["auto", "transform"]),
    ("border-left-width", &["0", "9px"]),
    ("width", &["180px", "90px"]),
];

/// The nodes of a canvas that the random test edits.
struct Scene {
    board: Board,
    /// The boxes inside the cards, and the cards.
    boxes: Vec<u32>,
    texts: Vec<u32>,
    /// The cards with those boxes.
    cards: Vec<u32>,
    popover: u32,
}

impl Scene {
    /// With plain cards beside the five that hold more.
    fn new(plain: usize) -> Self {
        let mut scene = Self {
            board: Board::new(plain, true),
            boxes: Vec::new(),
            texts: Vec::new(),
            cards: Vec::new(),
            popover: 0,
        };
        for seed in 0..5 {
            scene.card(seed);
        }
        let edits = &mut scene.board.edits;
        scene.popover = edits.element(scene.cards[1], "div", &[("popover", "auto")]);
        let text = edits.element(scene.popover, "p", &[]);
        scene.texts.push(edits.text(text, "a popover"));
        scene.boxes.extend([scene.popover, text]);
        // A button in a card can own something outside of it.
        let owned = edits.element(BODY, "p", &[("id", "owned")]);
        scene.texts.push(edits.text(owned, "owned from afar"));
        let owner = edits.element(
            scene.cards[2],
            "div",
            &[("aria-owns", "owned"), ("role", "group")],
        );
        scene.texts.push(edits.text(owner, "owner"));
        scene.boxes.extend([owned, owner]);
        scene
    }

    /// Adds a card with so many blocks that layout puts them in groups, which
    /// paint leaves out far from the screen.
    fn long_card(&mut self) {
        let edits = &mut self.board.edits;
        let card = edits.element(self.board.canvas, "div", &[("class", "card")]);
        for seed in 0..300 {
            let block = edits.element(card, "p", &[]);
            self.texts.push(edits.text(block, &sentence(seed, 6)));
            self.boxes.push(block);
        }
        self.boxes.push(card);
        self.board.cards.push(card);
    }

    /// Adds a card with boxes in boxes, a list, a table and a field.
    fn card(&mut self, seed: usize) {
        let edits = &mut self.board.edits;
        let card = edits.element(self.board.canvas, "div", &[("class", "card")]);
        let inner = edits.element(card, "div", &[]);
        let deep = edits.element(inner, "div", &[]);
        let line = edits.element(deep, "p", &[]);
        self.texts.push(edits.text(line, &sentence(seed, 9)));
        let inline = edits.element(line, "span", &[("style", "position: relative; left: 2px")]);
        self.texts.push(edits.text(inline, &sentence(seed + 2, 8)));
        let list = edits.element(inner, "ol", &[]);
        for _ in 0..2 {
            let item = edits.element(list, "li", &[]);
            self.texts.push(edits.text(item, &sentence(seed + 3, 2)));
            self.boxes.push(item);
        }
        let table = edits.element(inner, "table", &[]);
        let row = edits.element(table, "tr", &[]);
        let cell = edits.element(row, "td", &[]);
        self.texts.push(edits.text(cell, "cell"));
        let field = edits.element(card, "textarea", &[]);
        let value = edits.string("a value");
        edits.record(Opcode::SetValue, field, value, 0);
        self.boxes.extend([
            card, inner, deep, line, inline, list, table, row, cell, field,
        ]);
        self.cards.push(card);
        edits.inline_style(card, "left", &format!("{}px", seed * 130));
        edits.inline_style(card, "top", &format!("{}px", seed * 170 % 420));
    }

    /// Pans, zooms, moves a card or types in one.
    fn glide(&mut self, random: &mut Random) -> String {
        let [x, y] = [0; 2].map(|_: i32| random.below(40) as f32 - 20.0);
        match random.below(8) {
            0 | 1 => {
                self.board.view(x, y, 0.6);
                format!("pan to {x} {y}")
            }
            // Cards come in and out of reach.
            2 | 3 => {
                let [x, y] = [x * 40.0, y * 20.0];
                self.board.view(x, y, 0.6);
                format!("pan far to {x} {y}")
            }
            4 => {
                self.board.view(x, y, 0.6 + 0.01 * x);
                format!("zoom at {x} {y}")
            }
            5 if random.below(2) == 0 => {
                let node = random.pick(&self.boxes);
                let size = random.pick(&["11px", "14px", "19px"]);
                self.board.edits.inline_style(node, "font-size", size);
                format!("font size of {node} = {size}")
            }
            5 => {
                let text = random.pick(&self.texts);
                let edits = &mut self.board.edits;
                edits.set_text(text, &sentence(random.below(50), 9));
                format!("text {text}")
            }
            _ => {
                let card = random.below(self.board.cards.len());
                let [x, y] = [x * 9.0 + 200.0, y * 9.0 + 200.0];
                self.board.place(card, x, y);
                format!("card {card} to {x} {y}")
            }
        }
    }

    fn step(&mut self, random: &mut Random) -> String {
        let canvas = self.board.canvas;
        let node = random.pick(&self.boxes);
        let edits = &mut self.board.edits;
        match random.below(16) {
            0..=3 => {
                let [x, y] = [0; 2].map(|_: i32| random.below(500) as f32 - 250.0);
                let scale = [0.3, 0.6, 1.0, 1.7][random.below(4)];
                self.board.view(x, y, scale);
                format!("view at {x} {y} by {scale}")
            }
            4 => {
                let value = random.pick(&TRANSFORMS);
                edits.inline_style(canvas, "transform", value);
                format!("canvas {value}")
            }
            5..=9 => {
                let value = random.pick(&TRANSFORMS);
                edits.inline_style(node, "transform", value);
                format!("transform of {node} = {value}")
            }
            10 | 11 => {
                let (name, values) = random.pick(&STYLES);
                let value = random.pick(values);
                edits.inline_style(node, name, value);
                format!("{name} of {node} = {value}")
            }
            12 => {
                let y = random.below(40) as f32;
                edits.record(Opcode::ScrollTo, node, 0, y.to_bits());
                format!("scroll {node} to {y}")
            }
            13 => {
                let text = random.pick(&self.texts);
                edits.set_text(text, &sentence(random.below(50), 1 + random.below(12)));
                format!("text {text}")
            }
            14 => {
                let open = ElementState::POPOVER_OPEN.bits();
                let state = [0, open][random.below(2)];
                edits.record(Opcode::SetState, self.popover, state, open);
                format!("popover = {state}")
            }
            _ => {
                let card = random.pick(&self.cards);
                edits.remove(canvas, card);
                if card == self.cards[0] || random.below(2) == 0 {
                    edits.insert(canvas, card, 0);
                    return format!("card {card} to the front");
                }
                // Through a box in the first card and out again.
                let inside = self.boxes[0];
                edits.insert(inside, card, 0);
                edits.remove(inside, card);
                edits.insert(canvas, card, 0);
                format!("card {card} moves twice")
            }
        }
    }
}

/// `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
#[test]
fn updates_of_moved_and_scaled_boxes_match_a_new_projection() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..4".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let pack = Fixture::new(CSS).pack();
    let mut patches = 0;
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut engine = accessibility::engine(&pack);
        let mut scene = Scene::new(6);
        let mut client = Client::new();
        for step in 0..100 {
            let mut done = Vec::new();
            if step > 0 {
                for _ in 0..=random.below(2) {
                    done.push(scene.step(&mut random));
                }
            }
            eprintln!("seed {seed}, step {step}: {}", done.join(", "));
            scene.board.edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            client.update(&mut engine);
            client.check(&mut engine, &scene.board.edits);
        }
        patches += client.patches;
    }
    assert!(patches > 100, "{patches} patches");
}

/// The bitmaps of scaled glyphs that a renderer holds after more updates.
fn hold(held: &mut HashSet<GlyphKey>, updates: &Receiver<ResourceMessage>) {
    for message in updates.try_iter() {
        match message.update {
            ResourceUpdate::PutGlyph { key, .. } if key.scale != GlyphKey::units(1.0) => {
                assert!(held.insert(key), "{key:?} is made twice");
            }
            ResourceUpdate::Free {
                key: ResourceKey::Glyph(key),
            } => assert!(held.remove(&key), "{key:?} is freed twice"),
            _ => {}
        }
    }
}

/// Follows a canvas with what the last frame kept, and compares each frame
/// with one that is painted from nothing and with a document that lays all of
/// itself out again and so counts all of its glyphs.
#[test]
fn frames_that_keep_what_did_not_move_match_those_made_again() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..2".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let pack = Fixture::new(CSS).pack();
    let open = || {
        let (send, updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        (engine.with_visible_scrollbars(true), updates)
    };
    let (mut frames, mut kept_frames) = (0, 0);
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let (mut engine, updates) = open();
        let (full, full_updates) = open();
        let mut full = full.with_full_layout(true);
        let mut cache = ProjectionCache::default();
        let mut scene = Scene::new(70);
        scene.long_card();
        let (mut held, mut expected) = (HashSet::new(), HashSet::new());
        for step in 0..100 {
            let mut done = Vec::new();
            if step > 0 {
                done.push(if random.below(3) == 0 {
                    scene.step(&mut random)
                } else {
                    scene.glide(&mut random)
                });
            }
            eprintln!("seed {seed}, step {step}: {}", done.join(", "));
            scene.board.edits.flush(&mut [&mut engine, &mut full]);
            engine.update_layout(&input()).unwrap();
            full.update_layout(&input()).unwrap();
            hold(&mut held, &updates);
            hold(&mut expected, &full_updates);
            assert_eq!(held, expected);
            let kept = paint(&engine, &mut cache);
            let made = cache.counts().display_items_rebuilt as usize;
            frames += 1;
            kept_frames += usize::from(made < kept.display_list.len() / 2);
            let fresh = paint(&engine, &mut ProjectionCache::default());
            assert_eq!(kept.display_list, fresh.display_list);
            assert_eq!(kept.property_trees, fresh.property_trees);
            assert_eq!(*kept.hit_test.regions, *fresh.hit_test.regions);
        }
    }
    assert!(
        kept_frames > frames / 6,
        "{kept_frames} of {frames} frames kept something"
    );
}

/// A pan, a zoom or a moved card gives the client only the node that moves,
/// apart from those that come in or out of view.
#[test]
fn a_pan_sends_the_canvas_and_a_moved_card_itself() {
    let pack = Fixture::new(CSS).pack();
    let mut engine = accessibility::engine(&pack);
    let mut board = Board::new(120, true);
    let mut client = Client::new();
    let mut update = |board: &mut Board| {
        board.edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let sent = client.update(&mut engine);
        client.check(&mut engine, &board.edits);
        (sent, client.patches)
    };
    board.view(0.0, 0.0, 0.6);
    update(&mut board);
    board.view(-3.0, -2.0, 0.6);
    let (panned, patches) = update(&mut board);
    assert_eq!(patches, 1);
    assert!((1..=20).contains(&panned), "{panned} nodes");
    board.view(-3.0, -2.0, 0.61);
    let (zoomed, patches) = update(&mut board);
    assert_eq!(patches, 2);
    assert!((1..=20).contains(&zoomed), "{zoomed} nodes");
    board.place(1, 203.0, 4.0);
    assert_eq!(update(&mut board), (1, 3));
}
