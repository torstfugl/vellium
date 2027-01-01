// SPDX-License-Identifier: MIT
//! Plain text is measured without making its lines. A box that takes no room keeps a
//! paragraph from that, and the two have to be as large as each other.
//!
//! `VELLIUM_MEASURE_SEEDS=100..2000` runs other seeds than the usual few.
use super::{BODY, Fixture, find, incremental::Random, layout};

const CSS: &str = "
    body { margin: 0; font: 15px/1.3 'Liberation Sans' } section { width: 210px; display: flow-root }
    .inline { display: inline-block } .float { float: right } .flex { display: inline-flex }
    .grid { display: inline-grid } .least { width: min-content } .most { width: max-content }
    .fit { width: fit-content } .cell { display: table-cell } i { position: absolute }";
const KINDS: [&str; 9] = [
    "inline", "float", "flex", "grid", "least", "most", "fit", "cell", "",
];
const STYLES: [&str; 22] = [
    "white-space: pre",
    "white-space: pre-wrap",
    "white-space: pre-line",
    "white-space: nowrap",
    "white-space: break-spaces",
    "word-break: break-all",
    "word-break: break-word",
    "word-break: keep-all",
    "overflow-wrap: anywhere",
    "line-break: anywhere",
    "letter-spacing: 3px",
    "word-spacing: -2px",
    "text-indent: 30px",
    "text-indent: -12px",
    "text-align: justify",
    "text-wrap: balance",
    "direction: rtl",
    "font: bold 22px 'Liberation Mono'",
    "line-height: normal",
    "tab-size: 3",
    "text-transform: uppercase",
    "padding: 0 5%",
];
const WORDS: [&str; 16] = [
    "amber",
    "a",
    "basin-cedar",
    "delta/ember",
    "\n",
    "\t",
    "  ",
    "\u{a0}",
    "\u{ad}",
    "\u{200b}",
    "fjord",
    "漢字かな",
    "שלום",
    "عربي",
    "hippopotamus",
    "1,000.50",
];

#[test]
fn plain_text_is_as_large_as_text_around_a_box() {
    let seeds = std::env::var("VELLIUM_MEASURE_SEEDS").unwrap_or_else(|_| "0..40".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed);
        let mut fixture = Fixture::new(CSS);
        let pairs: Vec<_> = (0..30)
            .map(|_| {
                let kind = random.pick(&KINDS);
                let style: Vec<_> = (0..random.below(4)).map(|_| random.pick(&STYLES)).collect();
                let style = style.join("; ");
                let parts = (0..1 + random.below(7)).map(|_| {
                    let space = random.pick(&["", " ", " "]);
                    random.pick(&WORDS).to_owned() + space
                });
                let mut text: String = parts.collect();
                if text.trim_matches([' ', '\n', '\t']).is_empty() {
                    // Nothing is left of it without the box.
                    text = "amber".into();
                }
                let boxes = [false, true].map(|has_box| {
                    let section = fixture.element(BODY, "section", &[]);
                    let attributes = [("class", kind), ("style", &*style)];
                    let outer = fixture.element(section, "div", &attributes);
                    let inner = fixture.element(outer, "div", &[]);
                    if has_box {
                        fixture.element(inner, "i", &[]);
                    }
                    let text = fixture.text(inner, &text);
                    [section, outer, inner, text]
                });
                (boxes, format!("seed {seed} .{kind} {{ {style} }} {text:?}"))
            })
            .collect();
        let tree = layout(&fixture.pack());
        for (boxes, what) in pairs {
            let [plain, other] = boxes.map(|nodes| {
                nodes[..3]
                    .iter()
                    .map(|&node| find(&tree, node).border_box.size)
                    .collect::<Vec<_>>()
            });
            assert_eq!(plain, other, "{what}");
        }
    }
}
