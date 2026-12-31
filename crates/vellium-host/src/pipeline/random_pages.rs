// SPDX-License-Identifier: MIT
//! Random pages that change and scroll. What a frame draws over the last one
//! has to be what a whole draw shows.
//! `VELLIUM_PAGE_SEEDS=0..500` and `VELLIUM_SEAM_PAGE_SEEDS` run other seeds than
//! the usual few.

use std::{fmt::Write as _, sync::mpsc, time::Instant};

use vellium_gpu::StaticRenderer;
use vellium_js::document::DocumentTask;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point, Size,
    engine::{DecodedBatch, DocumentEngine, FrameInput, ScrollSync},
    fragment::{MirrorRead, NodeKind},
    journal::{AtomKind, ElementState, Opcode, Record},
    render::{FramePainter, Viewport},
};

use super::{StartupReplay, connect};
use crate::{control, input::InputRouter, parallel};

struct Random(u64);

impl Random {
    fn below(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % below
    }

    fn one_in(&mut self, of: usize) -> bool {
        self.below(of) == 0
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    fn color(&mut self) -> String {
        let [r, g, b] = [(); 3].map(|()| self.below(256));
        let alpha = self.of(&["1", "1", "1", ".5"]);
        format!("rgba({r},{g},{b},{alpha})")
    }
}

type Declaration = (&'static str, &'static str);

/// What can be given to any box, and taken from it.
const LOOKS: [Declaration; 71] = [
    ("opacity", ".5"),
    ("opacity", ".9"),
    ("opacity", "1"),
    ("filter", "blur(3px)"),
    ("filter", "blur(1.5px) saturate(2)"),
    ("filter", "drop-shadow(4px 6px 3px #a0f)"),
    ("filter", "invert(1)"),
    ("filter", "none"),
    ("backdrop-filter", "blur(6px)"),
    ("backdrop-filter", "invert(.8)"),
    ("backdrop-filter", "none"),
    ("mix-blend-mode", "multiply"),
    ("mix-blend-mode", "difference"),
    ("mix-blend-mode", "normal"),
    ("isolation", "isolate"),
    ("transform", "translate(7px, 3px)"),
    ("transform", "translate(3.3px, -8.6px)"),
    ("transform", "translateZ(0)"),
    ("transform", "rotate(4deg)"),
    ("transform", "scale(1.1)"),
    ("transform", "none"),
    ("border-radius", "0"),
    ("border-radius", "9px"),
    ("border-radius", "30px"),
    ("border-radius", "50%"),
    ("border-radius", "0 14px 0 3px"),
    ("border", "1px solid #333"),
    ("border", "3px solid #08f"),
    ("border", "2px dashed #c22"),
    ("border", "6px double #161"),
    ("border", "0 none"),
    ("box-shadow", "0 3px 9px #0008"),
    ("box-shadow", "0 0 0 3px #f80"),
    ("box-shadow", "inset 0 2px 8px #000"),
    ("box-shadow", "-5px 9px 0 -2px #06c"),
    ("box-shadow", "none"),
    ("clip-path", "inset(5px 8px round 6px)"),
    ("clip-path", "none"),
    ("outline", "2px solid #909"),
    ("outline", "none"),
    ("overflow", "hidden"),
    ("overflow", "visible"),
    ("background-image", "linear-gradient(30deg, #fc0, #0cf)"),
    ("background-image", "none"),
    ("background-clip", "text"),
    ("background-clip", "border-box"),
    ("background-clip", "content-box"),
    ("background", "linear-gradient(90deg, #f00, #00f) text"),
    ("background", "linear-gradient(90deg, #f00, #00f) fixed"),
    ("background", "linear-gradient(#0a0, #a0f) fixed text"),
    (
        "background",
        "repeating-linear-gradient(20deg, #0a08 0 9px, #a0f8 0 20px) local",
    ),
    (
        "background",
        "radial-gradient(#fff, #000) 5px 5px/40px 30px, linear-gradient(#0f0, #f0f)",
    ),
    ("background-blend-mode", "multiply"),
    ("background-blend-mode", "difference, luminosity"),
    ("background-blend-mode", "normal"),
    ("border-image", "linear-gradient(#f00, #00f) 1"),
    (
        "border-image",
        "conic-gradient(#f00, #0f0, #00f, #f00) 5 fill/7px/3px round",
    ),
    ("border-image", "none"),
    ("-webkit-text-stroke", "1px #f00"),
    ("-webkit-text-stroke", "3px #00f8"),
    ("-webkit-text-stroke", "0"),
    ("-webkit-text-fill-color", "transparent"),
    ("-webkit-text-fill-color", "currentcolor"),
    ("clip-path", "path(\"M5 5h90l-20 60z\")"),
    ("clip-path", "circle(45%) margin-box"),
    ("clip", "rect(4px, 70px, 30px, 6px)"),
    ("clip", "auto"),
    ("visibility", "hidden"),
    ("visibility", "visible"),
    ("font-size", "1100px"),
    ("font-size", "medium"),
];

const PLACES: [&str; 13] = [
    "position:sticky;top:0",
    "position:sticky;top:12.5px;z-index:2",
    "position:sticky;bottom:0",
    "position:fixed;top:0;left:0;right:0",
    "position:fixed;right:20px;bottom:15px;width:120px",
    "position:fixed;top:60px;left:30px;width:200px",
    "position:absolute;top:40px;left:55%;width:150px",
    "position:absolute;bottom:-20px;right:10px;width:90px",
    "position:relative;left:9px;z-index:1",
    "position:relative;top:-14px;z-index:-1",
    "position:relative;z-index:0",
    "will-change:transform",
    "display:inline-block;width:45%;vertical-align:top",
];

/// What a box can have on a page with floats.
const FLOATS: [Declaration; 7] = [
    ("float", "left"),
    ("float", "right"),
    ("float", "inline-end"),
    ("float", "none"),
    ("clear", "left"),
    ("clear", "both"),
    ("clear", "none"),
];

/// What a box can have on a page with masks. Those that scroll often have the
/// first ones.
const MASKS: [Declaration; 22] = [
    (
        "mask",
        "linear-gradient(transparent, #000 24px, #000 calc(100% - 24px), transparent)",
    ),
    ("mask", "linear-gradient(#000 80%, transparent)"),
    (
        "mask",
        "linear-gradient(90deg, transparent, #000 20px calc(100% - 20px), transparent) intersect, linear-gradient(transparent, #000 20px)",
    ),
    (
        "mask",
        "linear-gradient(transparent, #000 30px) 0 0/calc(100% - 12px) 100% no-repeat, linear-gradient(#000 0 0) 100% 0/12px 100% no-repeat",
    ),
    ("mask-image", "none"),
    ("mask", "none"),
    ("mask", "radial-gradient(#000 40%, transparent 70%)"),
    ("mask", "conic-gradient(#000, #0003, #000)"),
    ("mask", "linear-gradient(35deg, #000, #0000)"),
    ("mask", "linear-gradient(90deg, #fff, #000) luminance"),
    (
        "mask",
        "linear-gradient(#000 0 0) content-box exclude, linear-gradient(#000 0 0)",
    ),
    (
        "mask",
        "radial-gradient(#000 50%, transparent 60%) subtract, linear-gradient(#000, #0004)",
    ),
    (
        "mask",
        "linear-gradient(#000 0 0) padding-box intersect, linear-gradient(90deg, #000, #0000)",
    ),
    ("mask", "linear-gradient(#000, #0002) no-clip"),
    ("mask", "url(missing.png)"),
    ("mask", DOTS),
    ("mask-position", "7px 3px"),
    ("mask-size", "50% 40px"),
    ("mask-repeat", "no-repeat"),
    ("mask-composite", "subtract"),
    ("mask-clip", "content-box"),
    ("padding", "6px 9px"),
];

/// What a box can have on a page with some of everything, next to floats and
/// masks.
const SEAMS: [Declaration; 24] = [
    ("anchor-name", "--a"),
    ("anchor-name", "--a"),
    ("anchor-name", "none"),
    (
        "position",
        "absolute; position-anchor: --a; position-area: bottom",
    ),
    (
        "position",
        "fixed; position-anchor: --a; position-area: right",
    ),
    ("position", "absolute"),
    ("position", "fixed"),
    ("position", "static"),
    ("position-anchor", "--a"),
    ("position-area", "bottom"),
    ("position-area", "top span-all"),
    ("position-try-fallbacks", "flip-block"),
    ("display", "grid"),
    ("display", "grid"),
    ("grid-template-columns", "1fr auto 60px"),
    ("grid-template-columns", "subgrid"),
    ("grid-column", "span 2"),
    ("display", "-webkit-box"),
    ("-webkit-box-orient", "vertical"),
    ("-webkit-line-clamp", "2"),
    ("overflow", "auto"),
    ("container-type", "inline-size"),
    ("shape-outside", "circle()"),
    ("height", "90px"),
];

const DOTS: &str = "url(\"data:image/svg+xml,%3Csvg xmlns=%27http://www.w3.org/2000/svg%27 width=%2720%27 height=%2720%27%3E%3Ccircle cx=%2710%27 cy=%2710%27 r=%278%27/%3E%3C/svg%3E\") 0 0/20px 20px round";

const WORDS: [&str; 8] = [
    "lorem ",
    "ipsum dolor ",
    "sit amet, ",
    "consectetur ",
    "fjord yQ ",
    "Wave ",
    "a ",
    "\u{1f600} ",
];

/// What a box can have on a page with drawings, from the elements in
/// [`DEFINITIONS`].
const REFERRED: [Declaration; 10] = [
    ("clip-path", "url(#cut)"),
    ("clip-path", "url(#cuts)"),
    ("clip-path", "none"),
    ("mask", "url(#veil)"),
    ("mask", "url(#veil), linear-gradient(#000, #0002)"),
    ("mask", "none"),
    ("filter", "url(#soft)"),
    ("filter", "url(#shade) opacity(.8)"),
    ("filter", "none"),
    ("color", "#c04"),
];

const DEFINITIONS: &str = "<svg width=0 height=0 style='position:absolute'>
    <clipPath id=cut clipPathUnits=objectBoundingBox><path d='M0 0H1V.8L.5 1L0 .8Z'/></clipPath>
    <clipPath id=inner><rect x=6 width=300 height=70 /></clipPath>
    <clipPath id=cuts clip-path='url(#inner)'><circle cx=60 cy=40 r=50 /></clipPath>
    <linearGradient id=fade y2=1 x2=0><stop stop-color='#fff'/><stop offset=1 stop-color='#333'/></linearGradient>
    <mask id=veil maskContentUnits=objectBoundingBox><rect width=1 height=1 fill='url(#fade)'/></mask>
    <filter id=soft><feGaussianBlur stdDeviation=2 /></filter>
    <filter id=shade x=-.4 y=-.4 width=1.8 height=1.8><feDropShadow dx=3 dy=4 stdDeviation=2 /></filter>
    <pattern id=dots width=8 height=8 patternUnits=userSpaceOnUse><circle cx=4 cy=4 r=2.5 fill='#36c'/></pattern>
    <symbol id=icon viewBox='0 0 24 24'><path d='M3 12L12 3L21 12V21H3Z' fill=currentColor /></symbol></svg>";

/// Drawings with parts that are more than paths.
const DRAWINGS: [&str; 8] = [
    "<svg width=60 height=40><use href=#icon width=30 height=30 /></svg>",
    "<svg width=90 height=50><rect width=90 height=50 fill='url(#dots)'/></svg>",
    "<svg width=90 height=50><g opacity=.6><rect width=60 height=30 fill=red /><circle cx=50 cy=30 r=18 /></g></svg>",
    "<svg width=90 height=50 style='overflow:visible'><circle cx=70 cy=20 r=22 fill=gold filter='url(#shade)'/></svg>",
    "<svg width=80 height=80 viewBox='0 0 100 100'><rect width=90 height=90 fill=green mask='url(#veil)'/></svg>",
    "<svg width=80 height=60><rect width=50 height=40 fill=cyan style='mix-blend-mode:multiply'/></svg>",
    "<svg width=80 height=60 style='transform:rotate(9deg)'><g filter='url(#soft)'><path d='M9 9H60V40Z'/></g></svg>",
    "<svg width=80 height=60><path id=p d='M5 50Q40 0 75 50' fill=none stroke='#777'/><text font-size=11><textPath href=#p>along it</textPath></text></svg>",
];

struct Page {
    html: String,
    boxes: usize,
    floats: bool,
    masks: bool,
    drawings: bool,
    seams: bool,
}

impl Page {
    fn text(&mut self, random: &mut Random) {
        for _ in 0..1 + random.below(14) {
            self.html += random.of(&WORDS);
        }
    }

    fn open(&mut self, style: &str) {
        let _ = write!(self.html, "<div id=n{} style='{style}'>", self.boxes);
        self.boxes += 1;
    }

    fn look(random: &mut Random, most: usize) -> String {
        let mut style = String::new();
        for _ in 0..random.below(most + 1) {
            let (name, value) = random.of(&LOOKS);
            let _ = write!(style, "{name}:{value};");
        }
        style
    }

    fn block(&mut self, random: &mut Random, depth: usize, effects: usize) {
        let mut style = format!("margin:{}px;", random.of(&["0", "2", "5.5", "10"]));
        if !random.one_in(3) {
            let _ = write!(style, "background-color:{};", random.color());
        }
        // Little stays where it is while the page scrolls.
        if random.one_in(if depth == 0 { 8 } else { 60 }) {
            let _ = write!(style, "{};", random.of(&PLACES));
        }
        if effects > 0 && random.one_in(effects) {
            style += &Self::look(random, 3);
        }
        if self.floats && random.one_in(3) {
            let (name, value) = random.of(&FLOATS);
            let width = random.of(&["auto", "40%", "90px"]);
            let _ = write!(style, "{name}:{value};width:{width};");
        }
        if self.masks && random.one_in(6) {
            let (name, value) = random.of(&MASKS);
            let _ = write!(style, "{name}:{value};");
        }
        if self.seams && random.one_in(3) {
            let (name, value) = random.of(&SEAMS);
            let _ = write!(style, "{name}:{value};");
        }
        let scrolls = depth > 0 && random.one_in(16);
        if scrolls {
            let height = 60 + random.below(260);
            let _ = write!(style, "height:{height}px;overflow:auto;");
            if self.masks && random.one_in(2) {
                let (name, value) = random.of(&MASKS[..4]);
                let _ = write!(style, "{name}:{value};");
            }
            if random.one_in(4) {
                style += "scrollbar-width:none;";
            }
        } else if random.one_in(4) {
            let _ = write!(style, "height:{}px;", 5 + random.below(150));
        }
        if self.drawings && random.one_in(5) {
            let (name, value) = random.of(&REFERRED);
            let _ = write!(style, "{name}:{value};");
        }
        self.open(&style);
        if self.drawings && random.one_in(3) {
            self.html += random.of(&DRAWINGS);
        }
        if depth == 0 || random.one_in(4) {
            self.text(random);
        } else {
            let count = 1 + random.below(4) + if scrolls { 8 } else { 0 };
            for _ in 0..count {
                self.block(random, depth - 1, effects);
            }
        }
        self.html += "</div>";
    }

    /// Either the window scrolls, or a pane beside bars as in an app.
    fn new(random: &mut Random, [floats, masks, drawings, seams]: [bool; 4]) -> Self {
        let mut page = Self {
            html: String::from(
                "<!doctype html><html id=root><body style='margin:0;font:14px/1.3 sans-serif'>",
            ),
            boxes: 0,
            floats,
            masks,
            drawings,
            seams,
        };
        if drawings {
            page.html += DEFINITIONS;
        }
        if seams {
            let backdrop = random.of(&["#0046", "linear-gradient(#0a08, #a0f3)", "none"]);
            let filter = random.of(&["none", "blur(5px)", "invert(.6)"]);
            let _ = write!(
                page.html,
                "<style>::backdrop{{background:{backdrop};backdrop-filter:{filter}}}</style>"
            );
        }
        let effects = random.of(&[0, 0, 4, 20, 60]);
        let app = random.one_in(2);
        if app {
            let gap = random.of(&["0", "0", "4", "20"]);
            let look = Self::look(random, if effects > 0 { 2 } else { 0 });
            page.open(&format!("position:fixed;inset:{gap}px;display:flex;{look}"));
            page.open("width:160px;overflow:auto;flex:none;background:#e5e8ee");
            for _ in 0..random.below(20) {
                page.block(random, 0, effects);
            }
            page.html += "</div>";
            let mut pane = String::from(random.of(&[
                "flex:1;overflow:auto;background:#fff",
                "flex:1;overflow:auto",
                "flex:1;overflow:auto;border-radius:16px;border:1px solid #999;background:#fafafa",
                "flex:1;overflow:auto;border-radius:16px;box-shadow:0 0 12px #0006",
            ]));
            if masks && !random.one_in(3) {
                let (name, value) = random.of(&MASKS[..4]);
                let _ = write!(pane, ";{name}:{value}");
            }
            page.open(&pane);
        }
        for _ in 0..12 + random.below(20) {
            page.block(random, 2, effects);
        }
        if app {
            page.html += "</div></div>";
        }
        for _ in 0..random.below(3) {
            let place = random.of(&PLACES[3..6]);
            let look = Self::look(random, 2);
            let color = random.color();
            page.open(&format!("{place};{look};background-color:{color}"));
            page.text(random);
            page.html += "</div>";
        }
        // A dialog over a page that is out of focus.
        if random.one_in(4) {
            let veil = random.of(&["blur(4px)", "blur(9px)", "invert(.3)"]);
            page.open(&format!(
                "position:fixed;inset:0;background:#0004;backdrop-filter:{veil}"
            ));
            page.html += "</div>";
            page.open("position:fixed;inset:12% 25%;background:#eee;overflow:auto");
            for _ in 0..6 {
                page.block(random, 1, effects);
            }
            page.html += "</div>";
        }
        page
    }
}

/// What a change can go to.
#[derive(Default)]
struct Nodes {
    boxes: Vec<NodeId>,
    texts: Vec<NodeId>,
}

impl Nodes {
    fn find(engine: &StaticDocument) -> Self {
        let (_, mirror) = engine.snapshot();
        let mut nodes = Self::default();
        // All that is in the body, in the order of the document.
        let mut next = vec![(mirror.document(), 0)];
        while let Some((id, depth)) = next.pop() {
            let node = mirror.node(id).unwrap();
            match node.kind {
                NodeKind::Element if depth > 2 => nodes.boxes.push(id),
                NodeKind::Text if depth > 2 => nodes.texts.push(id),
                _ => {}
            }
            next.extend(
                children(mirror, id)
                    .into_iter()
                    .rev()
                    .map(|id| (id, depth + 1)),
            );
        }
        nodes
    }
}

fn children(mirror: &dyn MirrorRead, id: NodeId) -> Vec<NodeId> {
    let first = mirror.node(id).unwrap().links.first;
    let next = |&id: &NodeId| mirror.node(id).unwrap().links.next;
    std::iter::successors(first, next).collect()
}

#[derive(Default)]
struct Edits {
    records: Vec<Record>,
    strings: Vec<Vec<u16>>,
    atoms: Vec<&'static str>,
    last: Option<NodeId>,
    floats: bool,
    masks: bool,
    drawings: bool,
    seams: bool,
    /// What is in the top layer.
    shown: Vec<NodeId>,
}

impl Edits {
    fn string(&mut self, value: &str) -> u32 {
        self.strings.push(value.encode_utf16().collect());
        self.strings.len() as u32 - 1
    }

    fn record(&mut self, op: Opcode, a: u32, b: u32, c: u32) {
        self.records.push(Record {
            op,
            flags: 0,
            a,
            b,
            c,
        });
    }

    fn style(&mut self, node: NodeId, name: &'static str, value: &str) {
        const FIRST: u32 = 5000;
        let place = self.atoms.iter().position(|&atom| atom == name);
        let atom = FIRST + place.unwrap_or(self.atoms.len()) as u32;
        if place.is_none() {
            self.atoms.push(name);
            let string = self.string(name);
            self.record(
                Opcode::DefineAtom,
                atom,
                string,
                AtomKind::CssProperty as u32,
            );
        }
        let value = self.string(value);
        self.record(Opcode::SetStyle, node.raw(), atom, value);
    }

    fn flush(&mut self, engine: &mut StaticDocument) {
        let strings: Vec<&[u16]> = self.strings.iter().map(Vec::as_slice).collect();
        engine
            .flush(DecodedBatch {
                records: &self.records,
                strings: &strings,
                staged_bytes: &[],
            })
            .unwrap();
        self.records.clear();
        self.strings.clear();
    }

    /// Gives a box another look, or a text other words, or takes a box out and
    /// puts it back somewhere else.
    fn change(&mut self, random: &mut Random, engine: &StaticDocument, nodes: &Nodes) -> String {
        // Often the same again, or something near the end, which is on top.
        let last = &nodes.boxes[nodes.boxes.len().saturating_sub(12)..];
        let node = match random.below(6) {
            0 | 1 => self.last.unwrap_or(last[0]),
            2 => random.of(last),
            _ => random.of(&nodes.boxes),
        };
        self.last = Some(node);
        let raw = node.raw();
        if self.floats && random.one_in(4) {
            let (name, value) = random.of(&FLOATS);
            self.style(node, name, value);
            return format!("{raw} {name}:{value}");
        }
        if self.masks && random.one_in(4) {
            let (name, value) = random.of(&MASKS);
            self.style(node, name, value);
            return format!("{raw} {name}:{value}");
        }
        if self.drawings && random.one_in(4) {
            let (name, value) = random.of(&REFERRED);
            self.style(node, name, value);
            return format!("{raw} {name}:{value}");
        }
        if self.seams && random.one_in(4) {
            if random.one_in(3) {
                let open = ElementState::POPOVER_OPEN.bits();
                let place = self.shown.iter().position(|&shown| shown == node);
                match place {
                    Some(place) => _ = self.shown.remove(place),
                    None => self.shown.push(node),
                }
                let state = if place.is_none() { open } else { 0 };
                self.record(Opcode::SetState, raw, state, open);
                return format!("{raw} in the top layer: {}", place.is_none());
            }
            let (name, value) = random.of(&SEAMS);
            // Only one of those written together.
            let value = value.split(';').next().unwrap();
            self.style(node, name, value);
            return format!("{raw} {name}:{value}");
        }
        match random.below(12) {
            0..3 => {
                let color = random.color();
                self.style(node, "background-color", &color);
                format!("{raw} {color}")
            }
            3..6 => {
                let (name, value) = random.of(&LOOKS);
                self.style(node, name, value);
                format!("{raw} {name}:{value}")
            }
            6 => {
                let height = random.below(120);
                self.style(node, "height", &format!("{height}px"));
                format!("{raw} height:{height}")
            }
            7 => {
                let display = random.of(&["none", "block"]);
                self.style(node, "display", display);
                format!("{raw} {display}")
            }
            8..10 if !nodes.texts.is_empty() => {
                let node = random.of(&nodes.texts);
                let text: String = (0..random.below(9)).map(|_| random.of(&WORDS)).collect();
                let text = self.string(&text);
                self.record(Opcode::SetText, node.raw(), text, 0);
                format!("{} text", node.raw())
            }
            _ => {
                let (_, mirror) = engine.snapshot();
                let parent = mirror.event_parent(node).unwrap();
                let before = random.of(&children(mirror, parent));
                if before != node {
                    self.record(Opcode::Remove, parent.raw(), node.raw(), 0);
                    self.record(Opcode::Insert, parent.raw(), node.raw(), before.raw());
                }
                format!("{raw} before {}", before.raw())
            }
        }
    }
}

#[derive(Default)]
struct Counts {
    drawn: usize,
    shifted: usize,
    partial: usize,
}

#[test]
fn random_pages_draw_over_the_last_frame_what_a_whole_draw_shows() {
    if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    run_seeds("VELLIUM_PAGE_SEEDS", "0..20", false);
}

/// Those with floats, masks, drawings, anchors, subgrids and a top layer in one.
#[test]
fn random_pages_with_some_of_everything_draw_what_a_whole_draw_shows() {
    if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    run_seeds("VELLIUM_SEAM_PAGE_SEEDS", "0..4", true);
}

fn run_seeds(variable: &str, usual: &str, seams: bool) {
    let seeds = std::env::var(variable);
    let is_usual = seeds.is_err();
    let seeds = seeds.unwrap_or_else(|_| usual.into());
    let (from, to) = seeds.split_once("..").unwrap();
    let seeds = from.parse::<u64>().unwrap()..to.parse().unwrap();
    let results = parallel::map(seeds, parallel::drawing_threads(), |seed| {
        let adapter = vellium_gpu::AdapterPreference::Software;
        let mut renderer = pollster::block_on(StaticRenderer::headless_on(adapter)).unwrap();
        let mut counts = Counts::default();
        let result = check(seed, seams, &mut renderer, &mut counts);
        let failure = result
            .err()
            .map(|failure| format!("seed {seed}, {failure}"));
        if let Some(failure) = &failure {
            println!("{failure}");
        }
        (counts, failure)
    });
    let mut failures = Vec::new();
    let [mut drawn, mut shifted, mut partial] = [0; 3];
    for (counts, failure) in results {
        drawn += counts.drawn;
        shifted += counts.shifted;
        partial += counts.partial;
        failures.extend(failure);
    }
    println!("{drawn} drawn, {shifted} moved pixels, {partial} kept some");
    let count = failures.len();
    assert!(count == 0, "{count} failed\n{}", failures.join("\n"));
    // A few other seeds can have only pages that change as a whole.
    assert!(!is_usual || shifted > 0 && partial > drawn / 2);
}

fn check(
    seed: u64,
    seams: bool,
    renderer: &mut StaticRenderer,
    counts: &mut Counts,
) -> Result<(), String> {
    let mut random = Random((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let floats = seams || seed / 4 % 5 == 4;
    let masks = seams || seed / 4 % 5 == 2;
    // A page with references keeps fewer of its pixels, so not all have them.
    let drawings = if seams {
        seed % 4 == 3
    } else {
        seed / 4 % 5 == 3
    };
    let page = Page::new(&mut random, [floats, masks, drawings, seams]);
    let compiled = vellium_packer::compile_html_to_document_bin(&page.html, "/index.html").unwrap();
    let mut pack = vellium_packer::PackBuilder::new();
    let mime = vellium_packer::MimeSpec::Builtin(0);
    pack.add_entry(vellium_types::pack::DOCUMENT_PATH, mime, compiled.bytes)
        .unwrap();
    let pack = vellium_assets::Pack::from_bytes(pack.build().unwrap().into()).unwrap();
    let (mut document, mut render, hits) = connect(StartupReplay::Disabled);
    let url = url::Url::parse("http://vellium.invalid/").unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, document.resources.clone())
        .unwrap()
        .with_visible_scrollbars(true);
    let scale = [1.0, 1.25, 1.5, 2.0][seed as usize % 4];
    // Whole CSS pixels at each scale.
    let device = [1080, 660];
    let css = device.map(|side| (f64::from(side) / scale) as f32);
    let viewport = Viewport {
        css: Size {
            width: css[0],
            height: css[1],
        },
        device,
        scale,
        epoch: 1 + seed,
    };
    let (tasks, received) = mpsc::channel();
    let mut router = InputRouter::default();
    let mut edits = Edits {
        floats,
        masks,
        drawings,
        seams,
        ..Edits::default()
    };
    let mut seen = (0, 0, Vec::new());
    let nodes = Nodes::find(&engine);
    let mut steps: Vec<String> = Vec::new();
    let mut rendered = None;
    let mut over = Vec::new();
    let mut whole = Vec::new();
    for step in 0..12 {
        let mut commit = step == 0;
        if step > 0 {
            let snapshot = hits.latest().unwrap();
            let kind = random.below(8);
            let by = random.of(&[1.0, 7.0, 30.0, 53.0, 100.0, 240.0, -30.0, -100.0]);
            // The compositor scrolls, and the document hears of it later.
            if kind < 4 {
                let point = Point {
                    x: random.below(css[0] as usize) as f32,
                    y: random.below(css[1] as usize) as f32,
                };
                let wheel = router.synthetic(
                    control::Request::Wheel(control::Wheel {
                        x: point.x,
                        y: point.y,
                        dx: 0.0,
                        dy: by,
                        modifiers: 0,
                    }),
                    Instant::now(),
                    viewport,
                    Some(&snapshot),
                );
                render
                    .dispatch_input(&tasks, wheel, None, Some(snapshot), None)
                    .unwrap();
                steps.push(format!("wheel {by} at {point:?}"));
            }
            // The document scrolls.
            if kind == 4 {
                let offsets = engine.scroll_offsets();
                if !offsets.is_empty() {
                    let at = offsets[random.below(offsets.len())];
                    let y = (at.offset.y + by as f32).max(0.0);
                    let owner = at.owner.raw();
                    edits.record(Opcode::ScrollTo, owner, 0, y.to_bits());
                    commit = true;
                    steps.push(format!("scroll {owner} to {y}"));
                }
            }
            if kind > 4 || random.one_in(3) {
                for _ in 0..1 + random.below(4) / 3 {
                    steps.push(edits.change(&mut random, &engine, &nodes));
                    // The next change can depend on this one.
                    edits.flush(&mut engine);
                }
                commit = true;
            }
        }
        for task in received.try_iter() {
            if let DocumentTask::ScrollSync {
                frame,
                tick,
                offsets,
            } = task
            {
                seen = (frame.0, tick, offsets.to_vec());
            }
        }
        let tick = crate::static_tick(viewport);
        if commit || random.one_in(4) {
            edits.flush(&mut engine);
            engine
                .update_layout(&FrameInput {
                    tick,
                    media: Default::default(),
                    scroll: ScrollSync {
                        frame: seen.0,
                        tick: seen.1,
                        offsets: &seen.2,
                    },
                })
                .unwrap();
            let (tree, mirror) = engine.snapshot();
            document.painter.commit(&tick, tree, mirror).unwrap();
        }
        let latched = render.adopt(renderer, tick, false).unwrap().unwrap();
        // As the window does, leave the last frame where it already shows this.
        let shown = Some(latched.frame.id);
        let last = rendered.map(|(id, _)| id);
        let animated = rendered.is_some_and(|(_, animating)| animating);
        if (last != shown || latched.changed) && !latched.shows_rendered(last, animated) {
            over = renderer.render_cached_rgba(latched.frame).unwrap();
        }
        // Nothing about the frame is new since it was last compared.
        let same = last == shown && !latched.changed && !latched.animating && !animated;
        rendered = shown.map(|id| (id, latched.animating));
        let stats = renderer.tile_stats();
        if !same {
            whole = renderer.render_rgba(latched.frame).unwrap();
        }
        if step > 0 {
            counts.drawn += 1;
            counts.shifted += usize::from(stats.shifted > 0);
            counts.partial += usize::from(stats.reused + stats.shifted > 0);
        }
        render.mark_presented(step, tick.vsync, &tasks).unwrap();
        if over == whole {
            continue;
        }
        let [over, whole] = [&over, &whole].map(|rgba| rgba.as_chunks::<4>().0);
        // Where a soft edge moves to can round it the other way, more so in a
        // turned box or where one is over another.
        let apart = |i: usize| {
            let channels = over[i].iter().zip(whole[i]);
            channels.map(|(a, b)| a.abs_diff(b)).max().unwrap()
        };
        let wrong: Vec<_> = (0..over.len()).filter(|&i| apart(i) > 8).collect();
        if let Some(&first) = wrong.first() {
            let most = wrong.iter().map(|&i| apart(i)).max().unwrap();
            let [width, _] = device.map(|side| side as usize);
            return Err(format!(
                "scale {scale}, step {step} {steps:?}: {} pixels wrong by up to {most}, first at {:?}, {stats:?}",
                wrong.len(),
                [first % width, first / width],
            ));
        }
    }
    Ok(())
}
