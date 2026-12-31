// SPDX-License-Identifier: MIT
//! The values of masks, and what a change to one makes again.

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query, QueryValue},
    fragment::MaskCompose,
    render::resource_channel,
};

use super::{
    BODY, Fixture, accessibility::engine, editor::Edits, incremental::dump, query_tests::input,
};

fn id(raw: u32) -> NodeId {
    NodeId::from_raw(raw)
}

/// What Chromium's getComputedStyle reports for the same declarations.
const COMPUTED: [(&str, &str, &str); 20] = [
    (
        "mask: linear-gradient(#000, transparent)",
        "mask",
        "linear-gradient(rgb(0, 0, 0), rgba(0, 0, 0, 0))",
    ),
    ("mask: none", "mask", "none"),
    (
        "mask: url(data:,a) center / cover no-repeat",
        "mask",
        "url(\"data:,a\") 50% 50% / cover no-repeat",
    ),
    (
        "mask: url(data:,a) padding-box content-box",
        "mask",
        "url(\"data:,a\") padding-box content-box",
    ),
    (
        "mask: url(data:,a) padding-box",
        "mask",
        "url(\"data:,a\") padding-box",
    ),
    (
        "mask: url(data:,a) no-clip",
        "mask",
        "url(\"data:,a\") no-clip",
    ),
    (
        "mask: url(data:,a) luminance intersect",
        "mask",
        "url(\"data:,a\") intersect luminance",
    ),
    ("mask: add", "mask", "none"),
    ("mask-composite: source-in", "mask-composite", "add"),
    (
        "-webkit-mask-composite: source-in",
        "mask-composite",
        "source-in",
    ),
    ("-webkit-mask-composite: XOR", "mask-composite", "xor"),
    ("-webkit-mask-composite: exclude", "mask-composite", "add"),
    ("mask-clip: text", "mask-clip", "border-box"),
    ("-webkit-mask-clip: text", "mask-clip", "text"),
    ("-webkit-mask-clip: padding", "mask-clip", "padding-box"),
    ("mask-clip: padding", "mask-clip", "border-box"),
    ("mask-clip: fill-box", "mask-clip", "fill-box"),
    ("-webkit-mask-origin: content", "mask-origin", "content-box"),
    (
        "-webkit-mask-repeat: round space",
        "mask-repeat",
        "round space",
    ),
    ("-webkit-mask-size: 10px", "mask-size", "10px auto"),
];

#[test]
fn masks_compute_as_in_chromium() {
    let mut fixture = Fixture::new("");
    let nodes = COMPUTED.map(|(style, ..)| fixture.element(BODY, "div", &[("style", style)]));
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    for (node, (style, property, expected)) in nodes.into_iter().zip(COMPUTED) {
        let query = Query::ComputedStyle {
            node: id(node),
            pseudo: None,
            property,
        };
        let value = engine.query(&input(), query).unwrap();
        assert_eq!(value, QueryValue::String(expected.into()), "{style}");
    }
    let supports = |text: &str| engine.css_supports(&text.encode_utf16().collect::<Vec<_>>());
    assert!(supports("(mask-image: linear-gradient(#000, #0000))"));
    assert!(supports("(-webkit-mask-composite: xor)"));
    assert!(!supports("(mask-composite: xor)"));
    // Elements of the page are drawn as masks.
    assert!(supports("(mask: url(#shape) center)"));
}

fn composes(style: &str) -> Option<Vec<(MaskCompose, bool)>> {
    let mut fixture = Fixture::new("div { width: 50px; height: 50px }");
    let node = fixture.element(BODY, "div", &[("style", style)]);
    let pack = fixture.pack();
    let mut engine = engine(&pack);
    engine.update_layout(&input()).unwrap();
    let (tree, _) = engine.snapshot();
    let mut nodes = tree.nodes.values();
    let fragment = nodes.find(|fragment| fragment.owner == id(node)).unwrap();
    let mask = fragment.style.properties.mask.as_ref()?;
    let layer = |layer: &vellium_types::fragment::MaskLayer| (layer.compose, layer.image.is_some());
    Some(mask.iter().map(layer).collect())
}

#[test]
fn a_layer_without_an_image_does_not_count() {
    use MaskCompose::{Cut, In, Over, Xor};
    const FADE: &str = "linear-gradient(#000, #0000)";
    assert_eq!(composes("mask: none, none"), None);
    // The lowest layer has nothing to go together with.
    assert_eq!(
        composes(&format!("mask: {FADE} intersect")),
        Some(vec![(Over, true)])
    );
    assert_eq!(
        composes(&format!(
            "mask: {FADE} exclude, none, {FADE} intersect, {FADE}"
        )),
        Some(vec![(Over, true), (In, true), (Xor, true)])
    );
    // Nothing is left of an element whose image is not there.
    assert_eq!(composes("mask: url(missing.png)"), Some(vec![]));
    assert_eq!(composes(&format!("mask: {FADE} 0 0 / 0 0")), Some(vec![]));
    assert_eq!(
        composes(&format!("mask: url(missing.png) intersect, {FADE}")),
        Some(vec![(Over, true)])
    );
    // Neither is anything left of one whose mask element is not there.
    assert_eq!(composes("mask: url(#shape)"), Some(vec![]));
    assert_eq!(
        composes(&format!("mask: url(#shape), {FADE}")),
        Some(vec![(Over, true)])
    );
    assert_eq!(
        composes(&format!(
            "-webkit-mask: {FADE}, {FADE}; -webkit-mask-composite: copy"
        )),
        Some(vec![(Over, true), (Cut, false), (Over, true)])
    );
}

/// A script that follows the scroll offset sets the ends of a fade.
#[test]
fn another_place_or_gradient_of_a_mask_makes_no_box_again() {
    let css = ".list { mask: linear-gradient(#0000, #000 var(--top), #000) var(--at, 0 0) }";
    let pack = Fixture::new(css).pack();
    let mut updated = engine(&pack);
    let mut reference = engine(&pack).with_full_layout(true);
    let mut edits = Edits::new();
    let list = edits.element(BODY, "div", &[("class", "list"), ("style", "--top: 0px")]);
    for row in 0..200 {
        let row = edits.element(list, "p", &[("title", &row.to_string())]);
        edits.text(row, "a row");
    }
    edits.flush(&mut [&mut updated, &mut reference]);
    updated.update_layout(&input()).unwrap();
    let mut last = dump(updated.snapshot().0);
    for style in ["--top: 20px", "--top: 30px; --at: 0 4px", "--top: 0px"] {
        edits.attribute(list, "style", style);
        edits.flush(&mut [&mut updated, &mut reference]);
        updated.update_layout(&input()).unwrap();
        let counts = updated.layout_counts();
        assert_eq!(counts.layouts_recomputed, 0, "{style}: {counts}");
        assert_eq!(counts.paragraphs_shaped, 0, "{style}: {counts}");
        reference.update_layout(&input()).unwrap();
        let shown = dump(updated.snapshot().0);
        assert_eq!(shown, dump(reference.snapshot().0));
        assert_ne!(shown, last, "{style}");
        last = shown;
    }
}
