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
    NodeId, Size,
    engine::{DocumentEngine, FrameInput},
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
                scroll: Default::default(),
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
        let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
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
fn a_zoom_makes_few_sizes_and_the_exact_one_when_it_rests() {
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
    assert!(close(&page.scales(texts[0]), 0.5));
    assert!(!page.engine.has_running_animations());

    let frames = 120;
    let mut sizes = HashSet::new();
    for frame in 1..=frames {
        let scale = 0.5 + 2.5 * frame as f32 / frames as f32;
        page.style(canvas, "transform", &format!("scale({scale})"));
        let made = page.show(frame * 16);
        sizes.extend(made.iter().map(|key| key.scale));
        let [drawn] = page.scales(texts[7])[..] else {
            panic!("expected one scale");
        };
        // Never enlarged visibly, nor shrunk so far that texels are skipped.
        assert!(
            (0.9..=2.25).contains(&(drawn / scale)),
            "{drawn} at {scale}"
        );
        assert_eq!(page.scales(still), [1.0]);
    }
    assert!(sizes.len() <= 5, "{sizes:?}");
    assert!(page.engine.has_running_animations(), "it asks for a frame");

    // Nothing changes until the zoom has rested, and then only once.
    let end = frames * 16;
    assert!(page.show(end + 50).is_empty());
    let generation = page.engine.snapshot().0.generation;
    let made = page.show(end + 100);
    assert!(made.iter().all(|key| key.scale == GlyphKey::units(3.0)));
    assert_ne!(page.engine.snapshot().0.generation, generation);
    for &text in &texts {
        assert!(close(&page.scales(text), 3.0));
    }
    let held: HashSet<_> = page.held.keys().map(|key| key.scale).collect();
    assert_eq!(held, [GlyphKey::units(1.0), GlyphKey::units(3.0)].into());
    assert!(!page.engine.has_running_animations());
    assert!(page.show(end + 500).is_empty());

    // Panning changes no scale.
    for frame in 0..5 {
        page.style(
            canvas,
            "transform",
            &format!("translate({frame}px, 0) scale(3)"),
        );
        assert!(page.show(end + 1000 + frame * 16).is_empty());
        assert!(!page.engine.has_running_animations());
    }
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
fn will_change_keeps_its_first_scale_and_an_animation_its_largest() {
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 16px monospace }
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
    let mut fixture =
        Fixture::new("body { margin: 0; font: 16px monospace } h1 { font-size: 200px }");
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

    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let node = fixture.element(BODY, "div", &[]);
    let printable: String = ('!'..='~').collect();
    let texts = ["400", "700"].map(|weight| {
        [0.0, 0.25, 0.5, 0.75].map(|offset| {
            let style = format!("margin-left: {offset}px; font-weight: {weight}");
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
fn a_box_that_loses_its_transform_box_rescales_what_is_below() {
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let outer = fixture.element(BODY, "div", &[("style", "transform: scale(0.25)")]);
    let inner = fixture.element(outer, "div", &[("style", "transform: translate(5px, 5px)")]);
    let text = fixture.text(inner, "Text");
    let pack = fixture.pack();
    let mut page = Page::new(&pack, 1.0);
    let mut writer = BatchWriter::new();
    let kind = AtomKind::CssProperty as u32;
    writer
        .record(Opcode::DefineAtom, 0, 1100, "display", kind)
        .unwrap();
    writer
        .record(Opcode::SetStyle, 0, outer, 1100, "contents")
        .unwrap();
    apply(&mut page.engine, &mut page.journal, writer);
    page.show(1000);
    page.show(2000);
    assert!(close(&page.scales(text), 1.0));
}
