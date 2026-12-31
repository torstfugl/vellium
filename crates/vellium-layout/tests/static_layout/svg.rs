// SPDX-License-Identifier: MIT
//! Drawings and boxes that refer to elements elsewhere on the page. Whatever
//! changes, they show what a new layout shows.
//!
//! `VELLIUM_SVG_SEEDS=100..200` runs other seeds than the usual few.
use std::{collections::HashMap, fmt::Write, hash::BuildHasher as _, sync::mpsc::Receiver};

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point,
    engine::DocumentEngine,
    fragment::{
        BackgroundImage, ClipShape, Filter, FragmentContent, PaintColor, PathCommand, SvgGeometry,
        SvgPaint,
    },
    render::{ImageKey, ResourceMessage, ResourceUpdate, resource_channel},
};

use super::{BODY, Fixture, editor::Edits, incremental::Random, query_tests::input};

const SVG: &str = "http://www.w3.org/2000/svg";

/// A page and the pictures it has sent.
struct Page<'a> {
    engine: StaticDocument<'a>,
    sent: Receiver<ResourceMessage>,
    pictures: HashMap<ImageKey, u64>,
}

impl<'a> Page<'a> {
    fn new(pack: &'a vellium_assets::Pack, full: bool) -> Self {
        let (send, sent) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let engine = StaticDocument::from_pack(pack, url, send).unwrap();
        Self {
            engine: engine.with_full_layout(full),
            sent,
            pictures: HashMap::new(),
        }
    }

    fn update(&mut self) {
        self.engine.update_layout(&input()).unwrap();
        for message in self.sent.try_iter() {
            match message.update {
                ResourceUpdate::PutImage { key, bitmap } => {
                    let hasher = rustc_hash::FxBuildHasher;
                    let seen = hasher.hash_one((bitmap.size, &bitmap.pixels[..]));
                    self.pictures.insert(key, seen);
                }
                ResourceUpdate::Free {
                    key: vellium_types::render::ResourceKey::Image(key),
                } => {
                    self.pictures.remove(&key);
                }
                _ => {}
            }
        }
    }

    fn drawing(&self, svg: u32) -> SvgGeometry {
        let owner = NodeId::from_raw(svg);
        let mut fragments = self.engine.snapshot().0.nodes.values();
        let drawing = fragments.find_map(|fragment| match &fragment.content {
            FragmentContent::Svg(drawing) if fragment.owner == owner => Some(drawing),
            _ => None,
        });
        (**drawing.expect("a drawing")).clone()
    }

    /// What each box draws with other elements, with the pictures themselves in
    /// place of their keys.
    fn shown(&self) -> String {
        let tree = self.engine.snapshot().0;
        let mut boxes: Vec<_> = tree.nodes.values().collect();
        boxes.sort_by_key(|fragment| (fragment.owner, fragment.kind as u8));
        let seen = |key: ImageKey| self.pictures.get(&key).copied();
        let mut out = String::new();
        for fragment in boxes {
            let properties = &fragment.style.properties;
            let owner = fragment.owner.raw();
            if let FragmentContent::Svg(svg) = &fragment.content {
                writeln!(out, "{owner} {:?}", svg.paths).unwrap();
                for picture in &svg.pictures {
                    let (rect, clips) = (picture.rect, &picture.clips);
                    let image = seen(picture.key).expect("a sent picture");
                    writeln!(out, "{owner} {image} {rect:?} {clips:?} {}", picture.above).unwrap();
                }
            }
            if properties.clip.is_some() || !properties.filters.is_empty() {
                let (clip, filters) = (&properties.clip, &properties.filters);
                writeln!(out, "{owner} {clip:?} {filters:?}").unwrap();
            }
            for layer in properties.mask.iter().flat_map(|mask| mask.iter()) {
                let image = layer.image.as_ref().map(|layer| (&layer.image, layer.size));
                if let Some((BackgroundImage::Image(key), size)) = image {
                    let image = seen(*key).expect("a sent mask");
                    writeln!(out, "{owner} mask {image} {size:?} {:?}", layer.compose).unwrap();
                }
            }
        }
        out
    }
}

fn red(drawing: &SvgGeometry) -> bool {
    let Some(SvgPaint::Color(color)) = drawing.paths[0].fill else {
        return false;
    };
    color.components == [1.0, 0.0, 0.0]
}

#[test]
fn copies_have_the_styles_of_where_they_are_shown() {
    let pack = Fixture::new(
        ".red { color: red; --ink: red } .icon { fill: var(--ink, blue) } .late { fill: red }",
    )
    .pack();
    let mut page = Page::new(&pack, false);
    let mut edits = Edits::new();
    // Nothing in the sprite is displayed.
    let sprite = edits.element_in(SVG, BODY, "svg", &[("style", "display: none")]);
    let icon = edits.element_in(
        SVG,
        sprite,
        "symbol",
        &[("id", "a"), ("viewBox", "0 0 4 4")],
    );
    let shape = edits.element_in(SVG, icon, "path", &[("d", "M0 0H4V4Z"), ("class", "icon")]);
    let svg = edits.element_in(SVG, BODY, "svg", &[("width", "40"), ("height", "40")]);
    let user = edits.element_in(SVG, svg, "use", &[("href", "#a"), ("class", "red")]);
    let mut show = |edits: &mut Edits| {
        edits.flush(&mut [&mut page.engine]);
        page.update();
        page.drawing(svg)
    };
    let drawing = show(&mut edits);
    assert!(red(&drawing));
    let tip = PathCommand::Line(Point { x: 40.0, y: 0.0 });
    assert_eq!(drawing.paths[0].commands[1], tip);
    edits.attribute(user, "class", "");
    assert!(!red(&show(&mut edits)));
    // A change in the sprite reaches its copies.
    edits.attribute(shape, "class", "late");
    assert!(red(&show(&mut edits)));
    edits.attribute(icon, "id", "b");
    assert!(show(&mut edits).paths.is_empty());
    edits.attribute(user, "href", "#b");
    assert_eq!(show(&mut edits).paths.len(), 1);
    edits.remove(BODY, sprite);
    assert!(show(&mut edits).paths.is_empty());
}

/// As in Chromium, whose copies are in a tree of their own.
#[test]
fn selectors_for_copies_start_at_what_is_copied() {
    let css = "body .far { fill: red } .top .near { fill: red } .top > .near { stroke: red }";
    let pack = Fixture::new(css).pack();
    let mut page = Page::new(&pack, false);
    let mut edits = Edits::new();
    let sprite = edits.element_in(SVG, BODY, "svg", &[("style", "display: none")]);
    let icon = edits.element_in(SVG, sprite, "symbol", &[("id", "a"), ("class", "top")]);
    let svg = edits.element_in(SVG, BODY, "svg", &[("width", "40"), ("height", "40")]);
    edits.element_in(SVG, svg, "use", &[("href", "#a")]);
    for class in ["far", "near"] {
        edits.element_in(SVG, icon, "path", &[("d", "M0 0H4V4Z"), ("class", class)]);
    }
    edits.flush(&mut [&mut page.engine]);
    page.update();
    let paths = page.drawing(svg).paths;
    let seen = paths
        .iter()
        .map(|path| (path.fill.clone(), path.stroke.is_some()));
    let color = |red| Some(SvgPaint::Color(PaintColor::srgb(red, 0.0, 0.0, 1.0)));
    assert_eq!(
        seen.collect::<Vec<_>>(),
        [(color(0.0), false), (color(1.0), true)]
    );
    // A new style sheet reaches what no restyle does.
    let sheet = edits.element(BODY, "style", &[]);
    edits.text(sheet, ".far { fill: red }");
    edits.flush(&mut [&mut page.engine]);
    page.update();
    assert_eq!(page.drawing(svg).paths[0].fill, color(1.0));
}

#[test]
fn a_box_is_cut_and_filtered_by_elements_of_the_page() {
    let pack = Fixture::new(
        "div { width: 80px; height: 40px } .clip { clip-path: url(#c) } .mask { mask: url(#m) }
         .soft { filter: url(#f) } .none { clip-path: url(#x); filter: url(#x) }",
    )
    .pack();
    let mut page = Page::new(&pack, false);
    let mut edits = Edits::new();
    let defs = edits.element_in(SVG, BODY, "svg", &[("width", "0"), ("height", "0")]);
    let half = [("id", "c"), ("clipPathUnits", "objectBoundingBox")];
    let clip = edits.element_in(SVG, defs, "clipPath", &half);
    let shape = edits.element_in(SVG, clip, "path", &[("d", "M0 0H1L0 .5Z")]);
    let mask = edits.element_in(SVG, defs, "mask", &[("id", "m")]);
    let hole = [("width", "9"), ("height", "9"), ("fill", "#fff")];
    edits.element_in(SVG, mask, "rect", &hole);
    let filter = edits.element_in(SVG, defs, "filter", &[("id", "f")]);
    let blur = edits.element_in(SVG, filter, "feGaussianBlur", &[("stdDeviation", "3")]);
    let boxes = ["clip", "mask", "soft", "none"]
        .map(|class| edits.element(BODY, "div", &[("class", class)]));
    let mut show = |edits: &mut Edits, node: u32| {
        edits.flush(&mut [&mut page.engine]);
        page.update();
        let owner = NodeId::from_raw(node);
        let mut fragments = page.engine.snapshot().0.nodes.values();
        let fragment = fragments.find(|fragment| fragment.owner == owner).unwrap();
        fragment.style.properties.clone()
    };
    let tip = |shape: &ClipShape| match shape {
        ClipShape::Path { commands, .. } => commands[2],
        other => panic!("a path: {other:?}"),
    };
    let cut = show(&mut edits, boxes[0]).clip.unwrap();
    assert_eq!(
        tip(&cut.shape),
        PathCommand::Line(Point { x: 0.0, y: 20.0 })
    );
    edits.attribute(shape, "d", "M0 0H1L0 1Z");
    let cut = show(&mut edits, boxes[0]).clip.unwrap();
    assert_eq!(
        tip(&cut.shape),
        PathCommand::Line(Point { x: 0.0, y: 40.0 })
    );

    let layers = show(&mut edits, boxes[1]).mask.unwrap();
    assert_eq!(layers.len(), 1);
    // The mask goes a tenth around the box and has no box of its own.
    assert_eq!(layers[0].clip, None);

    assert_eq!(*show(&mut edits, boxes[2]).filters, [Filter::Blur(3.0)]);
    edits.attribute(blur, "stdDeviation", "5");
    assert_eq!(*show(&mut edits, boxes[2]).filters, [Filter::Blur(5.0)]);

    let none = show(&mut edits, boxes[3]);
    assert!(none.clip.is_none() && none.filters.is_empty());
}

const CSS: &str = "
    body { margin: 0 } body.dark { --ink: orange } .dark .deep { fill: navy }
    .plain .deep { fill: gray; flood-color: gray }
    .ink { fill: var(--ink, teal); color: green } .now { fill: currentcolor }
    .grad { fill: url(#a) } .line { stroke: url(#b); stroke-width: 3 } .end { marker-end: url(#c) }
    .stop { stop-color: var(--ink, red) } .cut { clip-path: url(#b) } .veil { mask: url(#c) }
    .soft { filter: url(#d) } .gone { display: none } .thin { opacity: .5 }
    .big { width: 60px; height: 40px } .turn { transform: rotate(20deg) }
    .all { clip-path: url(#a); mask: url(#b), linear-gradient(#000, #0004); filter: url(#c) }
    div { width: 40px; height: 30px }";

const CLASSES: [&str; 18] = [
    "", "ink", "now", "grad", "line", "end", "stop", "cut", "veil", "soft", "gone", "thin", "big",
    "turn", "all", "deep", "grad cut", "ink soft",
];

const IDS: [&str; 5] = ["a", "b", "c", "d", "e"];

/// Elements that others refer to, with one that they have in them.
const TARGETS: [(&str, &str); 9] = [
    ("linearGradient", "stop"),
    ("radialGradient", "stop"),
    ("pattern", "rect"),
    ("clipPath", "rect"),
    ("mask", "rect"),
    ("filter", "feGaussianBlur"),
    ("marker", "path"),
    ("symbol", "rect"),
    ("g", "path"),
];

fn attributes(tag: &str) -> &'static [(&'static str, &'static str)] {
    match tag {
        "rect" => &[("width", "20"), ("height", "14"), ("x", "3")],
        "path" => &[("d", "M2 2H20V16Z")],
        "stop" => &[("offset", ".4")],
        "feGaussianBlur" => &[("stdDeviation", "2")],
        "pattern" => &[("width", ".3"), ("height", ".3")],
        "marker" => &[("markerWidth", "6"), ("markerHeight", "6")],
        "symbol" => &[("viewBox", "0 0 30 30")],
        _ => &[],
    }
}

fn run(pack: &vellium_assets::Pack, seed: u64) -> Result<(), String> {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (mut updated, mut reference) = (Page::new(pack, false), Page::new(pack, true));
    let mut edits = Edits::new();
    let mut log = String::new();
    let mut elements = vec![BODY];
    // The parent of each element that can be taken out and put back.
    let mut placed: Vec<(u32, u32, bool)> = Vec::new();
    let mut groups = Vec::new();
    for _ in 0..2 + random.below(4) {
        let hidden = random.pick(&["width: 0; height: 0", "display: none", ""]);
        let svg = edits.element_in(SVG, BODY, "svg", &[("style", hidden), ("width", "50")]);
        writeln!(log, "{svg} <svg style='{hidden}'>").unwrap();
        elements.push(svg);
        placed.push((BODY, svg, true));
        groups.push(svg);
        for _ in 0..random.below(4) {
            let (tag, inner) = random.pick(&TARGETS);
            let id = random.pick(&IDS);
            let around = random.pick(&groups);
            let target = edits.element_in(SVG, around, tag, attributes(tag));
            edits.attribute(target, "id", id);
            let class = random.pick(&CLASSES);
            let shape = edits.element_in(SVG, target, inner, attributes(inner));
            edits.attribute(shape, "class", class);
            writeln!(
                log,
                "{target} <{tag} id={id}> in {around} with {shape} <{inner} class='{class}'>"
            )
            .unwrap();
            elements.extend([target, shape]);
            placed.extend([(around, target, true), (target, shape, true)]);
            if tag == "g" {
                groups.push(target);
            }
        }
        for _ in 0..1 + random.below(4) {
            let tag = random.pick(&["use", "rect", "path", "g", "text"]);
            let class = random.pick(&CLASSES);
            let around = random.pick(&groups);
            let shape = edits.element_in(SVG, around, tag, attributes(tag));
            edits.attribute(shape, "class", class);
            let name = random.pick(&IDS);
            if tag == "use" {
                edits.attribute(shape, "href", &format!("#{name}"));
            }
            if tag == "text" {
                edits.text(shape, "a bc d");
            }
            writeln!(
                log,
                "{shape} <{tag} class='{class}' href=#{name}> in {around}"
            )
            .unwrap();
            elements.push(shape);
            placed.push((around, shape, true));
            if tag == "g" {
                groups.push(shape);
            }
        }
    }
    for _ in 0..random.below(4) {
        let class = random.pick(&CLASSES);
        let node = edits.element(BODY, "div", &[("class", class)]);
        writeln!(log, "{node} <div class='{class}'>").unwrap();
        elements.push(node);
        placed.push((BODY, node, true));
    }
    for step in 0..10 {
        for _ in 0..=random.below(2) {
            let node = random.pick(&elements);
            match random.below(8) {
                0 => {
                    let id = random.pick(&IDS);
                    edits.attribute(node, "id", id);
                    writeln!(log, "{step}: {node} id={id}").unwrap();
                }
                1 | 2 => {
                    let index = random.below(placed.len());
                    let (parent, node, is_in) = &mut placed[index];
                    if *is_in {
                        edits.remove(*parent, *node);
                    } else {
                        edits.insert(*parent, *node, 0);
                    }
                    *is_in = !*is_in;
                    writeln!(log, "{step}: {node} in {parent}: {is_in}").unwrap();
                }
                3 => {
                    let class = random.pick(&["", "dark", "plain"]);
                    edits.attribute(BODY, "class", class);
                    writeln!(log, "{step}: body class='{class}'").unwrap();
                }
                4 => {
                    let (name, value) = random.pick(&[
                        ("width", "9"),
                        ("d", "M0 0H9V9Z"),
                        ("offset", ".8"),
                        ("stdDeviation", "1"),
                        ("href", "#a"),
                        ("href", "#d"),
                        ("transform", "scale(.5)"),
                        ("fill", "url(#e)"),
                        ("x", "1"),
                        ("letter-spacing", "2"),
                        ("letter-spacing", "normal"),
                        ("word-spacing", ".5em"),
                    ]);
                    edits.attribute(node, name, value);
                    writeln!(log, "{step}: {node} {name}={value}").unwrap();
                }
                5 => {
                    let ink = random.pick(&["purple", "gold", ""]);
                    edits.inline_style(node, "--ink", ink);
                    writeln!(log, "{step}: {node} --ink: {ink}").unwrap();
                }
                _ => {
                    let class = random.pick(&CLASSES);
                    if node != BODY {
                        edits.attribute(node, "class", class);
                        writeln!(log, "{step}: {node} class='{class}'").unwrap();
                    }
                }
            }
        }
        edits.flush(&mut [&mut updated.engine, &mut reference.engine]);
        updated.update();
        reference.update();
        let (a, b) = (updated.shown(), reference.shown());
        if a != b {
            let line = a.lines().zip(b.lines()).find(|(a, b)| a != b);
            let (a, b) = line.unwrap_or(("lines", "other lines"));
            let part = |of: &str| of.chars().take(400).collect::<String>();
            return Err(format!(
                "seed {seed} step {step}\n{log}updated {}\nfull    {}",
                part(a),
                part(b)
            ));
        }
    }
    Ok(())
}

#[test]
fn changes_of_what_drawings_refer_to_show_as_in_a_new_layout() {
    let pack = Fixture::new(CSS).pack();
    let seeds = std::env::var("VELLIUM_SVG_SEEDS").unwrap_or_else(|_| "0..40".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let failures: Vec<_> = (from.parse::<u64>().unwrap()..to.parse().unwrap())
        .filter_map(|seed| run(&pack, seed).err())
        .collect();
    let count = failures.len();
    assert!(
        count == 0,
        "{count}\n{}",
        failures[..count.min(2)].join("\n\n")
    );
}
