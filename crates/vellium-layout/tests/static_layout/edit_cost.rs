// SPDX-License-Identifier: MIT
//! What one edit costs in editor-like documents of growing size. Run with
//! `cargo test --release -p vellium-layout --test static_layout edit_cost -- --ignored --nocapture`.
use std::time::{Duration, Instant};

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point,
    engine::{DocumentEngine, Query},
    journal::Opcode,
    render::resource_channel,
};

use super::{
    Fixture,
    editor::{self, CSS, Edits, sentence},
    query_tests::input,
};

fn measure(blocks: usize) {
    let pack = Fixture::new(CSS).pack();
    let (send, updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap()
            .with_visible_scrollbars(true);
    let frame = input();
    let runs = if blocks > 5000 { 3 } else { 9 };
    let mut edits = Edits::new();
    let time = |name: &str,
                runs: usize,
                engine: &mut StaticDocument<'_>,
                edits: &mut Edits,
                edit: &mut dyn FnMut(usize, &mut Edits)| {
        let mut samples: Vec<Duration> = (0..runs)
            .map(|run| {
                edit(run, edits);
                let start = Instant::now();
                edits.flush(&mut [engine]);
                engine.update_layout(&frame).unwrap();
                let elapsed = start.elapsed();
                while updates.try_recv().is_ok() {}
                elapsed
            })
            .collect();
        samples.sort();
        println!(
            "{blocks:>6} blocks {name:<24} {:>9.2} ms  ({} fragments)",
            samples[runs / 2].as_secs_f64() * 1000.0,
            engine.snapshot().0.nodes.len()
        );
    };
    let mut document = None;
    time("open", 1, &mut engine, &mut edits, &mut |_, edits| {
        document = Some(editor::build(edits, blocks));
    });
    let document = document.unwrap();
    let middle = blocks / 2 + 1;
    let (block, text) = document.blocks[middle];
    time(
        "type a character",
        runs,
        &mut engine,
        &mut edits,
        &mut |run, edits| {
            let value = format!("{}{}", sentence(middle, 8), "x".repeat(run % 3 + 1));
            edits.set_text(text, &value);
        },
    );
    time(
        "grow or shrink a block",
        runs,
        &mut engine,
        &mut edits,
        &mut |run, edits| {
            edits.set_text(text, &sentence(middle, 8 + 20 * ((run + 1) % 2)));
        },
    );
    let from = |block: usize| (document.blocks[block].1, 1);
    time("select", 1, &mut engine, &mut edits, &mut |_, edits| {
        edits.select(from(1), from(blocks - 3));
    });
    time(
        "extend the selection",
        runs,
        &mut engine,
        &mut edits,
        &mut |run, edits| edits.select(from(1), from(blocks - 2 - run % 2)),
    );
    time("clear it", 1, &mut engine, &mut edits, &mut |_, edits| {
        edits.select(from(1), from(1));
    });
    time(
        "toggle a class",
        runs,
        &mut engine,
        &mut edits,
        &mut |run, edits| {
            edits.attribute(block, "class", ["active", "none"][run % 2]);
        },
    );
    let mut inserted = Vec::new();
    time(
        "insert a block",
        runs,
        &mut engine,
        &mut edits,
        &mut |run, edits| {
            let node = edits.create("p");
            let text = edits.create_text(&sentence(run, 9));
            edits.insert(node, text, 0);
            edits.insert(document.root, node, block);
            inserted.push(node);
        },
    );
    time(
        "remove a block",
        runs,
        &mut engine,
        &mut edits,
        &mut |_, edits| {
            edits.remove(document.root, inserted.pop().unwrap());
        },
    );
    time(
        "scroll",
        runs,
        &mut engine,
        &mut edits,
        &mut |run, edits| {
            let y = 40.0 * (run + 1) as f32;
            edits.record(Opcode::ScrollTo, document.scroll, 0, y.to_bits());
        },
    );
    let id = NodeId::from_raw;
    let start = Instant::now();
    for step in 0..4 {
        edits.set_text(text, &sentence(step, 8));
        edits.flush(&mut [&mut engine]);
        for query in [
            Query::BoundingRect(id(block)),
            Query::CaretRect(id(text), 2),
            Query::CaretAtHit {
                hit: id(block),
                point: Point { x: 250.0, y: 100.0 },
            },
        ] {
            engine.query(&frame, query).unwrap();
        }
    }
    println!(
        "{blocks:>6} blocks {:<24} {:>9.2} ms",
        "4 writes with reads",
        start.elapsed().as_secs_f64() * 1000.0
    );
}

#[test]
#[ignore = "prints timings"]
fn edit_cost() {
    for blocks in [500, 2000, 10000] {
        measure(blocks);
    }
}
