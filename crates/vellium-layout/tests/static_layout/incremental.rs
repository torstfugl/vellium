// SPDX-License-Identifier: MIT
//! Random edits give an engine that updates its layout the same fragments,
//! rects, carets and hit targets as one that lays out from scratch.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use std::{collections::HashMap, fmt::Write};

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point, Size,
    engine::{DocumentEngine, FrameInput, Query},
    fragment::{FragmentContent, FragmentId, FragmentTree},
    journal::{FOCUS_PREVENT_SCROLL, Opcode},
    render::resource_channel,
};

use super::{
    Fixture,
    editor::{self, Editor, Edits, sentence},
    query_tests::input,
};

const CSS: &str = "
    .hidden { display: none } .contents { display: contents } .inline { display: inline }
    .inline-block { display: inline-block; padding: 3px } .flex { display: flex; gap: 4px }
    .column { display: flex; flex-direction: column } .grid { display: grid; gap: 3px;
        grid-template-columns: auto 1fr }
    .absolute { position: absolute; right: 5px; top: 3px } .fixed { position: fixed; left: 9px; top: 12% }
    .sticky { position: sticky; top: 10% } .relative { position: relative; top: 4px }
    .shift { transform: translateX(7px) } .first { order: -1 }
    .underline { text-decoration: underline } .struck { text-decoration: line-through } .red { color: red } .big { font-size: 19.5px }
    .narrow { width: 61.8% } .calc { width: calc(100% - 33px) } .scroller { max-height: 70px; overflow: auto }
    .clip { overflow: hidden } .tall { min-height: 90px } .center { text-align: center }
    .bottom { vertical-align: bottom } .contain { contain: strict; height: 40px }
    .before::before { content: 'note: '; color: green } .after::after { content: ''; display: block; height: 5px }
    .even > :nth-child(2n) { padding-left: 9px } .paint { background: #fed; outline: 1px solid red }
    .decimal { list-style-type: decimal }
    .fill { display: inline-flex; height: 100% } .half { display: inline-block; height: 50% }
    .fixed-height { height: 61px } .rtl { direction: rtl }
    .raised { position: relative; top: -.5em; left: 3% }
    .lowered { position: relative; bottom: 10%; right: 6px; z-index: 1; padding: 0 3px }
    .hint::placeholder, .hint ::placeholder { color: green; font-size: 11px }
    .slim::-webkit-scrollbar, .slim ::-webkit-scrollbar { width: 5px; height: 4px }
    .slim::-webkit-scrollbar-thumb { background: red }
    @media (width < 560px) { .wide { padding: 9px } }
    @media (height < 400px) { .active { display: none } }
    .calc.calc, .half { margin-left: 2vw } .tall { max-height: 50vh }
";

const CLASSES: [&str; 44] = [
    "active",
    "wide",
    "hidden",
    "contents",
    "inline",
    "inline-block",
    "flex",
    "column",
    "grid",
    "absolute",
    "fixed",
    "sticky",
    "relative",
    "shift",
    "first",
    "underline",
    "struck",
    "red",
    "big",
    "narrow",
    "calc",
    "scroller",
    "clip",
    "tall",
    "center",
    "bottom",
    "contain",
    "before",
    "after",
    "even",
    "paint",
    "decimal",
    "fill",
    "half",
    "fixed-height",
    "rtl",
    "raised",
    "lowered",
    "hint",
    "slim",
    "scroller slim",
    "scroller hint",
    "",
    "active red",
];

pub(super) struct Random(pub(super) u64);

impl Random {
    pub(super) fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % limit
    }

    pub(super) fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

/// The test's own copy of the tree it edits.
#[derive(Default)]
struct Model {
    parents: HashMap<u32, u32>,
    children: HashMap<u32, Vec<u32>>,
    texts: HashMap<u32, String>,
    tags: HashMap<u32, String>,
    classes: HashMap<u32, &'static str>,
}

impl Model {
    /// The markup around a node, to read a failure by.
    fn markup(&self, node: u32) -> String {
        if let Some(text) = self.texts.get(&node) {
            return format!("{node}:{text:?} ");
        }
        let inside: String = self.children[&node]
            .iter()
            .map(|&child| self.markup(child))
            .collect();
        let class = self.classes.get(&node).copied().unwrap_or_default();
        format!(
            "<{} {node} .{class}>{inside}</> ",
            self.tags.get(&node).map_or("", String::as_str)
        )
    }

    fn attached(&self, root: u32) -> (Vec<u32>, Vec<u32>) {
        let (mut elements, mut texts) = (Vec::new(), Vec::new());
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if self.texts.contains_key(&node) {
                texts.push(node);
            } else {
                elements.push(node);
                pending.extend(self.children.get(&node).into_iter().flatten());
            }
        }
        (elements, texts)
    }

    fn insert(&mut self, parent: u32, node: u32, before: u32) {
        let list = self.children.entry(parent).or_default();
        let index = list.iter().position(|&n| n == before).unwrap_or(list.len());
        list.insert(index, node);
        self.parents.insert(node, parent);
    }

    fn remove(&mut self, node: u32) -> u32 {
        let parent = self.parents.remove(&node).unwrap();
        self.children
            .get_mut(&parent)
            .unwrap()
            .retain(|&n| n != node);
        parent
    }
}

struct Run<'a> {
    updated: StaticDocument<'a>,
    reference: StaticDocument<'a>,
    frame: FrameInput<'static>,
    edits: Edits,
    model: Model,
    editor: Editor,
    log: Vec<String>,
}

impl<'a> Run<'a> {
    fn new(pack: &'a Pack, seed: u64) -> Self {
        let engine = |full| {
            let (send, updates) = resource_channel();
            std::mem::forget(updates);
            StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap()
                .with_visible_scrollbars(true)
                .with_full_layout(full)
        };
        let mut edits = Edits::new();
        let editor = editor::build(&mut edits, 8 + seed as usize % 20);
        let model = Model::read(&edits);
        Self {
            updated: engine(false),
            reference: engine(true),
            frame: input(),
            edits,
            model,
            editor,
            log: Vec::new(),
        }
    }

    fn add(&mut self, parent: u32, tag: &str) -> u32 {
        let node = self.edits.create(tag);
        self.log.push(format!("{tag} {node} in {parent}"));
        self.model.tags.insert(node, tag.to_owned());
        self.model.children.insert(node, Vec::new());
        self.edits.insert(parent, node, 0);
        self.model.insert(parent, node, 0);
        node
    }

    fn add_text(&mut self, parent: u32, value: &str) {
        let node = self.edits.create_text(value);
        self.log
            .push(format!("text {node} in {parent} = {value:?}"));
        self.model.texts.insert(node, value.to_owned());
        self.edits.insert(parent, node, 0);
        self.model.insert(parent, node, 0);
    }

    fn class(&mut self, node: u32, class: &'static str) {
        self.log.push(format!("class {node} = {class}"));
        self.edits.attribute(node, "class", class);
        self.model.classes.insert(node, class);
    }

    fn highlight(&mut self, ranges: &str) {
        self.log.push(format!("highlight {ranges}"));
        for engine in [&mut self.updated, &mut self.reference] {
            let document = engine.snapshot().1.document();
            let query = Query::SetHighlights { document, ranges };
            engine.query(&self.frame, query).unwrap();
        }
    }

    /// A random place in a text, or between the children of an element.
    fn position(&self, random: &mut Random) -> (u32, u32) {
        let (elements, texts) = self.model.attached(self.editor.scroll);
        if texts.is_empty() || random.below(5) == 0 {
            let element = random.pick(&elements);
            let len = self.model.children[&element].len();
            return (element, random.below(len + 1) as u32);
        }
        let text = random.pick(&texts);
        let len = self.model.texts[&text].encode_utf16().count();
        (text, random.below(len + 1) as u32)
    }

    /// Creates a small subtree and returns its root.
    fn create(&mut self, random: &mut Random) -> u32 {
        let seed = random.below(1000);
        let tags: &[&str] = random.pick(&[
            &["p"] as &[&str],
            &["div", "p"],
            &["span"],
            &["code"],
            &["strong", "em"],
            &["ul", "li"],
            &["ol", "li", "p"],
            &["h2"],
            &["pre", "code"],
            &["blockquote", "p"],
            &["table", "tbody", "tr", "td"],
            &["td"],
            &["tr", "td"],
            &["li"],
            &["button"],
            &["input"],
            &["textarea"],
            &["br"],
            &["fieldset", "legend"],
            &["a", "div"],
        ]);
        let mut top = 0;
        let mut parent = 0;
        for tag in tags {
            let node = self.edits.create(tag);
            self.model.tags.insert(node, (*tag).to_owned());
            self.model.children.insert(node, Vec::new());
            if parent == 0 {
                top = node;
            } else {
                self.edits.insert(parent, node, 0);
                self.model.insert(parent, node, 0);
            }
            parent = node;
        }
        if random.below(8) != 0 && !matches!(tags[tags.len() - 1], "br" | "input") {
            let value = sentence(seed, 1 + seed % 12);
            let text = self.edits.create_text(&value);
            self.edits.insert(parent, text, 0);
            self.model.texts.insert(text, value);
            self.model.insert(parent, text, 0);
        }
        if matches!(tags[0], "input" | "textarea") && seed.is_multiple_of(2) {
            self.edits.attribute(top, "placeholder", &sentence(seed, 2));
        } else if tags[0] == "input" {
            self.edits.attribute(top, "value", &sentence(seed, 2));
        }
        top
    }

    fn step(&mut self, random: &mut Random) {
        let (elements, texts) = self.model.attached(self.editor.scroll);
        let element = random.pick(&elements);
        match random.below(17) {
            0..=3 if !texts.is_empty() => {
                let text = random.pick(&texts);
                let value = match random.below(6) {
                    0 => String::new(),
                    1 => " ".into(),
                    _ => sentence(random.below(1000), 1 + random.below(30)),
                };
                self.log.push(format!("text {text} = {value:?}"));
                self.edits.set_text(text, &value);
                self.model.texts.insert(text, value);
            }
            4..=6 => {
                let node = self.create(random);
                let siblings = self.model.children[&element].clone();
                let before = siblings
                    .get(random.below(siblings.len() + 1))
                    .copied()
                    .unwrap_or_default();
                self.log.push(format!(
                    "insert {} {node} into {element} before {before}",
                    self.model.tags[&node]
                ));
                self.edits.insert(element, node, before);
                self.model.insert(element, node, before);
            }
            7 | 8 if element != self.editor.scroll && element != self.editor.root => {
                self.log.push(format!("remove {element}"));
                let parent = self.model.remove(element);
                self.edits.remove(parent, element);
                if random.below(3) == 0 {
                    // A move keeps the node and everything in it.
                    let (elements, _) = self.model.attached(self.editor.root);
                    let parent = random.pick(&elements);
                    let first = self.model.children[&parent].first().copied().unwrap_or(0);
                    let before = if random.below(2) == 0 { first } else { 0 };
                    self.log.push(format!("  move to {parent} before {before}"));
                    self.edits.insert(parent, element, before);
                    self.model.insert(parent, element, before);
                }
            }
            9..=12 => {
                let class = random.pick(&CLASSES);
                self.log.push(format!("class {element} = {class}"));
                self.edits.attribute(element, "class", class);
                self.model.classes.insert(element, class);
            }
            13 => {
                let (name, value) = random.pick(&[
                    ("start", "7"),
                    ("value", "3"),
                    ("colspan", "2"),
                    ("rowspan", "2"),
                    ("title", "x"),
                    ("contenteditable", "true"),
                ]);
                self.log.push(format!("{name} {element} = {value}"));
                self.edits.attribute(element, name, value);
            }
            14 => {
                let y = random.below(400) as f32;
                self.log.push(format!("scroll {element} to {y}"));
                self.edits.record(Opcode::ScrollTo, element, 0, y.to_bits());
            }
            15 if !texts.is_empty() => {
                let (anchor, focus) = (random.pick(&texts), random.pick(&texts));
                self.log.push(format!("select {anchor} to {focus}"));
                let [anchor, focus] = [anchor, focus].map(|text| {
                    let len = self.model.texts[&text].encode_utf16().count();
                    (text, random.below(len + 1) as u32)
                });
                self.edits.select(anchor, focus);
            }
            _ => {
                self.log.push(format!("focus {element}"));
                self.edits.record(
                    Opcode::Focus,
                    element,
                    vellium_types::journal::FOCUS_PREVENT_SCROLL,
                    0,
                );
            }
        }
    }

    fn update(&mut self) {
        // Both engines get the same batch.
        self.edits
            .flush(&mut [&mut self.updated, &mut self.reference]);
        self.updated.update_layout(&self.frame).unwrap();
        self.reference.update_layout(&self.frame).unwrap();
    }

    /// Lays the boxes out again that have a scrollbar with nothing to scroll.
    /// A layout can end with one, as in Chromium, and only the next layout of
    /// the box takes it away, which comes sooner in the reference.
    fn settle_scrollbars(&mut self) {
        let nodes = self.updated.snapshot().0.nodes.values();
        let idle = nodes.filter(|fragment| {
            fragment.scroll.as_deref().is_some_and(|scroll| {
                let (port, content, gutter) = (scroll.scrollport, scroll.content, scroll.gutter);
                gutter.bottom > 0.0 && content.size.width <= port.size.width
                    || gutter.left + gutter.right > 0.0 && content.size.height <= port.size.height
            })
        });
        let idle: Vec<_> = idle.map(|fragment| fragment.owner.raw()).collect();
        let idle = idle
            .into_iter()
            .filter(|node| self.model.children.contains_key(node));
        let added: Vec<_> = idle
            .map(|parent| {
                let node = self.edits.create("div");
                self.edits.insert(parent, node, 0);
                (parent, node)
            })
            .collect();
        self.update();
        for (parent, node) in added {
            self.edits.remove(parent, node);
        }
        self.update();
    }

    fn compare(&mut self, random: &mut Random) -> Result<(), String> {
        let dumps =
            |run: &Self| [&run.updated, &run.reference].map(|engine| dump(engine.snapshot().0));
        let [mut a, mut b] = dumps(self);
        if a != b {
            self.settle_scrollbars();
            [a, b] = dumps(self);
        }
        if a != b {
            let (line, (a, b)) = a
                .lines()
                .zip(b.lines())
                .enumerate()
                .find(|(_, (a, b))| a != b)
                .unwrap_or((0, ("lengths differ", "")));
            let owner = a.split(' ').next().and_then(|owner| owner.parse().ok());
            let around = owner.map_or_else(String::new, |owner: u32| {
                let parents = std::iter::successors(Some(owner), |node| {
                    self.model.parents.get(node).copied()
                });
                let top = parents.take_while(|&node| node != self.editor.root).last();
                top.map_or_else(String::new, |top| self.model.markup(top))
            });
            return Err(format!(
                "in {around}\nfragment {line}:\n  updated   {}\n  reference {}",
                excerpt(a, b),
                excerpt(b, a)
            ));
        }
        let (elements, texts) = self.model.attached(self.editor.scroll);
        let id = NodeId::from_raw;
        let mut queries = Vec::new();
        for &element in &elements {
            queries.push(Query::ClientRects(id(element)));
            queries.push(Query::BoxMetrics(id(element)));
        }
        for &text in &texts {
            let len = self.model.texts[&text].encode_utf16().count() as u32;
            queries.push(Query::TextRects {
                node: id(text),
                start_utf16: 0,
                end_utf16: len,
            });
            queries.push(Query::CaretRect(id(text), len / 2));
        }
        for _ in 0..6 {
            queries.push(Query::CaretAtHit {
                hit: id(random.pick(&elements)),
                point: Point {
                    x: random.below(640) as f32,
                    y: random.below(480) as f32,
                },
            });
        }
        for query in queries {
            let a = self.updated.query(&self.frame, query);
            let b = self.reference.query(&self.frame, query);
            if format!("{a:?}") != format!("{b:?}") {
                return Err(format!("{query:?}:\n  updated   {a:?}\n  reference {b:?}"));
            }
        }
        for _ in 0..8 {
            let point = Point {
                x: random.below(640) as f32,
                y: random.below(480) as f32,
            };
            let [a, b] = [&self.updated, &self.reference].map(|engine| {
                let (tree, mirror) = engine.snapshot();
                let (hit, properties) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
                vellium_paint::hit_test_tree_all(&hit, &properties, point)
            });
            if a != b {
                return Err(format!("hits at {point:?}: {a:?} and {b:?}"));
            }
        }
        Ok(())
    }
}

/// The start of a line and what surrounds its first difference from another.
fn excerpt(line: &str, other: &str) -> String {
    let same = line
        .bytes()
        .zip(other.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let part = |from: usize, to: usize| {
        String::from_utf8_lossy(&line.as_bytes()[from.min(line.len())..to.min(line.len())])
            .into_owned()
    };
    format!(
        "{} … {}",
        part(0, 60),
        part(same.saturating_sub(120), same + 120)
    )
}

/// Every fragment in tree order with ids replaced by their position, and
/// without font instances, which two engines number differently.
pub(super) fn dump(tree: &FragmentTree) -> String {
    dump_as(tree, false)
}

/// The fragments as a reader in the document's space sees them: moved to
/// their places, with groups left out and their children in their place.
pub(super) fn dump_resolved(tree: &FragmentTree) -> String {
    dump_as(tree, true)
}

fn dump_as(tree: &FragmentTree, resolved: bool) -> String {
    use vellium_types::fragment::FragmentKind;
    let mut order = HashMap::new();
    let mut pending = vec![tree.root];
    let mut list = Vec::new();
    let mut groups = 0;
    while let Some(id) = pending.pop() {
        if resolved && tree.nodes[&id].kind == FragmentKind::Group {
            groups += 1;
        } else {
            order.insert(id, list.len());
            list.push(id);
        }
        pending.extend(tree.nodes[&id].children.iter().rev());
    }
    assert_eq!(
        list.len() + groups,
        tree.nodes.len(),
        "fragments outside the tree"
    );
    let at = |mut id: Option<FragmentId>| {
        while let Some(group) = id.filter(|id| !order.contains_key(id)) {
            id = tree.nodes[&group].parent;
        }
        id.map(|id| order[&id])
    };
    let mut out = String::new();
    for id in list {
        let mut fragment = if resolved {
            tree.nodes[&id].moved(tree.origin(id))
        } else {
            tree.nodes[&id].clone()
        };
        assert_eq!(fragment.id, id);
        if let Some(scroll) = &mut fragment.scroll {
            scroll.generation = 0;
        }
        if resolved && fragment.style.stacking.top_layer_order.is_some() {
            // Another document counts from its own start.
            let style = std::sync::Arc::make_mut(&mut fragment.style);
            style.stacking.top_layer_order = Some(0);
        }
        write!(
            out,
            "{} {:?} in {:?} by {:?} at {:?} pad {:?} border {:?} margin {:?} base {:?} {:?} over {:?} {:?} {:?} ",
            fragment.owner.raw(),
            fragment.kind,
            at(fragment.parent),
            at(fragment.containing_block),
            fragment.border_box,
            fragment.padding,
            fragment.border,
            fragment.margin,
            fragment.first_baseline,
            fragment.last_baseline,
            fragment.scrollable_overflow,
            fragment.scroll,
            fragment.sticky,
        )
        .unwrap();
        match &fragment.content {
            FragmentContent::Text(runs) => {
                for run in runs {
                    write!(
                        out,
                        "{} {:?} {:?} {:?} ",
                        run.baseline, run.glyphs, run.source_ranges, run.decoration_spans
                    )
                    .unwrap();
                }
            }
            content => write!(out, "{content:?} ").unwrap(),
        }
        writeln!(out, "{:?}", fragment.style).unwrap();
    }
    let caret = tree
        .caret
        .map(|caret| (at(Some(caret.fragment)), caret.host, caret.focus));
    writeln!(out, "caret {caret:?} ime {:?}", tree.ime_area).unwrap();
    out
}

fn run(seed: u64) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let pack = Fixture::new(&format!("{}{CSS}", editor::CSS)).pack();
    let mut run = Run::new(&pack, seed);
    run.update();
    for step in 0..40 {
        for _ in 0..=random.below(3) {
            run.step(&mut random);
        }
        if random.below(25) < 4 {
            let css = Size {
                width: 500.0 + random.below(200) as f32,
                height: random.pick(&[480.0, 480.0, 300.0, 911.0]),
            };
            run.log.push(format!("viewport {css:?}"));
            run.frame.tick.viewport.css = css;
        }
        run.update();
        if let Err(difference) = run.compare(&mut random) {
            let log = run.log.join("\n");
            panic!("seed {seed}, step {step}: {difference}\n{log}");
        }
    }
}

impl Model {
    fn read(edits: &Edits) -> Self {
        let mut model = Self {
            texts: edits.texts.clone(),
            tags: edits.tags.clone(),
            ..Self::default()
        };
        for &node in edits.tags.keys() {
            model.children.entry(node).or_default();
        }
        for &(parent, node) in &edits.inserted {
            model.insert(parent, node, 0);
        }
        model
    }
}

pub(super) fn seeds(usual: &str) -> std::ops::Range<u64> {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| usual.into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    from.parse().unwrap()..to.parse().unwrap()
}

#[test]
fn random_edits_update_layout_to_what_a_full_layout_gives() {
    for seed in seeds("0..12") {
        run(seed);
    }
}

/// A scrollbar that has nothing to scroll any more, and a `value` on an element
/// in a list that is not an item.
#[test]
fn edits_that_once_left_another_layout_match_a_full_one() {
    for seed in [1127, 7403] {
        run(seed);
    }
}

/// Relative inline boxes in each other, with what they move and contain.
#[test]
fn random_edits_to_relative_inline_boxes_match_a_full_layout() {
    const LINES: &str = "
        #lines { width: 210px; position: relative } #lines.wide { width: 330px; height: 90px }
        #lines.reversed { direction: rtl; text-align: justify }
        .up { position: relative; top: -.5em } .left { position: relative; left: -7%; bottom: 20% }
        .level { position: relative; z-index: 1; right: 4px; border: 1px solid; padding: 0 2% }
        .behind { position: relative; z-index: -1; background: #dfe; top: 3px }
        .corner { position: absolute; right: 0; bottom: -2px; width: 40%; height: 5px }
        .menu { position: absolute; top: 100%; display: block } .pinned { position: fixed; top: 9px }
        .atom { display: inline-block; padding: 2px } .full { display: inline-flex; height: 100% }
        .block { display: block; margin: 2px 0 } .mark::after { content: ''; position: absolute;
            inset: 1px; background: #fde } .lined { text-decoration: underline } .plain { top: 9px }
        .embed { unicode-bidi: isolate; direction: rtl }";
    const KINDS: [&str; 17] = [
        "up",
        "left",
        "level",
        "behind",
        "corner",
        "menu",
        "pinned",
        "atom",
        "atom up",
        "full",
        "block",
        "block left",
        "up mark",
        "lined",
        "plain",
        "embed up",
        "",
    ];
    let pack = Fixture::new(&format!("{}{LINES}", editor::CSS)).pack();
    for seed in seeds("0..8") {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut run = Run::new(&pack, 0);
        let lines = run.add(run.editor.scroll, "p");
        run.edits.attribute(lines, "id", "lines");
        for step in 0..60 {
            for _ in 0..=random.below(3) {
                let (elements, texts) = run.model.attached(lines);
                let element = random.pick(&elements);
                match random.below(9) {
                    0 | 1 => {
                        let node = run.add(element, "span");
                        let class = random.pick(&KINDS);
                        run.class(node, class);
                        let value = sentence(random.below(1000), random.below(6));
                        run.add_text(node, &value);
                    }
                    2 if elements.len() > 3 && element != lines => {
                        run.log.push(format!("remove {element}"));
                        let parent = run.model.remove(element);
                        run.edits.remove(parent, element);
                    }
                    3 => {
                        let value = sentence(random.below(1000), random.below(9));
                        run.add_text(element, &value);
                    }
                    4 => {
                        let class = random.pick(&["", "wide", "reversed", "wide reversed"]);
                        run.class(lines, class);
                    }
                    5 if !texts.is_empty() => {
                        let ends = [(); 2].map(|()| {
                            let text = random.pick(&texts);
                            let len = run.model.texts[&text].encode_utf16().count();
                            (text, random.below(len + 1) as u32)
                        });
                        run.log.push(format!("select {ends:?}"));
                        run.edits.select(ends[0], ends[1]);
                    }
                    6 if !texts.is_empty() => {
                        let text = random.pick(&texts);
                        let value = sentence(random.below(1000), random.below(9));
                        run.log.push(format!("text {text} = {value:?}"));
                        run.edits.set_text(text, &value);
                        run.model.texts.insert(text, value);
                    }
                    _ if element != lines => {
                        let class = random.pick(&KINDS);
                        run.class(element, class);
                    }
                    _ => {}
                }
            }
            run.update();
            if let Err(difference) = run.compare(&mut random) {
                let log = run.log.join("\n");
                panic!("seed {seed}, step {step}: {difference}\n{log}");
            }
        }
    }
}

/// Rules for a placeholder or a scrollbar change nothing in the style of the
/// element itself.
#[test]
fn rules_for_placeholders_and_scrollbars_reach_the_fragments() {
    let css = "
        .port { height: 40px; overflow: scroll } .port > p { height: 90px }
        .bad::placeholder { color: red } .dark ::placeholder { color: blue }
        .thin::-webkit-scrollbar { width: 4px } .dark .port::-webkit-scrollbar { width: 9px }
        .thumb::-webkit-scrollbar-thumb { background: lime } .tall { height: 900px }";
    let pack = Fixture::new(css).pack();
    let mut run = Run::new(&pack, 0);
    let edits = &mut run.edits;
    let outer = edits.element(super::BODY, "div", &[]);
    let input = edits.element(outer, "input", &[("placeholder", "a hint")]);
    let area = edits.element(outer, "textarea", &[("placeholder", "another")]);
    let port = edits.element(outer, "div", &[("class", "port")]);
    edits.element(port, "p", &[]);
    edits.element(outer, "div", &[("class", "tall")]);
    let list = edits.element(outer, "select", &[("size", "2")]);
    for _ in 0..5 {
        let option = edits.element(list, "option", &[]);
        edits.text(option, "an option");
    }
    run.update();
    let mut before = dump(run.updated.snapshot().0);
    let mut wrong = Vec::new();
    for (node, class) in [
        (input, "bad"),
        (area, "bad"),
        (port, "port thin"),
        (port, "port thin thumb"),
        (list, "thin"),
        (outer, "dark"),
        (super::BODY, "thin"),
        (0, ""),
    ] {
        if node == 0 {
            let sheet = run.edits.create_sheet("::placeholder { font-size: 9px }");
            run.edits.record(Opcode::AdoptSheet, 1, sheet, 0);
        } else {
            run.edits.attribute(node, "class", class);
        }
        run.update();
        let after = dump(run.updated.snapshot().0);
        if after == before || after != dump(run.reference.snapshot().0) {
            wrong.push((node, class));
        }
        before = after;
    }
    assert!(
        wrong.is_empty(),
        "{wrong:?} of {:?}",
        [input, area, port, list, outer]
    );
}

/// Nested flex boxes ask for more sizes than a box keeps, and the parent of
/// both places of a moved text still adds up the right widths.
#[test]
fn text_that_moves_between_flex_items_counts_in_one_of_them() {
    let css = "html, .flex { display: inline-flex } .faded { opacity: 0.5 }";
    let pack = Fixture::new(css).pack();
    let mut updated = super::accessibility::engine(&pack);
    let mut reference = super::accessibility::engine(&pack).with_full_layout(true);
    let mut edits = Edits::new();
    let flex = [("class", "flex")];
    let outer = edits.element(super::BODY, "div", &flex);
    let row = edits.element(outer, "div", &flex);
    let from = edits.element(row, "div", &flex);
    let wrapper = edits.element(from, "div", &flex);
    let long = edits.element(wrapper, "div", &flex);
    edits.text(long, &sentence(3, 20));
    let item = edits.element(row, "div", &[]);
    let to = edits.element(item, "div", &flex);
    edits.text(outer, "of in note");
    let moved = edits.text(from, "a");
    for step in 0..3 {
        if step == 1 {
            edits.attribute(row, "class", "flex faded");
        } else if step == 2 {
            edits.remove(from, moved);
            edits.insert(to, moved, 0);
        }
        edits.flush(&mut [&mut updated, &mut reference]);
        updated.update_layout(&input()).unwrap();
        reference.update_layout(&input()).unwrap();
        let [updated, reference] = [&updated, &reference].map(|engine| dump(engine.snapshot().0));
        assert_eq!(updated, reference, "step {step}");
    }
}

/// Text with a line from one element around it loses the line of another.
#[test]
fn an_element_that_loses_its_underline_takes_it_off_the_text_in_it() {
    let pack = Fixture::new(".line { text-decoration: underline }").pack();
    let mut run = Run::new(&pack, 0);
    let outer = run.edits.element(super::BODY, "div", &[]);
    let inner = run.edits.element(outer, "div", &[("class", "line")]);
    let block = run.edits.element(inner, "div", &[]);
    run.edits.text(block, "text");
    for class in ["line", "", "line"] {
        run.edits.attribute(outer, "class", class);
        run.update();
        let [updated, reference] =
            [&run.updated, &run.reference].map(|engine| dump(engine.snapshot().0));
        assert_eq!(updated, reference, "{class}");
    }
}

/// Text in a block with lines of its own loses those of an element around it,
/// also when that element has no box, and no other element is emitted again.
#[test]
fn removed_text_decorations_leave_the_text_in_blocks_that_have_their_own() {
    use vellium_types::fragment::DecorationKind::{LineThrough, Underline};
    let css = "
        .done { text-decoration: line-through } .title { text-decoration: underline }
        .contents { display: contents } .hidden { display: none } .other { z-index: 1 }";
    let pack = Fixture::new(css).pack();
    for (tag, class, lines) in [
        ("div", "", &[Underline, LineThrough][..]),
        ("span", "", &[Underline, LineThrough]),
        // Lines come from boxes, and this one has none.
        ("div", "contents", &[Underline]),
        ("div", "hidden", &[]),
    ] {
        let mut run = Run::new(&pack, 0);
        let edits = &mut run.edits;
        for index in 0..100 {
            let other = edits.element(super::BODY, "div", &[]);
            let other = edits.element(other, "p", &[]);
            edits.text(other, &sentence(index, 4));
        }
        let outer = edits.element(super::BODY, "div", &[("class", "contents")]);
        let done = format!("{class} done");
        let wrapper = edits.element(outer, tag, &[("class", &done)]);
        let inner = edits.element(wrapper, "span", &[]);
        let title = edits.element(inner, "p", &[("class", "title")]);
        let text = edits.text(title, "Write tests");
        let kinds = |run: &Run| {
            let nodes = &run.updated.snapshot().0.nodes;
            let runs = nodes.values().filter(|node| node.owner.raw() == text);
            runs.flat_map(|node| match &node.content {
                FragmentContent::Text(runs) => runs.to_vec(),
                _ => Vec::new(),
            })
            .flat_map(|run| run.decoration_spans.into_vec())
            .map(|span| span.kind)
            .collect::<Vec<_>>()
        };
        run.update();
        assert_eq!(kinds(&run), lines, "{tag} {class}");
        let mut visited = Vec::new();
        for class_now in [class, &done, class, &format!("{class} other")] {
            run.edits.attribute(wrapper, "class", class_now);
            run.update();
            let own = usize::from(class != "hidden");
            let expected = if class_now == done {
                lines
            } else {
                &lines[..own]
            };
            assert_eq!(kinds(&run), expected, "{tag} {class_now}");
            assert_eq!(
                dump(run.updated.snapshot().0),
                dump(run.reference.snapshot().0)
            );
            visited.push(run.updated.layout_counts().boxes_visited);
        }
        // As many as for a `z-index`, which reaches no other element.
        assert_eq!(visited, [visited[3]; 4], "{tag} {class}");
        assert!(visited[3] < 150, "{visited:?}");
    }
}

/// A scrollbar changes sides with the direction and leaves no gutter behind.
#[test]
fn a_new_direction_moves_the_gutter_of_a_scrollbar() {
    let css = ".port { overflow: scroll; height: 40px } .rtl { direction: rtl }
        .both { scrollbar-gutter: stable both-edges }";
    let pack = Fixture::new(css).pack();
    let mut run = Run::new(&pack, 0);
    let port = run.edits.element(super::BODY, "div", &[]);
    run.edits.element(port, "p", &[]);
    for class in ["port", "port rtl", "port", "port both", "port rtl", "port"] {
        run.edits.attribute(port, "class", class);
        run.update();
        let [updated, reference] =
            [&run.updated, &run.reference].map(|engine| dump(engine.snapshot().0));
        assert_eq!(updated, reference, "{class}");
    }
}

/// Measuring a table lays out its cells, and those on a baseline have to go
/// back to it when the table itself stays as it is.
#[test]
fn table_cells_stay_on_their_baseline_when_something_beside_the_table_changes() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    let mut run = Run::new(&pack, 0);
    let edits = &mut run.edits;
    let button = edits.element(super::BODY, "button", &[]);
    let table = edits.element(button, "table", &[]);
    let beside = edits.element(button, "div", &[]);
    let empty = edits.element(table, "div", &[]);
    let cell = edits.element(table, "td", &[]);
    edits.text(cell, "a wide cell");
    run.update();
    let places = |run: &Run<'_>| {
        [table, empty].map(|node| {
            super::find(run.updated.snapshot().0, node)
                .border_box
                .origin
                .y
        })
    };
    let [table_y, empty_y] = places(&run);
    assert!(empty_y > table_y + 5.0);
    run.edits.text(beside, "text");
    run.update();
    assert_eq!(
        dump(run.updated.snapshot().0),
        dump(run.reference.snapshot().0)
    );
    let [new_table_y, new_empty_y] = places(&run);
    assert_eq!(new_empty_y - new_table_y, empty_y - table_y);
}

/// Its content sets the width of the table, but not that of the box once the
/// cell has one.
#[test]
fn a_table_follows_the_content_of_a_box_that_takes_all_of_a_cell() {
    let pack = Fixture::new("body { margin: 0; font: 15px/20px sans-serif }").pack();
    for width in ["100%", "calc(50% + 1px)"] {
        for tag in ["td", "tbody"] {
            let mut run = Run::new(&pack, 0);
            let edits = &mut run.edits;
            let table = edits.element(super::BODY, "table", &[]);
            let cell = edits.element(table, tag, &[]);
            let style = format!("display: inline-block; width: {width}");
            let filling = edits.element(cell, "div", &[("style", &style)]);
            let inner = edits.element(filling, "div", &[("style", "display: inline-block")]);
            let text = edits.text(inner, "some words");
            run.update();
            for value in ["a", "more words than before"] {
                run.edits.set_text(text, value);
                run.update();
                assert_eq!(
                    dump(run.updated.snapshot().0),
                    dump(run.reference.snapshot().0),
                    "{width} in a {tag}"
                );
            }
        }
    }
}

/// A button measures what is in it for a baseline and lays it out for that.
/// When two boxes are built again, laying out the first can leave the second
/// at such a width.
#[test]
fn two_restyled_boxes_keep_the_widths_they_were_placed_with() {
    let pack = Fixture::new("body { margin: 0; font: 15px/1.5 sans-serif }").pack();
    let mut run = Run::new(&pack, 0);
    let edits = &mut run.edits;
    let outer = edits.element(super::BODY, "button", &[]);
    edits.text(outer, "wo rd");
    let [first, second] = ["button", "table"].map(|tag| {
        let parent = edits.element(outer, tag, &[]);
        edits.text(parent, "wo rd");
        let block = edits.element(parent, "div", &[]);
        edits.text(block, "wo rd");
        block
    });
    run.update();
    run.edits.inline_style(first, "justify-items", "center");
    run.edits.inline_style(second, "text-indent", "1em");
    run.update();
    assert_eq!(
        dump(run.updated.snapshot().0),
        dump(run.reference.snapshot().0)
    );
}

/// A change to the root element that leaves its style makes new boxes for it
/// and the body, whose background still goes on the viewport alone.
#[test]
fn a_new_root_box_leaves_the_background_of_the_body_on_the_viewport() {
    let pack = Fixture::new("body { background: rgb(0 0 0 / 0.5) }").pack();
    let mut run = Run::new(&pack, 0);
    run.update();
    run.edits.attribute(super::HTML, "name", "x");
    // An empty box leaves the viewport as it is.
    run.edits.element(super::BODY, "div", &[]);
    run.update();
    let tree = run.updated.snapshot().0;
    let body = super::find(tree, super::BODY);
    assert!(body.style.box_paint.background_propagated);
    assert_eq!(dump(tree), dump(run.reference.snapshot().0));
}

/// The lines of a block are not part of an inline element around the block,
/// also where they hold a box generated for the block itself.
#[test]
fn generated_boxes_of_a_block_leave_out_the_inline_elements_around_it() {
    let css = ".note::before { content: 'note: ' } .red { background: red }";
    let pack = Fixture::new(css).pack();
    let mut run = Run::new(&pack, 0);
    let edits = &mut run.edits;
    let around = edits.element(super::BODY, "span", &[("class", "red")]);
    let block = edits.element(around, "div", &[("class", "note")]);
    let inline = edits.element(super::BODY, "span", &[("class", "red note")]);
    edits.text(inline, "text");
    for class in ["red", ""] {
        run.edits.attribute(around, "class", class);
        run.update();
        let tree = run.updated.snapshot().0;
        let widths = |owner: u32, kind| {
            let of = tree.nodes.values().filter(move |f| f.owner.raw() == owner);
            of.filter(move |f| f.kind == kind)
                .map(|f| f.border_box.size.width)
                .collect::<Vec<_>>()
        };
        use vellium_types::fragment::FragmentKind::{Before, Box};
        assert_eq!(widths(block, Before).len(), 1);
        // As in Chromium it ends without any width on the line after the block.
        assert_eq!(widths(around, Box), [0.0]);
        // An inline element does paint behind what is generated for it.
        assert!(widths(inline, Box)[0] > widths(inline, Before)[0]);
        assert_eq!(dump(tree), dump(run.reference.snapshot().0));
    }
}

/// A selection that a pointer drags changes again and again while the rest of
/// the document mostly stays as it is.
#[test]
fn random_drags_update_highlights_to_what_a_full_layout_gives() {
    const SELECTION: &str = "p::selection { background: lime; color: blue }
        .tall ::selection { background: pink } .red p::selection { color: red }
        .red { caret-color: green } .big { caret-color: transparent }
        ::highlight(mark) { background: yellow; color: purple }
        .off { user-select: none } .gone { visibility: hidden }";
    let pack = Fixture::new(&format!("{}{CSS}{SELECTION}", editor::CSS)).pack();
    for seed in seeds("0..4") {
        let mut random = Random(seed * 7919 + 1);
        let mut run = Run::new(&pack, seed);
        run.update();
        for _ in 0..3 {
            run.step(&mut random);
        }
        let mut ends = [run.position(&mut random), run.position(&mut random)];
        for step in 0..40 {
            let mut composition = None;
            match random.below(13) {
                0 => ends.swap(0, 1),
                10 => {
                    let mut marks = Vec::new();
                    for _ in 0..random.below(3) {
                        let [from, to] = [(); 2].map(|()| run.position(&mut random));
                        marks.push(("mark", from.0, from.1, to.0, to.1));
                    }
                    run.highlight(&serde_json::to_string(&marks).unwrap());
                }
                11 | 12 => {
                    if let Some(text) = run.model.texts.get(&ends[1].0) {
                        let len = text.encode_utf16().count();
                        let [a, b] = [(); 2].map(|()| random.below(len + 1) as u32);
                        composition = (a != b).then_some([a.min(b), a.max(b)]);
                    }
                }
                1 => ends = [run.position(&mut random), run.position(&mut random)],
                2 => {
                    let (elements, _) = run.model.attached(run.editor.scroll);
                    let element = random.pick(&elements);
                    let class = random.pick(&["off", "gone", "red", "tall", ""]);
                    run.log.push(format!("class {element} = {class}"));
                    run.edits.attribute(element, "class", class);
                }
                3 => {
                    run.step(&mut random);
                    ends = [run.position(&mut random), run.position(&mut random)];
                }
                _ => ends[1] = run.position(&mut random),
            }
            run.log
                .push(format!("select {ends:?} composing {composition:?}"));
            let host = run.editor.scroll;
            run.edits
                .select_in(host, ends[0], ends[1], false, composition);
            run.update();
            if let Err(difference) = run.compare(&mut random) {
                let log = run.log.join("\n");
                panic!("seed {seed}, step {step}: {difference}\n{log}");
            }
        }
    }
}

#[test]
fn extending_a_long_selection_updates_only_the_text_it_reaches() {
    let pack = Fixture::new(editor::CSS).pack();
    let changed = |blocks: usize| {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let frame = input();
        let mut edits = Edits::new();
        let document = editor::build(&mut edits, blocks);
        let text = |block: usize| (document.blocks[block].1, 3);
        let mut select = |focus: usize| {
            edits.select(text(1), text(focus));
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
            engine.layout_counts().fragments_changed
        };
        assert!(select(blocks - 3) as usize > blocks);
        [select(blocks - 2), select(blocks - 3)]
    };
    let short = changed(60);
    assert!(
        short.iter().all(|&changed| (1..40).contains(&changed)),
        "{short:?}"
    );
    assert_eq!(changed(600).map(|n| n < 40), [true; 2]);
}

/// An editor hides the selection with a class on its host. No box of the text
/// depends on that, however long it is.
#[test]
fn another_style_for_the_selection_makes_no_box_again() {
    // The rules for its scrollbars can change with those of a scroller.
    let css = "pre { overflow: visible }
        .hide ::selection { background: transparent; color: red }
        .hide { caret-color: red }";
    let pack = Fixture::new(&format!("{}{css}", editor::CSS)).pack();
    let made = |blocks: usize| {
        let mut engine = super::accessibility::engine(&pack);
        let mut reference = super::accessibility::engine(&pack).with_full_layout(true);
        let mut edits = Edits::new();
        let document = editor::build(&mut edits, blocks);
        edits.select((document.blocks[1].1, 0), (document.blocks[2].1, 3));
        edits.flush(&mut [&mut engine, &mut reference]);
        engine.update_layout(&input()).unwrap();
        let mut looks = Vec::new();
        let mut made = 0;
        for class in ["hide", "", "hide"] {
            edits.attribute(document.root, "class", class);
            edits.flush(&mut [&mut engine, &mut reference]);
            engine.update_layout(&input()).unwrap();
            let counts = engine.layout_counts();
            assert_eq!(counts.paragraphs_shaped, 0, "{counts}");
            made += counts.layouts_recomputed;
            reference.update_layout(&input()).unwrap();
            let shown = dump(engine.snapshot().0);
            assert_eq!(shown, dump(reference.snapshot().0));
            looks.push(shown);
        }
        assert_ne!(looks[0], looks[1]);
        assert_eq!(looks[0], looks[2]);
        made
    };
    let few = made(30);
    assert!(few < 30, "{few}");
    assert_eq!(made(300), few);
}

/// A caret takes its color from the elements around it, in a field and in text.
#[test]
fn a_caret_follows_the_color_that_is_set_around_it() {
    let pack = Fixture::new(".red { caret-color: red } .green { caret-color: green }").pack();
    for field in [true, false] {
        let mut run = Run::new(&pack, 0);
        let edits = &mut run.edits;
        let around = edits.element(super::BODY, "div", &[]);
        if field {
            let input = edits.element(around, "input", &[("value", "text")]);
            edits.record(Opcode::Focus, input, FOCUS_PREVENT_SCROLL, 0);
        } else {
            let host = edits.element(around, "p", &[("contenteditable", "true")]);
            let text = edits.text(host, "text");
            edits.record(Opcode::Focus, host, FOCUS_PREVENT_SCROLL, 0);
            edits.select_in(host, (text, 1), (text, 1), true, None);
        }
        let mut looks = Vec::new();
        for class in ["", "red", "green", "red"] {
            run.edits.attribute(around, "class", class);
            run.update();
            let shown = dump(run.updated.snapshot().0);
            assert_eq!(shown, dump(run.reference.snapshot().0), "{field} {class}");
            looks.push(shown);
        }
        assert_eq!(looks[1], looks[3], "{field}");
        assert!(looks[0] != looks[1] && looks[1] != looks[2], "{field}");
    }
}

#[test]
fn the_first_change_after_a_load_keeps_the_layout() {
    let pack = Fixture::new(editor::CSS).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send)
        .unwrap()
        .with_visible_scrollbars(true);
    let frame = input();
    let mut edits = Edits::new();
    let document = editor::build(&mut edits, 20);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    let loaded = engine.layout_counts().layouts_recomputed;
    edits.set_text(document.blocks[5].1, "changed");
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    let changed = engine.layout_counts().layouts_recomputed;
    assert!(changed > 0 && changed * 4 < loaded, "{changed} of {loaded}");
}

/// A key press changes the text, moves the caret after it, and leaves both
/// with the fragments they had, so that paint draws the paragraph alone again.
#[test]
fn typing_at_the_caret_paints_only_the_paragraph_again() {
    let drawn = type_in(300, 1, false);
    assert!(drawn.iter().all(|(n, _)| (2..12).contains(n)), "{drawn:?}");
}

/// Layout makes every line of the paragraph again.
#[test]
fn typing_in_a_long_paragraph_does_not_paint_the_rest_again() {
    for (blocks, lines, mixed) in [
        (300, 40, false),
        (300, 40, true),
        (300, 200, false),
        (12, 200, true),
    ] {
        let drawn = type_in(blocks, lines, mixed);
        assert!(
            drawn.iter().all(|(n, all)| n < all),
            "{blocks} {lines} {mixed}: {drawn:?}"
        );
    }
}

/// Types in a paragraph of `lines` lines, each with bold and code in it if
/// `mixed`. The items drawn again and all items, after each key press.
fn type_in(blocks: usize, lines: usize, mixed: bool) -> Vec<(u64, u64)> {
    use vellium_paint::{ProjectionCache, SelectionPaint, build_window_frame_with_overlays};
    use vellium_types::{
        DocumentId,
        journal::FOCUS_PREVENT_SCROLL,
        render::{DebugOverlays, FrameFocus, ResourceSeq},
    };
    let pack = Fixture::new(editor::CSS).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send)
        .unwrap()
        .with_visible_scrollbars(true);
    let mut edits = Edits::new();
    let document = editor::build(&mut edits, blocks);
    let (host, (block, text)) = (document.root, document.blocks[5]);
    edits.attribute(block, "style", "white-space: pre-wrap");
    for line in 1..lines {
        if mixed {
            for style in ["font-weight: bold", "font-family: monospace"] {
                let span = edits.element(block, "span", &[("style", style)]);
                edits.text(span, " styled");
            }
        }
        edits.text(block, &format!("\nline {line}"));
    }
    edits.attribute(host, "contenteditable", "true");
    edits.record(Opcode::Focus, host, FOCUS_PREVENT_SCROLL, 0);
    let mut kept = ProjectionCache::default();
    let mut caret = None;
    let mut drawn = Vec::new();
    for typed in 0..12 {
        edits.set_text(text, &"abcdefghijkl"[..=typed]);
        let at = (text, typed as u32 + 1);
        edits.select_in(host, at, at, true, None);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let (tree, mirror) = engine.snapshot();
        let frame = |cache: &mut ProjectionCache| {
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
                cache,
            )
            .unwrap()
        };
        let (updated, fresh) = (frame(&mut kept), frame(&mut ProjectionCache::default()));
        assert_eq!(updated.display_list, fresh.display_list);
        assert_eq!(updated.hit_test.regions, fresh.hit_test.regions);
        let shown = tree.caret.unwrap().fragment;
        assert!(typed == 0 || caret == Some(shown), "{caret:?} {shown:?}");
        caret = Some(shown);
        drawn.push((
            kept.counts().display_items_rebuilt,
            updated.display_list.len() as u64,
        ));
    }
    // Layout can start over in the first updates after a load.
    drawn.split_off(4)
}

#[test]
fn the_tree_tells_when_event_parents_or_listeners_may_have_changed() {
    let pack = Fixture::new("").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let host = edits.element(super::BODY, "div", &[]);
    let text = edits.text(host, "a");
    let mut changes = |edits: &mut Edits| {
        let before = engine.snapshot().0.nodes.event_paths;
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let after = engine.snapshot().0.nodes.event_paths;
        assert!(after.is_some());
        before != after
    };
    assert!(changes(&mut edits));
    edits.set_text(text, "b");
    edits.select((text, 1), (text, 1));
    edits.attribute(host, "class", "typed");
    assert!(!changes(&mut edits));
    edits.record(Opcode::Listeners, host, 1, 0);
    assert!(changes(&mut edits));
    edits.record(Opcode::Listeners, 0, 1, 0);
    assert!(changes(&mut edits));
    let root = edits.attach_shadow(host);
    assert!(changes(&mut edits));
    let slot = edits.element(root, "slot", &[]);
    assert!(changes(&mut edits));
    edits.record(Opcode::AssignSlot, slot, text, 0);
    assert!(changes(&mut edits));
    edits.remove(host, text);
    assert!(changes(&mut edits));
    edits.record(Opcode::Release, text, 0, 0);
    assert!(changes(&mut edits));
}

/// A word that goes to another line changes what is in both. Paint keeps the
/// rest of the page, unless something in the line has a place of its own.
#[test]
fn words_that_change_lines_paint_what_a_new_page_paints() {
    use super::rebuild_tests::paint;
    use vellium_paint::ProjectionCache;
    const STYLES: [&str; 14] = [
        "font-weight: bold",
        "background: #def; padding: 0 3px; border-radius: 3px",
        "text-decoration: underline",
        "border: 1px solid; outline: 2px solid red",
        "color: #0a0",
        "position: relative; top: 1px",
        "opacity: .5",
        "display: inline-block; width: 20px",
        "float: right",
        "text-shadow: 1px 1px red",
        "position: relative; z-index: -1",
        "visibility: hidden",
        "pointer-events: none; cursor: pointer",
        "display: none",
    ];
    const WORDS: [&str; 6] = ["a", "note", "wrapping", "of", "lines", "considerably"];
    let pack =
        Fixture::new("body { margin: 0; font: 16px/20px sans-serif } p { width: 150px }").pack();
    let (mut kept_lines, mut frames) = (0, 0);
    for seed in 0..60 {
        let mut random = Random(seed);
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let mut texts = Vec::new();
        for _ in 0..3 {
            let paragraph = edits.element(super::BODY, "p", &[]);
            for _ in 0..5 {
                let parent = if random.below(2) == 0 {
                    // The first five are plain, and half of the pages have no others.
                    let count = if seed % 2 == 0 { 5 } else { STYLES.len() };
                    edits.element(paragraph, "span", &[("style", STYLES[random.below(count)])])
                } else {
                    paragraph
                };
                let text = edits.text(parent, "some words ");
                texts.push((text, vec!["some", "words"]));
            }
        }
        let mut cache = ProjectionCache::default();
        for step in 0..25 {
            if step > 0 {
                let at = random.below(texts.len());
                let (text, words) = &mut texts[at];
                if words.len() > 4 || !words.is_empty() && random.below(3) == 0 {
                    words.remove(random.below(words.len()));
                } else {
                    words.insert(random.below(words.len() + 1), random.pick(&WORDS));
                }
                edits.set_text(*text, &(words.join(" ") + " "));
            }
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            let kept = paint(&engine, &mut cache);
            let rebuilt = cache.counts().display_items_rebuilt as usize;
            let fresh = paint(&engine, &mut ProjectionCache::default());
            assert_eq!(
                kept.display_list, fresh.display_list,
                "seed {seed}, step {step}"
            );
            assert_eq!(
                kept.property_trees, fresh.property_trees,
                "seed {seed}, step {step}"
            );
            assert_eq!(
                format!("{:?}", kept.hit_test.regions),
                format!("{:?}", fresh.hit_test.regions),
                "seed {seed}, step {step}"
            );
            if seed % 2 == 0 && step > 0 {
                frames += 1;
                kept_lines += usize::from(rebuilt < kept.display_list.len());
            }
        }
    }
    assert!(
        kept_lines * 10 > frames * 5,
        "{kept_lines} of {frames} kept the rest"
    );
}
