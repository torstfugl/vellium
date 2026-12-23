// SPDX-License-Identifier: MIT
//! What a client of the accessibility tree pays for one block that comes,
//! goes or moves in pages of growing size. Run with
//! `cargo test --release -p vellium-layout --test static_layout structure_cost -- --ignored --nocapture`.
//! `VELLIUM_ENGINE_TIMINGS=1` adds the stages of each update.
use std::time::{Duration, Instant};

use vellium_layout::StaticDocument;
use vellium_types::engine::DocumentEngine;

use super::{
    accessibility::{Client, Page, engine, pack},
    editor::Edits,
    query_tests::input,
};

fn measure(blocks: usize) {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut page = Page::new(blocks);
    let mut client = Client::new();
    let update = |engine: &mut StaticDocument<'_>, edits: &mut Edits, client: &mut Client| {
        edits.flush(&mut [&mut *engine]);
        engine.update_layout(&input()).unwrap();
        let start = Instant::now();
        let (changed, patched) = client.take(engine);
        (start.elapsed(), changed.len(), patched)
    };
    let (time, sent, _) = update(&mut engine, &mut page.edits, &mut client);
    println!("{blocks:>6} blocks open {time:>12.2?}, {sent} nodes");
    let stack = page.stack;
    let near_end = page.blocks[blocks - 3].0;
    let middle = page.blocks[blocks / 2].0;
    let runs = if blocks > 10_000 { 3 } else { 5 };
    for (place, before) in [
        ("in the middle", middle),
        ("near the end", near_end),
        ("at the end", 0),
    ] {
        let mut samples = [const { Vec::new() }; 3];
        for run in 0..runs {
            let edits = &mut page.edits;
            // A paragraph with inline elements.
            let (block, _) = edits.block(stack, 20 * run + 1);
            edits.remove(stack, block);
            edits.insert(stack, block, before);
            samples[0].push(update(&mut engine, edits, &mut client));
            edits.remove(stack, block);
            edits.insert(stack, block, page.blocks[blocks - 6].0);
            samples[1].push(update(&mut engine, edits, &mut client));
            edits.remove(stack, block);
            samples[2].push(update(&mut engine, edits, &mut client));
            edits.release(block);
        }
        for (name, samples) in ["insert", "move", "remove"].iter().zip(&mut samples) {
            samples.sort();
            let (time, sent, patched): (Duration, usize, bool) = samples[runs / 2];
            let how = if patched { "patch" } else { "projection" };
            println!(
                "{blocks:>6} blocks {name:<6} {place:<13} {time:>12.2?}, {sent:>6} nodes, {how}"
            );
        }
    }
}

#[test]
#[ignore = "prints timings"]
fn structure_cost() {
    for blocks in [1000, 10_000, 50_000] {
        measure(blocks);
    }
}
