// SPDX-License-Identifier: MIT
//! `<col>` and `<colgroup>`, and the heights of row groups. The numbers are
//! Chromium's.
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query, QueryValue},
    fragment::{BorderStyle, FragmentContent},
    render::resource_channel,
};

use super::{
    Fixture,
    editor::Edits,
    incremental::{Random, dump},
    inline_tests::{Page, build},
    query_tests::input,
};

const CSS: &str = "body { margin: 0 } table { border-spacing: 2px } td { padding: 0 }
    td div { width: 20px; height: 10px }";
const ROW: &str =
    r#"<tr><td id="x"><div></div></td><td id="y"><div></div></td><td id="z"><div></div></td></tr>"#;

fn rect(page: &mut Page<'_>, id: &str) -> [f32; 4] {
    let node = NodeId::from_raw(page.ids[id]);
    let QueryValue::Rect(rect) = page.query(Query::BoundingRect(node)) else {
        panic!("a rect");
    };
    let at = rect.origin;
    [at.x, at.y, rect.size.width, rect.size.height]
}

type Rects<'a> = &'a [(&'a str, [f32; 4])];

#[test]
fn columns_have_widths_borders_and_a_place() {
    let cases: &[(&str, &str, Rects<'_>)] = &[
        (
            "",
            r#"<col id="a" style="width: 50px"></col><col id="b" style="width: 5px"></col>"#,
            &[
                ("t", [0., 0., 98., 14.]),
                ("a", [2., 2., 50., 10.]),
                ("b", [54., 2., 20., 10.]),
                ("x", [2., 2., 50., 10.]),
                ("z", [76., 2., 20., 10.]),
            ],
        ),
        (
            "",
            r#"<colgroup id="g" style="width: 40px"><col id="a"></col><col id="b" style="width: 60px"></col></colgroup><colgroup id="h" span="3" style="width: 33px"></colgroup>"#,
            &[
                ("t", [0., 0., 211., 14.]),
                ("g", [2., 2., 102., 10.]),
                ("a", [2., 2., 40., 10.]),
                ("b", [44., 2., 60., 10.]),
                ("h", [106., 2., 103., 10.]),
                ("z", [106., 2., 33., 10.]),
            ],
        ),
        // Columns after the cells need a width to take room.
        (
            "",
            r#"<col></col><col></col><col></col><col id="a" width="30"></col><col id="b"></col>"#,
            &[
                ("t", [0., 0., 100., 14.]),
                ("a", [68., 2., 30., 10.]),
                ("b", [2., 2., 0., 0.]),
            ],
        ),
        (
            "table-layout: fixed; width: 300px",
            r#"<col id="a" style="width: 10%"></col><col id="b" width="30"></col><col id="c"></col><col id="e"></col>"#,
            &[
                ("a", [2., 2., 29., 10.]),
                ("b", [33., 2., 30., 10.]),
                ("c", [65., 2., 115.5, 10.]),
                ("e", [182.5, 2., 115.5, 10.]),
            ],
        ),
        (
            "direction: rtl; width: 98px; position: absolute; left: 0",
            r#"<col id="a" style="width: 50px"></col><col id="b" style="width: 5px"></col>"#,
            &[
                ("a", [46., 2., 50., 10.]),
                ("b", [24., 2., 20., 10.]),
                ("z", [2., 2., 20., 10.]),
            ],
        ),
        (
            "border-collapse: collapse",
            r#"<colgroup id="g" style="border: 4px solid red"><col id="a" style="border: 8px solid lime"></col><col id="b"></col></colgroup><col id="c"></col>"#,
            &[
                ("t", [0., 0., 80., 26.]),
                ("g", [4., 4., 54., 18.]),
                ("a", [4., 4., 28., 18.]),
                ("b", [32., 4., 26., 18.]),
                ("c", [58., 4., 22., 18.]),
            ],
        ),
        (
            "border-collapse: collapse",
            r#"<col id="a" span="2" style="border: 4px solid red"></col><col id="b"></col>"#,
            &[
                ("t", [0., 0., 72., 18.]),
                ("a", [2., 2., 48., 14.]),
                ("y", [26., 2., 24., 14.]),
            ],
        ),
    ];
    for (style, columns, expected) in cases {
        let mut fixture = Fixture::new(CSS);
        let markup = format!(r#"<table id="t" style="{style}">{columns}{ROW}</table>"#);
        let built = build(&mut fixture, &markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        for (id, expected) in *expected {
            assert_eq!(rect(&mut page, id), *expected, "{id} in {markup}");
        }
    }
}

#[test]
fn a_changed_column_lays_the_table_out_again() {
    let mut fixture = Fixture::new(CSS);
    let markup = format!(r#"<table id="t"><col id="a" width="50"></col>{ROW}</table>"#);
    let built = build(&mut fixture, &markup);
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    let mut edits = Edits::new();
    let (table, column) = (page.ids["t"], page.ids["a"]);
    assert_eq!(rect(&mut page, "x")[2], 50.0);
    edits.attribute(column, "width", "70");
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(rect(&mut page, "x")[2], 70.0);
    edits.attribute(column, "span", "2");
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(rect(&mut page, "y")[2], 70.0);
    assert_eq!(rect(&mut page, "a"), [2., 2., 142., 10.]);
    edits.remove(table, column);
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(rect(&mut page, "x")[2], 20.0);
    assert_eq!(rect(&mut page, "a"), [0.; 4]);
}

#[test]
fn borders_of_columns_win_over_those_of_the_table_only() {
    let mut fixture = Fixture::new(CSS);
    let built = build(
        &mut fixture,
        &format!(
            r#"<table id="t" style="border-collapse: collapse; border: 4px solid"><colgroup style="border: 4px dashed"><col style="border: 4px dotted"></col><col></col></colgroup>{ROW}</table>"#
        ),
    );
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    let table = page.ids["t"];
    rect(&mut page, "t");
    let (tree, _) = page.engine.snapshot();
    let content = &super::find(tree, table).content;
    let FragmentContent::Collapsed(borders) = content else {
        panic!("collapsed borders, not {content:?}");
    };
    // Solid wins over dashed and dashed over dotted at the same width.
    let vertical: Vec<_> = borders
        .iter()
        .filter(|border| border.vertical)
        .map(|border| (border.rect.origin.x, border.side.side.style))
        .collect();
    assert_eq!(
        vertical,
        [
            (0.0, BorderStyle::Solid),
            (24.0, BorderStyle::Dotted),
            (48.0, BorderStyle::Dashed),
            (72.0, BorderStyle::Solid),
        ]
    );
}

#[test]
fn a_row_group_with_a_height_gives_it_to_its_rows() {
    let mut fixture = Fixture::new(CSS);
    let built = build(
        &mut fixture,
        r#"<table style="height: 200px"><tbody style="height: 70px"><tr><td id="x"><div></div></td></tr><tr style="height: 30px"><td id="y"><div></div></td></tr></tbody><tbody><tr><td id="z"><div></div></td></tr></tbody></table>"#,
    );
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    assert_eq!(rect(&mut page, "x"), [2., 2., 20., 38.]);
    assert_eq!(rect(&mut page, "y"), [2., 42., 20., 30.]);
    assert_eq!(rect(&mut page, "z"), [2., 74., 20., 124.]);
}

/// The areas are those that Chromium fills, from the column's own place.
#[test]
fn a_column_draws_its_background_in_each_cell_that_starts_in_it() {
    let red = "background: red";
    let cases: &[(&str, &str, &str, &[[f32; 4]])] = &[
        ("", red, "", &[[0., 0., 20., 10.], [0., 12., 20., 10.]]),
        (
            "",
            red,
            "position: relative; left: 9px",
            &[[9., 0., 20., 10.], [0., 12., 20., 10.]],
        ),
        (
            "",
            red,
            "transform: translateX(9px)",
            &[[0., 0., 20., 10.], [0., 12., 20., 10.]],
        ),
        ("", red, "visibility: hidden", &[[0., 12., 20., 10.]]),
        (
            "",
            "visibility: hidden; opacity: 0.5; border-radius: 9px; background: red",
            "",
            &[[0., 0., 20., 10.], [0., 12., 20., 10.]],
        ),
        ("", "width: 20px", "", &[]),
    ];
    for &(table, column, cell, expected) in cases {
        let mut fixture = Fixture::new(CSS);
        let markup = format!(
            r#"<table id="t" style="{table}"><col id="a" style="{column}"></col><tr id="r"><td id="x" style="{cell}"><div></div></td><td><div></div></td></tr><tr><td colspan="1"><div></div></td></tr></table>"#
        );
        let built = build(&mut fixture, &markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        page.engine.update_layout(&input()).unwrap();
        let id = NodeId::from_raw(page.ids["a"]);
        let tree = page.engine.snapshot().0;
        let drawn = tree.nodes.values().find(|fragment| fragment.owner == id);
        let areas = drawn.map_or_else(Vec::new, |fragment| {
            let FragmentContent::Cells(cells) = &fragment.content else {
                panic!("the cells of a column");
            };
            assert_eq!(fragment.style.properties.opacity, 1.0);
            let rects = cells.iter().map(|cell| cell.rect);
            rects
                .map(|r| [r.origin.x, r.origin.y, r.size.width, r.size.height])
                .collect()
        });
        assert_eq!(areas, expected, "{markup}");
        // The column still has its place, and all it draws is under the rows.
        assert_eq!(rect(&mut page, "a"), [2., 2., 20., 22.], "{markup}");
        let tree = page.engine.snapshot().0;
        let table = NodeId::from_raw(page.ids["t"]);
        let table = tree.nodes.values().find(|f| f.owner == table).unwrap();
        if let Some(first) = drawn_first(tree, table).filter(|_| !expected.is_empty()) {
            assert_eq!(first, id, "{markup}");
        }
    }
}

fn drawn_first(
    tree: &vellium_types::fragment::FragmentTree,
    table: &vellium_types::fragment::Fragment,
) -> Option<NodeId> {
    Some(tree.nodes.get(table.children.first()?)?.owner)
}

/// A cell can be kept while the table around it becomes one that collapses its
/// borders, where it draws its background inside of them.
#[test]
fn a_kept_cell_follows_a_table_that_starts_to_collapse_its_borders() {
    let pack = Fixture::new(
        "tbody { border-collapse: collapse } td { background: red }
         .out tbody { position: absolute }",
    )
    .pack();
    let engine = |full| {
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        let url = "https://app.test/index.html".parse().unwrap();
        let engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        engine.with_full_layout(full)
    };
    let (mut updated, mut reference) = (engine(false), engine(true));
    let mut edits = Edits::new();
    let around = edits.element(super::BODY, "div", &[]);
    let group = edits.element(around, "tbody", &[]);
    edits.element(group, "td", &[]);
    for class in ["", "out", ""] {
        edits.attribute(around, "class", class);
        edits.flush(&mut [&mut updated, &mut reference]);
        let [new, expected] = [&mut updated, &mut reference].map(|engine| {
            engine.update_layout(&input()).unwrap();
            dump(engine.snapshot().0)
        });
        assert_eq!(new, expected, "{class:?}");
    }
}

/// Text beside the anonymous table has it built again.
#[test]
fn a_kept_cell_has_room_for_its_scrollbar_beside_shared_borders() {
    let pack = Fixture::new(
        "body { margin: 0; border-collapse: collapse; font: 15px/20px \"Liberation Sans\" }
         td { padding: 0; border: 4px solid; overflow: hidden scroll }
         td div { width: 30px; height: 20px }",
    )
    .pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let around = edits.element(super::BODY, "div", &[]);
    let text = edits.text(around, "");
    let cell = edits.element(around, "td", &[]);
    edits.element(cell, "div", &[]);
    for content in ["", "a", "", "b"] {
        edits.set_text(text, content);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let rect = Query::BoundingRect(NodeId::from_raw(cell));
        let QueryValue::Rect(rect) = engine.query(&input(), rect).unwrap() else {
            panic!("a rect");
        };
        assert_eq!(
            (rect.size.width, rect.size.height),
            (49.0, 24.0),
            "{content:?}"
        );
    }
}

/// Random edits of a table with columns that draw, and with inline boxes of
/// both directions in its cells, give what a full layout gives.
/// `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
#[test]
fn random_edits_to_tables_with_columns_match_a_full_layout() {
    const COLUMNS: [&str; 6] = [
        "",
        "background: red",
        "background: linear-gradient(red, blue); width: 50px",
        "width: 30px",
        "visibility: hidden; background: lime",
        "visibility: collapse",
    ];
    const ROWS: [&str; 6] = [
        "",
        "position: relative; top: 3px",
        "transform: translate(9px, 4px)",
        "background: yellow",
        "height: 40px",
        "visibility: collapse",
    ];
    const CELLS: [&str; 7] = [
        "",
        "padding: 10%",
        "visibility: hidden",
        "position: relative; left: 10%",
        "width: 70px; vertical-align: bottom",
        "direction: rtl",
        "border-radius: 4px; padding-left: 5%",
    ];
    const INLINE: [&str; 5] = [
        "",
        "padding: 0 3px 0 9px; border: 1px solid",
        "direction: rtl; margin-left: 5px",
        "direction: rtl; unicode-bidi: isolate; padding-left: 7px",
        "border-left: 4px solid",
    ];
    const TEXTS: [&str; 6] = [
        "note",
        " every note ",
        "שלום",
        "note שלום b",
        "",
        "שלום עולם 12 a",
    ];
    /// An element with the styles it can have.
    type Styled = (u32, &'static [&'static str]);
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..30".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let pack = Fixture::new(
        "body { margin: 0; font: 15px/20px sans-serif } .shared { border-collapse: collapse }
         .shared td { border: 3px solid }",
    )
    .pack();
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let engine = |full| {
            let (send, updates) = resource_channel();
            std::mem::forget(updates);
            let url = "https://app.test/index.html".parse().unwrap();
            let engine = StaticDocument::from_pack(&pack, url, send).unwrap();
            engine.with_full_layout(full)
        };
        let (mut updated, mut reference) = (engine(false), engine(true));
        let mut edits = Edits::new();
        let class = ["", "shared"][random.below(2)];
        let table = edits.element(super::BODY, "table", &[("class", class)]);
        let group = edits.element(table, "colgroup", &[]);
        let mut styled: Vec<Styled> = vec![(group, &COLUMNS)];
        for _ in 0..3 {
            styled.push((edits.element(group, "col", &[]), &COLUMNS));
        }
        let mut texts = Vec::new();
        let mut rows = Vec::new();
        let row =
            |edits: &mut Edits, styled: &mut Vec<Styled>, texts: &mut Vec<u32>, before: u32| {
                let row = edits.create("tr");
                for _ in 0..3 {
                    let cell = edits.element(row, "td", &[]);
                    texts.push(edits.text(cell, "a "));
                    let inline = edits.element(cell, "span", &[("style", INLINE[1])]);
                    texts.push(edits.text(inline, "b"));
                    texts.push(edits.text(cell, " c"));
                    styled.push((cell, &CELLS));
                    styled.push((inline, &INLINE));
                }
                styled.push((row, &ROWS));
                edits.insert(table, row, before);
                row
            };
        for _ in 0..3 {
            rows.push(row(&mut edits, &mut styled, &mut texts, 0));
        }
        let mut log = Vec::new();
        for step in 0..30 {
            for _ in 0..=random.below(3) {
                match random.below(12) {
                    0 => {
                        let before = random.pick(&rows);
                        rows.push(row(&mut edits, &mut styled, &mut texts, before));
                        log.push(format!("a row before {before}"));
                    }
                    1 => {
                        let last = rows.pop().filter(|_| !rows.is_empty());
                        if let Some(last) = last {
                            edits.remove(table, last);
                            log.push(format!("no row {last}"));
                        } else {
                            rows.push(row(&mut edits, &mut styled, &mut texts, 0));
                        }
                    }
                    2..=4 => {
                        let (text, new) = (random.pick(&texts), random.pick(&TEXTS));
                        edits.set_text(text, new);
                        log.push(format!("text {text} = {new:?}"));
                    }
                    _ => {
                        let (node, styles) = styled[random.below(styled.len())];
                        let style = styles[random.below(styles.len())];
                        edits.attribute(node, "style", style);
                        log.push(format!("style {node} = {style}"));
                    }
                }
            }
            edits.flush(&mut [&mut updated, &mut reference]);
            let [new, expected] = [&mut updated, &mut reference].map(|engine| {
                engine.update_layout(&input()).unwrap();
                dump(engine.snapshot().0)
            });
            let differs = new.lines().zip(expected.lines()).find(|(a, b)| a != b);
            assert!(
                new == expected,
                "seed {seed}, step {step}: {differs:?}\n{}",
                log.join("\n")
            );
        }
    }
}
