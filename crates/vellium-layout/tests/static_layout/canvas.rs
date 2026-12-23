// SPDX-License-Identifier: MIT
//! A canvas of cards under a transform that pans and zooms, as in a
//! whiteboard. For what a frame costs, run
//! `cargo test --release -p vellium-layout --test static_layout canvas_cost -- --ignored --nocapture`.
use std::time::{Duration, Instant};

use vellium_layout::StaticDocument;
use vellium_paint::ProjectionCache;
use vellium_types::{engine::DocumentEngine, render::resource_channel};

use super::{
    BODY, Fixture,
    accessibility::Client,
    editor::{Edits, sentence},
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
