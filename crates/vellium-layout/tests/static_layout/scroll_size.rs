// SPDX-License-Identifier: MIT
//! What boxes scroll, without transforms. The sizes are the ones Chromium gives.
use vellium_layout::StaticDocument;
use vellium_types::render::resource_channel;

use super::{
    BODY, Fixture,
    editor::Edits,
    query_tests::input,
    transform_overflow_tests::{CSS, page, sizes},
};

/// The styles of boxes in each other, and the scroll and client size of the
/// first one.
type Case = (&'static [&'static str], [i32; 4]);

fn check(cases: &[Case]) {
    let pack = Fixture::new(CSS).pack();
    let mut wrong = Vec::new();
    for (styles, expected) in cases {
        let (mut engine, nodes) = page(&pack, &mut Edits::new(), styles);
        let found = sizes(&mut engine, &input(), nodes[0]);
        if found != *expected {
            wrong.push(format!("{styles:?}: {found:?}, not {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn relative_boxes_count_where_they_were_too() {
    check(&[
        (
            &["", "position: relative; left: -30px; width: 200px"],
            [200, 45, 100, 45],
        ),
        (
            &["", "position: relative; top: -30px; height: 200px"],
            [85, 200, 85, 60],
        ),
        (
            &["", "position: relative; left: 30px; width: 200px"],
            [230, 45, 100, 45],
        ),
        (
            &["", "position: relative; left: -300px; width: 200px"],
            [200, 45, 100, 45],
        ),
        (
            &[
                "direction: rtl",
                "position: relative; left: 30px; width: 200px",
            ],
            [200, 45, 100, 45],
        ),
        (
            &[
                "display: flex",
                "position: relative; left: -30px; width: 200px",
            ],
            [200, 45, 100, 45],
        ),
        (
            &[
                "display: grid",
                "position: relative; left: -30px; width: 200px",
            ],
            [200, 45, 100, 45],
        ),
        (
            &["", "", "position: relative; left: -30px; width: 200px"],
            [170, 45, 100, 45],
        ),
        (
            &[
                "",
                "position: relative; left: -30px; width: 200px; transform: translateX(10px)",
            ],
            [200, 45, 100, 45],
        ),
    ]);
}

#[test]
fn the_end_margins_of_boxes_count() {
    check(&[
        (
            &["", "width: 200px; height: 100px; margin: 4px"],
            [208, 108, 85, 45],
        ),
        (
            &["padding: 5px", "width: 200px; height: 100px; margin: 4px"],
            [218, 118, 95, 55],
        ),
        (
            &["direction: rtl", "width: 200px; margin: 4px"],
            [208, 48, 85, 45],
        ),
        (
            &["display: flex", "width: 200px; margin: 4px"],
            [208, 48, 85, 45],
        ),
        (
            &["", "width: 200px; margin: 0 -10px 0 0"],
            [200, 45, 100, 45],
        ),
        (
            &["padding: 5px", "height: 80px; margin-bottom: -10px"],
            [95, 85, 95, 70],
        ),
        (
            &["", "height: auto", "height: 80px; margin-bottom: 4px"],
            [85, 84, 85, 60],
        ),
        (
            &[
                "",
                "height: 80px; margin-bottom: 20px",
                "height: 90px; margin-bottom: 30px",
            ],
            [85, 100, 85, 60],
        ),
        (&["", "margin: 70px 0 0 0; height: 0"], [85, 70, 85, 60]),
        (
            &[
                "",
                "width: 200px; margin: 4px; transform: translateX(-20px)",
            ],
            [208, 48, 85, 45],
        ),
        (
            &[
                "",
                "width: 90px; margin: 14px; transform: translate(30px, 40px)",
            ],
            [134, 94, 85, 45],
        ),
        (
            &[
                "padding: 6px",
                "position: relative; left: 3px; top: 4px; width: 200px; height: 200px",
            ],
            [212, 212, 97, 57],
        ),
        (
            &[
                "",
                "position: relative; left: -20px; top: -20px; width: 200px; height: 100px; margin: 4px",
            ],
            [208, 108, 85, 45],
        ),
    ]);
}

#[test]
fn boxes_with_no_height_need_room_to_scroll_to() {
    check(&[
        (&["height: 0", "width: 200px; height: 0"], [100, 0, 100, 0]),
        (
            &["height: 0", "width: 200px; height: 20px"],
            [200, 20, 85, 0],
        ),
        (&["", "width: 200px; height: 0"], [200, 45, 100, 45]),
        (
            &["width: 0; overflow: hidden", "width: 200px; height: 0"],
            [200, 60, 0, 60],
        ),
    ]);
}

#[test]
fn empty_grid_tracks_count() {
    check(&[
        (
            &["display: grid; grid-template-columns: 200px 200px", ""],
            [400, 45, 100, 45],
        ),
        (
            &["display: grid; grid-template-rows: 200px 200px", ""],
            [85, 400, 85, 60],
        ),
        (
            &["display: grid; grid-template-columns: 200px 200px; padding: 7px"],
            [414, 59, 114, 59],
        ),
        (
            &[
                "display: grid; grid-template-columns: 200px 200px; gap: 7px",
                "",
            ],
            [407, 45, 100, 45],
        ),
        (
            &[
                "display: grid; grid-template-columns: 200px 200px; direction: rtl",
                "",
            ],
            [400, 45, 100, 45],
        ),
        (
            &[
                "display: grid; grid-template-columns: 200px 200px; justify-content: center",
                "",
            ],
            [250, 45, 100, 45],
        ),
        (
            &[
                "display: grid; grid-template-columns: 200px 200px; justify-content: end",
                "",
            ],
            [100, 60, 100, 60],
        ),
        (
            &[
                "display: grid; grid-template-columns: repeat(auto-fit, 200px)",
                "",
            ],
            [200, 45, 100, 45],
        ),
        (
            &[
                "display: grid; grid-template-columns: 50px; padding: 10px",
                "width: 200px; margin: 4px",
            ],
            [214, 68, 105, 65],
        ),
        (
            &[
                "display: grid; grid-template-columns: 200px 200px",
                "transform: translateX(5px)",
            ],
            [400, 45, 100, 45],
        ),
        (
            &["", "display: grid; grid-template-columns: 200px 200px", ""],
            [100, 60, 100, 60],
        ),
    ]);
}

#[test]
fn reversed_flex_containers_scroll_back_from_their_end() {
    check(&[
        (
            &["display: flex; flex-direction: row-reverse", "width: 200px"],
            [200, 45, 100, 45],
        ),
        (
            &[
                "display: flex; flex-direction: column-reverse",
                "height: 200px",
            ],
            [85, 200, 85, 60],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse; direction: rtl",
                "width: 200px",
            ],
            [200, 45, 100, 45],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse; padding: 5px",
                "width: 200px; margin: 4px",
            ],
            [218, 58, 95, 55],
        ),
        (
            &[
                "display: flex; flex-direction: column-reverse; padding: 5px",
                "height: 200px; margin: 4px",
            ],
            [95, 218, 95, 70],
        ),
        (
            &["display: flex; flex-wrap: wrap-reverse", "height: 200px"],
            [85, 200, 85, 60],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse; justify-content: center",
                "width: 200px",
            ],
            [150, 45, 100, 45],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse; justify-content: flex-end",
                "width: 200px",
            ],
            [100, 60, 100, 60],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse; overflow: hidden",
                "width: 200px",
            ],
            [200, 60, 100, 60],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse; overflow: visible",
                "width: 200px",
            ],
            [100, 60, 100, 60],
        ),
        (
            &[
                "display: flex; flex-direction: row-reverse",
                "width: 200px; transform: translateX(-20px)",
            ],
            [220, 45, 100, 45],
        ),
    ]);
}

#[test]
fn less_than_half_a_pixel_does_not_scroll() {
    check(&[
        (&["", "width: 100.4px"], [100, 60, 100, 60]),
        (&["", "height: 60.49px"], [100, 60, 100, 60]),
        (&["", "width: 100.5px"], [101, 45, 100, 45]),
        (&["", "height: 60.6px"], [85, 61, 85, 60]),
        (&["width: 100.3px", "width: 100.6px"], [101, 45, 100, 45]),
        (&["width: 100.5px", "width: 101px"], [101, 60, 101, 60]),
        (
            &["margin-left: 0.5px", "width: 100.4px"],
            [100, 60, 100, 60],
        ),
        (
            &[
                "position: relative",
                "position: absolute; top: 0; left: 0; width: 100.4px",
            ],
            [100, 60, 100, 60],
        ),
        (&["direction: rtl", "width: 100.4px"], [100, 60, 100, 60]),
        (
            &[
                "display: flex; flex-direction: column-reverse",
                "height: 60.4px",
            ],
            [100, 60, 100, 60],
        ),
        (
            &["overflow: hidden", "width: 100.4px; height: 60.4px"],
            [100, 60, 100, 60],
        ),
    ]);
}

/// A long stack is laid out in segments, which add up their own boxes.
#[test]
fn long_stacks_count_margins_and_relative_boxes() {
    let pack = Fixture::new(
        "body { margin: 0 } #scroll { width: 100px; height: 60px; overflow: auto; padding: 5px }
         #scroll > div { height: 10px }",
    )
    .pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let scroll = edits.element(BODY, "div", &[("id", "scroll")]);
    let rows: Vec<_> = (0..200)
        .map(|_| edits.element(scroll, "div", &[]))
        .collect();
    for (row, style, expected) in [
        (0, "", [95, 2010, 95, 70]),
        (199, "margin: 4px 0", [95, 2018, 95, 70]),
        (150, "width: 200px; margin-right: 30px", [240, 2018, 95, 55]),
        (
            150,
            "width: 200px; position: relative; left: -150px",
            [210, 2018, 95, 55],
        ),
        (199, "position: relative; top: -300px", [210, 2010, 95, 55]),
        (199, "height: 0; margin: 30px 0 40px", [210, 2040, 95, 55]),
        (150, "margin-bottom: 700px", [95, 2740, 95, 70]),
        (151, "margin-top: -690px", [95, 2220, 95, 70]),
    ] {
        edits.attribute(rows[row], "style", style);
        edits.flush(&mut [&mut engine]);
        assert_eq!(
            sizes(&mut engine, &input(), scroll),
            expected,
            "{row} {style}"
        );
        let counts = engine.layout_counts();
        assert_eq!(counts.stacks_rejected.iter().sum::<u64>(), 0, "{counts}");
    }
}

/// Whatever its direction, a line that wraps ends without its space.
#[test]
fn a_space_where_a_line_wraps_is_nothing_to_scroll_to() {
    let pack = Fixture::new(CSS).pack();
    for (direction, text) in [
        ("rtl", "while note continues while every note"),
        (
            "ltr",
            "\u{5d0}\u{5d1}\u{5d2} \u{5d3}\u{5d4}\u{5d5} \u{5d6}\u{5d7}\u{5d8} \u{5d9}\u{5dc}",
        ),
        (
            "rtl",
            "\u{5d0}\u{5d1}\u{5d2} \u{5d3}\u{5d4}\u{5d5} \u{5d6}\u{5d7}\u{5d8} \u{5d9}\u{5dc}",
        ),
        ("ltr", "while note continues while every note"),
    ] {
        let mut edits = Edits::new();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let style = format!("overflow: auto; direction: {direction}; height: 400px");
        let port = edits.element(BODY, "div", &[("style", &style)]);
        edits.text(port, text);
        for step in 0..120 {
            let width = 100.0 + step as f32 * 0.7;
            edits.inline_style(port, "width", &format!("{width}px"));
            edits.flush(&mut [&mut engine]);
            let [scroll, _, client, _] = sizes(&mut engine, &input(), port);
            assert_eq!(scroll, client, "{direction}, {width}px, {text}");
        }
    }
}
