// SPDX-License-Identifier: MIT
//! Children put into and taken out of a long stack of blocks go into its
//! segments, and give the fragments of a full layout.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use std::collections::HashSet;

use vellium_layout::{LayoutCounts, SpliceFallback, StackFallback, StaticDocument};
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query},
    fragment::{FragmentId, FragmentKind, FragmentTree},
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
    #scroll { height: 480px; overflow: auto }
    p { margin: 0 0 8px }
    .hidden { display: none } .contents { display: contents } .inline { display: inline }
    .flex { display: flex } .row { display: table-row } .cell { display: table-cell }
    .absolute { position: absolute } .relative { position: relative; top: 3px }
    .underline { text-decoration: underline }
    .striped > :nth-child(3n) { padding-top: 2.5px }
    .neighbor > .pad + * { margin-top: 5px }
    .before::before { content: 'a' } .before-block::before { content: 'a'; display: block }
    .after::after { content: 'b' } .pre { white-space: pre-wrap }
    .decimal { list-style-type: decimal } .none { list-style-type: none }
    .pad { padding: 1px 0 }
";

/// An engine that updates its layout and one that lays out from scratch.
struct Pair<'pack> {
    updated: StaticDocument<'pack>,
    reference: StaticDocument<'pack>,
}

impl<'pack> Pair<'pack> {
    fn new(pack: &'pack vellium_assets::Pack) -> Self {
        let [updated, reference] = [false, true].map(|full| engine(pack).with_full_layout(full));
        Self { updated, reference }
    }

    fn update(&mut self, edits: &mut Edits) -> LayoutCounts {
        edits.flush(&mut [&mut self.updated, &mut self.reference]);
        self.updated.update_layout(&input()).unwrap();
        self.reference.update_layout(&input()).unwrap();
        self.updated.layout_counts()
    }

    fn check(&mut self, edits: &mut Edits, log: &dyn Fn() -> String) -> LayoutCounts {
        let counts = self.update(edits);
        let [a, b] = [&self.updated, &self.reference].map(|engine| dump(engine.snapshot().0));
        if a != b {
            let lines = a.lines().zip(b.lines()).find(|(a, b)| a != b);
            panic!(
                "an update differs from a full layout:\n{lines:?}\n{}",
                log()
            );
        }
        counts
    }

    /// Checks only where the fragments are, for many steps.
    fn check_places(&mut self, edits: &mut Edits, log: &dyn Fn() -> String) -> LayoutCounts {
        let counts = self.update(edits);
        let [a, b] = [&self.updated, &self.reference].map(|engine| places(engine.snapshot().0));
        assert!(a == b, "an update differs from a full layout: {}", log());
        counts
    }
}

fn engine(pack: &vellium_assets::Pack) -> StaticDocument<'_> {
    let (send, updates) = resource_channel();
    std::mem::forget(updates);
    StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
        .unwrap()
        .with_visible_scrollbars(true)
}

/// The bits of each fragment's box, in tree order.
fn places(tree: &FragmentTree) -> Vec<(NodeId, u8, usize, [u32; 4])> {
    let mut places = Vec::new();
    let mut pending = vec![tree.root];
    while let Some(id) = pending.pop() {
        let fragment = &tree.nodes[&id];
        let rect = fragment.border_box;
        let numbers = [
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        ];
        places.push((
            fragment.owner,
            fragment.kind as u8,
            fragment.children.len(),
            numbers.map(f32::to_bits),
        ));
        pending.extend(fragment.children.iter().rev());
    }
    assert_eq!(places.len(), tree.nodes.len(), "fragments outside the tree");
    places
}

/// The innermost groups in order, with the elements in each.
fn leaves(tree: &FragmentTree) -> Vec<(FragmentId, Vec<u32>)> {
    let mut leaves = Vec::new();
    let mut pending = vec![tree.root];
    while let Some(id) = pending.pop() {
        let Some(fragment) = tree.nodes.get(&id) else {
            // Nothing was laid out yet.
            break;
        };
        let items = fragment.children.iter().map(|id| &tree.nodes[id]);
        if fragment.kind == FragmentKind::Group
            && items.clone().all(|item| item.kind != FragmentKind::Group)
        {
            leaves.push((id, items.map(|item| item.owner.raw()).collect()));
        }
        pending.extend(fragment.children.iter().rev());
    }
    leaves
}

fn paragraph(edits: &mut Edits, parent: u32, before: u32, seed: usize) -> u32 {
    let p = edits.create("p");
    edits.text(p, &sentence(seed, 4));
    edits.insert(parent, p, before);
    p
}

/// A scroller with a stack of paragraphs.
fn stack(edits: &mut Edits, count: usize) -> (u32, Vec<u32>) {
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let nodes = (0..count)
        .map(|index| paragraph(edits, scroll, 0, index))
        .collect();
    (scroll, nodes)
}

/// Blocks put in at and taken from the first and the last place of a segment
/// again and again.
#[test]
fn edits_at_the_ends_of_a_segment_match_a_full_layout() {
    const HEIGHTS: [&str; 5] = ["19.2px", "13.333px", "40px", "25.5px", "7.75px"];
    let pack = Fixture::new("body { margin: 0 } div { margin: 3.3px 0 }").pack();
    for last in [false, true] {
        let mut pair = Pair::new(&pack);
        let mut edits = Edits::new();
        let stack = edits.element(super::BODY, "div", &[]);
        let block = |edits: &mut Edits, before, seed: usize| {
            let node = edits.create("div");
            edits.attribute(node, "style", &format!("height: {}", HEIGHTS[seed % 5]));
            edits.insert(stack, node, before);
        };
        for index in 0..170 {
            block(&mut edits, 0, index);
        }
        pair.check(&mut edits, &String::new);
        for step in 0..1000 {
            let end = |pair: &Pair<'_>| {
                let leaves = leaves(pair.updated.snapshot().0);
                let middle = leaves.len() / 2;
                if last {
                    (*leaves[middle].1.last().unwrap(), leaves[middle + 1].1[0])
                } else {
                    (leaves[middle].1[0], leaves[middle].1[0])
                }
            };
            // At the last place, a block goes in before the segment's last
            // and after it by turns.
            let (at, next) = end(&pair);
            block(&mut edits, if step % 2 == 0 { at } else { next }, step);
            let insert = pair.check_places(&mut edits, &|| format!("insert {step} {last}"));
            edits.remove(stack, end(&pair).0);
            let remove = pair.check_places(&mut edits, &|| format!("remove {step} {last}"));
            for counts in [insert, remove] {
                assert_eq!(counts.stacks_spliced, 1, "{step}: {counts}");
            }
        }
        pair.check(&mut edits, &String::new);
    }
}

/// Segments split as blocks are added in one place and merge as they are
/// removed, back to the segments from before, and most edits cut only the one
/// segment around them again.
#[test]
fn segments_split_and_merge_without_churn() {
    let pack = Fixture::new("body { margin: 0 } div { height: 10px }").pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let stack = edits.element(super::BODY, "div", &[("style", "height: auto")]);
    let nodes: Vec<_> = (0..400).map(|_| edits.element(stack, "div", &[])).collect();
    pair.check(&mut edits, &String::new);
    let start: Vec<_> = leaves(pair.updated.snapshot().0)
        .into_iter()
        .map(|leaf| leaf.1)
        .collect();
    assert!(start.iter().all(|items| items.len() <= 32), "{start:?}");
    let (mut built, mut edited, mut split) = (0, 0, 0);
    let mut step = |pair: &mut Pair<'_>, edits: &mut Edits| {
        edits.flush(&mut [&mut pair.updated, &mut pair.reference]);
        pair.updated.update_layout(&input()).unwrap();
        built += pair.updated.layout_counts().segments_built;
        edited += 1;
    };
    for round in 0..200 {
        let mut added = Vec::new();
        for _ in 0..33 {
            let node = edits.create("div");
            edits.insert(stack, node, nodes[200]);
            added.push(node);
            step(&mut pair, &mut edits);
        }
        pair.check_places(&mut edits, &|| format!("grown {round}"));
        let grown = leaves(pair.updated.snapshot().0);
        split += usize::from(grown.len() > start.len());
        assert!(grown.iter().all(|leaf| leaf.1.len() <= 32), "{grown:?}");
        for node in added {
            edits.remove(stack, node);
            step(&mut pair, &mut edits);
        }
        pair.check_places(&mut edits, &|| format!("shrunk {round}"));
        let end: Vec<_> = leaves(pair.updated.snapshot().0)
            .into_iter()
            .map(|leaf| leaf.1)
            .collect();
        assert_eq!(start, end, "round {round}");
    }
    assert_eq!(split, 200);
    assert!(built <= 2 * edited, "{built} segments for {edited} edits");
}

/// What inserts and removals cost in a stack of `count` paragraphs grows
/// with its levels of segments only, and the segments away from them stay as
/// they are.
fn edits_cost_a_path_of_segments(count: usize) {
    let pack = Fixture::new(CSS).pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let (scroll, nodes) = stack(&mut edits, count);
    let frame = input();
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    let tree = engine.snapshot().0;
    let leaf = leaves(tree)[0].0;
    let depth = std::iter::successors(Some(leaf), |id| tree.nodes[id].parent)
        .take_while(|id| tree.nodes[id].kind == FragmentKind::Group)
        .count() as u64;
    assert_eq!(depth, if count > 20_000 { 3 } else { 2 });
    let mut logged = 0;
    let mut check = |step: &str, edits: &mut Edits, added: u64, removed: u64| {
        let before = leaves(engine.snapshot().0);
        let seen = engine.snapshot().0.nodes.seen();
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        let counts = engine.layout_counts();
        let tree = engine.snapshot().0;
        let step = format!("{step} of {count}: {counts}");
        assert_eq!(counts.stacks_spliced, 1, "{step}");
        // The path of segments, and those around many new blocks.
        let segments = depth + 1 + (added + removed) / 8;
        assert!(counts.segments_recomputed <= segments, "{step}");
        // Each block has a box and one for its line. The stack and the box
        // around it are laid out again too.
        assert!(counts.layouts_recomputed <= 2 * added + 2, "{step}");
        assert!(
            counts.taffy_calls <= 2 * 32 * segments + 5 * added,
            "{step}"
        );
        // The blocks beside the change, with three fragments each, the groups
        // that moved on each level, and the path.
        let moved = 2 * 3 * 32 + 32 * depth + segments;
        if tree.nodes.changes_since(seen).is_some() {
            logged += 1;
            assert!(
                counts.fragments_changed <= moved + 3 * (added + removed),
                "{step}"
            );
        }
        let after: HashSet<_> = leaves(tree).into_iter().collect();
        let replaced = before.iter().filter(|&leaf| !after.contains(leaf)).count() as u64;
        assert!(replaced <= segments, "{replaced} leaves in {step}");
    };
    for at in [5, count / 2] {
        for run in 0..6 {
            let p = paragraph(&mut edits, scroll, nodes[at], run);
            check(&format!("insert at {at}"), &mut edits, 1, 0);
            edits.remove(scroll, p);
            check(&format!("remove at {at}"), &mut edits, 0, 1);
        }
    }
    let pasted: Vec<_> = (0..500)
        .map(|index| paragraph(&mut edits, scroll, nodes[count / 2], index))
        .collect();
    check("paste", &mut edits, 500, 0);
    for p in pasted {
        edits.remove(scroll, p);
    }
    check("cut", &mut edits, 0, 500);
    // The change log starts over now and then, and then counts everything.
    assert!(logged >= 20, "{logged} updates with a change log");
}

#[test]
fn inserts_and_removals_cost_a_path_of_segments() {
    edits_cost_a_path_of_segments(1000);
    edits_cost_a_path_of_segments(10_000);
}

#[test]
#[ignore = "opens a document of 50,000 blocks"]
fn inserts_and_removals_cost_a_path_of_segments_in_a_huge_stack() {
    edits_cost_a_path_of_segments(50_000);
}

/// Which changes to a child list go into the segments, and why others build
/// the stack again.
#[test]
fn stacks_are_built_again_for_what_a_splice_cannot_hold() {
    let pack = Fixture::new(CSS).pack();
    type Edit = fn(&mut Edits, u32, u32);
    fn add(edits: &mut Edits, tag: &str, class: &str, stack: u32, before: u32) {
        let node = edits.create(tag);
        edits.attribute(node, "class", class);
        edits.text(node, "new");
        edits.insert(stack, node, before);
    }
    // The stack's tag and class, the edit at its middle, and how many stacks it
    // splices.
    let cases: [(&str, &str, Edit, Result<u64, SpliceFallback>); 19] = [
        ("div", "", |e, s, at| add(e, "p", "", s, at), Ok(1)),
        ("div", "striped", |e, s, at| add(e, "p", "", s, at), Ok(1)),
        ("div", "", |e, s, at| add(e, "p", "hidden", s, at), Ok(0)),
        ("div", "", |e, s, at| add(e, "p", "flex", s, at), Ok(1)),
        ("ul", "none", |e, s, at| add(e, "li", "", s, at), Ok(1)),
        ("ul", "", |e, s, at| add(e, "li", "", s, at), Ok(1)),
        (
            "ul",
            "decimal",
            |e, s, at| add(e, "li", "", s, at),
            Err(SpliceFallback::Numbered),
        ),
        (
            "ul",
            "",
            |e, s, at| add(e, "li", "decimal", s, at),
            Err(SpliceFallback::Numbered),
        ),
        (
            "fieldset",
            "",
            |e, s, at| add(e, "p", "", s, at),
            Err(SpliceFallback::ParentKind),
        ),
        (
            "li",
            "",
            |e, s, at| add(e, "p", "", s, at),
            Err(SpliceFallback::ParentKind),
        ),
        (
            "div",
            "",
            |e, s, at| add(e, "span", "", s, at),
            Err(SpliceFallback::ChildKind),
        ),
        (
            "div",
            "",
            |e, s, at| add(e, "p", "contents", s, at),
            Err(SpliceFallback::ChildKind),
        ),
        (
            "div",
            "",
            |e, s, at| add(e, "p", "row", s, at),
            Err(SpliceFallback::ChildKind),
        ),
        ("div", "", |e, s, at| add(e, "p", "absolute", s, at), Ok(1)),
        (
            "div",
            "",
            |e, s, at| add(e, "span", "absolute", s, at),
            Err(SpliceFallback::ChildKind),
        ),
        (
            "div",
            "",
            |e, s, at| {
                let space = e.create_text(" \n ");
                e.insert(s, space, at);
            },
            Ok(0),
        ),
        (
            "div",
            "pre",
            |e, s, at| {
                let space = e.create_text(" ");
                e.insert(s, space, at);
            },
            Err(SpliceFallback::ChildKind),
        ),
        (
            "div",
            "after",
            |e, s, _| add(e, "p", "", s, 0),
            Err(SpliceFallback::Neighbor),
        ),
        (
            "div",
            "",
            |e, s, at| {
                e.attribute(s, "class", "pad");
                add(e, "p", "", s, at);
            },
            Err(SpliceFallback::ParentChanged),
        ),
    ];
    for (tag, class, edit, expected) in cases {
        let mut pair = Pair::new(&pack);
        let mut edits = Edits::new();
        let stack = edits.element(super::BODY, tag, &[("class", class)]);
        let item = if tag == "ul" { "li" } else { "p" };
        let nodes: Vec<_> = (0..150)
            .map(|index| {
                let node = edits.element(stack, item, &[]);
                edits.text(node, &sentence(index, 3));
                node
            })
            .collect();
        pair.check(&mut edits, &String::new);
        edit(&mut edits, stack, nodes[75]);
        let name = format!("{tag} .{class} {expected:?}");
        let counts = pair.check(&mut edits, &|| name.clone());
        let rejected: u64 = counts.splices_rejected.iter().sum();
        assert_eq!(rejected, u64::from(expected.is_err()), "{name}: {counts}");
        match expected {
            Ok(spliced) => assert_eq!(counts.stacks_spliced, spliced, "{name}: {counts}"),
            Err(reason) => {
                assert_eq!(counts.stacks_spliced, 0, "{name}: {counts}");
                assert_eq!(counts.splice_rejected(reason), 1, "{name}: {counts}");
            }
        }
    }
}

/// A splice that leaves too few children, or a first child that margins may
/// collapse through, lays the stack out flat.
#[test]
fn a_spliced_stack_falls_back_to_a_flat_layout() {
    let pack = Fixture::new(CSS).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let (scroll, nodes) = stack(&mut edits, 129);
    pair.check(&mut edits, &String::new);
    edits.attribute(nodes[3], "class", "pad");
    pair.check(&mut edits, &String::new);
    let empty = edits.create("div");
    edits.insert(scroll, empty, nodes[0]);
    let counts = pair.check(&mut edits, &|| "empty first".into());
    assert_eq!(counts.rejected(StackFallback::CollapseCase), 1, "{counts}");
    edits.remove(scroll, empty);
    let counts = pair.check(&mut edits, &|| "no empty first".into());
    assert_eq!(counts.stacks_segmented, 1, "{counts}");
    // A few of them stand apart from the segments, but not 17.
    let mut tall = Vec::new();
    for count in [1, 16, 17] {
        while tall.len() < count {
            let node = edits.create("p");
            edits.attribute(node, "style", "height: 50%");
            edits.insert(scroll, node, nodes[60 + tall.len() % 3]);
            tall.push(node);
        }
        let counts = pair.check(&mut edits, &|| format!("{count} percentages"));
        let rejected = counts.rejected(StackFallback::PercentUnderDefinite);
        assert_eq!(rejected, u64::from(count == 17), "{count}: {counts}");
        assert_eq!(counts.stacks_spliced, 1, "{count}: {counts}");
    }
    for tall in tall {
        edits.remove(scroll, tall);
    }
    pair.check(&mut edits, &|| "no percentage".into());
    for &node in &nodes[..2] {
        edits.remove(scroll, node);
    }
    let counts = pair.check(&mut edits, &|| "127".into());
    assert_eq!(counts.stacks_spliced, 1, "{counts}");
    assert_eq!(counts.rejected(StackFallback::FewChildren), 1, "{counts}");
}

/// Blocks made and put in over several batches, with ids below the stack's,
/// go into its segments.
#[test]
fn blocks_older_than_their_stack_are_spliced() {
    let pack = Fixture::new(CSS).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let mut blocks: Vec<_> = (0..160)
        .map(|index| {
            let p = edits.create("p");
            edits.text(p, &sentence(index, 4));
            p
        })
        .collect();
    let late = blocks.split_off(150);
    let stack = edits.element(super::BODY, "div", &[]);
    for &block in &blocks {
        edits.insert(stack, block, 0);
    }
    pair.check(&mut edits, &String::new);
    for pasted in late.chunks(5) {
        for &block in pasted {
            assert!(block < stack);
            edits.insert(stack, block, blocks[75]);
            edits.flush(&mut [&mut pair.updated, &mut pair.reference]);
        }
        let counts = pair.check(&mut edits, &|| format!("{pasted:?}"));
        assert_eq!(counts.stacks_spliced, 1, "{counts}");
    }
}

/// A stack that changes while the box around it is built again, with its own
/// box kept or not, or goes to another parent.
#[test]
fn splices_inside_boxes_that_are_built_again() {
    let pack = Fixture::new(CSS).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let parents = [0, 1].map(|_| edits.element(super::BODY, "div", &[]));
    let holder = edits.element(parents[0], "div", &[]);
    let stack = edits.element(holder, "div", &[]);
    let mut nodes: Vec<_> = (0..150)
        .map(|index| paragraph(&mut edits, stack, 0, index))
        .collect();
    pair.check(&mut edits, &String::new);
    for step in 0..24 {
        let splices = match step % 4 {
            0 => {
                let from = step / 4 % 2;
                edits.remove(parents[from], holder);
                edits.insert(parents[1 - from], holder, 0);
                false
            }
            1 => {
                edits.attribute(holder, "class", ["pad", "flex"][step / 4 % 2]);
                false
            }
            _ => {
                // Builds the holder again and keeps the stack's box.
                edits.text(holder, "a line beside the stack");
                true
            }
        };
        let p = paragraph(&mut edits, stack, nodes[70], step);
        nodes.insert(70, p);
        edits.remove(stack, nodes.remove(20));
        let counts = pair.check(&mut edits, &|| format!("step {step}"));
        assert!(!splices || counts.stacks_spliced == 1, "{step}: {counts}");
    }
}

/// Long child lists in a shadow tree, of a host with a slot, and of the slot.
#[test]
fn child_lists_around_shadow_trees_match_a_full_layout() {
    use vellium_types::journal::Opcode;
    let pack = Fixture::new(CSS).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let fill = |edits: &mut Edits, parent| -> Vec<u32> {
        (0..150)
            .map(|index| paragraph(edits, parent, 0, index))
            .collect()
    };
    let host = edits.element(super::BODY, "div", &[]);
    let root = edits.attach_shadow(host);
    let inner = edits.element(root, "div", &[]);
    let block = [("style", "display: block")];
    let slot = edits.element(root, "slot", &block);
    let empty_slot = edits.element(root, "slot", &block);
    let direct = edits.element(super::BODY, "div", &[]);
    let direct_root = edits.attach_shadow(direct);
    let lists = [inner, host, empty_slot, direct_root];
    let mut nodes = lists.map(|parent| fill(&mut edits, parent));
    let assign = |edits: &mut Edits, nodes: &[u32]| {
        edits.record(Opcode::AssignSlot, slot, 0, 0);
        for &node in nodes {
            edits.record(Opcode::AssignSlot, slot, node, 0);
        }
    };
    assign(&mut edits, &nodes[1]);
    pair.check(&mut edits, &String::new);
    for step in 0..32 {
        let which = step % 4;
        let (parent, nodes) = (lists[which], &mut nodes[which]);
        let at = 9 * step % nodes.len();
        if step % 8 < 4 {
            let p = paragraph(&mut edits, parent, nodes[at], step);
            nodes.insert(at, p);
        } else {
            edits.remove(parent, nodes.remove(at));
        }
        if which == 1 {
            assign(&mut edits, nodes);
        }
        let counts = pair.check(&mut edits, &|| format!("step {step}"));
        assert_eq!(
            counts.stacks_spliced,
            u64::from(which == 0),
            "{step}: {counts}"
        );
        if which == 2 {
            assert_eq!(
                counts.splice_rejected(SpliceFallback::ParentKind),
                1,
                "{counts}"
            );
        }
    }
}

/// Random changes to the child lists of three long stacks, one of them inside
/// an item of another, and to their items, with every kind of child that is
/// laid out other than as a block. Removed nodes give their ids to new ones. With
/// `sparse` most of the children are hidden.
fn run(seed: u64, sparse: bool) -> u64 {
    const KINDS: [(&str, &str); 14] = [
        ("p", ""),
        ("p", "pad"),
        ("p", "relative"),
        ("p", "underline"),
        ("li", ""),
        ("li", "none"),
        ("li", "decimal"),
        ("span", ""),
        ("p", "hidden"),
        ("p", "contents"),
        ("p", "cell"),
        ("p", "absolute"),
        ("br", ""),
        ("table", ""),
    ];
    const STACKS: [&str; 8] = [
        "",
        "striped",
        "neighbor",
        "before",
        "before-block after",
        "pre",
        "decimal",
        "none",
    ];
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let pack = Fixture::new(CSS).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    // The item that holds the third stack, and the stack it is in.
    let holder = edits.create("div");
    let mut held_by = 0;
    // The second stack keeps to plain blocks, so that every seed has splices.
    let mut stacks = [(scroll, false), (scroll, true), (holder, false)].map(|(parent, plain)| {
        let class = if plain { "" } else { random.pick(&STACKS) };
        let stack = edits.element(parent, "div", &[("class", class)]);
        let nodes: Vec<u32> = (0..125 + random.below(60))
            .map(|index| {
                let p = paragraph(&mut edits, stack, 0, index);
                if sparse && index % 60 != 0 && random.below(12) > 0 {
                    edits.attribute(p, "class", "hidden");
                }
                p
            })
            .collect();
        (stack, nodes)
    });
    edits.insert(stacks[0].0, holder, stacks[0].1[60]);
    let mut log = vec![format!("seed {seed}")];
    let mut spliced = 0;
    for step in 0..60 {
        for _ in 0..=random.below(3) {
            let which = random.below(3);
            if random.below(12) == 0 {
                let to = random.below(2);
                log.push(format!("move the holder to {to}"));
                edits.remove(stacks[held_by].0, holder);
                let before = stacks[to].1[random.below(40)];
                edits.insert(stacks[to].0, holder, before);
                held_by = to;
            }
            if random.below(12) == 0 {
                let class = ["", "pad", "relative", "hidden", "flex"][random.below(5)];
                log.push(format!("holder = {class}"));
                edits.attribute(holder, "class", class);
            }
            let (stack, nodes) = &mut stacks[which];
            let plain = which == 1;
            // Two edits in one place and at the ends come often enough.
            let at = match random.below(6) {
                0 => 0,
                1 => nodes.len() - 1,
                2 => 40,
                _ => random.below(nodes.len()),
            };
            match random.below(12) {
                0..=3 => {
                    let kinds = [if plain { 4 } else { KINDS.len() }, 4, 4][random.below(3)];
                    let (tag, class) = KINDS[random.below(kinds)];
                    for _ in 0..=random.below(3) * random.below(9) {
                        let node = edits.create(tag);
                        let hides = sparse && random.below(3) > 0;
                        let class = if hides { "hidden" } else { class };
                        edits.attribute(node, "class", class);
                        if tag != "br" && (plain || random.below(5) > 0) {
                            edits.text(node, &sentence(random.below(100), 5));
                        }
                        log.push(format!("insert {tag} .{class} {node} before {}", nodes[at]));
                        edits.insert(*stack, node, nodes[at]);
                        nodes.insert(at, node);
                    }
                }
                4 | 5 => {
                    let end = (at + 1 + random.below(2) * random.below(20)).min(nodes.len() - 1);
                    for node in nodes.drain(at.min(end)..end) {
                        log.push(format!("remove {node}"));
                        edits.remove(*stack, node);
                        if random.below(2) == 0 {
                            edits.release(node);
                        }
                    }
                }
                6 | 7 => {
                    let node = nodes.remove(at);
                    edits.remove(*stack, node);
                    let into = random.below(3);
                    let (stack, nodes) = &mut stacks[if into == 1 { which } else { into }];
                    let to = random.below(nodes.len());
                    log.push(format!("move {node} into {stack} before {}", nodes[to]));
                    edits.insert(*stack, node, nodes[to]);
                    nodes.insert(to, node);
                }
                8 if !plain => {
                    let text = random.pick(&[" ", "\n  ", "", "words"]);
                    let node = edits.create_text(text);
                    log.push(format!("text {node} {text:?} before {}", nodes[at]));
                    edits.insert(*stack, node, nodes[at]);
                    if random.below(2) == 0 {
                        nodes.insert(at, node);
                    }
                }
                9 if !plain && edits.tags.contains_key(&nodes[at]) => {
                    let class = KINDS[random.below(KINDS.len())].1;
                    log.push(format!("class {} = {class}", nodes[at]));
                    edits.attribute(nodes[at], "class", class);
                }
                10 if !plain && random.below(4) == 0 => {
                    let class = random.pick(&STACKS);
                    log.push(format!("stack {stack} = {class}"));
                    edits.attribute(*stack, "class", class);
                }
                _ => {
                    // A later batch before the next layout.
                    log.push("flush".into());
                    edits.flush(&mut [&mut pair.updated, &mut pair.reference]);
                }
            }
        }
        let counts = pair.check(&mut edits, &|| format!("step {step}\n{}", log.join("\n")));
        spliced += counts.stacks_spliced + counts.lists_spliced;
    }
    spliced
}

#[test]
fn random_splices_match_a_full_layout() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..4".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse().unwrap()..to.parse().unwrap() {
        for sparse in [false, true] {
            let spliced = run(seed, sparse);
            println!("seed {seed}, sparse {sparse}: {spliced} splices");
            assert!(spliced >= 10, "seed {seed}: {spliced} splices");
        }
    }
}

/// A box can get the id of a removed one that a box inside it still has on the
/// list of what to visit. The walk went round without an end.
#[test]
fn a_box_with_the_id_of_a_removed_one_is_visited_once() {
    for sparse in [false, true] {
        run(60037, sparse);
    }
}

/// A list with thousands of hidden children takes others in without a new box
/// for it, and a child that is shown or hidden is one put in or taken out.
#[test]
fn a_list_of_mostly_hidden_children_is_spliced() {
    let pack = Fixture::new(CSS).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let list = edits.element(super::BODY, "div", &[]);
    let nodes: Vec<_> = (0..2000)
        .map(|index| {
            let p = paragraph(&mut edits, list, 0, index);
            if index >= 10 {
                edits.attribute(p, "class", "hidden");
            }
            p
        })
        .collect();
    pair.check(&mut edits, &String::new);
    let mut check = |name: &str, edits: &mut Edits, spliced: u64| {
        let counts = pair.check(edits, &|| name.into());
        assert_eq!(counts.lists_spliced, spliced, "{name}: {counts}");
        assert_eq!(counts.siblings_passed, 0, "{name}: {counts}");
    };
    let live: Vec<_> = (10..50)
        .map(|index| {
            let p = paragraph(&mut edits, list, nodes[index], index);
            edits.remove(list, nodes[index]);
            p
        })
        .collect();
    check("shown for hidden", &mut edits, 1);
    let hidden: Vec<_> = live
        .iter()
        .map(|&p| {
            let new = edits.create("p");
            edits.attribute(new, "class", "hidden");
            edits.insert(list, new, p);
            edits.remove(list, p);
            new
        })
        .collect();
    check("hidden for shown", &mut edits, 1);
    edits.attribute(hidden[7], "class", "");
    edits.attribute(nodes[3], "class", "hidden");
    edits.attribute(nodes[4], "class", "flex");
    check("shown, hidden and another display", &mut edits, 1);
    edits.remove(list, hidden[8]);
    edits.attribute(hidden[9], "class", "hidden pad");
    // Nothing that has a box.
    check("hidden only", &mut edits, 0);
    for &p in nodes[..10].iter().chain([&hidden[7]]) {
        edits.attribute(p, "class", "hidden");
    }
    check("all hidden", &mut edits, 0);
    edits.attribute(nodes[1999], "class", "");
    check("the first shown", &mut edits, 0);
}

/// A numbered item can be on a line of text, where it is out of the flow, and
/// still counts the items before it.
#[test]
fn an_item_on_a_line_counts_what_is_put_in_before_it() {
    let css = format!("{CSS} .fixed {{ position: fixed; list-style-type: decimal }}");
    let pack = Fixture::new(&css).pack();
    for count in [0, 140] {
        let mut pair = Pair::new(&pack);
        let mut edits = Edits::new();
        let list = edits.element(super::BODY, "div", &[]);
        let first = edits.element(list, "li", &[]);
        edits.text(first, "first");
        for index in 0..count {
            paragraph(&mut edits, list, 0, index);
        }
        edits.text(list, "a line");
        edits.element(list, "li", &[("class", "fixed")]);
        pair.check(&mut edits, &String::new);
        for step in 0..3 {
            let item = edits.create("li");
            edits.text(item, "before");
            edits.insert(list, item, first);
            pair.check(&mut edits, &|| format!("{count} blocks, step {step}"));
        }
    }
}

/// Random changes to short lists that hold every kind of child, many of them
/// hidden, in boxes of several kinds. Styles are read between some of them, so
/// that layout sees several changes of a style as one.
fn run_lists(seed: u64) -> u64 {
    const KINDS: [(&str, &str); 13] = [
        ("p", ""),
        ("p", "hidden"),
        ("p", "hidden"),
        ("div", "flex"),
        ("p", "relative"),
        ("div", "contents"),
        ("span", ""),
        ("p", "inline"),
        ("p", "absolute"),
        ("p", "cell"),
        ("li", "decimal"),
        ("div", "sticky"),
        ("p", "half"),
    ];
    const LISTS: [&str; 12] = [
        "",
        "",
        "striped",
        "neighbor",
        "before",
        "before-block after",
        "pre",
        "flex",
        "relative",
        "cell",
        "absolute",
        "hidden",
    ];
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let css = format!(
        "{CSS} .sticky {{ position: sticky; top: 0 }} .half {{ height: 50% }}
         .turned {{ transform: rotate(4deg) }}"
    );
    let pack = Fixture::new(&css).pack();
    let mut pair = Pair::new(&pack);
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let mut lists: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut holders = HashSet::new();
    for index in 0..4 {
        // Some are in an item of another list.
        let around = match lists.get(random.below(index + 1)) {
            Some((_, nodes)) => nodes[0],
            None => [scroll, super::BODY][random.below(2)],
        };
        holders.insert(around);
        let list = edits.element(around, "div", &[("class", random.pick(&LISTS))]);
        let nodes = (0..1 + random.below(30))
            .map(|index| {
                let node = edits.create("div");
                let hidden = index > 0 && random.below(2) == 0;
                edits.attribute(node, "class", if hidden { "hidden" } else { "" });
                edits.text(node, &sentence(index, 3));
                edits.insert(list, node, 0);
                node
            })
            .collect();
        lists.push((list, nodes));
    }
    let mut log = vec![format!("seed {seed}")];
    let mut spliced = 0;
    for step in 0..60 {
        for _ in 0..=random.below(4) {
            let which = random.below(lists.len());
            let (list, nodes) = &mut lists[which];
            let at = random.below(nodes.len());
            match random.below(10) {
                0..=2 => {
                    let (tag, class) = random.pick(&KINDS);
                    for _ in 0..=random.below(3) {
                        let node = edits.create(tag);
                        edits.attribute(node, "class", class);
                        if random.below(4) > 0 {
                            edits.text(node, &sentence(random.below(100), 4));
                        }
                        log.push(format!("insert {tag} .{class} {node} before {}", nodes[at]));
                        edits.insert(*list, node, nodes[at]);
                        nodes.insert(at, node);
                    }
                }
                3 | 4 if nodes.len() > 1 && !holders.contains(&nodes[at]) => {
                    let node = nodes.remove(at);
                    log.push(format!("remove {node}"));
                    edits.remove(*list, node);
                    match random.below(3) {
                        0 => edits.release(node),
                        1 => {
                            let (list, nodes) = &mut lists[random.below(4)];
                            let to = random.below(nodes.len());
                            log.push(format!("move {node} into {list} before {}", nodes[to]));
                            edits.insert(*list, node, nodes[to]);
                            nodes.insert(to, node);
                        }
                        _ => {}
                    }
                }
                5..=7 => {
                    let class = [random.pick(&KINDS).1, "hidden", "", "turned"][random.below(4)];
                    log.push(format!("class {} = {class}", nodes[at]));
                    edits.attribute(nodes[at], "class", class);
                }
                8 if random.below(4) == 0 => {
                    let class = random.pick(&LISTS);
                    log.push(format!("list {list} = {class}"));
                    edits.attribute(*list, "class", class);
                }
                _ => {
                    log.push("read a style".into());
                    edits.flush(&mut [&mut pair.updated, &mut pair.reference]);
                    for engine in [&mut pair.updated, &mut pair.reference] {
                        let query = Query::ComputedStyle {
                            node: NodeId::from_raw(super::BODY),
                            pseudo: None,
                            property: "color",
                        };
                        engine.query(&input(), query).unwrap();
                    }
                }
            }
        }
        spliced += pair
            .check(&mut edits, &|| format!("step {step}\n{}", log.join("\n")))
            .lists_spliced;
    }
    spliced
}

#[test]
fn random_changes_to_short_lists_match_a_full_layout() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..12".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let spliced: u64 = (from.parse().unwrap()..to.parse().unwrap())
        .map(run_lists)
        .sum();
    assert!(spliced > 0, "no splices");
}
