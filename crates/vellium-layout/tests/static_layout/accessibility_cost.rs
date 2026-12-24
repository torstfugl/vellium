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
    editor::{Edits, sentence},
    query_tests::input,
};

/// Puts an item in a list of `items` and takes it out again.
fn measure_list(items: usize) {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let list = edits.element(super::BODY, "ol", &[]);
    let nodes: Vec<_> = (0..items)
        .map(|seed| {
            let item = edits.element(list, "li", &[]);
            edits.text(item, &sentence(seed, 3));
            item
        })
        .collect();
    let mut client = Client::new();
    let mut update = |edits: &mut Edits| {
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let start = Instant::now();
        let (changed, patched) = client.take(&mut engine);
        let how = if patched { "patch" } else { "projection" };
        format!(
            "{:>12.2?}, {:>6} nodes, {how}",
            start.elapsed(),
            changed.len()
        )
    };
    println!("{items:>6} items open {}", update(&mut edits));
    for (place, before) in [("in the middle", nodes[items / 2]), ("at the end", 0)] {
        for _ in 0..2 {
            let item = edits.create("li");
            let text = edits.create_text("a new item");
            edits.insert(item, text, 0);
            edits.insert(list, item, before);
            println!("{items:>6} items insert {place:<13} {}", update(&mut edits));
            edits.remove(list, item);
            println!("{items:>6} items remove {place:<13} {}", update(&mut edits));
        }
    }
}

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
    for items in [1000, 10_000] {
        measure_list(items);
    }
}

/// A changed text in one of many blocks in a wrapper.
fn measure_wrapper(tag: &str, blocks: usize) {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let wrapper = edits.element(super::BODY, tag, &[]);
    let texts: Vec<_> = (0..blocks)
        .map(|seed| {
            let block = edits.element(wrapper, "p", &[]);
            edits.text(block, &sentence(seed, 5))
        })
        .collect();
    let mut client = Client::new();
    let mut update = |edits: &mut Edits, name: &str| {
        edits.flush(&mut [&mut engine]);
        let layout = Instant::now();
        engine.update_layout(&input()).unwrap();
        let layout = layout.elapsed();
        let (looked, start) = (engine.blocks_looked_at(), Instant::now());
        let (changed, patched) = client.take(&mut engine);
        let time = start.elapsed();
        let how = if patched { "patch" } else { "projection" };
        println!(
            "{blocks:>6} blocks in {tag:<4} {name:<8} {time:>10.2?}, layout {layout:>10.2?}, \
             {:>6} nodes, {:>6} blocks looked at, {how}",
            changed.len(),
            engine.blocks_looked_at() - looked,
        );
    };
    update(&mut edits, "open");
    for words in [6, 5, 60, 5] {
        edits.set_text(texts[blocks / 2], &sentence(1, words));
        update(&mut edits, &format!("{words} words"));
    }
}

#[test]
#[ignore = "prints timings"]
fn wrapper_cost() {
    for blocks in [1000, 10_000] {
        for tag in ["div", "span"] {
            measure_wrapper(tag, blocks);
        }
    }
}
