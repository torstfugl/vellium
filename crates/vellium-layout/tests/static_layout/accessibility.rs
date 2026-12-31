// SPDX-License-Identifier: MIT
//! Updates to the accessibility tree give a client what a new projection of
//! the document gives it, wherever the document's scroll containers are.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use std::collections::{BTreeMap, HashMap, HashSet};

use accesskit_consumer::{
    FilterResult, NodeRef, Tree, TreeChangeHandler, TreeState, common_filter,
};
use vellium_layout::StaticDocument;
use vellium_types::{
    DocumentId, Size,
    a11y::{A11yNode, A11yNodeIds, A11yPatch, AccessibleDocument, accesskit as ax},
    engine::{DocumentEngine, Query, QueryValue},
    journal::{ElementState, Opcode},
    render::resource_channel,
};

use super::{
    Fixture,
    editor::{Edits, sentence},
    incremental::Random,
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 15px/20px sans-serif }
    #page { height: 900px }
    #scroll { height: 300px; overflow: auto }
    p, h2 { margin: 0 0 8px } td { padding: 2px }
    #fixed { position: fixed; top: 10px; left: 20px; width: 200px }
    #fixed > div { height: 60px; overflow: auto }
    .sticky { position: sticky; top: 0 }
    .turned { transform: rotate(3deg) translate(5px, 7px) }
    .deep { perspective: 400px } .deep > * { transform: rotateY(20deg) }
    .contents { display: contents } .none { display: none }
    .scroller { height: 50px; overflow: auto } .floating { float: left }
    .absolute { position: absolute; top: 40px; left: 30px } .box { display: inline-flex }
    #wide { direction: rtl; width: 200px; overflow: auto } #wide > div { width: 700px }
    #panel { inset: 30px auto auto 50px; margin: 0; width: 220px }
    li::before { content: 'a ' } .thin { width: 0 } .tall { padding: 13px 0 }
";

/// Text blocks, lists and tables in a scroll container, which with boxes that
/// leave the normal flow sits in a page that scrolls too.
pub(super) struct Page {
    pub edits: Edits,
    pub scroll: u32,
    pub stack: u32,
    pub blocks: Vec<(u32, u32)>,
    /// Boxes that scroll, in no order.
    scrollers: Vec<u32>,
    fields: Vec<u32>,
    wide: u32,
    popover: u32,
    options: Vec<u32>,
    /// A button that can own an element, and that element.
    owner: u32,
    owned: u32,
    /// A relative inline box, with text in an element inside it.
    raised: u32,
    /// The texts in all of these.
    texts: Vec<u32>,
}

const CLASSES: [&str; 11] = [
    "", "thin", "tall", "turned", "deep", "sticky", "contents", "none", "scroller", "floating",
    "absolute",
];

impl Page {
    pub fn new(blocks: usize) -> Self {
        let mut edits = Edits::new();
        let page = edits.element(super::BODY, "div", &[("id", "page")]);
        let scroll = edits.element(page, "div", &[("id", "scroll")]);
        let stack = edits.element(scroll, "div", &[]);
        let blocks: Vec<_> = (0..blocks).map(|seed| edits.block(stack, seed)).collect();
        edits.attribute(blocks[0].0, "id", "title");
        let tail = edits.element(page, "div", &[]);
        let mut fields = Vec::new();
        for tag in ["textarea", "input"] {
            // Named by the first block, a heading.
            let field = edits.element(tail, tag, &[("aria-labelledby", "title")]);
            let value = edits.string("first");
            edits.record(Opcode::SetValue, field, value, 0);
            fields.push(field);
        }
        let label = edits.element(tail, "button", &[]);
        edits.text(label, "Press");
        edits.element(tail, "br", &[]);
        let pre = edits.element(tail, "pre", &[("class", "scroller")]);
        edits.text(pre, &"some code\n".repeat(20));
        let wide = edits.element(tail, "div", &[("id", "wide")]);
        let content = edits.element(wide, "div", &[]);
        let mut texts = vec![edits.text(content, &sentence(3, 20))];
        let owner = edits.element(tail, "button", &[]);
        edits.text(owner, "One");
        let owned = edits.element(tail, "span", &[("id", "owned")]);
        texts.push(edits.text(owned, "Two"));
        let select = edits.element(tail, "select", &[("size", "3")]);
        let mut options = Vec::new();
        for seed in 0..5 {
            let option = edits.element(select, "option", &[]);
            texts.push(edits.text(option, &sentence(seed, 2)));
            options.push(option);
        }
        let line = edits.element(tail, "p", &[]);
        texts.push(edits.text(line, "on the line "));
        let raised = edits.element(line, "span", &[("style", "position: relative")]);
        let inside = edits.element(raised, "b", &[]);
        texts.push(edits.text(inside, "raised"));
        let popover = edits.element(tail, "div", &[("id", "panel"), ("popover", "auto")]);
        texts.push(edits.text(popover, "a popover"));
        let fixed = edits.element(page, "div", &[("id", "fixed")]);
        edits.text(fixed, "a panel");
        let list = edits.element(fixed, "div", &[]);
        for seed in 0..12 {
            edits.block(list, seed * 20 + 1);
        }
        Self {
            edits,
            scroll,
            stack,
            blocks,
            scrollers: vec![1, scroll, pre, list],
            fields,
            wide,
            popover,
            options,
            owner,
            owned,
            raised,
            texts,
        }
    }

    pub fn step(&mut self, random: &mut Random) -> String {
        let index = random.below(self.blocks.len());
        let (block, text) = self.blocks[index];
        let edits = &mut self.edits;
        match random.below(21) {
            20 => {
                let style = format!("position: relative; top: {}%", random.below(300));
                edits.attribute(self.raised, "style", &format!("{style}; left: 3px"));
                format!("style of {} = {style}", self.raised)
            }
            15 => {
                let x = random.below(600) as f32 * -0.75;
                edits.record(Opcode::ScrollTo, self.wide, x.to_bits(), 0);
                format!("scroll {} to {x} across", self.wide)
            }
            16 => {
                let open = ElementState::POPOVER_OPEN.bits();
                let state = [0, open][random.below(2)];
                edits.record(Opcode::SetState, self.popover, state, open);
                format!("popover = {state}")
            }
            17 => {
                let checked = ElementState::CHECKED.bits();
                let option = random.pick(&self.options);
                let state = [0, checked][random.below(2)];
                edits.record(Opcode::SetState, option, state, checked);
                format!("option {option} = {state}")
            }
            18 => {
                let class = random.pick(&["", "box", "none", "tall"]);
                edits.attribute(self.owned, "class", class);
                format!("class of {} = {class}", self.owned)
            }
            19 => {
                let text = random.pick(&self.texts);
                edits.set_text(text, &sentence(random.below(100), 1 + random.below(9)));
                format!("text {text}")
            }
            12 => {
                let hover = ElementState::HOVER.bits();
                edits.record(Opcode::SetState, block, [0, hover][random.below(2)], hover);
                format!("hover of {block}")
            }
            13 => {
                let title = self.blocks[0].1;
                edits.set_text(title, &sentence(random.below(100), 1 + random.below(12)));
                format!("title {title}")
            }
            14 => {
                let field = random.pick(&self.fields);
                edits.record(Opcode::Focus, field, 0, 0);
                format!("focus of {field}")
            }
            0..=2 => {
                let words = 1 + random.below(30);
                edits.set_text(text, &sentence(random.below(100), words));
                format!("text {text} of {words} words")
            }
            3..=6 => {
                let scroller = random.pick(&self.scrollers);
                let y = random.below(1200) as f32 * 0.75;
                edits.record(Opcode::ScrollTo, scroller, 0, y.to_bits());
                format!("scroll {scroller} to {y}")
            }
            7 => {
                let class = random.pick(&CLASSES);
                edits.attribute(block, "class", class);
                format!("class of {block} = {class}")
            }
            8 => {
                let style = format!("height: {}px", random.below(90));
                edits.attribute(block, "style", &style);
                format!("style of {block} = {style}")
            }
            9 => {
                let added = edits.block(self.stack, 1 + random.below(100));
                edits.remove(self.stack, added.0);
                edits.insert(self.stack, added.0, block);
                self.blocks.insert(index, added);
                format!("insert {} before {block}", added.0)
            }
            10 => {
                edits.remove(self.stack, block);
                self.blocks.remove(index);
                format!("remove {block}")
            }
            _ => {
                let field = random.pick(&self.fields);
                let value = edits.string(&sentence(random.below(100), random.below(20)));
                edits.record(Opcode::SetValue, field, value, 0);
                format!("value of {field}")
            }
        }
    }
}

/// A client's tree, and the nodes it was last given.
pub(super) struct Client {
    pub ids: A11yNodeIds,
    pub nodes: BTreeMap<ax::NodeId, ax::Node>,
    root: ax::NodeId,
    focus: ax::NodeId,
    tree: Option<Tree>,
    pub patches: usize,
}

#[derive(Default)]
struct Told(HashSet<ax::NodeId>);

impl TreeChangeHandler for Told {
    fn node_added(&mut self, node: &NodeRef) {
        self.0.insert(node.locate().0);
    }
    fn node_updated(&mut self, _: &NodeRef, node: &NodeRef) {
        self.0.insert(node.locate().0);
    }
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

/// Visits a tree from the root down.
pub(super) fn walk<'a>(state: &'a TreeState, visit: &mut dyn FnMut(&NodeRef<'a>)) {
    let mut pending = vec![state.root()];
    while let Some(node) = pending.pop() {
        visit(&node);
        pending.extend(node.children().rev());
    }
}

fn exposed(state: &TreeState) -> HashMap<ax::NodeId, FilterResult> {
    let mut results = HashMap::new();
    walk(state, &mut |node| {
        results.insert(node.locate().0, common_filter(node));
    });
    results
}

fn view(engine: &StaticDocument<'_>) -> Size {
    let tree = engine.snapshot().0;
    tree.nodes[&tree.root].border_box.size
}

/// What stays when a document is placed in a view.
fn in_view(
    document: AccessibleDocument,
    view: Size,
) -> (ax::NodeId, ax::NodeId, Vec<(ax::NodeId, ax::Node)>) {
    let AccessibleDocument {
        root,
        focus,
        mut nodes,
        ..
    } = document;
    for (_, node) in nodes.iter_mut().filter(|(id, _)| *id == root) {
        place_root(node, view);
    }
    (root, focus.unwrap_or(root), nodes)
}

fn place_root(node: &mut ax::Node, view: Size) {
    let scroll = node.transform().copied().unwrap_or_default();
    let view = ax::Rect::new(0.0, 0.0, view.width.into(), view.height.into());
    node.set_bounds(scroll.inverse().transform_rect_bbox(view));
    node.set_clips_children();
}

impl Client {
    pub fn new() -> Self {
        Self {
            ids: A11yNodeIds::default(),
            nodes: BTreeMap::new(),
            root: ax::NodeId(0),
            focus: ax::NodeId(0),
            tree: None,
            patches: 0,
        }
    }

    /// Takes what changed in the document and returns how many nodes it was
    /// given.
    pub fn update(&mut self, engine: &mut StaticDocument<'_>) -> usize {
        let (changed, patched) = self.take(engine);
        self.patches += usize::from(patched);
        self.apply(changed)
    }

    /// The nodes that changed in the document, and whether a patch gave them.
    pub fn take(&mut self, engine: &mut StaticDocument<'_>) -> (Vec<(ax::NodeId, ax::Node)>, bool) {
        if let Some(patch) = engine.accessibility_patch(&mut self.ids).unwrap() {
            return (self.patch(patch, view(engine)), true);
        }
        let document = engine
            .project_accessibility(DocumentId::ROOT, &mut self.ids, Default::default())
            .unwrap();
        let (root, focus, nodes) = in_view(document, view(engine));
        let mut next = BTreeMap::new();
        let mut changed = Vec::new();
        for (id, node) in nodes {
            if self.nodes.get(&id) != Some(&node) {
                changed.push((id, node.clone()));
            }
            next.insert(id, node);
        }
        self.nodes = next;
        (self.root, self.focus) = (root, focus);
        (changed, false)
    }

    /// What the client shows, once it was given something.
    pub fn tree(&self) -> Option<&TreeState> {
        self.tree.as_ref().map(Tree::state)
    }

    fn patch(&mut self, mut patch: A11yPatch, view: Size) -> Vec<(ax::NodeId, ax::Node)> {
        for (_, node) in patch.nodes.iter_mut().filter(|(id, _)| *id == self.root) {
            place_root(node, view);
        }
        patch.apply(&mut self.nodes)
    }

    fn apply(&mut self, nodes: Vec<(ax::NodeId, ax::Node)>) -> usize {
        let sent = nodes.len();
        let update = ax::TreeUpdate {
            nodes,
            tree: self.tree.is_none().then(|| ax::TreeInfo::new(self.root)),
            tree_id: ax::TreeId::ROOT,
            focus: self.focus,
        };
        let Some(tree) = &mut self.tree else {
            self.tree = Some(Tree::new(update, false));
            return sent;
        };
        let before = exposed(tree.state());
        let mut told = Told::default();
        tree.update_and_process_changes(update, &mut told);
        let after = exposed(tree.state());
        // An adapter adds and removes all that is below a node it looks at.
        walk(tree.state(), &mut |node| {
            let id = node.locate().0;
            let changed = |id| before.get(&id).is_some_and(|old| *old != after[&id]);
            assert!(
                !changed(id)
                    || told.0.contains(&id)
                    || node
                        .parent()
                        .is_some_and(|parent| { changed(parent.locate().0) }),
                "{id:?} came in or out of view unnoticed"
            );
        });
        sent
    }

    /// Checks the tree against a new projection, and its bounds against the
    /// client rects of the elements.
    pub fn check(&mut self, engine: &mut StaticDocument<'_>, edits: &Edits) {
        let fresh = engine
            .accessibility_document(DocumentId::ROOT, &mut self.ids)
            .unwrap();
        let (root, focus, nodes) = in_view(fresh, view(engine));
        let count = nodes.len();
        let fresh = Tree::new(
            ax::TreeUpdate {
                nodes,
                tree: Some(ax::TreeInfo::new(root)),
                tree_id: ax::TreeId::ROOT,
                focus,
            },
            false,
        );
        let tree = self.tree().unwrap();
        let (actual, expected) = (list(tree), list(fresh.state()));
        assert_eq!(actual.len(), count);
        assert_eq!(expected.len(), count);
        let shown: HashSet<_> = expected.iter().map(|node| node.0).collect();
        for (id, node) in &self.nodes {
            assert!(
                shown.contains(id),
                "{id:?} stays after it is gone: {node:?}"
            );
        }
        assert_eq!(tree.focus_id_in_tree(), fresh.state().focus_id_in_tree());
        for (actual, expected) in actual.iter().zip(&expected) {
            assert_eq!((&actual.0, &actual.1), (&expected.0, &expected.1));
            assert!(
                near(actual.2, expected.2, 1e-6),
                "{:?} is at {:?}, not {:?}",
                actual.0,
                actual.2,
                expected.2
            );
            let Some(A11yNode::Dom(owner)) = self.ids.resolve(ax::TreeId::ROOT, actual.0) else {
                continue;
            };
            let owner = owner.node;
            if edits.texts.contains_key(&owner.raw()) || actual.0 == root {
                continue;
            }
            let query = Query::BoundingRect(owner);
            let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
                panic!("not a rect")
            };
            let rect = ax::Rect::new(
                rect.origin.x.into(),
                rect.origin.y.into(),
                rect.max_x().into(),
                rect.max_y().into(),
            );
            // An element without a box can have bounds elsewhere.
            assert!(
                near(actual.2, Some(rect), 1.0 / 64.0)
                    || rect.is_empty() && actual.2.is_some_and(|bounds| bounds.is_empty()),
                "{owner:?} is at {:?}, but its client rect is {rect:?}",
                actual.2
            );
        }
    }
}

/// The nodes of a tree in order, each with its place in the view instead of
/// its bounds and transform.
pub(super) fn list(state: &TreeState) -> Vec<(ax::NodeId, ax::Node, Option<ax::Rect>)> {
    let mut list = Vec::new();
    walk(state, &mut |node| {
        let mut data = node.data().clone();
        data.clear_bounds();
        data.clear_transform();
        list.push((node.locate().0, data, node.bounding_box()));
    });
    list
}

pub(super) fn near(a: Option<ax::Rect>, b: Option<ax::Rect>, limit: f64) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => [a.x0 - b.x0, a.y0 - b.y0, a.x1 - b.x1, a.y1 - b.y1]
            .iter()
            .all(|d| d.abs() <= limit),
        (a, b) => a.is_none() && b.is_none(),
    }
}

pub(super) fn engine(pack: &vellium_assets::Pack) -> StaticDocument<'_> {
    let (send, updates) = resource_channel();
    std::mem::forget(updates);
    StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
        .unwrap()
        .with_visible_scrollbars(true)
}

pub(super) fn pack() -> vellium_assets::Pack {
    Fixture::new(CSS).pack()
}

#[test]
fn updates_match_a_new_projection_after_random_changes() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..4".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let pack = pack();
        let mut engine = engine(&pack);
        let mut page = Page::new([40, 170][seed as usize % 2]);
        // With an owned element, an edit of a name takes a new projection.
        if seed % 3 == 0 {
            page.edits.attribute(page.owner, "aria-owns", "owned");
        }
        let mut client = Client::new();
        for step in 0..100 {
            let mut done = Vec::new();
            if step > 0 {
                for _ in 0..=random.below(2) {
                    done.push(page.step(&mut random));
                }
            }
            eprintln!("seed {seed}, step {step}: {}", done.join(", "));
            page.edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            client.update(&mut engine);
            client.check(&mut engine, &page.edits);
        }
        assert!(client.patches > 20, "{} patches", client.patches);
    }
}

/// AccessKit never shows a node without an area for its own sake, only for
/// one next to it.
#[test]
fn a_node_without_a_width_comes_and_goes_with_the_ones_next_to_it() {
    let css = "body { margin: 0 } p { margin: 0 0 200px; height: 20px }
        .thin { width: 0 } .far { margin-top: 2000px }";
    let pack = Fixture::new(css).pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    for class in ["", "thin", "far"] {
        let block = edits.element(super::BODY, "p", &[("class", class)]);
        edits.text(block, "a");
    }
    let mut client = Client::new();
    for y in [0.0_f32, 100.0, 300.0, 100.0, 0.0, 300.0, 0.0] {
        edits.record(Opcode::ScrollTo, 1, 0, y.to_bits());
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        client.update(&mut engine);
        client.check(&mut engine, &edits);
    }
}

/// A soft hyphen in an element of its own has no width.
#[test]
fn text_without_a_width_is_read_before_the_text_after_it() {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let block = edits.element(super::BODY, "p", &[]);
    // The text that comes last has the lower number.
    let last = edits.text(block, "a");
    for text in ["note", "\u{ad}"] {
        let span = edits.create("span");
        edits.text(span, text);
        edits.insert(block, span, last);
    }
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    let mut client = Client::new();
    client.update(&mut engine);
    let runs = |node: &ax::Node| node.role() == ax::Role::TextRun;
    let first = client
        .nodes
        .values()
        .find(|node| runs(node) && node.previous_on_line().is_none());
    let mut line = Vec::new();
    let mut next = first;
    while let Some(node) = next {
        line.push(node.value().unwrap_or_default());
        next = node.next_on_line().map(|id| &client.nodes[&id]);
    }
    assert_eq!(line, ["note", "\u{ad}", "a"]);
}

/// A scroll gives the client the scroll container and the few nodes at the
/// edges of the view, however long the document.
#[test]
fn a_scroll_sends_the_scroll_container_and_the_edges_of_the_view() {
    for blocks in [100, 1000] {
        let pack = pack();
        let mut engine = engine(&pack);
        let mut page = Page::new(blocks);
        let mut client = Client::new();
        for y in [0.0_f32, 60.0, 61.5, 900.0] {
            let y = y.to_bits();
            page.edits.record(Opcode::ScrollTo, page.scroll, 0, y);
            page.edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            let sent = client.update(&mut engine);
            client.check(&mut engine, &page.edits);
            assert!(y == 0 || (1..=50).contains(&sent), "{sent} nodes");
        }
    }
}

/// A long list is laid out in groups, and a block can have the same place in one
/// as it has in the list once this has none.
#[test]
fn blocks_that_leave_their_group_move_with_what_is_in_them() {
    let css = "body { margin: 0 } div { height: 20px }";
    let pack = Fixture::new(css).pack();
    for up in [17, 37, 48, 58] {
        let mut engine = engine(&pack);
        let mut edits = Edits::new();
        let first = edits.element(super::BODY, "div", &[]);
        let mut last = first;
        for _ in 0..200 {
            last = edits.element(super::BODY, "div", &[]);
            edits.text(last, "a");
        }
        let mut client = Client::new();
        for step in 0..2 {
            if step == 1 {
                edits.inline_style(first, "margin-top", &format!("-{}px", up * 20));
                edits.inline_style(last, "height", "10%");
            }
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            client.update(&mut engine);
            client.check(&mut engine, &edits);
        }
        assert_eq!(client.patches, 1);
    }
}

/// Typing gives the client the text and its run. A new line also gives it
/// the bounds of what is below, and an edit of a heading its name.
#[test]
fn an_edit_sends_the_text_and_what_moved() {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut page = Page::new(1000);
    let mut client = Client::new();
    let (title, text) = (page.blocks[0].1, page.blocks[501].1);
    let mut sent = Vec::new();
    for (node, words) in [
        (text, 8),
        (text, 6),
        (text, 7),
        (text, 60),
        (title, 4),
        (title, 5),
    ] {
        page.edits.set_text(node, &sentence(words, words));
        page.edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        sent.push(client.update(&mut engine));
        client.check(&mut engine, &page.edits);
    }
    let [all, _, typed, wrapped, _, titled] = sent[..] else {
        unreachable!()
    };
    assert_eq!(client.patches, 5);
    assert!(typed <= 6, "{typed} nodes");
    assert!(
        (all / 3..all * 2 / 3).contains(&wrapped),
        "{wrapped} of {all}"
    );
    // The heading and the two fields it names.
    assert!(titled <= 6, "{titled} nodes");
}

/// A field that is sized as if it were empty has no text laid out.
#[test]
fn a_field_that_loses_or_gets_its_text_layout_is_projected_again() {
    let pack = Fixture::new(".sized { contain: strict }").pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let field = edits.element(super::BODY, "textarea", &[]);
    let value = edits.string("some text");
    edits.record(Opcode::SetValue, field, value, 0);
    let mut client = Client::new();
    for class in ["", "sized", "", "sized"] {
        edits.attribute(field, "class", class);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        client.update(&mut engine);
        client.check(&mut engine, &edits);
    }
}

/// AccessKit hides what is out of view only right in the document, so a role
/// on an element around a node can show or hide it.
#[test]
fn a_role_tells_of_the_nodes_out_of_view_below_it() {
    let pack = Fixture::new("div { height: 300px }").pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let outer = edits.element(super::BODY, "div", &[]);
    for _ in 0..5 {
        let block = edits.element(outer, "div", &[]);
        edits.text(block, "text");
    }
    let mut client = Client::new();
    for role in ["", "group", "", "list"] {
        edits.attribute(outer, "role", role);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        client.update(&mut engine);
        client.check(&mut engine, &edits);
    }
}

/// A node that ends where the view starts stays out of it when it gets a
/// change of its own, or the one before it would come in.
#[test]
fn a_node_next_to_the_view_brings_in_no_other() {
    let pack = Fixture::new("body { margin: 0 } p { position: absolute; width: 100px }").pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let [_, _, last] = ["-300px", "-100px", "10px"].map(|left| {
        let block = edits.element(super::BODY, "p", &[]);
        edits.inline_style(block, "left", left);
        edits.text(block, "text");
        block
    });
    let mut client = Client::new();
    for left in ["10px", "-600px", "10px", "-600px"] {
        edits.inline_style(last, "left", left);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        client.update(&mut engine);
        client.check(&mut engine, &edits);
    }
}

/// The page only knows that the input has the focus.
#[test]
fn the_focus_goes_from_field_to_field_in_a_date() {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let date = edits.element(super::BODY, "input", &[("type", "date")]);
    let shadow = edits.attach_shadow(date);
    let fields = ["month", "day"].map(|name| {
        let part = format!("-webkit-datetime-edit-{name}-field");
        let field = edits.element(shadow, "span", &[("part", &part), ("role", "spinbutton")]);
        edits.text(field, "05");
        field
    });
    edits.record(Opcode::Focus, date, 0, 0);
    let mut client = Client::new();
    let state = ElementState::FOCUS.bits();
    let mut focused = Vec::new();
    for (on, off) in [(0, 1), (1, 0), (0, 1)] {
        edits.record(Opcode::SetState, fields[off], 0, state);
        edits.record(Opcode::SetState, fields[on], state, state);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        client.update(&mut engine);
        client.check(&mut engine, &edits);
        focused.push(client.focus);
    }
    assert_ne!(focused[0], focused[1]);
    assert_eq!(focused[0], focused[2]);
}
