// SPDX-License-Identifier: MIT
//! The scale glyph bitmaps are made at below a transform.

use std::{
    collections::{HashMap, HashSet},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

use vellium_assets::Pack;
use vellium_journal::{BatchDecoder, BatchWriter};
use vellium_layout::StaticDocument;
use vellium_types::{
    DocumentId, NodeId, Point, ScrollOffset, Size,
    engine::{DocumentEngine, FrameInput, ScrollSync},
    fragment::FragmentContent,
    journal::{AtomKind, Opcode},
    render::{
        FrameTick, GlyphKey, ResourceKey, ResourceMessage, ResourceUpdate, Viewport,
        resource_channel,
    },
};

use super::{BODY, Fixture, VIEWPORT, apply};

/// A document whose bitmaps are followed the way the renderer does, so that
/// every update shows that paint has just what it needs.
struct Page<'pack> {
    engine: StaticDocument<'pack>,
    journal: BatchDecoder,
    atoms: HashSet<u32>,
    updates: Receiver<ResourceMessage>,
    start: Instant,
    dpr: f64,
    held: HashMap<GlyphKey, usize>,
    /// The most bytes of scaled bitmaps held after an update.
    peak: usize,
}

impl<'pack> Page<'pack> {
    fn new(pack: &'pack Pack, dpr: f64) -> Self {
        let (send, updates) = resource_channel();
        let engine =
            StaticDocument::from_pack(pack, "https://app.test/".parse().unwrap(), send).unwrap();
        let mut page = Self {
            engine,
            journal: super::control_tests::decoder(pack),
            atoms: HashSet::new(),
            updates,
            start: Instant::now(),
            dpr,
            held: HashMap::new(),
            peak: 0,
        };
        page.show(0);
        page
    }

    /// Updates the layout `at` milliseconds and returns the bitmaps it made.
    fn show(&mut self, at: u64) -> HashSet<GlyphKey> {
        self.show_scrolled(at, &[])
    }

    fn show_scrolled(&mut self, at: u64, offsets: &[ScrollOffset]) -> HashSet<GlyphKey> {
        let now = self.start + Duration::from_millis(at);
        self.engine
            .update_layout(&FrameInput {
                tick: FrameTick {
                    sequence: at,
                    vsync: now,
                    present_at: now,
                    commit_deadline: now,
                    viewport: Viewport {
                        css: VIEWPORT,
                        device: [
                            (f64::from(VIEWPORT.width) * self.dpr) as u32,
                            (f64::from(VIEWPORT.height) * self.dpr) as u32,
                        ],
                        scale: self.dpr,
                        epoch: 1,
                    },
                },
                media: Default::default(),
                scroll: ScrollSync {
                    offsets,
                    ..Default::default()
                },
            })
            .unwrap();
        let mut made = HashSet::new();
        for message in self.updates.try_iter() {
            match message.update {
                ResourceUpdate::PutGlyph { key, bitmap, .. } => {
                    assert!(self.held.insert(key, bitmap.pixels.len()).is_none());
                    made.insert(key);
                }
                ResourceUpdate::Free {
                    key: ResourceKey::Glyph(key),
                } => {
                    assert!(self.held.remove(&key).is_some());
                }
                _ => {}
            }
        }
        let (tree, mirror) = self.engine.snapshot();
        let frame = vellium_paint::build_frame(tree, mirror, Default::default(), self.dpr).unwrap();
        for item in frame.display_list.iter() {
            if let vellium_paint::Primitive::GlyphRun(run) = &item.primitive {
                for (key, _) in run.glyphs.iter() {
                    assert!(self.held.contains_key(key), "paint misses {key:?}");
                }
            }
        }
        self.peak = self.peak.max(self.scaled_bytes());
        made
    }

    fn scaled_bytes(&self) -> usize {
        self.held
            .iter()
            .filter(|(key, _)| key.scale != GlyphKey::units(self.dpr))
            .map(|(_, bytes)| bytes)
            .sum()
    }

    fn style(&mut self, node: u32, property: &str, value: &str) {
        let atom = match property {
            "transform" => 1000,
            "will-change" => 1001,
            "display" => 1002,
            "perspective" => 1003,
            _ => unreachable!("a property without an atom"),
        };
        let mut writer = BatchWriter::new();
        if self.atoms.insert(atom) {
            let kind = AtomKind::CssProperty as u32;
            writer
                .record(Opcode::DefineAtom, 0, atom, property, kind)
                .unwrap();
        }
        writer
            .record(Opcode::SetStyle, 0, node, atom, value)
            .unwrap();
        apply(&mut self.engine, &mut self.journal, writer);
    }

    /// The scales of the text that `node` owns.
    fn scales(&self, node: u32) -> Vec<f32> {
        let mut scales = Vec::new();
        for fragment in self.engine.snapshot().0.nodes.values() {
            if fragment.owner == NodeId::from_raw(node)
                && let FragmentContent::Text(runs) = &fragment.content
            {
                scales.extend(runs.iter().map(|run| run.scale));
            }
        }
        scales.dedup();
        scales
    }
}

fn close(scales: &[f32], expected: f32) -> bool {
    !scales.is_empty() && scales.iter().all(|scale| (scale - expected).abs() < 0.001)
}

#[test]
fn text_is_made_at_the_scale_its_transforms_show_it_at() {
    // What a box does to itself, and what the box around it does.
    let cases = [
        ("", "", 1.0),
        ("transform: scale(2)", "", 2.0),
        ("transform: scale(0.5)", "", 0.5),
        ("scale: 3", "", 3.0),
        ("transform: matrix(1.5, 0, 0, 1.5, 7, 9)", "", 1.5),
        ("transform: rotate(30deg) scale(2)", "", 2.0),
        ("transform: scale(2, 1)", "", 2.0),
        ("transform: scale(8, 1)", "", 2.0),
        ("transform: translateZ(0) scale(2)", "", 2.0),
        ("transform: scale(2)", "transform: scale(1.5)", 3.0),
        ("transform: scale(2)", "transform: scale(0.5)", 1.0),
        ("position: absolute", "transform: scale(2)", 2.0),
        ("position: fixed", "transform: scale(2)", 2.0),
        ("position: relative", "transform: scale(2)", 2.0),
        // None of these scales, so the bitmaps stay as they are.
        ("transform: rotate(30deg)", "", 1.0),
        ("transform: skewX(20deg)", "", 1.0),
        ("transform: skewY(20deg)", "", 1.0),
        ("transform: translate(3.3px, 4.7px)", "", 1.0),
        ("transform: scaleX(-1)", "", 1.0),
        ("transform: rotateY(180deg)", "", 1.0),
        ("transform: scale(0)", "", 1.0),
        // Chromium keeps the natural size of such a box, or more.
        ("will-change: transform; transform: scale(0.5)", "", 1.0),
        ("will-change: transform; transform: scale(3)", "", 3.0),
    ];
    for dpr in [1.0, 1.5] {
        let mut fixture =
            Fixture::new("div { transform-origin: 0 0 } body { margin: 0; font: 16px monospace }");
        let nodes = cases.map(|(own, outer, _)| {
            let outer = fixture.element(BODY, "div", &[("style", outer)]);
            let node = fixture.element(outer, "div", &[("style", own)]);
            fixture.text(node, "Scaled")
        });
        let pack = fixture.pack();
        let page = Page::new(&pack, dpr);
        for ((own, outer, expected), text) in cases.into_iter().zip(nodes) {
            let scales = page.scales(text);
            assert!(close(&scales, expected), "{outer} / {own}: {scales:?}");
            if expected == 1.0 {
                assert_eq!(scales, [1.0], "{outer} / {own}");
            }
        }
        let units: HashSet<_> = page.held.keys().map(|key| key.scale).collect();
        let expected = [0.5, 1.0, 1.5, 2.0, 3.0].map(|scale| GlyphKey::units(scale * dpr));
        assert_eq!(units, expected.into());
    }
}

#[test]
fn a_zoom_makes_the_exact_size_in_every_frame() {
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let canvas = fixture.element(BODY, "div", &[("style", "transform: scale(0.5)")]);
    let texts: Vec<_> = (0..20)
        .map(|index| {
            let style = format!("position: absolute; transform: translate({index}px, 3px)");
            let card = fixture.element(canvas, "div", &[("style", &style)]);
            fixture.text(card, "zooming")
        })
        .collect();
    let still = fixture.element(BODY, "p", &[]);
    let still = fixture.text(still, "zooming");
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    // Whatever time a frame takes.
    let mut at = 0;
    for frame in 1..=60 {
        at += [16, 90, 150][frame % 3];
        let scale = 0.5 + 2.5 * frame as f32 / 60.0;
        page.style(canvas, "transform", &format!("scale({scale})"));
        page.show(at);
        for &text in &texts {
            assert!(close(&page.scales(text), scale), "at {scale}");
        }
        assert_eq!(page.scales(still), [1.0]);
        // Only this frame's size is held.
        let held: HashSet<_> = page.held.keys().map(|key| key.scale).collect();
        let units = [1.0, f64::from(scale)].map(GlyphKey::units);
        assert_eq!(held, units.into(), "at {scale}");
        // Nothing is left to do later.
        assert!(!page.engine.has_running_animations());
    }
    let generation = page.engine.snapshot().0.generation;
    assert!(page.show(at + 500).is_empty());
    assert_eq!(page.engine.snapshot().0.generation, generation);

    // Panning changes no scale.
    for frame in 0..5 {
        let pan = format!("translate({frame}px, 0) scale(3)");
        page.style(canvas, "transform", &pan);
        assert!(page.show(at + 1000 + frame * 16).is_empty());
    }
}

#[test]
fn text_far_from_the_screen_keeps_its_own_size_until_it_comes_near() {
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 16px monospace } div { transform-origin: 0 0 }
         .card { position: absolute } .port { height: 100px; overflow: hidden }",
    );
    let canvas = fixture.element(BODY, "div", &[("style", "transform: scale(2)")]);
    let height = VIEWPORT.height as u32;
    let cards = [0, 1, 2, 3].map(|index: u32| {
        let top = (index * height).saturating_sub(10);
        let style = format!("transform: translate(0, {top}px)");
        let card = fixture.element(canvas, "div", &[("class", "card"), ("style", &style)]);
        fixture.text(card, "card")
    });
    let port = fixture.element(BODY, "div", &[("class", "port")]);
    let scaled = fixture.element(port, "div", &[("style", "transform: scale(3)")]);
    let tall = format!("height: {}px", 4 * height);
    fixture.element(scaled, "div", &[("style", &tall)]);
    let scrolled = [0, 1, 2, 3].map(|index| {
        let style = format!("top: {}px", index * height);
        let card = fixture.element(scaled, "div", &[("class", "card"), ("style", &style)]);
        fixture.text(card, "scrolled")
    });
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    let scales = |page: &Page, texts: [u32; 4]| texts.map(|text| page.scales(text)[0]);
    // The second is just less than two screens down.
    assert_eq!(scales(&page, cards), [2.0, 2.0, 1.0, 1.0]);
    assert_eq!(scales(&page, scrolled), [3.0, 1.0, 1.0, 1.0]);

    let pan = format!("translate(0, -{}px) scale(2)", 4 * height);
    page.style(canvas, "transform", &pan);
    page.show(16);
    assert_eq!(scales(&page, cards), [1.0, 1.0, 2.0, 2.0]);

    // A scroll alone lays nothing out.
    let offset = ScrollOffset {
        owner: DocumentId::ROOT.node(NodeId::from_raw(port)),
        offset: Point {
            x: 0.0,
            y: 3.0 * VIEWPORT.height,
        },
        generation: 1,
    };
    let generation = page.engine.snapshot().0.generation;
    page.show_scrolled(32, &[offset]);
    assert_eq!(scales(&page, scrolled), [1.0, 3.0, 1.0, 1.0]);
    assert_ne!(page.engine.snapshot().0.generation, generation);
}

#[test]
fn text_far_down_a_long_document_gets_its_scale_on_the_screen() {
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 16px monospace } div { transform-origin: 0 0; height: 20px }",
    );
    let canvas = fixture.element(BODY, "div", &[("style", "transform: scale(2)")]);
    let rows: Vec<_> = (0..400)
        .map(|_| {
            let row = fixture.element(canvas, "div", &[]);
            fixture.text(row, "row")
        })
        .collect();
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    page.style(canvas, "transform", "translate(0, -8000px) scale(2)");
    page.show(16);
    // The screen starts with row 200.
    assert_eq!(page.scales(rows[0])[0], 1.0);
    let shown = (VIEWPORT.height / 40.0) as usize;
    for (index, &row) in rows.iter().enumerate().skip(200).take(shown) {
        assert_eq!(page.scales(row)[0], 2.0, "row {index}");
    }
}

#[test]
fn bitmaps_go_with_the_text_that_used_them() {
    let mut fixture =
        Fixture::new("div { transform-origin: 0 0 } body { margin: 0; font: 40px monospace }");
    let node = fixture.element(BODY, "div", &[("style", "transform: scale(10)")]);
    fixture.text(node, "Large");
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    assert!(page.scaled_bytes() > 0);
    page.style(node, "display", "none");
    page.show(16);
    assert_eq!(page.scaled_bytes(), 0);
}

#[test]
fn a_single_change_is_sharp_at_once_and_a_key_press_adds_one_glyph() {
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let node = fixture.element(BODY, "div", &[]);
    let text = fixture.text(node, "ab");
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    page.style(node, "transform", "scale(2)");
    assert!(!page.show(16).is_empty());
    assert_eq!(page.scales(text), [2.0]);
    assert!(!page.engine.has_running_animations());

    let mut writer = BatchWriter::new();
    writer.record(Opcode::SetText, 0, text, "abc", 0).unwrap();
    apply(&mut page.engine, &mut page.journal, writer);
    let made = page.show(500);
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(made.iter().all(|key| key.scale == 2048));
    assert_eq!(page.scales(text), [2.0]);

    // Without the transform the text is what it was, to the bit.
    page.style(node, "transform", "none");
    page.show(1000);
    assert_eq!(page.scales(text), [1.0]);
    assert!(page.held.keys().all(|key| key.scale == 1024));
}

#[test]
fn a_pan_makes_nothing_and_what_changes_after_it_gets_its_bitmaps() {
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let canvas = fixture.element(BODY, "div", &[("style", "transform: scale(2)")]);
    let cards = ["ab", "cd"].map(|value| {
        let card = fixture.element(canvas, "div", &[]);
        (card, fixture.text(card, value))
    });
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    let scaled = |made: &HashSet<GlyphKey>, scale: f64| {
        let units = GlyphKey::units(scale);
        made.iter().filter(|key| key.scale == units).count()
    };
    let mut at = 0;
    let mut pan = |page: &mut Page| {
        at += 16;
        let value = format!("translate({at}px, 0) scale(2)");
        page.style(canvas, "transform", &value);
        page.show(at)
    };
    assert!(pan(&mut page).is_empty());

    // `show` checks that paint has what it needs.
    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::SetText, 0, cards[0].1, "ax", 0)
        .unwrap();
    apply(&mut page.engine, &mut page.journal, writer);
    assert_eq!(scaled(&pan(&mut page), 2.0), 1);
    assert_eq!(
        page.held
            .keys()
            .filter(|key| key.scale == GlyphKey::units(2.0))
            .count(),
        4
    );
    assert!(pan(&mut page).is_empty());

    page.dpr = 1.5;
    assert_eq!(scaled(&pan(&mut page), 3.0), 4);
    assert!(pan(&mut page).is_empty());

    page.style(cards[1].0, "display", "none");
    pan(&mut page);
    assert_eq!(
        page.held
            .keys()
            .filter(|key| key.scale == GlyphKey::units(3.0))
            .count(),
        2
    );
}

#[test]
fn will_change_keeps_its_first_scale_and_an_animation_its_largest() {
    let mut fixture = Fixture::new(
        "div { transform-origin: 0 0 } body { margin: 0; font: 16px monospace }
         @keyframes grow { from { transform: scale(1) } to { transform: scale(3) } }
         .grow { animation: grow 1s linear }",
    );
    let hinted = fixture.element(
        BODY,
        "div",
        &[("style", "will-change: transform; transform: scale(1)")],
    );
    let hinted_text = fixture.text(hinted, "hinted");
    let animated = fixture.element(BODY, "div", &[("class", "grow")]);
    let animated_text = fixture.text(animated, "animated");
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    assert!(close(&page.scales(animated_text), 3.0));
    page.style(hinted, "transform", "scale(8)");
    for at in [100, 300, 900] {
        assert!(page.show(at).is_empty());
        assert_eq!(page.scales(hinted_text), [1.0]);
        assert!(close(&page.scales(animated_text), 3.0));
    }
    page.show(1100);
    assert_eq!(page.scales(animated_text), [1.0]);
    // Without the hint the box is drawn anew at its scale.
    page.style(hinted, "will-change", "auto");
    page.show(1200);
    assert!(close(&page.scales(hinted_text), 8.0));
}

#[test]
fn large_text_and_many_glyphs_stay_within_their_limits() {
    let mut fixture = Fixture::new(
        "div { transform-origin: 0 0 } body { margin: 0; font: 16px monospace } h1 { font-size: 200px }",
    );
    let node = fixture.element(BODY, "div", &[("style", "transform: scale(4)")]);
    let small = fixture.text(node, "small");
    let heading = fixture.element(node, "h1", &[]);
    let heading = fixture.text(heading, "h");
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    assert_eq!(page.scales(small), [4.0]);
    // 512 device pixels to the em is the most a transform asks for.
    assert_eq!(page.scales(heading), [2.56]);
    page.style(node, "transform", "scale(100)");
    page.show(500);
    assert_eq!(page.scales(small), [32.0]);

    let mut fixture =
        Fixture::new("div { transform-origin: 0 0 } body { margin: 0; font: 16px monospace }");
    let node = fixture.element(BODY, "div", &[]);
    let printable: String = ('!'..='~').collect();
    let texts = ["400", "700"].map(|weight| {
        [0.0, 0.25, 0.5, 0.75].map(|offset| {
            let style = format!("position: absolute; left: {offset}px; font-weight: {weight}");
            let line = fixture.element(node, "div", &[("style", &style)]);
            fixture.text(line, &printable)
        })
    });
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    page.style(node, "transform", "scale(30)");
    page.show(500);
    let size = Size {
        width: 0.0,
        height: 16.0 * page.scales(texts[0][0])[0],
    };
    assert!(size.height < 480.0, "the bitmaps were not limited");
    assert!(size.height >= 128.0, "limited to {size:?}");
    assert!(page.peak <= 32 * 1024 * 1024, "{} bytes", page.peak);
    // Room comes back with a scale that fits.
    page.style(node, "transform", "scale(6)");
    page.show(1000);
    assert!(close(&page.scales(texts[1][3]), 6.0));
}

#[test]
fn transforms_multiply_in_3d_until_a_flat_box() {
    const DEEP: &str = "transform-style: preserve-3d;";
    // The styles of the boxes around some text, from the outermost.
    let cases = [
        // The front and a side of a cube, turned to the viewer.
        (
            vec![
                format!("{DEEP} transform: translateZ(-100px) rotateY(-90deg)"),
                "transform: rotateY(90deg) translateZ(100px)".into(),
            ],
            1.0,
        ),
        // A carousel.
        (
            vec![
                format!("{DEEP} transform: rotateY(-75deg)"),
                "transform: rotateY(75deg) translateZ(100px) scale(2)".into(),
            ],
            2.0,
        ),
        (
            vec![
                format!("{DEEP} transform: rotateX(80deg)"),
                DEEP.into(),
                "transform: rotateX(-80deg)".into(),
            ],
            1.0,
        ),
        (
            vec!["transform: rotateY(90deg) rotateY(-90deg)".into()],
            1.0,
        ),
        // What a flat box turns away stays narrow.
        (
            vec![
                "transform: rotateY(75deg)".into(),
                "transform: rotateY(-75deg)".into(),
            ],
            0.134,
        ),
        (
            vec![
                format!("{DEEP} transform: rotateY(75deg)"),
                "transform: scale(1)".into(),
                "transform: rotateY(-75deg)".into(),
            ],
            0.134,
        ),
    ];
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let texts = cases.each_ref().map(|(styles, _)| {
        let inner = styles.iter().fold(BODY, |parent, style| {
            fixture.element(parent, "div", &[("style", style)])
        });
        fixture.text(inner, "Face")
    });
    let pack = fixture.pack();
    let page = Page::new(&pack, 1.0);
    for ((styles, expected), text) in cases.iter().zip(texts) {
        let scales = page.scales(text);
        assert!(close(&scales, *expected), "{styles:?}: {scales:?}");
    }
}

#[test]
fn text_below_a_perspective_is_made_at_a_whole_scale() {
    // The depth of a box in a perspective of 400px, and the scale at each dpr.
    let cases = [
        ("translateZ(-300px)", [1.0, 1.0]),
        ("translateZ(0)", [1.0, 1.0]),
        ("translateZ(100px)", [1.0, 4.0 / 3.0]),
        ("translateZ(200px)", [2.0, 2.0]),
        ("translateZ(250px)", [3.0, 8.0 / 3.0]),
        // No depth, so nothing that the perspective changes.
        ("scale(1.4)", [1.4, 1.4]),
    ];
    for (index, dpr) in [1.0, 1.5].into_iter().enumerate() {
        let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
        let scene = fixture.element(BODY, "div", &[("style", "perspective: 400px")]);
        let texts = cases.map(|(transform, _)| {
            let style = format!("transform: {transform}; transform-origin: 0 0");
            let card = fixture.element(scene, "div", &[("style", &style)]);
            fixture.text(card, "Near")
        });
        let pack = fixture.pack();
        let mut page = Page::new(&pack, dpr);
        for ((transform, expected), text) in cases.iter().zip(texts) {
            let scales = page.scales(text);
            assert!(
                close(&scales, expected[index]),
                "{transform} at {dpr}: {scales:?}"
            );
        }
        page.style(scene, "perspective", "none");
        page.show(1000);
        assert_eq!(page.scales(texts[3]), [1.0]);
        page.style(scene, "perspective", "400px");
        page.show(2000);
        assert!(close(&page.scales(texts[3]), 2.0));
    }
}

#[test]
fn a_box_that_loses_its_transform_box_rescales_what_is_below() {
    // Transforms apply to neither.
    for display in ["contents", "inline"] {
        let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
        let outer = "transform: scale(0.25); transform-style: preserve-3d";
        let outer = fixture.element(BODY, "div", &[("style", outer)]);
        let own = fixture.text(outer, "Text");
        let inner = fixture.element(outer, "div", &[("style", "transform: translate(5px, 5px)")]);
        let text = fixture.text(inner, "Text");
        let deep = fixture.element(outer, "div", &[("style", "transform-style: preserve-3d")]);
        let deep = fixture.text(deep, "Text");
        let plain = fixture.element(outer, "div", &[]);
        let plain = fixture.text(plain, "Text");
        let pack = fixture.pack();
        let mut page = Page::new(&pack, 1.0);
        assert!(close(&page.scales(text), 0.25));
        page.style(outer, "display", display);
        page.show(1000);
        for text in [own, text, deep, plain] {
            assert_eq!(page.scales(text), [1.0], "{display}");
        }
    }
}

#[test]
fn large_text_made_smaller_stays_within_the_limit() {
    let mut fixture =
        Fixture::new("div { transform-origin: 0 0 } body { margin: 0; font: 480px monospace }");
    let node = fixture.element(BODY, "div", &[]);
    let printable: String = ('!'..='~').collect();
    for face in ["400 1em monospace", "700 1em monospace", "400 1em serif"] {
        for offset in [0.0, 0.25, 0.5, 0.75] {
            let style = format!("margin-left: {offset}px; font: {face}");
            let line = fixture.element(node, "div", &[("style", &style)]);
            fixture.text(line, &printable);
        }
    }
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    for step in 1..=8 {
        page.style(
            node,
            "transform",
            &format!("scale({})", 0.95 - 0.01 * step as f32),
        );
        page.show(step * 1000);
    }
    assert!(page.peak <= 32 * 1024 * 1024, "{} bytes", page.peak);
}

/// Transforms do not apply to an inline box, and so not to one that CSS
/// generates either.
#[test]
fn a_generated_inline_box_is_drawn_without_its_transform() {
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 16px monospace }
         p::before, p::after { content: 'made'; transform: scale(2) }
         .block::before, .block::after { display: inline-block }",
    );
    for class in ["", "block"] {
        let node = fixture.element(BODY, "p", &[("class", class)]);
        fixture.text(node, "text");
    }
    let pack = fixture.pack();
    let page = Page::new(&pack, 1.0);
    let (tree, mirror) = page.engine.snapshot();
    let frame = vellium_paint::build_frame(tree, mirror, Default::default(), 1.0).unwrap();
    let matrices = vellium_paint::world_transforms(&frame.property_trees);
    let mut shown = Vec::new();
    for item in frame.display_list.iter() {
        if let vellium_paint::Primitive::GlyphRun(run) = &item.primitive {
            let scale = matrices[item.properties.transform.0 as usize][0][0];
            assert_eq!(run.glyphs[0].0.scale, GlyphKey::units(f64::from(scale)));
            shown.push(scale);
        }
    }
    shown.sort_by(f32::total_cmp);
    assert_eq!(shown, [1.0, 1.0, 1.0, 1.0, 2.0, 2.0]);
}

/// The sizes from the largest bitmap on, which a transform does not change.
#[test]
fn text_too_large_for_bitmaps_is_filled_by_its_outlines() {
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let sizes = [1000, 1025, 9000, 1000000].map(|size| {
        let style = format!("font-size: {size}px; line-height: 20px; white-space: pre");
        fixture.element(BODY, "div", &[("style", &style)])
    });
    let texts = sizes.map(|node| fixture.text(node, "Ag g"));
    let outer = fixture.element(BODY, "div", &[("style", "transform: scale(0.3)")]);
    let style = "font-size: 1500px; -webkit-text-stroke: 1px";
    let scaled = fixture.element(outer, "div", &[("style", style)]);
    let scaled = fixture.text(scaled, "Ag g");
    let pack = fixture.pack();
    for dpr in [1.0, 2.0] {
        let page = Page::new(&pack, dpr);
        let tree = page.engine.snapshot().0;
        let runs = |node: u32| -> Vec<_> {
            let texts = tree.nodes.values().filter_map(|fragment| {
                let own = fragment.owner == vellium_types::NodeId::from_raw(node);
                match &fragment.content {
                    FragmentContent::Text(runs) if own => Some(runs.iter()),
                    _ => None,
                }
            });
            texts.flatten().collect()
        };
        for (text, large) in texts.into_iter().zip([dpr == 2.0, true, true, true]) {
            let runs = runs(text);
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].filled, large);
            let outlines = runs[0].outlines.as_deref().unwrap_or_default();
            // The space has nothing to fill.
            let empty: Vec<_> = outlines.iter().map(|outline| outline.is_empty()).collect();
            let expected: &[_] = if large {
                &[false, false, true, false]
            } else {
                &[]
            };
            assert_eq!(empty, expected);
        }
        assert!(runs(scaled)[0].filled);
        // Only the first text has bitmaps, and none is larger than it.
        let fonts: HashSet<_> = page.held.keys().map(|key| key.font).collect();
        assert_eq!(fonts.len(), usize::from(dpr == 1.0));
    }
}
