// SPDX-License-Identifier: MIT
//! Container queries, with the results that Chromium gives.
use std::time::Duration;

use vellium_types::{
    NodeId,
    engine::{
        AnimationEventType, DocumentEngine, FrameInput, Pseudo, Query, QueryValue, SelectMode,
    },
};

use super::{
    Fixture,
    editor::{Edits, sentence},
    inline_tests::{Page, SANS, build},
    query_tests::input,
};

/// Opens a page, and edits it.
struct Editor<'a> {
    page: Page<'a>,
    edits: Edits,
    frame: FrameInput<'static>,
}

fn with_page(css: &str, markup: &str, test: impl FnOnce(Editor<'_>)) {
    let mut fixture = Fixture::new(&format!(
        "@font-face {{ font-family: Sans; src: url(/sans.woff2) }}
         body {{ margin: 0; font: 15px/20px Sans }} p {{ margin: 0 }} {css}"
    ));
    let nodes = build(&mut fixture, markup);
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    test(Editor {
        page: Page::open(&pack, nodes),
        edits: Edits::new(),
        frame: input(),
    });
}

impl Editor<'_> {
    fn id(&self, id: &str) -> NodeId {
        NodeId::from_raw(self.page.ids[id])
    }

    fn style_of(&mut self, id: &str, pseudo: Option<Pseudo>, property: &str) -> String {
        let query = Query::ComputedStyle {
            node: self.id(id),
            pseudo,
            property,
        };
        match self.page.engine.query(&self.frame, query).unwrap() {
            QueryValue::String(value) => value,
            other => panic!("{other:?}"),
        }
    }

    fn style(&mut self, id: &str, property: &str) -> String {
        self.style_of(id, None, property)
    }

    fn rect(&mut self, id: &str) -> [f32; 4] {
        let query = Query::BoundingRect(self.id(id));
        match self.page.engine.query(&self.frame, query).unwrap() {
            QueryValue::Rect(rect) => [
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
            ],
            other => panic!("{other:?}"),
        }
    }

    fn set(&mut self, id: &str, property: &str, value: &str) {
        let node = self.page.ids[id];
        self.edits.inline_style(node, property, value);
        self.edits.flush(&mut [&mut self.page.engine]);
    }

    fn class(&mut self, id: &str, value: &str) {
        let node = self.page.ids[id];
        self.edits.attribute(node, "class", value);
        self.edits.flush(&mut [&mut self.page.engine]);
    }

    /// Adds an element with an id.
    fn add(&mut self, parent: &str, tag: &str, id: &str, text: &str) {
        let node = self
            .edits
            .element(self.page.ids[parent], tag, &[("id", id)]);
        self.edits.text(node, text);
        self.page.ids.insert(id.into(), node);
        self.edits.flush(&mut [&mut self.page.engine]);
    }

    fn layout(&mut self) {
        self.page.engine.update_layout(&self.frame).unwrap();
    }

    fn passes(&mut self) -> usize {
        self.layout();
        self.page.engine.container_passes()
    }

    fn events(&mut self) -> Vec<(AnimationEventType, String)> {
        let events = self.page.engine.take_animation_events();
        let events = events.into_iter();
        events.map(|event| (event.kind, event.name)).collect()
    }
}

const RED: &str = "rgb(255, 0, 0)";
const BLUE: &str = "rgb(0, 0, 255)";
const LIME: &str = "rgb(0, 255, 0)";
const BLACK: &str = "rgb(0, 0, 0)";

#[test]
fn a_resize_that_is_read_in_the_same_task_changes_the_styles_inside() {
    let css = "#c { container-type: inline-size; width: 600px }
        #cols { display: grid; grid-template-columns: 1fr 1fr }
        @container (width <= 520px) { #cols { grid-template-columns: 1fr } #a { color: red } }";
    let markup = r#"<div id="c"><div id="cols"><p id="a">one</p><p id="b">two</p></div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.style("a", "color"), BLACK);
        assert_eq!(page.rect("b"), [300.0, 0.0, 300.0, 20.0]);
        page.set("c", "width", "520px");
        assert_eq!(page.style("a", "color"), RED);
        assert_eq!(page.rect("b"), [0.0, 20.0, 520.0, 20.0]);
        page.set("c", "width", "521px");
        assert_eq!(page.style("a", "color"), BLACK);
        assert_eq!(page.rect("b"), [260.5, 0.0, 260.5, 20.0]);
    });
}

#[test]
fn features_names_and_operators_answer_for_the_nearest_container_that_can() {
    let markup = r#"<div id="o"><div id="i"><p id="t">text</p></div></div>"#;
    let css = "#o { container: outer / size; width: 400px; height: 200px }
        #i { container: inner / inline-size; width: 300px; height: 50px }";
    let holds = [
        ("(width = 300px)", true),
        ("(width = 400px)", false),
        ("outer (width = 400px)", true),
        ("inner (width = 400px)", false),
        ("nobody (width > 0px)", false),
        // The inner one does not answer for its height.
        ("(height = 200px)", true),
        ("(width = 400px) and (height = 200px)", true),
        ("inner (height > 0px)", false),
        ("(inline-size: 300px)", true),
        ("(block-size: 200px)", true),
        ("(min-width: 300px) and (max-width: 300px)", true),
        ("(100px < width <= 300px)", true),
        ("(aspect-ratio: 2)", true),
        ("(aspect-ratio > 2 / 1)", false),
        ("(orientation: landscape)", true),
        ("(orientation: portrait)", false),
        ("not (width > 300px)", true),
        ("(width > 300px) or (width < 301px)", true),
        ("(width: 300px) and (not (width: 1px))", true),
        ("(width: 20em)", true),
        ("(width = 75cqw)", true),
        ("(nothing: 1)", false),
        ("not (nothing: 1)", false),
        ("outer", true),
        ("nobody", false),
        ("nobody, inner (width)", true),
    ];
    for (query, expected) in holds {
        let css = format!("{css} @container {query} {{ #t {{ color: red }} }}");
        with_page(&css, markup, |mut page| {
            let color = if expected { RED } else { BLACK };
            assert_eq!(page.style("t", "color"), color, "{query}");
        });
    }
}

#[test]
fn nested_rules_need_all_of_their_queries() {
    let css = "#o { container: o / inline-size; width: 400px }
        #i { container: i / inline-size; width: 50% }
        @container o (width >= 400px) { @container i (width >= 200px) { #t { color: red } } }";
    let markup = r#"<div id="o"><div id="i"><p id="t">text</p></div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.style("t", "color"), RED);
        page.set("i", "width", "199px");
        assert_eq!(page.style("t", "color"), BLACK);
        page.set("i", "width", "200px");
        assert_eq!(page.style("t", "color"), RED);
        page.set("o", "width", "399px");
        assert_eq!(page.style("t", "color"), BLACK);
    });
}

#[test]
fn units_take_the_size_of_the_container_for_each_axis() {
    let css = "#o { container-type: size; width: 400px; height: 200px }
        #i { container-type: inline-size; width: 300px; padding: 0 10px; border: 1px solid }
        #t { width: 10cqw; height: 10cqh; margin-left: 10cqi; margin-top: 10cqb;
             padding-left: 10cqmin; padding-top: 10cqmax; font-size: 5cqw }
        #c { width: 50cqw } #e { width: 10cqw; font-size: 10cqw }";
    let markup = r#"<div id="o"><div id="i"><p id="t">text</p></div></div>
        <p id="e">no container</p>"#;
    with_page(css, markup, |mut page| {
        let mut style = |property| page.style("t", property);
        assert_eq!(style("width"), "30px");
        assert_eq!(style("height"), "20px");
        assert_eq!(style("margin-left"), "30px");
        assert_eq!(style("margin-top"), "20px");
        assert_eq!(style("padding-left"), "20px");
        assert_eq!(style("padding-top"), "30px");
        assert_eq!(style("font-size"), "15px");
        // Without a container they are those of the small viewport.
        assert_eq!(page.style("e", "font-size"), "64px");
        page.set("o", "height", "100px");
        page.set("i", "width", "200px");
        assert_eq!(page.style("t", "height"), "10px");
        assert_eq!(page.style("t", "width"), "20px");
        assert_eq!(page.style("t", "font-size"), "10px");
    });
}

#[test]
fn boxes_that_cannot_contain_their_size_answer_nothing() {
    let css = "#c { container-type: size; width: 200px; height: 100px }
        @container (width >= 0px) { #t { color: red } } #t { letter-spacing: 1cqw }";
    for (display, answers) in [
        ("block", true),
        ("inline", false),
        ("inline-block", true),
        ("flex", true),
        ("inline-flex", true),
        ("grid", true),
        ("inline-grid", true),
        ("list-item", true),
        ("flow-root", true),
        ("table", false),
        ("table-cell", false),
        ("table-row", false),
        ("contents", false),
        ("none", false),
    ] {
        let markup = format!(r#"<div id="c" style="display: {display}"><p id="t">text</p></div>"#);
        with_page(css, &markup, |mut page| {
            let (color, spacing) = if answers {
                (RED, "2px")
            } else {
                (BLACK, "6.4px")
            };
            assert_eq!(page.style("t", "color"), color, "{display}");
            assert_eq!(page.style("t", "letter-spacing"), spacing, "{display}");
        });
        // The same comes of a change of the display.
        let markup = r#"<div id="c"><p id="t">text</p></div>"#;
        with_page(css, markup, |mut page| {
            for (display, color) in [(display, if answers { RED } else { BLACK }), ("block", RED)] {
                page.set("c", "display", display);
                assert_eq!(page.style("t", "color"), color, "to {display}");
            }
        });
    }
}

/// As in Chromium, `container-type` contains the size and the style of a box,
/// which also has a formatting context of its own. It is no containing block.
#[test]
fn a_container_contains_its_size_but_not_its_layout() {
    let css = "#c { width: 200px; min-height: 50px; margin: 10px }
        #m { margin-top: 30px; height: 10px }
        #a { position: absolute; left: 0; top: 0; width: 5px; height: 5px }
        #f { display: inline-flex }";
    let markup = r#"<div id="c"><div id="m"></div><div id="a"></div></div>
        <div id="f">hello</div>"#;
    for (kind, box_y, inner_y, flex) in [
        ("normal", 30.0, 30.0, [35.0, 20.0]),
        ("inline-size", 10.0, 40.0, [0.0, 20.0]),
        ("size", 10.0, 40.0, [0.0, 0.0]),
    ] {
        let css = format!("{css} #c, #f {{ container-type: {kind} }}");
        with_page(&css, markup, |mut page| {
            assert_eq!(page.rect("c"), [10.0, box_y, 200.0, 50.0], "{kind}");
            assert_eq!(page.rect("m")[1], inner_y, "{kind}");
            assert_eq!(page.rect("a"), [0.0, 0.0, 5.0, 5.0], "{kind}");
            let [.., width, height] = page.rect("f");
            assert!((width - flex[0]).abs() < 4.0, "{kind} {width}");
            assert_eq!(height, flex[1], "{kind}");
            assert_eq!(page.style("c", "contain"), "none");
        });
    }
}

#[test]
fn containers_in_flex_and_grid_boxes_settle_with_the_space_they_get() {
    let css = "#f { display: flex; width: 600px } #g { display: grid; width: 600px;
             grid-template-columns: 200px 1fr }
        .c { container-type: inline-size; flex: 1 } .side { width: 100px }
        p { width: 50cqw; height: 10px } @container (width >= 400px) { p { height: 40px } }";
    let markup = r#"<div id="f"><div class="side"></div><div class="c" id="a"><p id="p">x</p></div>
        </div><div id="g"><div class="c"><p id="q">x</p></div><div class="c" id="b"><p id="r">x</p></div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.rect("p"), [100.0, 0.0, 250.0, 40.0]);
        assert_eq!(page.rect("a"), [100.0, 0.0, 500.0, 40.0]);
        assert_eq!(page.rect("q"), [0.0, 40.0, 100.0, 10.0]);
        assert_eq!(page.rect("r"), [200.0, 40.0, 200.0, 40.0]);
        page.set("g", "grid-template-columns", "201px 1fr");
        page.set("f", "width", "480px");
        assert_eq!(page.rect("p"), [100.0, 0.0, 190.0, 10.0]);
        assert_eq!(page.rect("r"), [201.0, 10.0, 199.5, 10.0]);
    });
}

#[test]
fn a_page_with_containers_in_each_other_settles_from_the_outside_in() {
    let css = "div { container-type: inline-size } #a { width: 512px }
        @container (width >= 1px) { div { width: 50cqw } p { width: 50cqw } }";
    let markup = r#"<div id="a"><div id="b"><div id="d"><div id="e"><p id="p">x</p></div></div>
        </div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.rect("p")[2], 32.0);
        assert_eq!(page.passes(), 4);
        page.set("a", "width", "256px");
        assert_eq!(page.rect("p")[2], 16.0);
        assert_eq!(page.passes(), 4);
    });
}

#[test]
fn a_resize_that_changes_no_answer_restyles_nothing() {
    let css = "#c { container-type: inline-size; width: 600px } .x { width: 20px }
        @container (width <= 520px) { p { color: red } }
        @container (width > 900px) { p { color: blue } }";
    let markup = r#"<div id="c"><p id="p">text</p><p>more</p></div>"#;
    with_page(css, markup, |mut page| {
        page.set("c", "width", "530px");
        assert_eq!(page.passes(), 0);
        page.set("c", "width", "510px");
        assert_eq!(page.passes(), 1);
        page.set("c", "width", "400px");
        assert_eq!(page.passes(), 0);
        assert_eq!(page.style("p", "color"), RED);
    });
}

/// Boxes around a container, its style, and the width and height it answers.
#[test]
fn a_height_that_is_not_set_counts_as_that_of_an_empty_box() {
    let cases = [
        ("", "min-height: 40px", [640.0, 0.0]),
        (
            "",
            "min-height: 40px; padding: 5px; border: 1px solid",
            [628.0, 0.0],
        ),
        ("", "height: 100px; max-height: 40px", [640.0, 40.0]),
        ("", "height: 10px; min-height: 40px", [640.0, 40.0]),
        ("", "display: flex; min-height: 40px", [640.0, 0.0]),
        ("display: flex; height: 70px", "flex: 1", [640.0, 70.0]),
        ("display: flex; min-height: 70px", "flex: 1", [640.0, 70.0]),
        (
            "display: flex; height: 70px; flex-direction: column",
            "flex: 1",
            [640.0, 70.0],
        ),
        (
            "display: flex; min-height: 70px; flex-direction: column",
            "flex: 1",
            [640.0, 0.0],
        ),
        ("", "aspect-ratio: 2; width: 100px", [100.0, 50.0]),
        ("height: 80px", "height: 50%", [640.0, 40.0]),
        ("min-height: 80px", "height: 50%", [640.0, 0.0]),
        (
            "height: 80px; position: relative",
            "position: absolute; inset: 0",
            [640.0, 80.0],
        ),
        (
            "height: 80px; position: relative",
            "position: absolute; min-height: 30px; min-width: 20px",
            [20.0, 0.0],
        ),
        (
            "",
            "height: 50px; width: 100px; overflow: auto; scrollbar-gutter: stable",
            [85.0, 50.0],
        ),
        (
            "",
            "height: 50px; width: 100px; overflow: hidden; scrollbar-gutter: stable both-edges",
            [70.0, 50.0],
        ),
        (
            "",
            "height: 50px; width: 100px; overflow-x: scroll",
            [100.0, 35.0],
        ),
        (
            "",
            "height: 50px; width: 100px; overflow: auto scroll",
            [85.0, 50.0],
        ),
    ];
    let css = "#c { container-type: size } #t { letter-spacing: 100cqw; text-indent: 100cqh }
        #h { height: 50% }";
    for (around, style, [width, height]) in cases {
        let markup = format!(
            r#"<div style="{around}"><div id="c" style="{style}"><p id="t">x</p><div id="h"></div></div></div>"#
        );
        with_page(css, &markup, |mut page| {
            let found = (
                page.style("t", "letter-spacing"),
                page.style("t", "text-indent"),
            );
            let expected = (format!("{width}px"), format!("{height}px"));
            assert_eq!(found, expected, "{around} / {style}");
            // The scrollbars of the container itself take room from what is in it.
            if !style.contains("overflow") {
                assert_eq!(page.rect("h")[3], height / 2.0, "{around} / {style}");
            }
        });
    }
}

/// As in Chromium, what a container asks about never includes the room that
/// its own `auto` scrollbar takes up, or the answer could take it away again.
#[test]
fn an_auto_scrollbar_of_the_container_does_not_count() {
    let css = "#c { container-type: inline-size; width: 300px; height: 100px; overflow: auto }
        #t { height: 50px; margin-right: 0; padding-left: 10cqw }
        @container (width >= 300px) { #t { height: 200px } }";
    let markup = r#"<div id="c"><div id="t"></div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.rect("t")[3], 200.0);
        assert_eq!(page.style("t", "padding-left"), "30px");
        page.set("c", "width", "299px");
        assert_eq!(page.rect("t")[2..], [299.0, 50.0]);
        page.set("c", "overflow", "scroll");
        assert_eq!(page.style("t", "padding-left"), "28.4px");
    });
}

/// The scrollbar of a box around the container comes with one answer and goes
/// with the other. The page has to stop somewhere.
#[test]
fn an_answer_that_takes_itself_back_ends() {
    let css = "#s { width: 300px; height: 100px; overflow: auto }
        #c { container-type: inline-size } #t { height: 50px }
        @container (width >= 300px) { #t { height: 200px } }";
    let markup = r#"<div id="s"><div id="c"><div id="t"></div></div></div>"#;
    with_page(css, markup, |mut page| {
        // Chromium keeps the scrollbar, and the answer that goes with it.
        assert_eq!(page.rect("t")[2..], [285.0, 50.0]);
        page.set("s", "width", "299px");
        assert_eq!(page.rect("t")[2..], [299.0, 50.0]);
        page.set("s", "width", "300px");
        assert_eq!(page.rect("t")[2..], [285.0, 50.0]);
    });
}

/// Without a scrollbar to keep, too: the taller answer moves a sibling to a
/// second column, which leaves the container the width for the shorter one.
#[test]
fn a_size_that_never_settles_does_not_hold_up_the_page() {
    let css = "#f { display: flex; flex-flow: column wrap; width: 400px; height: 100px }
        #c { container-type: inline-size } #t, #s { height: 40px }
        #i { container-type: inline-size; display: none }
        @container (width > 300px) { #t { height: 80px } #i { display: block } #p { color: red } }";
    let markup = r#"<div id="f"><div id="c"><div id="t"></div><div id="i"><p id="p">x</p></div></div><div id="s"></div></div>"#;
    with_page(css, markup, |mut page| {
        assert!(page.passes() < 70);
        page.set("f", "height", "200px");
        assert_eq!(page.rect("t")[2..], [400.0, 80.0]);
        assert_eq!(page.style("p", "color"), RED);
        assert!(page.passes() < 4);
    });
}

#[test]
fn pseudo_elements_ask_the_element_and_elements_do_not_ask_themselves() {
    let css = "#o { container-type: inline-size; width: 600px }
        #c { container-type: inline-size; width: 300px }
        #c::before { content: 'a'; display: block; width: 50cqw }
        @container (width = 300px) { #c::before { color: red } #c { color: blue } }";
    with_page(
        css,
        r#"<div id="o"><div id="c"></div></div>"#,
        |mut page| {
            assert_eq!(page.style_of("c", Some(Pseudo::Before), "width"), "150px");
            assert_eq!(page.style_of("c", Some(Pseudo::Before), "color"), RED);
            assert_eq!(page.style("c", "color"), BLACK);
            page.set("c", "width", "310px");
            assert_eq!(page.style_of("c", Some(Pseudo::Before), "width"), "155px");
            assert_eq!(page.style_of("c", Some(Pseudo::Before), "color"), BLACK);
            page.set("o", "width", "300px");
            assert_eq!(page.style("c", "color"), BLUE);
        },
    );
}

#[test]
fn elements_that_become_containers_or_change_their_name_get_other_answers() {
    let css = "#o { container: one / inline-size; width: 400px } #i { width: 300px }
        @container (width = 400px) { #t { color: red } }
        @container (width = 300px) { #t { color: blue } }
        @container two (width > 0px) { #t { color: lime } }";
    let markup = r#"<div id="o"><div id="i"><p id="t">text</p></div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.style("t", "color"), RED);
        page.set("i", "container-type", "inline-size");
        assert_eq!(page.style("t", "color"), BLUE);
        page.set("i", "container-name", "one two");
        assert_eq!(page.style("t", "color"), LIME);
        page.set("i", "container-type", "normal");
        assert_eq!(page.style("t", "color"), RED);
        page.set("o", "container-name", "two");
        assert_eq!(page.style("t", "color"), LIME);
        page.set("o", "container", "none");
        assert_eq!(page.style("t", "color"), BLACK);
        page.set("i", "container", "two / size");
        assert_eq!(page.style("t", "color"), LIME);
    });
}

const TRANSITION: &str = "#c { container-type: inline-size; width: 300px }
    p { color: rgb(0, 0, 0); transition: color 1s linear }
    p.a { color: rgb(0, 200, 0) }
    @container (width >= 400px) { p { color: rgb(200, 0, 0) } p.a { color: rgb(100, 0, 0) } }";

#[test]
fn an_answer_starts_a_transition() {
    use AnimationEventType::{TransitionRun, TransitionStart};
    with_page(
        TRANSITION,
        r#"<div id="c"><p id="t">text</p></div>"#,
        |mut page| {
            page.set("c", "width", "500px");
            assert_eq!(page.style("t", "color"), BLACK);
            page.layout();
            let started = [TransitionRun, TransitionStart].map(|kind| (kind, "color".to_owned()));
            assert_eq!(page.events(), started);
            page.frame.tick.vsync += Duration::from_millis(500);
            assert_eq!(page.style("t", "color"), "rgb(100, 0, 0)");
            page.frame.tick.vsync += Duration::from_millis(600);
            assert_eq!(page.style("t", "color"), "rgb(200, 0, 0)");
        },
    );
}

/// The styles that a page has between two layouts of one update are not there
/// for it, so no transition starts from them or towards them.
#[test]
fn only_the_last_style_of_an_update_starts_transitions() {
    use AnimationEventType::{TransitionRun, TransitionStart};
    with_page(
        TRANSITION,
        r#"<div id="c"><p id="t">text</p></div>"#,
        |mut page| {
            let node = page.page.ids["t"];
            page.edits.attribute(node, "class", "a");
            page.set("c", "width", "500px");
            page.layout();
            let started = [TransitionRun, TransitionStart].map(|kind| (kind, "color".to_owned()));
            assert_eq!(page.events(), started);
            page.frame.tick.vsync += Duration::from_millis(500);
            assert_eq!(page.style("t", "color"), "rgb(50, 0, 0)");
        },
    );
    // Neither does one from an element that is new.
    with_page(TRANSITION, r#"<div id="c"></div>"#, |mut page| {
        let node = page.page.ids["c"];
        page.edits.inline_style(node, "width", "500px");
        page.add("c", "p", "t", "text");
        assert_eq!(page.style("t", "color"), "rgb(200, 0, 0)");
        assert_eq!(page.events(), []);
    });
    // Or one in a container that is.
    with_page(
        TRANSITION,
        r#"<div id="c" style="width: 500px"><p id="t">text</p></div>"#,
        |mut page| {
            assert_eq!(page.style("t", "color"), "rgb(200, 0, 0)");
            page.set("c", "display", "none");
            page.layout();
            page.set("c", "display", "block");
            assert_eq!(page.style("t", "color"), "rgb(200, 0, 0)");
            assert_eq!(page.events(), []);
        },
    );
    // Or one that was moved, which starts from its starting style.
    let start = "@starting-style { .s { color: rgb(0, 0, 200) } }";
    for (class, color, half) in [
        ("", "rgb(200, 0, 0)", "rgb(200, 0, 0)"),
        ("s", "rgb(0, 0, 200)", "rgb(100, 0, 100)"),
    ] {
        with_page(
            &format!("{TRANSITION} {start}"),
            &format!(r#"<div id="c"><p id="t" class="{class}">text</p></div>"#),
            |mut page| {
                page.layout();
                page.frame.tick.vsync += Duration::from_millis(1100);
                page.layout();
                page.events();
                let [c, t] = ["c", "t"].map(|id| page.page.ids[id]);
                page.edits.remove(c, t);
                page.edits.insert(c, t, 0);
                page.set("c", "width", "500px");
                assert_eq!(page.style("t", "color"), color);
                page.frame.tick.vsync += Duration::from_millis(500);
                assert_eq!(page.style("t", "color"), half);
            },
        );
    }
}

#[test]
fn content_that_comes_later_goes_by_the_size() {
    let css = "#c { container-type: inline-size; width: 600px } p { height: 20px }
        @container (width >= 500px) { p { height: 50px; width: 10cqw } }";
    with_page(css, r#"<div id="c"></div>"#, |mut page| {
        page.add("c", "p", "a", "text");
        assert_eq!(page.rect("a"), [0.0, 0.0, 60.0, 50.0]);
        // The size of the container is known.
        assert_eq!(page.passes(), 0);
        page.set("c", "display", "none");
        page.layout();
        page.add("c", "p", "b", "text");
        assert_eq!(page.style("b", "color"), BLACK);
        page.set("c", "width", "400px");
        page.set("c", "display", "block");
        assert_eq!(page.rect("b"), [0.0, 20.0, 400.0, 20.0]);
    });
}

#[test]
fn animations_variables_and_scrollbars_follow_the_size() {
    let css = "#c { container-type: inline-size; width: 200px }
        @keyframes k { from { width: 10cqw } to { width: 50cqw } }
        #a { animation: k 1s -0.5s linear paused }
        #d { container-type: inline-size; width: 50px; --w: 50cqw; --r: 50cqw }
        @property --r { syntax: '<length>'; inherits: true; initial-value: 0px }
        #v { width: var(--w); height: var(--r) }
        #s { overflow: scroll; height: 40px; width: 100px } #s::-webkit-scrollbar { width: 20px }
        @container (width > 300px) { #s::-webkit-scrollbar { width: 3px }
            #f::placeholder { color: red } }";
    let markup = r#"<div id="c"><div id="a"></div><div id="d"><div id="v"></div></div>
        <div id="s"><p id="p">x</p></div><input id="f" placeholder="x"></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.rect("a")[2], 60.0);
        assert_eq!(page.rect("v")[2..], [25.0, 100.0]);
        assert_eq!(page.rect("p")[2], 80.0);
        page.set("c", "width", "400px");
        assert_eq!(page.rect("a")[2], 120.0);
        assert_eq!(page.rect("v")[2..], [25.0, 200.0]);
        assert_eq!(page.rect("p")[2], 97.0);
        assert_eq!(page.style_of("f", Some(Pseudo::Placeholder), "color"), RED);
    });
}

/// Values of the body and the root element that the viewport takes.
#[test]
fn a_container_keeps_what_the_viewport_would_take_from_the_body() {
    let canvas = |css: &str| {
        let mut color = None;
        with_page(css, "", |page| {
            let (tree, _) = page.page.engine.snapshot();
            let canvas = &tree.nodes[&tree.root].style.art.background_color;
            color = Some(canvas.alpha != 0.0);
        });
        color.unwrap()
    };
    assert!(canvas("body { background: red }"));
    assert!(!canvas(
        "body { background: red; container-type: inline-size }"
    ));
    assert!(!canvas(
        "html { container-type: size } body { background: red }"
    ));
    assert!(canvas(
        "html { container-type: inline-size; background: red }"
    ));
    assert!(canvas("html { contain: paint; background: red }"));
}

#[test]
fn the_page_can_be_a_container() {
    let css = "html { container-type: inline-size } #t { height: 600px; width: 100cqw }
        @container (width < 630px) { #t { color: red } }";
    with_page(css, r#"<p id="t">x</p>"#, |mut page| {
        // The scrollbar of the viewport is not that of the root element.
        assert_eq!(page.rect("t")[2], 625.0);
        assert_eq!(page.style("t", "color"), RED);
        page.set("t", "height", "20px");
        assert_eq!(page.rect("t")[2], 640.0);
        assert_eq!(page.style("t", "color"), BLACK);
    });
}

/// A script can draw on a canvas before any layout found the size of a
/// container around it.
#[test]
fn a_canvas_in_a_new_container_has_the_font_and_color_around_it() {
    with_page("", r#"<div id="o"></div>"#, |mut page| {
        let around = page.page.ids["o"];
        let style = "container-type: inline-size; font-size: 20px; color: rgb(1, 2, 3)";
        let container = page.edits.element(around, "div", &[("style", style)]);
        let canvas = page.edits.element(container, "canvas", &[]);
        page.edits.flush(&mut [&mut page.page.engine]);
        let css: Vec<_> = "2em serif".encode_utf16().collect();
        let engine = &mut page.page.engine;
        // Has the styles brought up to date, but no layout.
        let selector = Query::Selector {
            scope: NodeId::from_raw(around),
            selector: "canvas",
            mode: SelectMode::First,
        };
        engine.query(&page.frame, selector).unwrap();
        let canvas = NodeId::from_raw(canvas);
        let font = engine.parse_canvas_font(canvas, &css).unwrap();
        assert_eq!(String::from_utf16_lossy(&font), "40px serif");
        let color: Vec<_> = "currentcolor".encode_utf16().collect();
        assert_eq!(engine.parse_color(canvas, &color), Some([1, 2, 3, 255]));
    });
}

#[test]
fn style_queries_follow_the_custom_properties_of_the_parent() {
    let css = "@container style(--x: y) { p { color: red } }
        @container style(--n > 2) { p { width: 20px } }
        @container named style(--x: z) { p { color: blue } }";
    let markup = r#"<div id="o" style="container-name: named; --x: y"><div id="i">
        <p id="t">text</p></div></div>"#;
    with_page(css, markup, |mut page| {
        assert_eq!(page.style("t", "color"), RED);
        page.set("i", "--x", "other");
        assert_eq!(page.style("t", "color"), BLACK);
        page.set("i", "--n", "3");
        assert_eq!(page.style("t", "width"), "20px");
        page.set("o", "--x", "z");
        assert_eq!(page.style("t", "color"), BLUE);
        page.class("i", "none");
        assert_eq!(page.style("t", "color"), BLUE);
    });
}

/// A long column where every paragraph has a rule that asks a container. The
/// elements that `containers` selects are some.
fn with_editor(paragraphs: usize, containers: &str, test: impl FnOnce(Editor<'_>, &[u32])) {
    let css = format!(
        "{containers} {{ container-type: inline-size }}
         #c {{ width: 600px }} p {{ margin: 0 0 8px }}
         #cols {{ display: grid; grid-template-columns: 1fr 1fr }}
         @container (width <= 520px) {{ #cols {{ grid-template-columns: 1fr }} }}
         @container (width <= 300px) {{ p {{ margin: 0 }} b {{ color: red }} }}"
    );
    let markup = r#"<div id="c"><div id="cols"><div>one</div><div>two</div></div>
        <div id="column"></div></div>"#;
    with_page(&css, markup, |mut page| {
        let column = page.page.ids["column"];
        let texts: Vec<_> = (0..paragraphs)
            .map(|index| {
                let paragraph = page.edits.element(column, "p", &[]);
                let bold = page.edits.element(paragraph, "b", &[]);
                page.edits.text(bold, "Bold");
                page.edits.text(paragraph, &sentence(index, 9 + index % 20))
            })
            .collect();
        page.edits.flush(&mut [&mut page.page.engine]);
        page.layout();
        test(page, &texts);
    });
}

/// What a keystroke does must not grow with the page, also where all of it
/// depends on a container.
#[test]
fn typing_in_a_long_container_costs_what_it_does_in_a_short_one() {
    let work = |containers: &str, paragraphs: usize| {
        let mut work = Vec::new();
        with_editor(paragraphs, containers, |mut page, texts| {
            for (step, words) in [9, 10, 40, 12].into_iter().enumerate() {
                let text = texts[paragraphs / 2 + step % 2];
                page.edits.set_text(text, &sentence(step, words));
                page.edits.flush(&mut [&mut page.page.engine]);
                assert_eq!(page.passes(), 0);
                let counts = page.page.engine.layout_counts();
                work.push([
                    counts.layouts_recomputed + counts.segments_recomputed,
                    counts.paragraphs_shaped,
                    counts.boxes_visited,
                ]);
            }
        });
        work
    };
    for containers in ["#c", "#c, p"] {
        let [short, long] = [500, 5000].map(|paragraphs| work(containers, paragraphs));
        for (short, long) in short.iter().zip(&long) {
            let mut work = short.iter().zip(long);
            let grows = work.any(|(&short, &long)| long > short * 2 + 8);
            assert!(!grows, "{containers}: {short:?} {long:?}");
        }
    }
}

#[test]
#[ignore = "prints timings"]
fn container_cost() {
    use std::time::Instant;
    for paragraphs in [1000, 10_000] {
        for containers in ["none", "#c", "#c, p"] {
            let start = Instant::now();
            with_editor(paragraphs, containers, |mut page, texts| {
                println!("{paragraphs} {containers:<5} open {:?}", start.elapsed());
                let mut time =
                    |name: &str, runs: usize, edit: &mut dyn FnMut(usize, &mut Editor<'_>)| {
                        let mut samples: Vec<_> = (0..runs)
                            .map(|run| {
                                edit(run, &mut page);
                                let start = Instant::now();
                                page.edits.flush(&mut [&mut page.page.engine]);
                                page.layout();
                                start.elapsed()
                            })
                            .collect();
                        samples.sort();
                        let passes = page.page.engine.container_passes();
                        println!(
                            "{paragraphs} {containers:<5} {name} {:?} passes={passes}",
                            samples[runs / 2]
                        );
                    };
                time("type", 101, &mut |run, page| {
                    page.edits
                        .set_text(texts[paragraphs / 2], &sentence(run, 9));
                });
                let node = |page: &Editor<'_>| page.page.ids["c"];
                time("resize", 5, &mut |run, page| {
                    let width = format!("{}px", 600 + run);
                    page.edits.inline_style(node(page), "width", &width);
                });
                time("resize across 520px", 5, &mut |run, page| {
                    let width = ["520px", "521px"][run % 2];
                    page.edits.inline_style(node(page), "width", width);
                });
                time("resize across 300px", 5, &mut |run, page| {
                    let width = ["300px", "301px"][run % 2];
                    page.edits.inline_style(node(page), "width", width);
                });
            });
        }
    }
}

#[test]
fn a_fixed_box_has_its_insets_from_the_viewport() {
    let css = "#m { margin: 30px } #a, #b { position: fixed; top: 10px; left: 12px; width: 20px; height: 20px }";
    let markup = r#"<div id="m"><div id="a"><div id="b"></div></div></div>"#;
    with_page(css, markup, |mut page| {
        let right = page.style("a", "right");
        for id in ["a", "b"] {
            assert_eq!(page.style(id, "top"), "10px");
            assert_eq!(page.style(id, "left"), "12px");
            assert_eq!(page.style(id, "right"), right);
        }
        assert_eq!(right, format!("{}px", super::VIEWPORT.width - 32.0));
    });
}

/// They can have the same rules and still not the same style.
#[test]
fn containers_that_are_alike_have_styles_for_their_own_sizes() {
    let css = "#g { display: grid; grid-template-columns: 100px 400px 300px }
        .c { container-type: inline-size }
        .c::before { content: 'a'; display: block; width: 50cqw }
        .d { width: 50cqw }
        @container (width > 200px) { .c::after { content: 'b' } .d { color: red } }";
    let container = |id| {
        format!(
            r#"<div class="c" id="{id}"><section id="s{id}"><p class="d" id="d{id}">a</p></section></div>"#
        )
    };
    let markup = ["a", "b", "c"].map(container).concat();
    let markup = format!(r#"<div id="g">{markup}</div>"#);
    with_page(css, &markup, |mut page| {
        let mut check = |widths: [u32; 3]| {
            let columns = widths.map(|width| format!("{width}px")).join(" ");
            page.set("g", "grid-template-columns", &columns);
            for (id, width) in ["a", "b", "c"].into_iter().zip(widths) {
                let half = format!("{}px", width / 2);
                let (after, color) = if width > 200 {
                    ("\"b\"", RED)
                } else {
                    ("none", BLACK)
                };
                assert_eq!(page.style_of(id, Some(Pseudo::Before), "width"), half);
                assert_eq!(page.style_of(id, Some(Pseudo::After), "content"), after);
                let inner = format!("d{id}");
                assert_eq!(page.style(&inner, "width"), half);
                assert_eq!(page.style(&inner, "color"), color);
            }
        };
        check([100, 400, 300]);
        check([400, 100, 300]);
        check([300, 300, 100]);
    });
}
