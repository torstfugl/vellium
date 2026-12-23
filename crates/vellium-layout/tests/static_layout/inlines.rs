// SPDX-License-Identifier: MIT
//! Boxes on lines, with the numbers the pinned Chromium gives.
use super::*;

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
