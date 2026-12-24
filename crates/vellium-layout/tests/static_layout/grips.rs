// SPDX-License-Identifier: MIT
//! The grip of the CSS `resize` property.
use vellium_types::{
    NodeId, Point,
    engine::{Query, QueryValue},
};

use super::{
    Fixture,
    inline_tests::{Page, build},
};

#[test]
fn the_grip_takes_hold_in_the_corner_of_the_padding_box() {
    let mut fixture = Fixture::new(
        "body { margin: 0 } div { width: 100px; height: 80px; overflow: auto; resize: both; border: 10px solid }
         #b { direction: rtl; resize: horizontal } #c { resize: none } #d { overflow: visible }
         p { margin: 0; height: 300px }",
    );
    let built = build(
        &mut fixture,
        r#"<div id="a"><p id="p"></p></div><div id="b"></div><div id="c"></div><div id="d"></div>"#,
    );
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    let mut grip = |id: &str, x: f32, y: f32| {
        let node = NodeId::from_raw(page.ids[id]);
        let QueryValue::String(grip) = page.query(Query::ResizeGrip(node, Point { x, y })) else {
            panic!("a grip");
        };
        grip
    };
    // The box is 120 by 100, and its corner starts 25 px before its edges.
    for (id, x, y, holds) in [
        ("a", 109., 89., true),
        ("a", 95., 75., true),
        ("a", 94., 80., false),
        ("a", 111., 80., false),
        ("b", 12., 188., true),
        ("b", 100., 188., false),
        ("c", 105., 285., false),
        ("d", 105., 385., false),
    ] {
        assert_eq!(!grip(id, x, y).is_empty(), holds, "{id} {x} {y}");
    }
    assert!(grip("b", 12., 188.).contains(r#""axes":[true,false],"left":true"#));
    // It is over the content.
    let (a, p) = (page.ids["a"], page.ids["p"]);
    assert_eq!(page.hits(90., 85.)[0], p);
    assert_eq!(page.hits(97., 85.)[0], a);
}
