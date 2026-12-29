// SPDX-License-Identifier: MIT
//! What new and changed text costs. Run with
//! `cargo test --release -p vellium-layout --test static_layout text_cost -- --ignored --nocapture`.
use std::time::Instant;

use vellium_layout::StaticDocument;
use vellium_types::{
    Size,
    engine::{DocumentEngine, FrameInput},
    render::{ResourceMessage, resource_channel},
};

use super::{
    BODY, Fixture,
    editor::{Edits, sentence},
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 16px/1.5 sans-serif }
    .page { max-width: 720px; white-space: pre-wrap }
    .page > * { contain: layout style; margin: 4px 0; word-break: break-word }
    .page code { font-family: monospace; padding: 1px 4px; border-radius: 4px; background: #8882 }";

/// A paragraph of two to three lines with five inline children.
fn paragraph(edits: &mut Edits, page: u32, index: usize) -> u32 {
    let block = edits.element(page, "div", &[]);
    let span = edits.element(block, "span", &[]);
    let text = edits.text(span, &format!("b{index} "));
    for (tag, before, inside) in [
        ("b", "", "delta index"),
        ("i", " token render stream ", "field matrix"),
        ("code", " ", "frame gradient"),
        ("span", " ", "graph lattice"),
    ] {
        edits.text(block, before);
        let node = edits.element(block, tag, &[]);
        edits.text(node, inside);
    }
    edits.text(
        block,
        &format!(" {} matrix gradient", sentence(index, 10 + index % 12)),
    );
    text
}

struct Bench<'a> {
    engine: StaticDocument<'a>,
    updates: std::sync::mpsc::Receiver<ResourceMessage>,
    frame: FrameInput<'static>,
    edits: Edits,
}

impl Bench<'_> {
    fn time(&mut self, name: &str, runs: usize, mut edit: impl FnMut(usize, &mut Self)) {
        let mut samples = Vec::new();
        for run in 0..runs {
            edit(run, self);
            self.edits.flush(&mut [&mut self.engine]);
            let start = Instant::now();
            self.engine.update_layout(&self.frame).unwrap();
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            while self.updates.try_recv().is_ok() {}
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "{name:<36} {:>9.2} ms, a tenth below {:.2}",
            samples[runs / 2],
            samples[runs / 10]
        );
    }
}

/// A page of `count` paragraphs, and the first text of the last one.
fn page(pack: &vellium_assets::Pack, count: usize, load: usize) -> (Bench<'_>, u32, u32) {
    let (send, updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut frame = input();
    frame.tick.viewport.css = size(1000.0);
    let mut bench = Bench {
        engine: StaticDocument::from_pack(pack, url, send).unwrap(),
        updates,
        frame,
        edits: Edits::new(),
    };
    let page = bench.edits.element(BODY, "div", &[("class", "page")]);
    let mut last = 0;
    bench.time(
        &format!("first load, {count} paragraphs"),
        load,
        |_, bench| {
            for index in 0..count {
                last = paragraph(&mut bench.edits, page, index);
            }
        },
    );
    (bench, page, last)
}

fn size(width: f32) -> Size {
    Size {
        width,
        height: 700.0,
    }
}

#[test]
#[ignore = "prints timings"]
fn new_paragraphs() {
    let pack = Fixture::new(CSS).pack();
    let (mut bench, page, _) = page(&pack, 10_000, 1);
    let mut next = 10_000;
    for count in [40, 1] {
        bench.time(&format!("new paragraphs: {count}"), 201, |_, bench| {
            for _ in 0..count {
                paragraph(&mut bench.edits, page, next);
                next += 1;
            }
        });
    }
}

#[test]
#[ignore = "prints timings"]
fn a_letter() {
    let pack = Fixture::new(CSS).pack();
    let (mut bench, page, short) = page(&pack, 10_000, 1);
    bench.time("a letter, short paragraph", 101, |run, bench| {
        bench.edits.set_text(short, &format!("b9999 {run} "));
    });
    let block = bench.edits.element(page, "div", &[]);
    let long = bench.edits.text(block, "");
    let words = sentence(3, 5000);
    bench.time("a letter, 5,000 words", 101, |run, bench| {
        bench.edits.set_text(long, &format!("{words}{run}"));
    });
}

#[test]
#[ignore = "prints timings"]
fn a_resize() {
    let pack = Fixture::new(CSS).pack();
    let (mut bench, ..) = page(&pack, 10_000, 1);
    bench.time("resize, 10,000 paragraphs", 5, |run, bench| {
        bench.frame.tick.viewport.css = size(600.0 + run as f32 * 10.0);
    });
}
