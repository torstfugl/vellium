// SPDX-License-Identifier: MIT
//! Random pages of text in many styles and scripts, to compare what two ways
//! of laying text out give.
use std::{
    fmt::Write as _,
    hash::{DefaultHasher, Hash, Hasher},
};

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Size,
    engine::{DocumentEngine, FrameInput},
    fragment::FragmentContent,
    render::{ResourceMessage, ResourceUpdate, resource_channel},
};

use super::{
    BODY, Fixture, editor::Edits, incremental::Random, inline_tests::SANS, query_tests::input,
};

const CSS: &str = "
    @font-face { font-family: Web; src: url(/sans.woff2) }
    @font-face { font-family: Web; src: url(/sans.woff2); font-weight: 700;
        unicode-range: U+20-5F, U+400-4FF }
    body { margin: 0; font: 15px/1.5 sans-serif; overflow-wrap: break-word }
    div { margin: 3px 0 }
    b { font-weight: 700 } i { font-style: italic } code { font: 13px monospace }
    .pad { padding: 0 4px; border: 1px solid } .big { font-size: 1.4em }
    .web { font-family: Web, serif } .tight { letter-spacing: -.3px }
    .wide { letter-spacing: 1.5px; word-spacing: 3px } .up { text-transform: uppercase }
    .cap { text-transform: capitalize } .sup { vertical-align: super; font-size: .7em }
    .top { vertical-align: top } .mid { vertical-align: middle; line-height: 30px }
    .atom { display: inline-block; padding: 1px 3px; max-width: 90px }
    .moved { position: relative; top: 2px; left: 2% } .out { position: absolute }
    .tabs { white-space: pre; font-variant-ligatures: none }
    .lined { text-decoration: underline wavy } .isolate { unicode-bidi: isolate; direction: rtl }
    .solid { white-space: nowrap } .features { font-feature-settings: 'tnum', 'kern' 0 }
    .dot { overflow: hidden; white-space: nowrap; text-overflow: ellipsis }
    .mark::before { content: '\\2022  ' } .none { display: none }
    .row { display: flex; gap: 6px } .row > * { flex: 1 1 auto }
    .fit { width: fit-content } .grid { display: grid; grid-template-columns: auto 1fr }";
const BLOCKS: [&str; 28] = [
    "",
    "white-space: pre-wrap",
    "white-space: break-spaces",
    "white-space: pre-line",
    "white-space: pre",
    "direction: rtl",
    "unicode-bidi: plaintext; text-align: end",
    "text-align: justify",
    "text-align: justify; text-align-last: center",
    "text-align: center; line-height: normal",
    "text-align: right; width: 60%",
    "text-indent: 2em",
    "text-indent: 1em hanging each-line; white-space: pre-line",
    "word-break: break-all",
    "word-break: keep-all",
    "word-break: break-word; width: 90px",
    "line-break: anywhere",
    "line-break: loose; font: 17px/1.2 serif",
    "overflow-wrap: anywhere; width: 40px",
    "overflow-wrap: normal; width: 70px",
    "width: min-content",
    "hyphens: auto; width: 90px",
    "hyphens: auto; width: min-content",
    "hyphens: auto; text-align: justify; width: 50%",
    "hyphens: auto; text-wrap: balance",
    "width: max-content",
    "float: left; padding: 3px 5%",
    "font: italic 300 12.5px/1.65 Inter; letter-spacing: .01em",
];
const CLASSES: [&str; 22] = [
    "",
    "pad",
    "big",
    "web",
    "tight",
    "wide",
    "up",
    "cap",
    "sup",
    "top",
    "mid",
    "atom",
    "moved",
    "out",
    "tabs",
    "lined",
    "isolate",
    "solid",
    "features",
    "pad moved",
    "mark",
    "none",
];
const WORDS: [&str; 44] = [
    "layout",
    "To",
    "AVA",
    "office",
    "a",
    "in",
    "fjord",
    "waffle",
    "token",
    "matrix",
    "WAVE.",
    "(gradient)",
    "e\u{301}te\u{301}",
    "naïve",
    "hyphen-ated",
    "soft\u{ad}hyphen",
    "x\u{200b}y",
    "no\u{a0}break",
    "1,234.50",
    "https://example.org/a/b?c=d",
    "supercalifragilistic",
    "–",
    "…",
    "“quoted”",
    "漢字",
    "かな漢字",
    "한국어",
    "，標點。",
    "العربية",
    "لا",
    "שלום",
    "ไทย",
    "हिन्दी",
    "Ελλάδα",
    "Русский",
    "👩‍👩‍👧",
    "🇳🇴",
    "❤️",
    "☃",
    "\u{202b}ab\u{202c}",
    "∑",
    "\t",
    "\n",
    "  ",
];
const LANGUAGES: [&str; 6] = ["en", "ja", "ar", "tr", "zh-Hant", "nb"];

fn words(random: &mut Random, most: usize) -> String {
    let mut text = String::new();
    // Most text is plain.
    let all = if random.below(3) == 0 {
        WORDS.len()
    } else {
        12
    };
    for _ in 0..random.below(most + 1) {
        text.push_str(WORDS[random.below(all)]);
        if random.below(9) != 0 {
            text.push(' ');
        }
    }
    text
}

fn inline(random: &mut Random, edits: &mut Edits, parent: u32, depth: usize) {
    for _ in 0..random.below(5) + 1 {
        if depth > 2 || random.below(2) == 0 {
            let text = words(random, 12);
            edits.text(parent, &text);
        } else if random.below(14) == 0 {
            edits.element(parent, "br", &[]);
        } else {
            let tag = random.pick(&["span", "b", "i", "code", "span"]);
            let class = random.pick(&CLASSES);
            let mut attributes = Vec::new();
            if !class.is_empty() {
                attributes.push(("class", class));
            }
            if random.below(12) == 0 {
                attributes.push(("lang", random.pick(&LANGUAGES)));
            }
            let node = edits.element(parent, tag, &attributes);
            inline(random, edits, node, depth + 1);
        }
    }
}

fn block(random: &mut Random, edits: &mut Edits, parent: u32) -> u32 {
    if random.below(10) == 0 {
        let class = random.pick(&["row", "fit", "grid", "dot", "none"]);
        let around = edits.element(parent, "div", &[("class", class)]);
        for _ in 0..random.below(3) + 1 {
            block(random, edits, around);
        }
        return around;
    }
    let style = if random.below(3) == 0 {
        random.pick(&BLOCKS)
    } else {
        ""
    };
    let mut attributes = vec![("style", style)];
    if style.starts_with("hyphens") || random.below(12) == 0 {
        attributes.push(("lang", random.pick(&LANGUAGES)));
    }
    let node = edits.element(parent, "div", &attributes);
    inline(random, edits, node, 0);
    node
}

/// One way to lay out the pages.
struct Way<'a> {
    engine: StaticDocument<'a>,
    updates: std::sync::mpsc::Receiver<ResourceMessage>,
}

impl Way<'_> {
    /// All fragments, and the resources that the update sent.
    fn describe(&mut self, frame: &FrameInput<'_>) -> String {
        self.engine.update_layout(frame).unwrap();
        let mut out = String::new();
        let tree = self.engine.snapshot().0;
        let mut fragments: Vec<_> = tree.nodes.values().collect();
        fragments.sort_unstable_by_key(|fragment| fragment.id.0);
        for fragment in fragments {
            writeln!(out, "{fragment:?}").unwrap();
        }
        let sent = self.updates.try_iter();
        let mut sent: Vec<_> = sent
            .map(|ResourceMessage { update, .. }| {
                let mut hash = DefaultHasher::new();
                match update {
                    ResourceUpdate::PutGlyph {
                        key,
                        bitmap,
                        bearing,
                        enlarged,
                    } => {
                        let place = (bearing, enlarged.to_bits());
                        (key, bitmap.size, bitmap.pixels, place).hash(&mut hash);
                    }
                    update => format!("{update:?}").hash(&mut hash),
                }
                hash.finish()
            })
            .collect();
        sent.sort_unstable();
        writeln!(out, "{sent:?}").unwrap();
        out
    }
}

enum Threads {
    Usual,
    One,
    AsOnLongPages,
}

/// Lays out one random page in each way, and again after each of its edits.
fn run(
    seed: u64,
    pack: &vellium_assets::Pack,
    ways: &[Threads],
    mut check: impl FnMut(Vec<String>, &str),
) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut ways: Vec<_> = ways
        .iter()
        .map(|threads| {
            let (send, updates) = resource_channel();
            let url = "https://app.test/index.html".parse().unwrap();
            let engine = StaticDocument::from_pack(pack, url, send).unwrap();
            let engine = match threads {
                Threads::Usual => engine,
                Threads::One => engine.with_text_threads(false),
                Threads::AsOnLongPages => engine.with_text_parts(150),
            };
            Way { engine, updates }
        })
        .collect();
    let mut edits = Edits::new();
    let mut frame = input();
    frame.tick.viewport.scale = random.pick(&[1.0, 1.25, 1.5]);
    let mut blocks = Vec::new();
    for _ in 0..random.below(30) + 1 {
        blocks.push(block(&mut random, &mut edits, BODY));
    }
    for step in 0..6 {
        if step > 0 {
            match random.below(6) {
                0 => {
                    let width = [640.0, 300.0, 411.5, 97.0][random.below(4)];
                    frame.tick.viewport.css = Size {
                        width,
                        height: 480.0,
                    };
                }
                1 if !edits.texts.is_empty() => {
                    let mut texts: Vec<_> = edits.texts.keys().copied().collect();
                    texts.sort_unstable();
                    let text = random.pick(&texts);
                    let value = words(&mut random, 14);
                    edits.set_text(text, &value);
                }
                2 => {
                    let node = random.pick(&blocks);
                    let style = random.pick(&BLOCKS);
                    edits.attribute(node, "style", style);
                }
                _ => {
                    for _ in 0..random.below(20) + 1 {
                        blocks.push(block(&mut random, &mut edits, BODY));
                    }
                }
            }
        }
        let mut engines: Vec<_> = ways.iter_mut().map(|way| &mut way.engine).collect();
        edits.flush(&mut engines);
        let pages = ways.iter_mut().map(|way| way.describe(&frame)).collect();
        check(pages, &format!("seed {seed}, step {step}"));
    }
}

fn pack() -> vellium_assets::Pack {
    Fixture::new(CSS).pack_with_assets(&[("/sans.woff2", 5, SANS)])
}

/// Shaping on several threads gives what one thread gives.
#[test]
fn threads_shape_text_as_one_does() {
    let pack = pack();
    for seed in super::incremental::seeds("0..6") {
        let ways = [Threads::One, Threads::Usual, Threads::AsOnLongPages];
        run(seed, &pack, &ways, |pages, place| {
            let [one, others @ ..] = &pages[..] else {
                unreachable!()
            };
            for other in others {
                let mut lines = one.lines().zip(other.lines());
                let differs = lines.find(|(a, b)| a != b);
                assert!(differs.is_none(), "{place}: {differs:#?}");
                assert_eq!(one.len(), other.len(), "{place}");
            }
        });
    }
}

/// Two paragraphs with the same text in one block share a layout, but each is of
/// another node. A line below all of them has the last one listed first.
#[test]
fn paragraphs_with_the_same_text_keep_their_own_nodes() {
    let pack = pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let page = edits.element(BODY, "div", &[]);
    let mut texts = Vec::new();
    for index in 0..100 {
        let block = edits.element(page, "div", &[]);
        let text = format!("the same text again in the block with the number {index}");
        // The first line of a block can be another than those after it.
        for _ in 0..3 {
            texts.push(NodeId::from_raw(edits.text(block, &text)));
            edits.element(block, "div", &[]);
        }
    }
    for style in ["", "text-decoration: underline"] {
        edits.attribute(page, "style", style);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let fragments = engine.snapshot().0.nodes.values();
        let mut shown: Vec<_> = fragments
            .filter_map(|fragment| match &fragment.content {
                FragmentContent::Text(runs) => Some((
                    fragment.owner,
                    runs[0].source_ranges.nodes().next().unwrap(),
                )),
                _ => None,
            })
            .collect();
        shown.sort_unstable();
        assert!(shown.into_iter().eq(texts.iter().map(|&text| (text, text))));
    }
}

/// Writes a digest of every page to the file `VELLIUM_TEXT_DIGESTS`, to
/// compare two builds. `VELLIUM_LAYOUT_SEEDS` says which pages.
#[test]
#[ignore = "writes digests to compare two builds"]
fn digests_of_text_pages() {
    let path = std::env::var("VELLIUM_TEXT_DIGESTS").expect("VELLIUM_TEXT_DIGESTS");
    let pack = pack();
    let mut lines = String::new();
    for seed in super::incremental::seeds("0..200") {
        let mut hash = DefaultHasher::new();
        run(seed, &pack, &[Threads::Usual], |pages, _| {
            pages.hash(&mut hash)
        });
        writeln!(lines, "{seed} {:016x}", hash.finish()).unwrap();
    }
    std::fs::write(path, lines).unwrap();
}
