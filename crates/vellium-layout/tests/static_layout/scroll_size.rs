// SPDX-License-Identifier: MIT
//! What boxes scroll, without transforms. The sizes are the ones Chromium gives.
use super::{
    Fixture,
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
