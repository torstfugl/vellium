// SPDX-License-Identifier: MIT

use std::time::Instant;

use vellium_layout::StaticDocument;
use vellium_types::{
    engine::{DocumentEngine, FrameInput, Query},
    fragment::{DecorationKind, Fragment, FragmentContent, PaintColor},
    render::{FrameTick, Viewport, resource_channel},
};

use super::{BODY, Fixture, NodeId, VIEWPORT};

const RED: PaintColor = PaintColor::srgb(1., 0., 0., 1.);
const LIME: PaintColor = PaintColor::srgb(0., 1., 0., 1.);
const BLUE: PaintColor = PaintColor::srgb(0., 0., 1., 1.);

/// Paints `ranges` over the text "spelling" and returns its fragments, with
/// the document's other fragments left out.
fn painted(css: &str, ranges: &[(&str, u32, u32)]) -> Vec<Fragment> {
    let mut fixture = Fixture::new(css);
    let paragraph = fixture.element(BODY, "p", &[]);
    let text = fixture.text(paragraph, "spelling");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let now = Instant::now();
    let input = FrameInput {
        tick: FrameTick {
            sequence: 1,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport: Viewport {
                css: VIEWPORT,
                device: [640, 480],
                scale: 1.0,
                epoch: 1,
            },
        },
        media: Default::default(),
        scroll: Default::default(),
    };
    let ranges: Vec<_> = ranges
        .iter()
        .map(|&(name, start, end)| (name, text, start, text, end))
        .collect();
    let ranges = serde_json::to_string(&ranges).unwrap();
    let query = Query::SetHighlights {
        document: engine.snapshot().1.document(),
        ranges: &ranges,
    };
    engine.query(&input, query).unwrap();
    engine.update_layout(&input).unwrap();
    let owners = [paragraph, text].map(NodeId::from_raw);
    let (tree, _) = engine.snapshot();
    let mut found: Vec<_> = tree
        .nodes
        .values()
        .filter(|fragment| owners.contains(&fragment.owner))
        .cloned()
        .collect();
    found.sort_by_key(|fragment| fragment.id);
    found
}

fn fills(fragments: &[Fragment]) -> Vec<PaintColor> {
    fragments
        .iter()
        .filter_map(|fragment| match fragment.content {
            FragmentContent::EditingRect(color) => Some(color),
            _ => None,
        })
        .collect()
}

fn inks(fragments: &[Fragment]) -> Vec<PaintColor> {
    fragments
        .iter()
        .filter(|fragment| matches!(fragment.content, FragmentContent::Text(_)))
        .map(|fragment| fragment.style.art.color)
        .collect()
}

#[test]
fn a_highlight_paints_only_its_range_with_the_properties_it_sets() {
    let css = "p { --mark: lime; color: blue }
        ::highlight(typo) { background-color: var(--mark); text-decoration: underline 2px red }";
    let fragments = painted(css, &[("typo", 2, 5)]);
    assert_eq!(fills(&fragments), [LIME]);
    assert_eq!(inks(&fragments), [BLUE, BLUE, BLUE]);
    let lines: Vec<_> = fragments
        .iter()
        .filter_map(|fragment| match &fragment.content {
            FragmentContent::Text(runs) => Some(runs),
            _ => None,
        })
        .flat_map(|runs| runs.iter().flat_map(|run| run.decoration_spans.to_vec()))
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(
        (lines[0].kind, lines[0].thickness, lines[0].color),
        (DecorationKind::Underline, 2.0, RED)
    );
}

#[test]
fn highlights_are_matched_by_name_and_later_ones_win() {
    let css = "p { color: blue }
        ::highlight(under) { color: red; background-color: lime }
        p::highlight(over) { color: lime }
        ::highlight(unused) { color: black }";
    assert_eq!(inks(&painted(css, &[("under", 0, 8)])), [RED]);
    assert_eq!(inks(&painted(css, &[("nobody", 0, 8)])), [BLUE]);
    let both = painted(css, &[("under", 0, 8), ("over", 3, 8)]);
    assert_eq!(inks(&both), [RED, LIME]);
    assert_eq!(fills(&both), [LIME]);
}
