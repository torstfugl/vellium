// SPDX-License-Identifier: MIT
//! Attributes that HTML maps to style. The numbers are Chromium's.
use vellium_types::{
    NodeId,
    engine::{Query, QueryValue},
};

use super::{
    BODY, Fixture,
    editor::Edits,
    inline_tests::{Page, build},
};

const CSS: &str = "body { margin: 0 } td { font: 10px monospace }";

fn rect(page: &mut Page<'_>, id: &str) -> [f32; 4] {
    let node = NodeId::from_raw(page.ids[id]);
    let QueryValue::Rect(rect) = page.query(Query::BoundingRect(node)) else {
        panic!("a rect");
    };
    let at = rect.origin;
    [at.x, at.y, rect.size.width, rect.size.height]
}

fn style(page: &mut Page<'_>, id: &str, property: &str) -> String {
    let query = Query::ComputedStyle {
        node: NodeId::from_raw(page.ids[id]),
        pseudo: None,
        property,
    };
    let QueryValue::String(value) = page.query(query) else {
        panic!("a computed value");
    };
    value
}

/// Checks computed values of the element `x` in each markup.
fn check(cases: &[(&str, &[(&str, &str)])]) {
    for (markup, expected) in cases {
        let mut fixture = Fixture::new(CSS);
        let built = build(&mut fixture, markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        for (property, value) in *expected {
            assert_eq!(
                style(&mut page, "x", property),
                *value,
                "{markup} {property}"
            );
        }
    }
}

const SQUARE: &str =
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='40'/%3E";

#[test]
fn styles_win_over_the_size_attributes_of_an_image() {
    let sizes = r#"width="300" height="150""#;
    let sources = ["", SQUARE];
    // Without an image the attributes give the ratio, and else the image.
    for (style, expected) in [
        ("max-width: 70px; height: auto", [[70., 35.], [70., 70.]]),
        ("height: auto", [[300., 150.], [300., 300.]]),
        ("width: auto", [[300., 150.], [150., 150.]]),
        ("width: auto; height: auto", [[0., 0.], [40., 40.]]),
        ("max-width: 70px", [[70., 150.], [70., 150.]]),
        (
            "width: 100px; height: auto; aspect-ratio: 1",
            [[100., 100.]; 2],
        ),
        (
            "width: 100%; height: auto; max-height: 90px",
            [[640., 90.]; 2],
        ),
    ] {
        for (source, size) in sources.iter().zip(expected) {
            let src = if source.is_empty() {
                String::new()
            } else {
                format!(r#" src="{source}""#)
            };
            let markup =
                format!(r#"<img id="x"{src} {sizes} style="display: block; {style}"></img>"#);
            let mut fixture = Fixture::new(CSS);
            let built = build(&mut fixture, &markup);
            let pack = fixture.pack();
            let [_, _, width, height] = rect(&mut Page::open(&pack, built), "x");
            assert_eq!([width, height], size, "{markup}");
        }
    }
}

#[test]
fn attributes_map_to_the_properties_that_chromium_maps_them_to() {
    check(&[
        (
            r#"<img id="x" width="30%" height="50.5px" hspace="3" vspace="4" border="2" align="left"></img>"#,
            &[
                ("width", "192px"),
                ("height", "50.5px"),
                ("margin-left", "3px"),
                ("margin-bottom", "4px"),
                ("border-top-width", "2px"),
                ("border-top-style", "solid"),
                ("float", "left"),
                ("vertical-align", "top"),
                ("aspect-ratio", "auto"),
            ],
        ),
        (
            r#"<img id="x" width="2*" height="+10" align="absbottom"></img>"#,
            &[
                ("width", "0px"),
                ("height", "0px"),
                ("vertical-align", "bottom"),
            ],
        ),
        (
            r#"<input id="x" type="image" width="30" height="15"></input>"#,
            &[("width", "30px"), ("aspect-ratio", "auto 30 / 15")],
        ),
        (
            r#"<input id="x" width="30" hspace="3" border="7"></input>"#,
            &[("margin-left", "3px"), ("border-top-width", "2px")],
        ),
        (
            r#"<video id="x" width="30" height="15" hspace="3"></video>"#,
            &[("margin-left", "0px"), ("aspect-ratio", "auto 30 / 15")],
        ),
        (
            r#"<canvas id="x" width="30" height="15" style="width: 60px"></canvas>"#,
            &[("height", "30px"), ("aspect-ratio", "auto 30 / 15")],
        ),
        (
            r#"<hr id="x" width="50%" size="10" align="right"></hr>"#,
            &[
                ("width", "320px"),
                ("height", "8px"),
                ("margin-left", "318px"),
                ("margin-right", "0px"),
            ],
        ),
        (
            r#"<hr id="x" noshade="" size="1"></hr>"#,
            &[
                ("border-bottom-width", "0px"),
                ("border-top-style", "solid"),
                ("background-color", "rgb(128, 128, 128)"),
            ],
        ),
        (
            r#"<table id="x" width="200" height="0" bgcolor="chucknorris" border="" align="center" cellspacing="4" hspace="9"></table>"#,
            &[
                ("width", "200px"),
                ("background-color", "rgb(192, 0, 0)"),
                ("border-top-width", "1px"),
                ("border-top-style", "outset"),
                ("margin-left", "220px"),
                ("border-spacing", "4px"),
            ],
        ),
        (
            r#"<table><tr id="x" height="30" valign="TOP" align="right" bgcolor="0f0"><td>a</td></tr></table>"#,
            &[
                ("height", "30px"),
                ("vertical-align", "top"),
                ("text-align", "-webkit-right"),
                ("background-color", "rgb(0, 15, 0)"),
            ],
        ),
        (
            r#"<table border="3" cellpadding="5"><tr><td id="x" width="50" nowrap="" align="absmiddle" valign="foo">a</td></tr></table>"#,
            &[
                ("width", "50px"),
                ("padding-left", "5px"),
                ("border-left-width", "1px"),
                ("border-left-style", "inset"),
                ("white-space", "nowrap"),
                ("text-align", "center"),
                ("vertical-align", "middle"),
            ],
        ),
        // The table right around the cell counts.
        (
            r#"<table border="3" cellpadding="5"><tr><td><table><tr><td id="x">a</td></tr></table></td></tr></table>"#,
            &[("padding-left", "1px"), ("border-left-width", "0px")],
        ),
        (
            r#"<table cellpadding="5" class="t"><tr><td id="x" style="padding: 9px">a</td></tr></table>"#,
            &[("padding-left", "9px")],
        ),
        (
            r#"<p id="x" align="center">a</p>"#,
            &[("text-align", "-webkit-center")],
        ),
        (
            r#"<h1 id="x" align="middle">a</h1>"#,
            &[("text-align", "center")],
        ),
        (
            r#"<center id="x">a</center>"#,
            &[("text-align", "-webkit-center")],
        ),
    ]);
}

#[test]
fn cells_follow_the_attributes_of_the_table_that_they_are_in() {
    let mut fixture = Fixture::new(CSS);
    let built = build(
        &mut fixture,
        r#"<table id="a" cellpadding="5"><tr id="r"><td id="x" style="width: 20px">a</td></tr></table><table id="b" border="1"><tbody id="s"></tbody></table>"#,
    );
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    let mut edits = Edits::new();
    let seen = |page: &mut Page<'_>| {
        ["padding-left", "border-left-width"].map(|property| style(page, "x", property))
    };
    assert_eq!(seen(&mut page), ["5px", "0px"]);
    let width = rect(&mut page, "x")[2];
    assert_eq!(width, 30.0);

    let (table, row, section) = (page.ids["a"], page.ids["r"], page.ids["s"]);
    edits.attribute(table, "cellpadding", "8");
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(seen(&mut page), ["8px", "0px"]);
    assert_eq!(rect(&mut page, "x")[2], 36.0);

    edits.remove(table, row);
    edits.insert(section, row, 0);
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(seen(&mut page), ["1px", "1px"]);
    edits.attribute(page.ids["b"], "border", "0");
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(seen(&mut page), ["1px", "0px"]);
    assert_ne!(BODY, table);
}

#[test]
fn a_missing_image_with_alt_text_has_the_ratio_of_its_attributes() {
    for source in ["", "src=\"missing.png\" "] {
        let markup = format!(
            r#"<img id="x" alt="Photo" {source}width="300" height="150" style="max-width: 100%; height: auto"></img>"#
        );
        let mut fixture = Fixture::new(CSS);
        let built = build(&mut fixture, &markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        assert_eq!(rect(&mut page, "x")[2..], [300.0, 150.0], "{markup}");
    }
}

#[test]
fn what_can_be_dragged_is_left_out_of_a_selection() {
    for (markup, select) in [
        (r#"<p id="x" draggable="TRUE">a</p>"#, "none"),
        (r#"<p id="x" draggable="false">a</p>"#, "auto"),
        (r##"<a id="x" href="#">a</a>"##, "auto"),
        (r#"<input id="x" type="submit"></input>"#, "none"),
        (r#"<button id="x">a</button>"#, "auto"),
    ] {
        check(&[(markup, &[("user-select", select)])]);
    }
}

#[test]
fn controls_have_the_cursors_of_chromium() {
    let text = "text search tel url email password number other";
    let arrow = "range checkbox radio submit reset button hidden";
    let inputs = [(text, "text"), (arrow, "default"), ("image", "pointer")]
        .into_iter()
        .flat_map(|(types, cursor)| types.split(' ').map(move |name| (name, cursor)))
        .flat_map(|(name, cursor)| {
            let input = |state| format!(r#"<input id="x" type="{name}"{state}></input>"#);
            [
                (input(""), cursor),
                (input(r#" readonly="""#), cursor),
                (input(r#" disabled="""#), "default"),
            ]
        });
    let others = [
        (r#"<textarea id="x"></textarea>"#, "text"),
        (r#"<textarea id="x" disabled=""></textarea>"#, "default"),
        (r#"<select id="x"></select>"#, "default"),
        (r#"<button><b id="x">a</b></button>"#, "default"),
        (r#"<label id="x">a</label>"#, "default"),
        (r#"<summary id="x">a</summary>"#, "wait"),
        (r##"<a id="x" href="#">a</a>"##, "pointer"),
    ];
    let others = others.map(|(markup, cursor)| (markup.to_owned(), cursor));
    for (markup, cursor) in inputs.chain(others) {
        let markup = format!(r#"<div style="cursor: wait">{markup}</div>"#);
        check(&[(&markup, &[("cursor", cursor)])]);
    }
}
