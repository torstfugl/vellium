// SPDX-License-Identifier: MIT
//! Fragments that wait until something needs them give every reader what it
//! gets when all are made at once. Two engines get the same random page, edits
//! and questions, in random order, and one of them lets fragments wait.
//!
//! `VELLIUM_LATE_SEEDS=100..200` runs other seeds than the usual few.
use std::collections::HashMap;

use vellium_assets::Pack;
use vellium_layout::{EditingPlatform, StaticDocument};
use vellium_types::{
    DocumentId, NodeId, Point, Rect, ScrollOffset,
    engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
        DocumentEngine, FrameInput, IntersectionOptions, PointerUnit, ProgressOf, ProgressRequest,
        Pseudo, Query, QueryValue, ResizeBox, ScrollSync,
    },
    fragment::{FragmentContent, FragmentId, FragmentKind, FragmentTree},
    journal::Opcode,
    render::{PaintError, ResourceSeq, resource_channel},
};

use super::{
    BODY, Fixture,
    editor::{Edits, sentence},
    incremental::{Random, dump},
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 15px/20px sans-serif }
    .port { height: 380px; overflow: auto }
    .page { padding: 4px 10px } .page > * { margin: 4px 0 }
    .rtl { direction: rtl } .tight { line-height: 4px }
    .card { border: 2px solid #888; padding: 6px; border-radius: 6px; background: #eef }
    .shadow { box-shadow: 30px 60px 20px 10px #0008 }
    .outline { outline: 9px solid #06c; outline-offset: 5px }
    .glow { text-shadow: 4px 40px 12px red }
    .hidden { overflow: hidden; height: 25px } .box { overflow: auto; height: 60px }
    .cut { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; width: 200px }
    .nowrap { white-space: nowrap } .pre { white-space: pre-wrap }
    .moved { transform: translate(20px, 300px) } .shift { position: relative; top: 90px }
    .faded { opacity: .5 } .blurred { filter: blur(2px) } .gone { display: none }
    .around { position: relative } .around > i { position: absolute; top: 5px; right: 3px }
    .quote::before { content: '> '; color: red } .bar::after { content: ''; display: block; height: 7px; background: red }
    .float { float: left; width: 60px; height: 45px; background: #cde } .contents { display: contents }
    .flex { display: flex; gap: 6px } .inline { display: inline-block; padding: 5px; vertical-align: middle }
    .none { user-select: none } .clamp { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden }
    code { padding: 30px 4px; background: #ddd; font-family: monospace } .sup { vertical-align: 60px }
    .dropped { filter: url(#drop) } .rounded { clip-path: url(#cut) } .masked { mask: url(#half) }
    .active { background: #ff8 } .big { font-size: 40px; line-height: 44px }";

const SVG: &str = "http://www.w3.org/2000/svg";

const CLASSES: [&str; 25] = [
    "card", "shadow", "outline", "glow", "hidden", "box", "cut", "nowrap", "pre", "moved", "shift",
    "faded", "blurred", "gone", "around", "quote", "bar", "tight", "rtl", "clamp", "none",
    "active", "dropped", "rounded", "masked",
];

const HEIGHTS: [&str; 5] = [
    "",
    "height: 0",
    "margin: -8px 0",
    "height: 41.3px",
    "margin-top: 33px",
];

/// What a random edit or question can name.
#[derive(Default)]
struct Page {
    port: u32,
    pages: Vec<u32>,
    /// The blocks of each page.
    blocks: Vec<Vec<u32>>,
    /// Elements in the blocks.
    inner: Vec<u32>,
    texts: Vec<(u32, u32)>,
    /// Paragraphs that can take the focus.
    editable: Vec<u32>,
    /// Whether the pages are tables, with each block in a row.
    in_rows: bool,
}

impl Page {
    fn text(&mut self, edits: &mut Edits, parent: u32, text: &str) {
        let node = edits.text(parent, text);
        self.texts.push((node, text.encode_utf16().count() as u32));
    }

    fn words(&mut self, edits: &mut Edits, random: &mut Random, parent: u32, most: usize) {
        let text = sentence(random.below(100), 1 + random.below(most));
        self.text(edits, parent, &text);
    }

    /// A child of a page.
    fn item(&mut self, edits: &mut Edits, random: &mut Random, plain: usize) -> u32 {
        if !self.in_rows {
            return self.block(edits, random, plain);
        }
        let row = edits.create("tr");
        for _ in 0..2 {
            let cell = edits.element(row, "td", &[]);
            self.inner.push(cell);
            if random.below(3) == 0 {
                self.words(edits, random, cell, 6);
            } else {
                let block = self.block(edits, random, plain);
                edits.insert(cell, block, 0);
            }
        }
        row
    }

    /// Mostly plain paragraphs, as a page needs many in a row to let any wait.
    fn block(&mut self, edits: &mut Edits, random: &mut Random, plain: usize) -> u32 {
        let special = random.below(plain) == 0;
        let kind = if special { random.below(12) } else { 20 };
        let tag = match kind {
            0 => "ul",
            1 => "table",
            2 => "input",
            3 => "hr",
            4 => "pre",
            _ => "p",
        };
        let block = edits.create(tag);
        if special && random.below(2) == 0 {
            edits.attribute(block, "class", random.pick(&CLASSES));
        }
        if random.below(12) == 0 {
            edits.attribute(block, "style", random.pick(&HEIGHTS));
        }
        match kind {
            0 => {
                for _ in 0..1 + random.below(3) {
                    let item = edits.element(block, "li", &[]);
                    self.inner.push(item);
                    self.words(edits, random, item, 12);
                }
            }
            1 => {
                let body = edits.element(block, "tbody", &[]);
                let row = edits.element(body, "tr", &[]);
                self.inner.extend([body, row]);
                for _ in 0..2 {
                    let cell = edits.element(row, "td", &[]);
                    self.inner.push(cell);
                    self.words(edits, random, cell, 6);
                }
            }
            2 => edits.attribute(block, "value", "a field"),
            3 => {}
            9 => {
                let mark = edits.element(block, "input", &[("type", "checkbox")]);
                self.inner.push(mark);
                self.words(edits, random, block, 9);
            }
            4 => self.text(edits, block, "let x = 1;\n  let y = 2;\n"),
            5 => {
                edits.attribute(block, "contenteditable", "true");
                self.editable.push(block);
                if random.below(2) == 0 {
                    edits.element(block, "br", &[]);
                } else {
                    self.words(edits, random, block, 20);
                }
            }
            6 => {
                edits.attribute(block, "class", "around");
                self.words(edits, random, block, 20);
                let badge = edits.element(block, "i", &[]);
                self.inner.push(badge);
                self.words(edits, random, badge, 1);
            }
            7 => {
                let float = edits.element(block, "span", &[("class", "float")]);
                self.inner.push(float);
                self.words(edits, random, block, 40);
            }
            8 => {
                edits.attribute(block, "class", "flex");
                for _ in 0..2 {
                    let item = edits.element(block, "div", &[]);
                    self.inner.push(item);
                    self.words(edits, random, item, 9);
                }
            }
            _ => {
                for _ in 0..1 + random.below(4) {
                    self.words(edits, random, block, 14);
                    if random.below(2) == 0 {
                        let tag = random.pick(&["b", "i", "code", "span", "a"]);
                        let class = match random.below(if special { 2 } else { 60 }) {
                            0 => random.pick(&[
                                "inline", "sup", "shadow", "big", "contents", "faded", "shift",
                            ]),
                            _ => "",
                        };
                        let mark = edits.element(block, tag, &[("class", class)]);
                        self.inner.push(mark);
                        self.words(edits, random, mark, 4);
                    }
                }
            }
        }
        block
    }

    fn build(edits: &mut Edits, random: &mut Random, in_rows: bool) -> Self {
        let mut page = Self {
            in_rows,
            ..Self::default()
        };
        let drawing = edits.element_in(SVG, BODY, "svg", &[("width", "0"), ("height", "0")]);
        for (tag, name, inner, attrs) in [
            (
                "filter",
                "drop",
                "feDropShadow",
                [("dx", "9"), ("dy", "80")],
            ),
            ("clipPath", "cut", "circle", [("cx", "50"), ("r", "50")]),
            ("mask", "half", "rect", [("width", "90"), ("height", "90")]),
        ] {
            let named = edits.element_in(SVG, drawing, tag, &[("id", name)]);
            edits.element_in(SVG, named, inner, &attrs);
        }
        let port = edits.element(BODY, "div", &[]);
        if random.below(3) > 0 {
            edits.attribute(port, "class", "port");
        }
        page.port = port;
        let plain = random.pick(&[3, 12, 60, 400]);
        for _ in 0..1 + random.below(2) {
            let class = random.pick(&["page", "page", "page rtl", "page card"]);
            let stack = if in_rows {
                let table = edits.element(port, "table", &[("class", class)]);
                edits.element(table, "tbody", &[])
            } else {
                edits.element(port, "div", &[("class", class)])
            };
            let count = random.pick(&[130, 160, 300, 700]);
            let mut blocks = Vec::new();
            for _ in 0..count {
                let block = page.item(edits, random, plain);
                edits.insert(stack, block, 0);
                blocks.push(block);
            }
            page.pages.push(stack);
            page.blocks.push(blocks);
        }
        page
    }

    fn node(&self, random: &mut Random) -> u32 {
        match random.below(8) {
            0 => self.pages[random.below(self.pages.len())],
            1 => self.port,
            2..=4 if !self.inner.is_empty() => self.inner[random.below(self.inner.len())],
            _ => {
                let blocks = &self.blocks[random.below(self.blocks.len())];
                blocks[random.below(blocks.len())]
            }
        }
    }

    fn caret(&self, random: &mut Random) -> (u32, u32) {
        let (node, length) = self.texts[random.below(self.texts.len())];
        (node, random.below(length as usize + 1) as u32)
    }

    fn edit(&mut self, edits: &mut Edits, random: &mut Random) {
        let list = random.below(self.pages.len());
        let stack = self.pages[list];
        let at = random.below(self.blocks[list].len());
        let block = self.blocks[list][at];
        match random.below(14) {
            0 | 1 => {
                for _ in 0..random.pick(&[1, 1, 3, 40]) {
                    let plain = random.pick(&[2, 30]);
                    let new = self.item(edits, random, plain);
                    edits.insert(stack, new, block);
                    self.blocks[list].insert(at, new);
                }
            }
            2 if self.blocks[list].len() > 100 => {
                for _ in 0..random.pick(&[1, 1, 5]) {
                    let at = at.min(self.blocks[list].len() - 1);
                    let old = self.blocks[list].remove(at);
                    edits.remove(stack, old);
                }
                self.forget_detached(edits);
            }
            3 => {
                let from = random.below(self.blocks[list].len());
                let moved = self.blocks[list].remove(from);
                let at = random.below(self.blocks[list].len());
                edits.remove(stack, moved);
                edits.insert(stack, moved, self.blocks[list][at]);
                self.blocks[list].insert(at, moved);
            }
            4..=6 => {
                let index = random.below(self.texts.len());
                let text = sentence(random.below(100), 1 + random.below(30));
                self.texts[index].1 = text.encode_utf16().count() as u32;
                edits.set_text(self.texts[index].0, &text);
            }
            7 => edits.attribute(
                stack,
                "class",
                random.pick(&["page", "page rtl", "page tight"]),
            ),
            8 => edits.attribute(block, "style", random.pick(&HEIGHTS)),
            // Most of what is in a list changes at once.
            9 => {
                let colors = [
                    "color: red",
                    "background: #cfc",
                    "padding: 1px",
                    "font-size: 14px",
                ];
                let style = random.pick(&colors);
                for &block in &self.blocks[list] {
                    edits.attribute(block, "style", style);
                }
            }
            10 => {
                let from = random.below(100);
                for (index, (node, length)) in self.texts.iter_mut().enumerate() {
                    let text = sentence(from + index, 1 + (from + index) % 9);
                    *length = text.encode_utf16().count() as u32;
                    edits.set_text(*node, &text);
                }
            }
            _ => edits.attribute(self.node(random), "class", random.pick(&CLASSES)),
        }
    }

    /// Leaves out what a removed block held, which is not in the document.
    fn forget_detached(&mut self, edits: &Edits) {
        let parents: HashMap<_, _> = edits.inserted.iter().map(|&(p, n)| (n, p)).collect();
        let roots: std::collections::HashSet<_> = self.blocks.iter().flatten().copied().collect();
        let inside = |node: &u32| {
            std::iter::successors(Some(*node), |node| parents.get(node).copied())
                .any(|node| roots.contains(&node))
        };
        self.inner.retain(&inside);
        self.editable.retain(&inside);
        self.texts.retain(|(node, _)| inside(node));
    }
}

fn id(raw: u32) -> NodeId {
    NodeId::from_raw(raw)
}

fn question(page: &Page, random: &mut Random) -> Query<'static> {
    let node = id(page.node(random));
    let point = Point {
        x: random.below(660) as f32 - 10.0,
        y: random.below(900) as f32 - 200.0,
    };
    let (text, offset) = page.caret(random);
    let place = |(node, offset)| CaretPosition {
        node: id(node),
        offset,
        affinity: Affinity::Downstream,
    };
    match random.below(16) {
        0 | 1 => Query::BoundingRect(node),
        2 => Query::ClientRects(node),
        3 => Query::BoxMetrics(node),
        4 => Query::Scrollport(node),
        5 => Query::ComputedStyle {
            node,
            pseudo: random.pick(&[None, None, Some(Pseudo::Before), Some(Pseudo::After)]),
            property: random.pick(&["width", "height", "margin-top", "transform-origin", "top"]),
        },
        6 | 7 => Query::TextRects {
            node: id(text),
            start_utf16: 0,
            end_utf16: offset,
        },
        8 => Query::CaretRect(id(text), offset),
        9 => {
            let (focus, end) = page.caret(random);
            Query::SelectionText {
                anchor: (id(text), offset),
                focus: (id(focus), end),
            }
        }
        10 | 11 => {
            use {CaretDirection as D, CaretGranularity as G};
            let from = place((text, offset));
            Query::CaretMove(CaretMove {
                anchor: from,
                from,
                scope: None,
                alter: random.pick(&[CaretAlter::Move, CaretAlter::Extend]),
                direction: random.pick(&[D::Forward, D::Backward, D::Up, D::Down]),
                granularity: random.pick(&[
                    G::Character,
                    G::Word,
                    G::Line,
                    G::LineBoundary,
                    G::Paragraph,
                    G::Sentence,
                    G::DocumentBoundary,
                ]),
                x_hint: None,
            })
        }
        12 | 13 => Query::CaretAtHit { hit: node, point },
        _ => Query::SelectionAtHit {
            hit: node,
            point,
            unit: random.pick(&[
                PointerUnit::Character,
                PointerUnit::Word,
                PointerUnit::Paragraph,
            ]),
            anchor: None,
        },
    }
}

/// A text with the numbers of fragments, fonts and images in the order they come in, as
/// two engines number them differently.
fn numbered(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut known = HashMap::new();
    let mut rest = text;
    while let Some(at) = rest.find('(') {
        let (before, after) = rest.split_at(at + 1);
        out += before;
        let kinds = ["FragmentId(", "FontInstanceId(", "ImageKey("];
        let Some(kind) = kinds.into_iter().find(|kind| before.ends_with(kind)) else {
            rest = after;
            continue;
        };
        let digits = after.find(|c: char| !c.is_ascii_digit());
        let (number, after) = after.split_at(digits.unwrap_or(after.len()));
        let next = known.len();
        out += &known.entry((kind, number)).or_insert(next).to_string();
        rest = after;
    }
    out + rest
}

fn without_number(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_ascii_digit())
}

/// What a painter makes of the document, after it asked for what is late there.
fn paint(engine: &mut StaticDocument<'_>, asked: &mut usize) -> String {
    loop {
        let (tree, mirror) = engine.snapshot();
        let frame = vellium_paint::build_frame(tree, mirror, ResourceSeq::default(), 1.0);
        match frame {
            Ok(frame) => {
                let items = frame.display_list.iter().map(|item| format!("{item:?}"));
                let regions = frame.hit_test.regions.iter();
                let regions = regions.map(|region| format!("{region:?}"));
                return numbered(&items.chain(regions).collect::<Vec<_>>().join("\n"));
            }
            Err(PaintError::Late(groups)) => {
                *asked += 1;
                engine.make_late_fragments(Some(&groups)).unwrap();
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// The groups that are late, with the bounds of what will be in them.
fn late_groups(tree: &FragmentTree) -> Vec<(FragmentId, Rect)> {
    let late = tree
        .nodes
        .values()
        .filter(|fragment| matches!(fragment.content, FragmentContent::Late));
    late.map(|group| (group.id, group.ink_overflow().expect("bounds")))
        .collect()
}

fn check_bounds(before: &[(FragmentId, Rect)], tree: &FragmentTree, log: &str) {
    for (id, bounds) in before {
        let group = &tree.nodes[id];
        assert_eq!(group.kind, FragmentKind::Group);
        let ink = group.ink_overflow();
        let fits = ink.is_some_and(|ink| {
            ink.origin.x >= bounds.origin.x - 0.01
                && ink.origin.y >= bounds.origin.y - 0.01
                && ink.max_x() <= bounds.max_x() + 0.01
                && ink.max_y() <= bounds.max_y() + 0.01
        });
        assert!(fits, "{ink:?} is not in {bounds:?}\n{log}");
    }
}

fn engine(pack: &Pack, late: bool, platform: EditingPlatform) -> StaticDocument<'_> {
    let (send, updates) = resource_channel();
    std::mem::forget(updates);
    StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
        .unwrap()
        .with_visible_scrollbars(true)
        .with_late_fragments(late)
        .with_editing_platform(platform)
}

fn same<T: PartialEq + std::fmt::Debug>([late, whole]: [T; 2], what: &str, log: &str) {
    assert!(
        late == whole,
        "{what} differs\nlate:  {late:?}\nwhole: {whole:?}\n{log}"
    );
}

fn same_lines([late, whole]: [String; 2], what: &str, log: &str) {
    if late != whole {
        let mut lines = late.lines().zip(whole.lines()).enumerate();
        let first = lines.find(|(_, (a, b))| a != b);
        panic!("{what} differs: {first:#?}\n{log}");
    }
}

/// Makes all that is late and compares the trees.
fn check_all(engines: &mut [StaticDocument<'_>; 2], input: &FrameInput<'_>, log: &str) {
    for engine in &mut *engines {
        engine.update_layout(input).unwrap();
    }
    let before = late_groups(engines[0].snapshot().0);
    engines[0].make_late_fragments(None).unwrap();
    assert!(!engines[0].has_late_fragments());
    check_bounds(&before, engines[0].snapshot().0, log);
    let dumps = engines
        .each_ref()
        .map(|engine| numbered(&dump(engine.snapshot().0)));
    same_lines(dumps, "the tree", log);
}

/// What scroll timelines go by. vellium-dom asks for it again only after the moment of
/// the layout changed.
struct Watched {
    asked: [ProgressRequest; 3],
    known: Option<(u64, String)>,
}

impl Watched {
    fn new(page: &Page, seed: u64) -> Self {
        let mut random = Random(seed.wrapping_mul(0xd1b5_4a32_d192_ed03) | 1);
        let asked = [
            ProgressOf::Subject,
            ProgressOf::Subject,
            ProgressOf::Around(None),
        ];
        Self {
            asked: asked.map(|of| ProgressRequest {
                node: id(page.node(&mut random)),
                of,
                horizontal: false,
            }),
            known: None,
        }
    }

    fn check(
        &mut self,
        [late, whole]: &mut [StaticDocument<'_>; 2],
        input: &FrameInput<'_>,
        log: &str,
    ) {
        let document = late.snapshot().1.document();
        let ask = |engine: &mut StaticDocument<'_>| {
            let asked = &self.asked;
            let query = Query::ScrollProgress { document, asked };
            format!("{:?}", engine.query(input, query).unwrap())
        };
        let moment = late.query(input, Query::LayoutMoment(document)).unwrap();
        let QueryValue::Number(moment) = moment else {
            panic!("the moment of the layout")
        };
        let known = self.known.take();
        let known = known.filter(|(at, _)| *at == moment.to_bits());
        let known = known.unwrap_or_else(|| (moment.to_bits(), ask(late)));
        same([&known.1, &ask(whole)], "what timelines go by", log);
        self.known = Some(known);
    }
}

/// Returns how many groups waited in all, how often paint asked for some, and how many
/// waited again.
fn run(seed: u64) -> [usize; 3] {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let pack = Fixture::new(CSS).pack();
    let platform = random.pick(&[EditingPlatform::Unix, EditingPlatform::Windows]);
    let mut engines = [true, false].map(|late| engine(&pack, late, platform));
    let mut edits = Edits::new();
    let mut page = Page::build(&mut edits, &mut random, seed % 4 == 3);
    let mut frame = input();
    let mut log = format!("seed {seed}\n");
    let (mut waited, mut asked, mut closed) = (0, 0, 0);
    let mut offsets = Vec::new();
    let mut watched = Watched::new(&page, seed);
    for step in 0..7 {
        if step > 0 {
            for _ in 0..random.below(4) {
                page.edit(&mut edits, &mut random);
            }
        }
        match random.below(9) {
            0 => frame.tick.viewport.css.width = random.pick(&[640.0, 500.0, 333.0]),
            1 | 2 => {
                let y = random.below(6000) as f32;
                let to = random.pick(&[page.port, engines[0].snapshot().1.document().raw()]);
                edits.record(Opcode::ScrollTo, to, 0, y.to_bits());
            }
            3 => {
                let generation = 1000 + step;
                offsets = [id(page.port), engines[0].snapshot().1.document()]
                    .map(|owner| ScrollOffset {
                        owner: DocumentId::ROOT.node(owner),
                        offset: Point {
                            x: 0.0,
                            y: random.below(6000) as f32,
                        },
                        generation,
                    })
                    .to_vec();
            }
            4 => {
                let (anchor, focus) = (page.caret(&mut random), page.caret(&mut random));
                edits.select(anchor, focus);
            }
            5 if !page.editable.is_empty() => {
                let host = page.editable[random.below(page.editable.len())];
                edits.record(Opcode::Focus, host, 0, 0);
                edits.select_in(host, (host, 0), (host, 0), true, None);
            }
            6 => {
                let target = id(page.node(&mut random));
                for engine in &mut engines {
                    if random.0.is_multiple_of(2) {
                        engine.observe_resize(1, target, ResizeBox::BorderBox);
                    } else {
                        engine.observe_intersection(
                            2,
                            target,
                            IntersectionOptions {
                                root: None,
                                root_margin: [vellium_types::engine::CssLength::Px(0.0); 4],
                                thresholds: vec![0.0, 0.5],
                            },
                        );
                    }
                }
            }
            _ => {}
        }
        {
            let [late, whole] = &mut engines;
            edits.flush(&mut [late, whole]);
        }
        let input = FrameInput {
            scroll: ScrollSync {
                frame: step,
                tick: step,
                offsets: &offsets,
            },
            ..frame
        };
        if seed.is_multiple_of(2) {
            watched.check(&mut engines, &input, &format!("{log}step {step}"));
        }
        for number in 0..random.below(14) {
            let log = format!("{log}step {step}, question {number}");
            match random.below(10) {
                0 | 1 => {
                    let frames = engines.each_mut().map(|engine| {
                        engine.update_layout(&input).unwrap();
                        paint(engine, &mut asked)
                    });
                    same_lines(frames, "the frame", &log);
                }
                2 => {
                    for engine in &mut engines {
                        engine.update_layout(&input).unwrap();
                        engine.do_idle_work().unwrap();
                    }
                }
                3 if random.below(20) == 0 => {
                    let trees = engines.each_mut().map(|engine| {
                        engine.update_layout(&input).unwrap();
                        let ids = &mut Default::default();
                        let tree = engine.accessibility_document(DocumentId::ROOT, ids);
                        // Generated boxes get their numbers, and so their places in
                        // the list, by when they were made.
                        let nodes = tree.unwrap().nodes.into_iter();
                        let nodes = nodes.map(|(_, node)| format!("{node:?}"));
                        let mut nodes: Vec<_> = nodes
                            .map(|node| node.split('#').map(without_number).collect::<String>())
                            .collect();
                        nodes.sort_unstable();
                        nodes.join("\n")
                    });
                    same_lines(trees, "the accessibility tree", &log);
                }
                3 => {
                    let now = input.tick.vsync;
                    let entries = engines.each_mut().map(|engine| {
                        engine.update_layout(&input).unwrap();
                        let sizes = engine.resize_entries(0).entries;
                        format!("{sizes:?} {:?}", engine.intersection_entries(now))
                    });
                    same(entries, "what observers see", &log);
                }
                _ => {
                    let query = question(&page, &mut random);
                    let answers = engines
                        .each_mut()
                        .map(|engine| format!("{:?}", engine.query(&input, query)));
                    if answers[0] != answers[1] {
                        // Tells of a tree that differs first.
                        check_all(&mut engines, &input, &log);
                    }
                    same(answers, &format!("{query:?}"), &log);
                }
            }
            waited = waited.max(late_groups(engines[0].snapshot().0).len());
            closed += engines[0].layout_counts().groups_closed as usize;
        }
        if random.below(3) == 0 {
            check_all(&mut engines, &input, &log);
        }
        log += &format!("step {step} is fine\n");
    }
    check_all(&mut engines, &frame, &log);
    [waited, asked, closed]
}

#[test]
fn readers_get_what_they_get_with_all_fragments_made() {
    let asked = std::env::var("VELLIUM_LATE_SEEDS");
    let seeds = asked.clone().unwrap_or_else(|_| "0..12".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let mut most = [0; 3];
    for seed in from.parse().unwrap()..to.parse().unwrap() {
        let counts = run(seed);
        most = std::array::from_fn(|index| most[index].max(counts[index]));
    }
    // The random pages have to be some that let fragments wait.
    assert!(
        asked.is_ok() || most[0] > 10 && most[1] > 1 && most[2] > 10,
        "{most:?}"
    );
}

/// Rows that get another group around them, and a caret in a block whose group waits again.
#[test]
fn pages_that_once_read_otherwise_give_what_they_give_with_all_fragments_made() {
    for seed in [400_007, 510_249] {
        run(seed);
    }
}
