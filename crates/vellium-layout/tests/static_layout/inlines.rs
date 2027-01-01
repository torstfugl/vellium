// SPDX-License-Identifier: MIT
//! Boxes on lines, with the numbers the pinned Chromium gives.
use std::collections::HashMap;

use vellium_types::{
    Point,
    engine::{Query, QueryValue},
    fragment::AnimatedValue,
};

use super::{editor::Edits, query_tests::input, *};

/// The tag and style of an element.
type Element<'a> = (&'a str, &'a str);

/// The elements around a box, its tag and style, and its top and height.
type Case<'a> = (&'a [Element<'a>], &'a str, &'a str, (f32, f32));

/// Where a box on a line sits and how tall it is, inside nested boxes with
/// the given tags and styles.
fn height_inside(outer: &[Element<'_>], tag: &str, style: &str) -> (f32, f32) {
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 16px/24px sans-serif }
         table { border-spacing: 0 } td { padding: 0 }",
    );
    let mut parent = BODY;
    for (tag, style) in outer {
        parent = fixture.element(parent, tag, &[("style", style)]);
    }
    let inner = fixture.element(parent, tag, &[("style", style)]);
    fixture.text(inner, "D");
    let rect = find(&layout(&fixture.pack()), inner).border_box;
    (rect.origin.y, rect.size.height)
}

#[test]
fn percentage_heights_on_a_line_resolve_against_a_definite_height() {
    const FLEX: &str = "display: inline-flex; height: 100%";
    const BLOCK: &str = "display: inline-block; height: 100%";
    let div = |style| ("div", style);
    let cases: &[Case<'_>] = &[
        (&[div("height: 34px")], "span", FLEX, (0.0, 34.0)),
        (&[div("height: 34px")], "span", BLOCK, (0.0, 34.0)),
        (
            &[div("height: 34px")],
            "span",
            "display: inline-block; height: 50%",
            (0.0, 17.0),
        ),
        (
            &[div("height: 80px")],
            "button",
            "display: inline-flex; height: 100%; vertical-align: top",
            (0.0, 80.0),
        ),
        (
            &[
                div("position: relative; height: 80px"),
                div("position: absolute; inset: 0"),
            ],
            "span",
            FLEX,
            (0.0, 80.0),
        ),
        (
            &[div("display: grid; height: 70px"), div("")],
            "span",
            FLEX,
            (0.0, 70.0),
        ),
        (
            &[div("display: flex; height: 70px"), div("")],
            "span",
            FLEX,
            (0.0, 70.0),
        ),
        (
            &[div(
                "height: 80px; padding: 7px; border: 3px solid; box-sizing: border-box",
            )],
            "span",
            BLOCK,
            (10.0, 60.0),
        ),
        (
            &[div("height: 80px")],
            "span",
            "display: inline-block; max-height: 25%",
            (0.0, 20.0),
        ),
        (
            &[div("height: 80px")],
            "span",
            "display: inline-block; min-height: 75%",
            (0.0, 60.0),
        ),
        (
            &[div("height: 80px")],
            "span",
            "display: inline-block; height: 20px; position: relative; top: 50%",
            (40.0, 20.0),
        ),
        // Nothing definite to resolve against.
        (&[div("")], "span", BLOCK, (0.0, 24.0)),
        (&[div("min-height: 34px")], "span", BLOCK, (0.0, 24.0)),
        (&[div("max-height: 34px")], "span", BLOCK, (0.0, 24.0)),
        (&[div("height: 80px"), div("")], "span", BLOCK, (0.0, 24.0)),
        (
            &[
                div("display: flex; flex-direction: column; min-height: 60px"),
                div("flex: 1"),
            ],
            "span",
            BLOCK,
            (0.0, 24.0),
        ),
        (
            &[div("position: absolute; top: 3px; min-height: 70px")],
            "span",
            "display: inline-block; height: 50%",
            (3.0, 24.0),
        ),
        (
            &[div("")],
            "span",
            "display: inline-block; height: 20px; position: relative; top: 50%",
            (0.0, 20.0),
        ),
    ];
    for (outer, tag, style, expected) in cases {
        let found = height_inside(outer, tag, style);
        assert_eq!(found, *expected, "{outer:?} {tag} {style}");
    }
}

#[test]
fn percentages_in_a_table_cell_need_a_height_on_the_cell_or_the_table() {
    const BLOCK: &str = "display: inline-block; height: 100%";
    const FIFTH: &str = "display: inline-block; height: 20%";
    let cases = [
        // Styles of the table, the row and the cell, and of the box in it.
        ["height: 80px", "", "", BLOCK],
        ["", "", "height: 60px", BLOCK],
        ["", "", "height: 60px", FIFTH],
        ["", "", "height: 60px; vertical-align: bottom", FIFTH],
        ["", "", "height: 60px", "height: 100%"],
        ["", "", "height: 60px", "height: 20%"],
        ["", "height: 60px", "", BLOCK],
        ["", "height: 60px", "", "height: 20%"],
    ];
    let expected = [
        (0.0, 80.0),
        (0.0, 60.0),
        (18.0, 12.0),
        (36.0, 12.0),
        (0.0, 60.0),
        (24.0, 12.0),
        (18.0, 24.0),
        (18.0, 24.0),
    ];
    for ([table, row, cell, style], expected) in cases.into_iter().zip(expected) {
        let outer = [("table", table), ("tbody", ""), ("tr", row), ("td", cell)];
        let found = height_inside(&outer, "div", style);
        assert_eq!(found, expected, "{outer:?} {style}");
    }
}

pub(super) const SANS: &[u8] = include_bytes!(
    "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2"
);

/// Adds elements from markup whose attributes are all in double quotes.
/// Returns the elements by their `id`, and the Text nodes in order.
pub(super) fn build(fixture: &mut Fixture, mut markup: &str) -> (HashMap<String, u32>, Vec<u32>) {
    let mut ids = HashMap::new();
    let mut texts = Vec::new();
    let mut open = vec![BODY];
    while !markup.is_empty() {
        let parent = *open.last().unwrap();
        if let Some(rest) = markup.strip_prefix("</br>") {
            markup = rest;
        } else if let Some(rest) = markup.strip_prefix("</") {
            open.pop();
            markup = rest.split_once('>').unwrap().1;
        } else if let Some(rest) = markup.strip_prefix('<') {
            let (tag, rest) = rest.split_once('>').unwrap();
            let (name, attributes) = tag.split_once(' ').unwrap_or((tag, ""));
            let attributes: Vec<_> = attributes
                .split_terminator('"')
                .collect::<Vec<_>>()
                .chunks(2)
                .map(|pair| (pair[0].trim().trim_end_matches('='), pair[1]))
                .collect();
            let element = fixture.element(parent, name, &attributes);
            if let Some((_, id)) = attributes.iter().find(|(name, _)| *name == "id") {
                ids.insert((*id).to_owned(), element);
            }
            if name != "br" {
                open.push(element);
            }
            markup = rest;
        } else {
            let end = markup.find('<').unwrap_or(markup.len());
            texts.push(fixture.text(parent, &markup[..end]));
            markup = &markup[end..];
        }
    }
    (ids, texts)
}

fn sans_page(extra: &str) -> Fixture {
    Fixture::new(&format!(
        "@font-face {{ font-family: Sans; src: url(/sans.woff2) }}
         body {{ margin: 0; font: 16px/24px Sans }}
         .on {{ position: absolute }} .moved {{ position: relative }}
         sup {{ font-size: 75%; line-height: 0; position: relative; vertical-align: baseline;
               top: -.5em }} {extra}"
    ))
}

pub(super) struct Page<'a> {
    pub engine: StaticDocument<'a>,
    pub ids: HashMap<String, u32>,
    texts: Vec<u32>,
    _updates: std::sync::mpsc::Receiver<vellium_types::render::ResourceMessage>,
}

impl<'a> Page<'a> {
    pub fn open(pack: &'a Pack, (ids, texts): (HashMap<String, u32>, Vec<u32>)) -> Self {
        let (send, updates) = vellium_types::render::resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(pack, url, send).unwrap();
        engine.update_layout(&input()).unwrap();
        Self {
            engine,
            ids,
            texts,
            _updates: updates,
        }
    }

    pub fn query(&mut self, query: Query<'_>) -> QueryValue {
        self.engine.query(&input(), query).unwrap()
    }

    fn rects(&mut self, id: &str) -> Vec<Rect> {
        let node = NodeId::from_raw(self.ids[id]);
        match self.query(Query::ClientRects(node)) {
            QueryValue::Rects(rects) => rects,
            other => panic!("{other:?}"),
        }
    }

    pub fn text_rects(&mut self, text: usize) -> Vec<Rect> {
        let node = NodeId::from_raw(self.texts[text]);
        let query = Query::TextRects {
            node,
            start_utf16: 0,
            end_utf16: 100,
        };
        match self.query(query) {
            QueryValue::Rects(rects) => rects,
            other => panic!("{other:?}"),
        }
    }

    pub fn hits(&self, x: f32, y: f32) -> Vec<u32> {
        let (tree, mirror) = self.engine.snapshot();
        let (hit, properties) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
        let hits = vellium_paint::hit_test_tree_all(&hit, &properties, Point { x, y });
        hits.into_iter().map(NodeId::raw).collect()
    }
}

fn close(found: &[Rect], expected: &[[f32; 4]]) -> bool {
    // Chromium's lengths are in 64ths of a pixel, for each character too.
    found.len() == expected.len()
        && found.iter().zip(expected).all(|(rect, [x, y, w, h])| {
            [
                rect.origin.x - x,
                rect.origin.y - y,
                rect.size.width - w,
                rect.size.height - h,
            ]
            .iter()
            .all(|apart| apart.abs() < 0.1)
        })
}

/// Markup, and the client rects of elements in it.
type Boxes<'a> = (&'a str, &'a [(&'a str, &'a [[f32; 4]])]);

#[test]
fn relative_inline_boxes_move_and_contain_what_is_in_them() {
    let cases: &[Boxes<'_>] = &[
        (
            r#"<div>x<sup id="m">2</sup> y</div>"#,
            &[("m", &[[8.0, 0.0, 6.69, 14.0]])],
        ),
        // Over several lines, with an absolute box at the end of the last.
        (
            r#"<div style="width: 90px">aaa <span id="m" class="moved" style="top: 4px; left: 3px; padding: 0 4px; border: 1px solid">bbb ccc ddd eee fff<i id="a" class="on" style="left: 0; bottom: 0; width: 6px; height: 5px"></i></span> d</div>"#,
            &[
                (
                    "m",
                    &[
                        [34.14, 6.0, 31.7, 19.0],
                        [3.0, 30.0, 86.28, 19.0],
                        [3.0, 54.0, 17.77, 19.0],
                    ],
                ),
                ("a", &[[35.14, 67.0, 6.0, 5.0]]),
            ],
        ),
        // Offsets add up, and move boxes on the line too.
        (
            r#"<div>aaa <span id="m" class="moved" style="left: 3px; top: 4px">b<span id="n" class="moved" style="left: 5px; top: -10px">cc<i id="a" class="on" style="inset: 0"></i></span>d<b id="o" style="display: inline-block; width: 9px; height: 9px"></b></span> d</div>"#,
            &[
                ("m", &[[34.14, 7.0, 42.81, 17.0]]),
                ("n", &[[48.05, -3.0, 16.0, 17.0]]),
                ("a", &[[48.05, -3.0, 16.0, 17.0]]),
                ("o", &[[67.95, 12.0, 9.0, 9.0]]),
            ],
        ),
        // `right` wins in a right-to-left block.
        (
            r#"<div style="direction: rtl; width: 300px">aaa <span id="m" class="moved" style="left: 10px; right: 30px">bbb<i id="a" class="on" style="right: 2px; top: 1px; width: 5px; height: 3px"></i></span></div>"#,
            &[
                ("m", &[[243.3, 3.0, 26.7, 17.0]]),
                ("a", &[[263.0, 4.0, 5.0, 3.0]]),
            ],
        ),
        // A percentage of the height needs a definite one.
        (
            r#"<div style="height: 100px; width: 600px">aaa <span id="m" class="moved" style="left: 10%; top: 10%">bbb</span></div>"#,
            &[("m", &[[91.14, 13.0, 26.7, 17.0]])],
        ),
        (
            r#"<div style="width: 600px">aaa <span id="m" class="moved" style="left: 10%; top: 10%">bbb</span></div>"#,
            &[("m", &[[91.14, 3.0, 26.7, 17.0]])],
        ),
        // The containing block is inside the border.
        (
            r#"<div>a <span id="m" class="moved" style="padding: 3px 7px; border: 2px solid; margin: 0 5px">bc<i id="a" class="on" style="inset: 0"></i></span> d</div>"#,
            &[
                ("m", &[[18.34, -2.0, 34.91, 27.0]]),
                ("a", &[[20.34, 0.0, 30.91, 23.0]]),
            ],
        ),
        // It has the height of the inline box's own font.
        (
            r#"<div>a <span id="m" class="moved" style="font-size: 12px">b<b style="font: 30px/24px Sans">C</b><i id="a" class="on" style="inset: 0"></i></span></div>"#,
            &[("a", &[[13.34, 11.0, 28.36, 14.0]])],
        ),
        // Inline boxes with nothing in the flow.
        (
            r#"<div>a <span id="m" class="moved"><i id="a" class="on" style="inset: 0"></i></span> d</div>"#,
            &[("a", &[[13.34, 3.0, 0.0, 17.0]])],
        ),
        (
            r#"<div id="d"><span id="m" class="moved"><b id="a" class="on" style="display: block; left: 0; top: 100%; width: 20px; height: 6px"></b></span></div>"#,
            &[
                ("a", &[[0.0, 0.0, 20.0, 6.0]]),
                ("d", &[[0.0, 0.0, 640.0, 0.0]]),
            ],
        ),
        (
            r#"<div style="width: 60px">foo bar <span id="m" class="moved" style="top: 4px"><i id="a" class="on" style="width: 4px; height: 4px"></i></span>bazzz</div>"#,
            &[
                ("m", &[[0.0, 31.0, 0.0, 17.0]]),
                ("a", &[[0.0, 28.0, 4.0, 4.0]]),
            ],
        ),
        // A block inside moves as well.
        (
            r#"<div style="width: 300px">a <span id="m" class="moved" style="left: 3px; top: 4px">b<b id="o" style="display: block">block</b>c</span></div>"#,
            &[("o", &[[3.0, 28.0, 300.0, 24.0]])],
        ),
        // An absolute pseudo-element leaves the text around it on its line.
        (
            r#"<div id="d">foo <a id="m" class="moved after">link</a> baz</div>"#,
            &[
                ("m", &[[26.69, 3.0, 24.02, 17.0]]),
                ("d", &[[0.0, 0.0, 640.0, 24.0]]),
            ],
        ),
    ];
    for (markup, expected) in cases {
        let mut fixture = sans_page(
            ".after::after { content: ''; position: absolute; inset: 0; background: red }",
        );
        let built = build(&mut fixture, markup);
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let mut page = Page::open(&pack, built);
        for (id, rects) in *expected {
            let found = page.rects(id);
            assert!(close(&found, rects), "{markup}\n{id}: {found:?}");
        }
    }
}

#[test]
fn text_in_a_relative_inline_box_is_found_where_it_is_painted() {
    let mut fixture = sans_page("");
    let built = build(
        &mut fixture,
        r#"<div>x<sup id="m" style="top: 40px; left: 60px">23</sup> y</div>"#,
    );
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut page = Page::open(&pack, built);
    let (sup, text) = (page.ids["m"], NodeId::from_raw(page.texts[1]));
    assert!(close(&page.text_rects(1), &[[68.0, 46.0, 13.35, 14.0]]));
    assert!(close(&page.text_rects(2), &[[21.34, 3.0, 12.45, 17.0]]));
    assert_eq!(page.hits(70.0, 50.0)[0], sup);
    assert_ne!(page.hits(10.0, 10.0)[0], sup);
    for (x, offset) in [(69.0, 0), (75.5, 1), (80.5, 2)] {
        let query = Query::CaretAtHit {
            hit: NodeId::from_raw(sup),
            point: Point { x, y: 50.0 },
        };
        let caret = page.query(query);
        assert!(
            matches!(caret, QueryValue::Caret(Some(found)) if found == (text, offset)),
            "{x}: {caret:?}"
        );
    }
    let QueryValue::Rect(caret) = page.query(Query::CaretRect(text, 1)) else {
        panic!("a caret rect")
    };
    assert!((caret.origin.x - 74.68).abs() < 0.1 && caret.origin.y == 46.0);

    let mut ids = vellium_types::a11y::A11yNodeIds::default();
    let exposed = page
        .engine
        .project_accessibility(
            vellium_types::DocumentId::ROOT,
            &mut ids,
            Default::default(),
        )
        .unwrap();
    let run = exposed
        .nodes
        .iter()
        .find(|(_, node)| node.value() == Some("23") && !node.character_lengths().is_empty())
        .and_then(|(_, node)| node.bounds())
        .expect("a text run");
    assert!((run.x0 - 68.0).abs() < 0.1 && run.y0 > 40.0, "{run:?}");

    // A selection is painted under the moved text, in the same box.
    let mut edits = Edits::new();
    edits.select((text.raw(), 0), (text.raw(), 1));
    edits.flush(&mut [&mut page.engine]);
    page.engine.update_layout(&input()).unwrap();
    let tree = page.engine.snapshot().0;
    let highlight = tree
        .nodes
        .values()
        .find(|fragment| matches!(fragment.content, FragmentContent::EditingRect(_)))
        .expect("a painted selection");
    // In Chromium it starts at the top of the line that the text moved from.
    assert!(close(&[highlight.border_box], &[[68.0, 0.0, 6.67, 60.0]]));
    assert_eq!(tree.nodes[&highlight.parent.unwrap()].owner.raw(), sup);
}

#[test]
fn relative_inline_boxes_stack_with_what_is_in_them() {
    let page = |style: &str| {
        let mut fixture = sans_page("");
        let markup = format!(
            r#"<div>foo <a id="m" class="moved" style="{style}">bar<i id="a" class="on" style="inset: 0; z-index: -1"></i></a><b id="n" class="moved" style="left: -20px">qux</b></div>"#
        );
        let built = build(&mut fixture, &markup);
        (fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]), built)
    };
    let order = |style| {
        let (pack, built) = page(style);
        let page = Page::open(&pack, built);
        let names = |node| page.ids.iter().find(|(_, id)| **id == node);
        let hits = page.hits(40.0, 12.0);
        let names: String = hits
            .into_iter()
            .filter_map(|node| Some(names(node)?.0.as_str()))
            .collect();
        names
    };
    // The later box is on top until a level puts the first one there. The
    // level also makes it hold the one below it, under its own background.
    assert_eq!(order(""), "nma");
    assert_eq!(order("z-index: 1"), "man");
    assert_eq!(order("z-index: -1"), "nma");
}

#[test]
fn an_underline_stays_with_the_element_it_is_from() {
    let mut fixture = sans_page("");
    let built = build(
        &mut fixture,
        r#"<div style="text-decoration: underline line-through">x<b class="moved" style="top: 9px; text-decoration: underline">y</b></div>"#,
    );
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let page = Page::open(&pack, built);
    let tree = page.engine.snapshot().0;
    let lines = |text: u32| {
        let fragment = tree
            .nodes
            .values()
            .find(|fragment| fragment.owner.raw() == text)
            .unwrap();
        let FragmentContent::Text(runs) = &fragment.content else {
            panic!("text")
        };
        let spans = runs[0].decoration_spans.iter();
        spans.map(|span| (span.kind, span.y)).collect::<Vec<_>>()
    };
    let [(_, under), (_, through)] = lines(page.texts[0])[..] else {
        panic!("two lines")
    };
    assert_eq!(
        lines(page.texts[1]),
        [
            (DecorationKind::Underline, under + 9.0),
            (DecorationKind::Underline, under),
            (DecorationKind::LineThrough, through + 9.0),
        ]
    );
}

/// Markup, and the scroll size of the element `a` in it.
type Scrolled<'a> = (&'a str, [i32; 2]);

fn assert_scroll_sizes(cases: &[Scrolled<'_>]) {
    for (markup, expected) in cases {
        let mut fixture = sans_page(".made::after { content: 'x'; transform: translateY(90px) }");
        let built = build(&mut fixture, markup);
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let mut page = Page::open(&pack, built);
        let node = NodeId::from_raw(page.ids["a"]);
        let QueryValue::BoxMetrics(found) = page.query(Query::BoxMetrics(node)) else {
            panic!("box metrics")
        };
        assert_eq!(
            [found.scroll_width, found.scroll_height],
            *expected,
            "{markup}"
        );
    }
}

#[test]
fn the_edges_of_a_relative_inline_box_move_once() {
    assert_scroll_sizes(&[
        (
            r#"<div id="a"><span class="moved" style="top: 30px; border: 3px solid">eps</span></div>"#,
            [640, 53],
        ),
        (
            r#"<div id="a" style="overflow: auto; width: 100px"><span class="moved" style="left: 40px; padding: 0 4px">eps</span></div>"#,
            [100, 24],
        ),
        (
            r#"<div id="a"><span class="moved" style="left: 620px; margin: 0 5px">eps</span></div>"#,
            [651, 24],
        ),
        (
            r#"<div id="a"><span class="moved" style="top: 30px; padding: 7px"><span class="moved" style="top: 10px; padding: 2px">eps</span></span></div>"#,
            [640, 62],
        ),
    ]);
}

/// Checks the client rects of the element `i`.
fn assert_rects(cases: &[(&str, [f32; 4])]) {
    for (markup, expected) in cases {
        let mut fixture = sans_page("table { border-spacing: 0 } td { padding: 0 }");
        let built = build(&mut fixture, markup);
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let found = Page::open(&pack, built).rects("i");
        assert!(close(&found, &[*expected]), "{markup}: {found:?}");
    }
}

#[test]
fn a_cell_aligns_a_relative_block_where_it_would_be_static() {
    assert_rects(&[
        (
            r#"<table style="height: 100px"><tr><td><div id="i" class="moved" style="top: 50%">x</div></td></tr></table>"#,
            [0.0, 88.0, 8.0, 24.0],
        ),
        (
            r#"<table><tr><td style="height: 100px"><div id="i" class="moved" style="top: 50%">x</div></td></tr></table>"#,
            [0.0, 88.0, 8.0, 24.0],
        ),
        (
            r#"<table><tr><td style="height: 100px; vertical-align: bottom"><div id="i" class="moved" style="top: -20%">x</div></td></tr></table>"#,
            [0.0, 56.0, 8.0, 24.0],
        ),
        (
            r#"<table style="height: 100px"><tr><td><div id="i" class="moved" style="bottom: 10%; height: 50%">x</div></td></tr></table>"#,
            [0.0, 15.0, 8.0, 50.0],
        ),
    ]);
}

#[test]
fn a_block_stacks_in_every_relative_inline_box_around_it() {
    // The later block covers the first one. Who is on top at a point in both?
    let cases = [
        // The styles of the outer and inner inline boxes, of the block in
        // them, and of the block after them.
        [
            "z-index: 1",
            "z-index: 9",
            "",
            "position: relative; z-index: 5",
        ],
        [
            "z-index: -1",
            "z-index: 5",
            "",
            "position: relative; z-index: 0",
        ],
        [
            "z-index: 1",
            "",
            "position: relative; z-index: 9",
            "position: relative; z-index: 5",
        ],
        [
            "z-index: 7",
            "",
            "position: relative; z-index: 1",
            "position: relative; z-index: 5",
        ],
        [
            "",
            "",
            "position: relative; z-index: 9",
            "position: relative; z-index: 5",
        ],
        ["", "z-index: 9", "", "position: relative; z-index: 5"],
    ];
    let expected = ["n", "n", "n", "m", "m", "m"];
    let top = |markup: &str| {
        let mut fixture = sans_page("#m, #n { height: 20px } #n { margin-top: -20px }");
        let built = build(&mut fixture, markup);
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let page = Page::open(&pack, built);
        let hit = page.hits(300.0, 10.0)[0];
        let mut ids = page.ids.iter();
        ids.find(|(_, id)| **id == hit).unwrap().0.clone()
    };
    for ([outer, inner, block, after], expected) in cases.into_iter().zip(expected) {
        let markup = format!(
            r#"<span class="moved" style="{outer}"><span class="moved" style="{inner}"><div id="m" style="{block}"></div></span></span><div id="n" style="{after}"></div>"#
        );
        assert_eq!(top(&markup), expected, "{markup}");
    }
    // Two blocks in one of them still go by their own levels.
    let inside = r#"<span class="moved" style="z-index: 1"><span class="moved" style="z-index: 9"><div id="m"></div></span><span class="moved" style="z-index: 5"><div id="n"></div></span></span>"#;
    assert_eq!(top(inside), "m");
}

#[test]
fn a_table_no_taller_than_its_rows_gives_no_height_to_percentages() {
    assert_rects(&[
        (
            r#"<table style="height: 20px"><tr><td><div id="i" style="display: inline-block; height: 50%">a<br></br>b<br></br>c</div></td></tr></table>"#,
            [0.0, 0.0, 8.91, 72.0],
        ),
        (
            r#"<table style="height: 20px"><tr><td><div id="i" style="height: 50%">a<br></br>b<br></br>c</div></td></tr></table>"#,
            [0.0, 0.0, 8.91, 72.0],
        ),
        (
            r#"<table style="height: 72px"><tr><td><div id="i" style="display: inline-block; height: 50%">a<br></br>b<br></br>c</div></td></tr></table>"#,
            [0.0, 0.0, 8.91, 72.0],
        ),
        (
            r#"<table style="height: 91px"><tr><td><div id="i" style="display: inline-block; height: 50%">a<br></br>b<br></br>c</div></td></tr><tr><td style="height: 30px">z</td></tr></table>"#,
            [0.0, 0.0, 8.91, 72.0],
        ),
        // A taller table does, and so does a height on the cell.
        (
            r#"<table style="height: 73px"><tr><td><div id="i" style="display: inline-block; height: 50%">a<br></br>b<br></br>c</div></td></tr></table>"#,
            [0.0, 0.5, 8.91, 36.5],
        ),
        (
            r#"<table style="height: 20px"><tr><td style="height: 10px"><div id="i" style="display: inline-block; height: 50%">a<br></br>b<br></br>c</div></td></tr></table>"#,
            [0.0, 0.0, 8.91, 36.0],
        ),
    ]);
}

#[test]
fn a_margin_inside_a_relative_inline_box_is_part_of_it() {
    let cases: &[Boxes<'_>] = &[
        (
            r#"<div><span id="m" class="moved"><i id="a" class="on" style="left: 0; width: 5px; height: 5px"></i><b style="margin: 0 5px; font-weight: 400">zeta</b>be</span></div>"#,
            &[
                ("m", &[[0.0, 3.0, 58.05, 17.0]]),
                ("a", &[[0.0, 0.0, 5.0, 5.0]]),
            ],
        ),
        (
            r#"<div><span id="m" class="moved"><span id="n" class="moved" style="margin: 0 5px">zeta</span><i id="a" class="on" style="inset: 0"></i></span></div>"#,
            &[
                ("m", &[[0.0, 3.0, 40.25, 17.0]]),
                ("n", &[[5.0, 3.0, 30.25, 17.0]]),
                ("a", &[[0.0, 3.0, 40.25, 17.0]]),
            ],
        ),
    ];
    for (markup, expected) in cases {
        let mut fixture = sans_page("");
        let built = build(&mut fixture, markup);
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let mut page = Page::open(&pack, built);
        for (id, rects) in *expected {
            let found = page.rects(id);
            assert!(close(&found, rects), "{markup}\n{id}: {found:?}");
        }
    }
}

#[test]
fn preserved_spaces_at_a_wrap_do_not_scroll() {
    assert_scroll_sizes(&[
        (
            r#"<div id="a" style="white-space: pre-wrap; width: 100px; overflow: auto"><span class="moved" style="top: 1px">alpha beta      gamma</span></div>"#,
            [100, 48],
        ),
        (
            r#"<div id="a" style="white-space: pre-wrap; width: 100px; overflow: auto"><span class="moved" style="left: 9px">alpha beta      gamma</span></div>"#,
            [100, 48],
        ),
    ]);
}

#[test]
fn offsets_in_a_relative_inline_box_are_percentages_of_the_block() {
    let mut fixture = sans_page("");
    let built = build(
        &mut fixture,
        r#"<div style="width: 500px"><span class="moved">xx<b id="b" class="moved" style="display: inline-block; left: 10%; padding-right: 1%">y</b></span></div>"#,
    );
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut page = Page::open(&pack, built);
    let node = NodeId::from_raw(page.ids["b"]);
    for (property, expected) in [("left", "50px"), ("padding-right", "5px")] {
        let query = Query::ComputedStyle {
            node,
            pseudo: None,
            property,
        };
        let found = page.query(query);
        assert!(
            matches!(&found, QueryValue::String(value) if value == expected),
            "{property}: {found:?}"
        );
    }
}

/// The least time that a change of the first text takes in a paragraph with
/// `count` elements of this style.
fn typing_time(count: usize, style: &str) -> std::time::Duration {
    let mut fixture = sans_page("");
    let built = build(&mut fixture, r#"<div id="d">word </div>"#);
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut page = Page::open(&pack, built);
    let (paragraph, text) = (page.ids["d"], page.texts[0]);
    let mut edits = Edits::new();
    for _ in 0..count {
        let element = edits.element(paragraph, "s", &[("style", style)]);
        edits.text(element, "2");
        edits.text(paragraph, " word ");
    }
    edits.flush(&mut [&mut page.engine]);
    page.engine.update_layout(&input()).unwrap();
    let run = |run: usize| {
        edits.set_text(text, &format!("word{} ", "x".repeat(run % 2 + 1)));
        let start = std::time::Instant::now();
        edits.flush(&mut [&mut page.engine]);
        page.engine.update_layout(&input()).unwrap();
        start.elapsed()
    };
    (0..5).map(run).min().unwrap()
}

#[test]
fn typing_among_many_relative_inline_boxes_costs_about_what_static_ones_do() {
    const STYLE: &str = "font-size: 75%; line-height: 0; top: -.5em";
    let moved = typing_time(8000, &format!("{STYLE}; position: relative"));
    let still = typing_time(8000, STYLE);
    assert!(moved < still * 3, "relative {moved:?}, static {still:?}");
}

#[test]
fn a_point_where_moved_text_is_clipped_does_not_find_it() {
    let mut fixture = sans_page("");
    let built = build(
        &mut fixture,
        r#"<div id="d" style="overflow: hidden; width: 200px"><span id="m" class="moved" style="top: 21px; left: 14px">eta</span></div>"#,
    );
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut page = Page::open(&pack, built);
    // Windows keeps the horizontal position below a line, which is also where
    // the moved text is.
    page.engine = page
        .engine
        .with_editing_platform(vellium_layout::EditingPlatform::Unix);
    let text = NodeId::from_raw(page.texts[0]);
    let point = Point { x: 20.0, y: 30.0 };
    assert!(!page.hits(point.x, point.y).contains(&page.ids["m"]));
    for id in [BODY, 1] {
        let hit = NodeId::from_raw(id);
        let caret = page.query(Query::CaretAtHit { hit, point });
        assert!(
            matches!(caret, QueryValue::Caret(Some(found)) if found == (text, 3)),
            "{id}: {caret:?}"
        );
    }
}

#[test]
fn what_sticks_out_of_a_box_on_a_line_scrolls_the_block_around_it() {
    assert_scroll_sizes(&[
        (
            r#"<div id="a"><span class="moved" style="display: inline-block; top: 9px">eps</span></div>"#,
            [640, 33],
        ),
        (
            r#"<div id="a"><span style="display: inline-block"><span class="moved" style="top: 15px">eps</span></span></div>"#,
            [640, 35],
        ),
        (
            r#"<div id="a"><span class="moved" style="display: inline-block">eps<i class="on" style="top: 40px; height: 20px">x</i></span></div>"#,
            [640, 64],
        ),
        (
            r#"<div id="a"><span style="display: inline-block; height: 10px; width: 10px; vertical-align: top"><b style="display: block; height: 50px; width: 700px"></b></span></div>"#,
            [700, 50],
        ),
        (
            r#"<div id="a"><span style="display: inline-flex; height: 10px; width: 10px; vertical-align: top"><b style="height: 50px; width: 700px; flex: none"></b></span></div>"#,
            [700, 50],
        ),
        // What a box clips goes no further.
        (
            r#"<div id="a"><span style="display: inline-block; height: 10px; width: 10px; vertical-align: top; overflow: hidden"><b style="display: block; height: 50px; width: 700px"></b></span></div>"#,
            [640, 24],
        ),
    ]);
}

#[test]
fn a_cell_shorter_than_its_row_gives_the_height_of_the_table_to_percentages() {
    assert_rects(&[
        (
            r#"<table style="height: 20px"><tr><td><div id="i" style="height: 50%">a</div></td><td>a<br></br>b</td></tr></table>"#,
            [0.0, 12.0, 8.91, 24.0],
        ),
        (
            r#"<table style="height: 20px"><tr><td><div id="i" style="height: 50%">a</div></td><td>a</td></tr></table>"#,
            [0.0, 0.0, 8.91, 24.0],
        ),
        // Without a height on the table it stays indefinite.
        (
            r#"<table><tr><td><div id="i" style="height: 25%">a</div></td><td>a<br></br>b</td></tr></table>"#,
            [0.0, 12.0, 8.91, 24.0],
        ),
        (
            r#"<table style="height: 20px"><tr><td><div id="i" style="height: 25%">a</div></td><td>a<br></br>b</td></tr></table>"#,
            [0.0, 18.0, 8.91, 12.0],
        ),
    ]);
}

#[test]
fn a_box_out_of_reach_of_scrolling_does_not_make_it_scroll() {
    assert_scroll_sizes(&[
        (
            r#"<div id="a" style="overflow: auto; width: 200px"><span class="moved" style="display: inline-block; top: 19px; right: 36px">eps</span></div>"#,
            [200, 24],
        ),
        (
            r#"<div id="a" style="overflow: auto; width: 200px"><span class="moved" style="top: 19px; right: 36px">eps</span></div>"#,
            [200, 24],
        ),
        (
            r#"<div id="a" style="overflow: auto; width: 200px; padding: 0 15px"><span class="moved" style="display: inline-block; top: 19px; right: 36px">eps</span></div>"#,
            [215, 43],
        ),
        (
            r#"<div id="a" style="overflow: auto; width: 200px; direction: rtl"><span class="moved" style="display: inline-block; top: 19px; left: 36px">eps</span></div>"#,
            [200, 24],
        ),
    ]);
}

#[test]
fn a_transformed_box_on_a_line_scrolls_to_where_it_shows() {
    let page = |outer: &str, own: &str, inner: &str| {
        format!(
            r#"<div id="a" style="overflow: auto; width: 100px; height: 60px"><span class="moved" style="{outer}"><span style="display: inline-block; width: 40px; height: 40px; vertical-align: top; {own}">{inner}</span></span></div>"#
        )
    };
    let wide = r#"<div style="width: 130px; height: 10px"></div>"#;
    let own = [
        ("top: 50%; transform: translateY(-50%)", "x", [100, 60]),
        ("top: 30px; transform: scale(0.5)", "x", [100, 60]),
        ("top: 30px; transform: rotate(180deg)", "x", [85, 70]),
        ("top: 30px; transform: scale(3)", "x", [85, 110]),
        ("transform: translateY(40px)", "x", [85, 80]),
        ("transform: scale(0.5)", wide, [100, 60]),
        ("", wide, [130, 45]),
    ];
    let mut cases: Vec<_> = own
        .iter()
        .map(|(own, inner, size)| {
            let own = format!("position: relative; {own}");
            (page("", &own, inner), *size)
        })
        .collect();
    cases.push((page("top: 30px", "transform: scale(0.5)", "x"), [100, 60]));
    // A transform does not apply to an inline box.
    cases.push((
        r#"<div id="a" class="made" style="overflow: auto; width: 100px; height: 60px"></div>"#
            .into(),
        [100, 60],
    ));
    let cases: Vec<_> = cases
        .iter()
        .map(|(markup, size)| (markup.as_str(), *size))
        .collect();
    assert_scroll_sizes(&cases);
}

#[test]
fn an_absolute_box_is_on_the_line_of_the_inline_box_it_starts() {
    let on = r#"<i id="a" class="on" style="width: 6px; height: 5px"></i>"#;
    let page = |inner: &str| format!(r#"<div style="width: 60px">{inner}</div>"#);
    let lines = &[[0.0, 27.0, 40.0, 17.0], [0.0, 51.0, 17.8, 17.0]];
    // The text of the inline box wraps, and the box in it goes along.
    for before in [
        "aaa bb ",
        "aaa-bb-",
        r#"aaa <b style="display: inline-block; width: 15px; height: 9px"></b>"#,
    ] {
        for inside in [
            format!("{on}ccccc dd"),
            format!("<b>{on}ccccc dd</b>"),
            format!("<b>{on}</b>ccccc dd"),
        ] {
            let markup = page(&format!(
                r#"{before}<span id="m" class="moved">{inside}</span>"#
            ));
            assert_boxes(&markup, &[("m", lines), ("a", &[[0.0, 24.0, 6.0, 5.0]])]);
        }
    }
    // It stays behind text that no inline box starts after, without the space
    // there.
    let stays: &[Boxes<'_>] = &[
        (
            &format!(r#"aaa <span id="m" class="moved">bb {on}ccccc dd</span>"#),
            &[("a", &[[48.93, 0.0, 6.0, 5.0]])],
        ),
        (
            &format!(r#"aaa <span id="m" class="moved">bb {on}</span>ccccc dd"#),
            &[
                ("m", &[[31.14, 3.0, 17.8, 17.0]]),
                ("a", &[[48.93, 0.0, 6.0, 5.0]]),
            ],
        ),
        (
            &format!("aaa bb {on}ccccc dd"),
            &[("a", &[[48.93, 0.0, 6.0, 5.0]])],
        ),
    ];
    for (inner, expected) in stays {
        assert_boxes(&page(inner), expected);
    }
    // Against the start and the end of the inline box.
    let corner = r#"<i id="a" class="on" style="top: 0; left: 0; width: 6px; height: 5px"></i>"#;
    let markup = page(&format!(
        r#"aaa bb <span class="moved">{corner}ccccc dd</span>"#
    ));
    assert_boxes(&markup, &[("a", &[[0.0, 27.0, 6.0, 5.0]])]);
    // Its padding is on the line of what is in it.
    let markup = page(&format!(
        r#"aaa bb <span class="moved" style="padding: 0 3px">{corner}ccccc dd</span>"#
    ));
    assert_boxes(&markup, &[("a", &[[0.0, 27.0, 6.0, 5.0]])]);
    let markup = page(&format!(
        r#"aaa bb <span class="moved" style="padding: 0 3px">{on}ccccc dd</span>"#
    ));
    assert_boxes(&markup, &[("a", &[[3.0, 24.0, 6.0, 5.0]])]);
}

#[test]
fn lines_wrap_outside_the_edges_of_an_inline_box() {
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        [f32; 2],
    );
    let cases: &[(Case, &[[f32; 4]])] = &[
        (
            ("aaa bb ", "padding: 0 3px", "ccccc", " dd", [60.0, 72.0]),
            &[[0.0, 27.0, 46.0, 17.0]],
        ),
        // The line wraps before the text that the box continues.
        (
            ("aa bb", "padding: 0 9px", "cc", "", [60.0, 48.0]),
            &[[17.8, 27.0, 34.0, 17.0]],
        ),
        (
            ("aa bb ", "padding: 0 9px", "cc", "ddd e", [60.0, 72.0]),
            &[[0.0, 27.0, 34.0, 17.0]],
        ),
        (
            ("aa ", "margin: 0 9px", "bbb", "c d", [60.0, 72.0]),
            &[[9.0, 27.0, 26.7, 17.0]],
        ),
        (
            (
                "aa ",
                "border: 6px solid; white-space: nowrap",
                "bb cc",
                " d",
                [60.0, 72.0],
            ),
            &[[0.0, 21.0, 50.25, 29.0]],
        ),
        (
            ("", "padding: 0 9px", "aaaaa", " b", [60.0, 48.0]),
            &[[0.0, 3.0, 62.5, 17.0]],
        ),
        // The narrowest width has the edges too.
        (
            ("aa ", "padding: 0 9px", "bb", " c", [35.8, 72.0]),
            &[[0.0, 27.0, 35.8, 17.0]],
        ),
    ];
    for &((before, style, inside, after, [width, height]), lines) in cases {
        let size = if width == 60.0 { "60px" } else { "min-content" };
        let markup = format!(
            r#"<div id="d" style="width: {size}">{before}<b id="m" style="font-weight: normal; {style}">{inside}</b>{after}</div>"#
        );
        assert_boxes(
            &markup,
            &[("d", &[[0.0, 0.0, width, height]]), ("m", lines)],
        );
    }
}

fn assert_boxes(markup: &str, expected: &[(&str, &[[f32; 4]])]) {
    let mut fixture = sans_page("");
    let built = build(&mut fixture, markup);
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut page = Page::open(&pack, built);
    for (id, rects) in expected {
        let found = page.rects(id);
        assert!(close(&found, rects), "{id} in {markup}: {found:?}");
    }
}

#[test]
fn an_inline_box_is_drawn_without_its_transform() {
    let mut fixture = sans_page(
        "@keyframes turn { to { transform: rotate(90deg); opacity: 0.5 } }
         span { background: red }",
    );
    let built = build(
        &mut fixture,
        r#"<div>x <span id="a" style="transform: translate(50px, 40px)">one</span>
           <span id="b" class="moved" style="scale: 2">two</span>
           <span id="c" style="animation: turn 9s infinite">three</span>
           <span id="d" style="display: inline-block; scale: 2">four</span></div>"#,
    );
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let page = Page::open(&pack, built);
    let (tree, _) = page.engine.snapshot();
    let properties = |id: &str| {
        let owner = page.ids[id];
        &super::find(tree, owner).style.properties
    };
    for id in ["a", "b", "c"] {
        assert!(properties(id).transform.is_empty(), "{id}");
    }
    assert!(!properties("d").transform.is_empty());
    let animations: Vec<_> = properties("c")
        .animations
        .iter()
        .map(|animation| &animation.keyframes[1].value)
        .collect();
    assert!(
        matches!(&*animations, [AnimatedValue::Opacity(_)]),
        "{animations:?}"
    );
}

/// The second box covers the end of the first unless the inline box around that
/// one holds its level. A transform does not apply to inline boxes.
#[test]
fn inline_boxes_with_effects_hold_the_levels_of_what_is_in_them() {
    for (style, holds) in [
        ("", false),
        ("will-change: transform", false),
        ("will-change: isolation, z-index", false),
        ("will-change: opacity", true),
        ("will-change: filter", true),
        ("will-change: backdrop-filter", true),
        ("opacity: 0.5", true),
        ("filter: blur(0px)", true),
        ("isolation: isolate", true),
        ("mix-blend-mode: multiply", true),
        ("position: relative; z-index: 0", true),
    ] {
        let mut fixture = sans_page(".on { left: 0; bottom: 0; width: 6px; height: 5px }");
        let markup = format!(
            r#"<div style="height: 30px"></div><div id="d" style="position: relative">a <span id="s" style="{style}">b <b id="b" style="position: relative; z-index: 5">cccc</b><i id="a" class="on"></i></span><i id="i" style="position: relative; z-index: 1; margin-left: -15px">dddd</i></div>"#
        );
        let built = build(&mut fixture, &markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        let shared = page.rects("i")[0];
        let top = page.hits(shared.origin.x + 3.0, shared.origin.y + 6.0)[0];
        assert_eq!(top == page.ids["i"], holds, "{style}");
        // Only a relative one contains absolute boxes.
        let left = page.rects("a")[0].origin.x;
        assert_eq!(left > 0.0, style.contains("relative"), "{style}");
    }
}
