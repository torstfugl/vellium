// SPDX-License-Identifier: MIT
use super::{
    BODY, Fixture,
    editor::{Edits, sentence},
    find,
    transform_overflow_tests::sizes,
};
use std::{collections::HashMap, time::Instant};
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Rect, Size,
    engine::{DocumentEngine, FrameInput, Query, QueryValue, ScrollbarTheme},
    journal::Opcode,
    render::{FrameTick, Viewport, resource_channel},
};

pub(super) fn input(theme: ScrollbarTheme) -> FrameInput<'static> {
    let now = Instant::now();
    let mut frame = FrameInput {
        tick: FrameTick {
            sequence: 1,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport: Viewport {
                css: super::VIEWPORT,
                device: [640, 480],
                scale: 1.0,
                epoch: 1,
            },
        },
        media: Default::default(),
        scroll: Default::default(),
    };
    frame.media.scrollbars.theme = theme;
    frame
}

#[test]
fn gutters_size_the_formatting_context_and_keep_authored_edges() {
    for display in ["block", "flex", "grid", "table-cell"] {
        for (sizing, width, height) in [("content-box", 110.0, 90.0), ("border-box", 100.0, 80.0)] {
            let mut fixture = Fixture::new(&format!("body {{margin:0}} #port {{display:{display}; position:relative;
                width:100px;height:80px;box-sizing:{sizing};overflow:scroll; padding:3px;border:2px solid;}}
                #port::-webkit-scrollbar {{ background:red }}
                #port::-webkit-scrollbar:vertical {{ width:23.7px }}
                #port::-webkit-scrollbar:horizontal {{ height:11px }}
                #abs {{position:absolute;inset:0}}"));
            let port = fixture.element(BODY, "div", &[("id", "port")]);
            let abs = fixture.element(port, "div", &[("id", "abs")]);
            let tree = super::layout(&fixture.pack());
            let f = find(&tree, port);
            assert_eq!(
                f.border_box.size,
                vellium_types::Size { width, height },
                "{display} {sizing}"
            );
            assert_eq!((f.border.right, f.padding.right), (2.0, 3.0));
            let scroll = f.scroll.as_deref().unwrap();
            assert_eq!((scroll.gutter.right, scroll.gutter.bottom), (23.0, 11.0));
            assert_eq!(
                scroll.scrollport,
                Rect::new(
                    f.border_box.origin.x + 2.0,
                    f.border_box.origin.y + 2.0,
                    width - 27.0,
                    height - 15.0
                )
            );
            assert_eq!(
                find(&tree, abs).border_box,
                scroll.scrollport,
                "{display} {sizing}"
            );
        }
    }
}

#[test]
fn auto_gutters_settle_overflow_and_reset_on_resize_or_theme_change() {
    let mut f = Fixture::new(
        "body {margin:0} #outer {width:100px;height:100px;overflow:auto}
        #inner {width:100vw;height:100px;overflow:auto} #child {width:100px;height:101px}",
    );
    let outer = f.element(BODY, "div", &[("id", "outer")]);
    let inner = f.element(outer, "div", &[("id", "inner")]);
    f.element(inner, "div", &[("id", "child")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input(ScrollbarTheme::Fluent);
    for (viewport, theme, inner_gutters, outer_gutters) in [
        (100.0, ScrollbarTheme::Fluent, (15.0, 15.0), (0.0, 0.0)),
        (140.0, ScrollbarTheme::Fluent, (15.0, 0.0), (15.0, 15.0)),
        (140.0, ScrollbarTheme::MacOverlay, (0.0, 0.0), (0.0, 0.0)),
        (100.0, ScrollbarTheme::MacLegacy, (15.0, 15.0), (0.0, 0.0)),
    ] {
        frame.tick.viewport.css.width = viewport;
        frame.media.scrollbars.theme = theme;
        engine.update_layout(&frame).unwrap();
        let (tree, _) = engine.snapshot();
        for (id, want) in [(inner, inner_gutters), (outer, outer_gutters)] {
            let g = find(tree, id).scroll.as_deref().unwrap().gutter;
            assert_eq!(
                (g.right, g.bottom),
                want,
                "node {id}, viewport {viewport}, {theme:?}"
            );
        }
    }
}

#[test]
fn reserves_stable_inline_edges_and_intrinsic_width() {
    let mut f = Fixture::new(
        "body {margin:0} .p {width:100px;height:80px;scrollbar-gutter:stable both-edges}
       .p::-webkit-scrollbar {width:23px;height:11px} #rtl {direction:rtl;scrollbar-gutter:stable}
       #intr {display:inline-block;overflow-y:scroll} #intr::-webkit-scrollbar {width:12px}
       #intr div {width:52px;height:9px} #table {display:table;overflow:scroll}
       #fit {width:100px;height:80px;overflow:auto;padding:5px} #fit div {width:100%;height:80px}",
    );
    let hidden = f.element(BODY, "div", &[("class", "p"), ("style", "overflow:hidden")]);
    let rtl = f.element(
        BODY,
        "div",
        &[("id", "rtl"), ("class", "p"), ("style", "overflow:auto")],
    );
    let clip = f.element(BODY, "div", &[("class", "p"), ("style", "overflow:clip")]);
    let table = f.element(BODY, "div", &[("id", "table"), ("class", "p")]);
    let fit = f.element(BODY, "div", &[("id", "fit")]);
    f.element(fit, "div", &[]);
    let intr = f.element(BODY, "div", &[("id", "intr")]);
    f.element(intr, "div", &[]);
    let tree = super::layout(&f.pack());
    for (id, left, right) in [
        (hidden, 23.0, 23.0),
        (rtl, 23.0, 0.0),
        (clip, 0.0, 0.0),
        (table, 0.0, 0.0),
        (fit, 0.0, 0.0),
    ] {
        let g = find(&tree, id).scroll.as_deref().unwrap().gutter;
        assert_eq!((g.left, g.right, g.bottom), (left, right, 0.0), "node {id}");
    }
    assert_eq!(find(&tree, intr).border_box.size.width, 64.0);
}

#[test]
fn standard_overrides_and_small_boxes_bound_the_used_gutter() {
    let mut f = Fixture::new(
        "body{margin:0} .p {width:100px;height:80px;overflow:scroll}
       .p::-webkit-scrollbar {width:23px;height:11px} .tiny {width:5px;height:4px;padding:3px}
       .axis, .custom {width:100px;height:80px;overflow:scroll}
       .axis::-webkit-scrollbar:vertical {width:23px}
       .custom::-webkit-scrollbar {background:red}
       #parent {width:10px;height:10px} #rel {width:50%;height:40%}",
    );
    let axis = f.element(BODY, "div", &[("class", "axis")]);
    let custom = f.element(BODY, "div", &[("class", "custom")]);
    let colored = f.element(
        BODY,
        "div",
        &[("class", "p"), ("style", "scrollbar-color:red blue")],
    );
    let thin = f.element(
        BODY,
        "div",
        &[("class", "p"), ("style", "scrollbar-width:thin")],
    );
    let none = f.element(
        BODY,
        "div",
        &[("class", "p"), ("style", "scrollbar-width:none")],
    );
    let tiny = f.element(BODY, "div", &[("class", "p tiny")]);
    let parent = f.element(BODY, "div", &[("id", "parent")]);
    let rel = f.element(parent, "div", &[("class", "p"), ("id", "rel")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    for theme in [
        ScrollbarTheme::Fluent,
        ScrollbarTheme::MacOverlay,
        ScrollbarTheme::MacLegacy,
    ] {
        engine.update_layout(&input(theme)).unwrap();
        let (tree, _) = engine.snapshot();
        for (node, px) in [
            (axis, theme.gutter(false)),
            (
                custom,
                if theme == ScrollbarTheme::MacOverlay {
                    16.0
                } else {
                    theme.gutter(false)
                },
            ),
            (thin, theme.gutter(true)),
            (none, 0.0),
            (colored, theme.gutter(false)),
        ] {
            let g = find(tree, node).scroll.as_deref().unwrap().gutter;
            assert_eq!((g.right, g.bottom), (px, px));
        }
        // As in Chromium, padding gives way to the scrollbar below it only.
        for (node, width, height) in [(tiny, 11.0, 10.0), (rel, 5.0, 4.0)] {
            let f = find(tree, node);
            let g = f.scroll.as_deref().unwrap().gutter;
            assert_eq!((g.right, g.bottom), (5.0, height));
            assert_eq!(
                (f.border_box.size.width, f.border_box.size.height),
                (width, height)
            );
        }
    }
}

#[test]
fn hidden_scrollbars_keep_the_full_port_and_scrollable_contents() {
    let mut fixture = Fixture::new(
        "#port {width:100px;height:80px;overflow:auto}
        #port::-webkit-scrollbar {width:23px;height:11px}
        #port div {width:150px;height:160px}",
    );
    let port = fixture.element(BODY, "div", &[("id", "port")]);
    fixture.element(port, "div", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    for (visible, width, height) in [(false, 100.0, 80.0), (true, 77.0, 69.0)] {
        engine = engine.with_visible_scrollbars(visible);
        engine
            .update_layout(&input(ScrollbarTheme::Fluent))
            .unwrap();
        let scroll = find(engine.snapshot().0, port).scroll.as_deref().unwrap();
        assert_eq!(
            (scroll.scrollport.size.width, scroll.scrollport.size.height),
            (width, height)
        );
        assert_eq!(
            (scroll.content.size.width, scroll.content.size.height),
            (150.0, 160.0)
        );
        assert!(scroll.scroll_x && scroll.scroll_y);
    }
}

#[test]
fn viewport_geometry_distinguishes_reserved_space_from_visible_bars() {
    use vellium_types::{
        NodeId,
        engine::{Query, QueryValue},
    };
    for (html, body, tall, left, right, bottom, client, vw) in [
        ("", "", true, 0., 15., 0., 305, 320.),
        (
            "direction:rtl;scrollbar-width:thin",
            "",
            true,
            0.,
            10.,
            0.,
            310,
            320.,
        ),
        (
            "scrollbar-gutter:stable both-edges",
            "",
            false,
            15.,
            15.,
            0.,
            320,
            290.,
        ),
        (
            "scrollbar-gutter:stable both-edges",
            "",
            true,
            15.,
            15.,
            0.,
            305,
            290.,
        ),
        ("", "overflow:hidden", true, 0., 0., 0., 320, 320.),
        ("overflow:scroll", "", false, 0., 15., 15., 305, 305.),
        ("", "overflow:scroll", false, 0., 15., 15., 305, 320.),
        (
            "overflow:auto",
            "height:100px;overflow:auto",
            true,
            0.,
            0.,
            0.,
            320,
            320.,
        ),
    ] {
        for quirks in [false, true] {
            let height = if tall { 500 } else { 10 };
            let mut fixture = Fixture::new(&format!(
                "html {{{html}}} body {{margin:0;{body}}} #child {{height:{height}px}}
                #fixed {{position:fixed;inset:0}} #units {{position:fixed;width:100vw}}"
            ));
            fixture.quirks = quirks;
            fixture.element(BODY, "div", &[("id", "child")]);
            let fixed = fixture.element(BODY, "div", &[("id", "fixed")]);
            let units = fixture.element(BODY, "div", &[("id", "units")]);
            let pack = fixture.pack();
            let (send, _updates) = resource_channel();
            let mut engine =
                StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send)
                    .unwrap();
            let mut frame = input(ScrollbarTheme::Fluent);
            frame.tick.viewport.css = vellium_types::Size {
                width: 320.,
                height: 220.,
            };
            engine.update_layout(&frame).unwrap();
            let tree = engine.snapshot().0;
            let root = tree.nodes[&tree.root].scroll.clone().unwrap();
            assert_eq!(
                (root.gutter.left, root.gutter.right, root.gutter.bottom),
                (left, right, bottom),
                "{html} / {body} quirks {quirks}"
            );
            assert_eq!(find(tree, fixed).border_box, root.scrollport);
            assert_eq!(find(tree, units).border_box.size.width, vw);
            assert_eq!(
                engine
                    .query(&frame, Query::Scrollport(NodeId::from_raw(1)))
                    .unwrap(),
                QueryValue::Rect(root.scrollport)
            );
            let owner = if quirks { BODY } else { super::HTML };
            let QueryValue::BoxMetrics(metrics) = engine
                .query(&frame, Query::BoxMetrics(NodeId::from_raw(owner)))
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(
                (metrics.client_width, metrics.client_height),
                (client, 220 - bottom as i32)
            );
        }
    }
}

#[test]
fn documents_reconcile_their_own_root_scroll_offsets_after_resize() {
    use vellium_types::{NodeId, Point, ScrollOffset};
    let pack = Fixture::new("html{direction:rtl}body{margin:0;width:400px;height:500px}").pack();
    let open = || {
        let (send, _updates) = resource_channel();
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap()
    };
    let (mut parent, mut child) = (open(), open());
    let mut frame = input(ScrollbarTheme::Fluent);
    let mut other = input(ScrollbarTheme::MacOverlay);
    frame.tick.viewport.css.width = 300.;
    frame.tick.viewport.css.height = 200.;
    let offsets = [ScrollOffset {
        owner: vellium_types::DocumentId::ROOT.node(NodeId::from_raw(1)),
        offset: Point { x: -250., y: 400. },
        generation: 7,
    }];
    frame.scroll.offsets = &offsets;
    parent.update_layout(&frame).unwrap();
    other.tick.viewport.css = frame.tick.viewport.css;
    child.update_layout(&other).unwrap();
    let root = |engine: &StaticDocument<'_>| {
        let tree = engine.snapshot().0;
        tree.nodes[&tree.root].scroll.clone().unwrap()
    };
    assert_eq!(root(&parent).offset, Point { x: -115., y: 315. });
    assert_eq!(root(&child).offset, Point::default());
    assert_eq!(root(&child).gutter.right, 0.);
    frame.tick.viewport.css = super::VIEWPORT;
    frame.scroll.offsets = &[];
    parent.update_layout(&frame).unwrap();
    assert_eq!(root(&parent).offset, Point { x: 0., y: 20. });
    assert!(root(&parent).generation > 7);
}

#[test]
fn publishes_used_scrollbar_parts_and_their_interaction_styles() {
    use vellium_types::fragment::{PaintColor, ScrollbarPart as Part};
    let mut f = Fixture::new(
        "body{margin:0} .port{overflow:scroll;width:100px;height:100px}
        .port::-webkit-scrollbar{width:16px;height:13px}
        .port::-webkit-scrollbar-thumb{background:red;border:2px solid black;border-radius:3px}
        .port::-webkit-scrollbar-thumb:hover{background:lime}
        .port::-webkit-scrollbar-thumb:active{background:yellow}
        .port::-webkit-scrollbar-button:vertical:start:increment{display:block;height:8px}
        .port::-webkit-scrollbar-button:horizontal{display:none}
        .other, .port::-webkit-scrollbar-track-piece, .more::-webkit-nonsense{background:blue}
        .port::-webkit-scrollbar-track-piece:end{background:lime}
        #standard{scrollbar-color:blue lime} #none{scrollbar-width:none}",
    );
    let custom = f.element(BODY, "div", &[("class", "port")]);
    f.element(custom, "div", &[("style", "width:200px;height:200px")]);
    let standard = f.element(BODY, "div", &[("class", "port"), ("id", "standard")]);
    let none = f.element(BODY, "div", &[("class", "port"), ("id", "none")]);
    let tree = super::layout(&f.pack());
    let bars = find(&tree, custom)
        .style
        .box_paint
        .scrollbars
        .as_ref()
        .unwrap();
    assert_eq!(bars.thickness, [13., 16.]);
    let parts = bars.custom.as_ref().unwrap();
    assert_eq!(
        parts[1][Part::Corner as usize][0]
            .as_ref()
            .unwrap()
            .background,
        PaintColor::srgb(1., 1., 1., 1.)
    );
    let states = &parts[1][Part::Thumb as usize];
    let rgb = |r, g, b| PaintColor::srgb(r, g, b, 1.);
    for (style, color) in states
        .iter()
        .zip([rgb(1., 0., 0.), rgb(0., 1., 0.), rgb(1., 1., 0.)])
    {
        let style = style.as_ref().unwrap();
        assert_eq!(style.background, color);
        assert_eq!(style.widths, [2.; 4]);
        assert_eq!(style.radii[0].x.px, 3.);
    }
    assert_eq!(
        parts[1][Part::StartIncrement as usize][0]
            .as_ref()
            .unwrap()
            .length,
        8.
    );
    assert!(parts[0][Part::StartDecrement as usize][0].is_none());
    for (part, color) in [
        (Part::StartPiece, rgb(0., 0., 1.)),
        (Part::EndPiece, rgb(0., 1., 0.)),
    ] {
        let style = parts[1][part as usize][0].as_ref().unwrap();
        assert_eq!(style.background, color);
    }
    assert!(parts[1][Part::Track as usize][0].is_none());
    let standard = find(&tree, standard)
        .style
        .box_paint
        .scrollbars
        .as_ref()
        .unwrap();
    assert_eq!(standard.colors, Some([rgb(0., 0., 1.), rgb(0., 1., 0.)]));
    assert!(standard.custom.is_none());
    assert!(find(&tree, none).style.box_paint.scrollbars.is_none());
}

#[test]
fn custom_buttons_and_thumb_minima_follow_the_platform() {
    use vellium_types::fragment::ScrollbarPart as Part;
    let mut f=Fixture::new("#p{width:100px;height:120px;overflow:scroll}#p::-webkit-scrollbar{width:14px}
        #p::-webkit-scrollbar-thumb{background:red}#p::-webkit-scrollbar-button{height:12px;background:lime}
        #p::-webkit-scrollbar-button:end:increment{display:block}");
    let port = f.element(BODY, "div", &[("id", "p")]);
    f.element(port, "div", &[("style", "height:10000px")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    for (theme, minimum, default_button) in [
        (ScrollbarTheme::Fluent, 17., true),
        (ScrollbarTheme::MacLegacy, 20., false),
        (ScrollbarTheme::MacOverlay, 26., false),
    ] {
        engine.update_layout(&input(theme)).unwrap();
        let skin = find(engine.snapshot().0, port)
            .style
            .box_paint
            .scrollbars
            .as_ref()
            .unwrap();
        let vertical = &skin.custom.as_ref().unwrap()[1];
        assert_eq!(
            vertical[Part::Thumb as usize][0].as_ref().unwrap().length,
            minimum
        );
        assert_eq!(
            vertical[Part::StartDecrement as usize][0].is_some(),
            default_button
        );
        assert!(vertical[Part::EndIncrement as usize][0].is_some());
    }
}

/// A `position: fixed` box whose containing block is the viewport is not part
/// of the root's scrollable overflow, however far it reaches past the window.
#[test]
fn a_fixed_box_larger_than_the_viewport_adds_no_scrollbars_to_the_root() {
    use vellium_types::{
        NodeId,
        engine::{Query, QueryValue},
    };
    for (style, quirks) in [
        ("top:0;left:0;width:340px;height:240px", false),
        ("top:-4px;left:-4px;width:328px;height:228px", false),
        ("inset:0;margin:-4px;padding:4px", true),
        ("top:0;left:0;width:340px;height:240px", true),
    ] {
        let mut fixture = Fixture::new(&format!(
            "html,body {{margin:0}} #child {{height:10px}} #fixed {{position:fixed;{style}}}"
        ));
        fixture.quirks = quirks;
        fixture.element(BODY, "div", &[("id", "child")]);
        fixture.element(BODY, "div", &[("id", "fixed")]);
        let pack = fixture.pack();
        let (send, _updates) = resource_channel();
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
        let mut frame = input(ScrollbarTheme::Fluent);
        frame.tick.viewport.css = vellium_types::Size {
            width: 320.,
            height: 220.,
        };
        engine.update_layout(&frame).unwrap();
        let tree = engine.snapshot().0;
        let root = tree.nodes[&tree.root].scroll.as_deref().unwrap();
        assert_eq!(
            (root.gutter.right, root.gutter.bottom),
            (0., 0.),
            "{style} quirks {quirks}"
        );
        let owner = if quirks { BODY } else { super::HTML };
        let QueryValue::BoxMetrics(metrics) = engine
            .query(&frame, Query::BoxMetrics(NodeId::from_raw(owner)))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (metrics.client_width, metrics.client_height),
            (320, 220),
            "{style} quirks {quirks}"
        );
        assert_eq!(
            (metrics.scroll_width, metrics.scroll_height),
            (320, 220),
            "{style} quirks {quirks}"
        );
    }
}

/// The marker of a list item has the overflow of the item, and scrolls too.
#[test]
fn a_list_item_scrolls_instead_of_its_marker() {
    let css = "li { overflow: scroll; height: 40px; font-size: 30px } p { height: 90px }";
    let pack = Fixture::new(css).pack();
    // Which of the two comes first differs from one engine to the next.
    for _ in 0..12 {
        let mut engine = super::accessibility::engine(&pack);
        let mut edits = super::editor::Edits::new();
        let item = edits.element(super::BODY, "li", &[]);
        edits.element(item, "p", &[]);
        edits.record(Opcode::ScrollTo, item, 0, 15.0_f32.to_bits());
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&super::query_tests::input()).unwrap();
        let tree = engine.snapshot().0;
        let scroll = super::find(tree, item).scroll.as_ref().unwrap();
        assert_eq!(scroll.offset.y, 15.0);
    }
}

/// The cases below, with the client sizes that Chromium gives after each step.
const KEPT_CSS: &str = "
    body { margin: 0 }
    #port { width: 200px; height: 100px; overflow: auto; position: relative }
    #row { display: flex; flex-wrap: wrap }
    #row div { flex: none; width: 95px; height: 20px }
    #wide { position: absolute; top: 0; height: 1px }
    #cols { display: none; flex-flow: column wrap; align-content: flex-start; height: 100% }
    #cols div { flex: none; width: 150px; height: 32px }
";

type Edit = (&'static str, &'static str, &'static str);
type Case = (
    &'static str,
    bool,
    &'static [&'static [Edit]],
    &'static [(i32, i32)],
);

const KEPT: &[Case] = &[
    (
        "the content still needs the bar it has",
        false,
        &[&[("s", "height", "90px")], &[("s", "height", "70px")]],
        &[(185, 100), (185, 100)],
    ),
    (
        "it fits beside the bar",
        false,
        &[&[("s", "height", "90px")], &[("s", "height", "60px")]],
        &[(185, 100), (200, 100)],
    ),
    (
        "it comes to fit without the bar and keeps its height",
        false,
        &[
            &[("s", "height", "70px"), ("a", "width", "110px")],
            &[("a", "width", "95px")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "an edit far below",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px")],
            &[("a", "opacity", "0.5")],
        ],
        &[(185, 100), (185, 100), (185, 100)],
    ),
    (
        "it grows",
        false,
        &[&[("s", "height", "10px")], &[("s", "height", "90px")]],
        &[(200, 100), (185, 100)],
    ),
    (
        "two bars that need each other",
        false,
        &[
            &[
                ("s", "height", "300px"),
                ("s", "width", "195px"),
                ("row", "display", "none"),
            ],
            &[("s", "height", "95px")],
        ],
        &[(185, 85), (200, 100)],
    ),
    (
        "two bars, and the content is too tall beside them",
        false,
        &[
            &[("s", "height", "90px"), ("s", "width", "195px")],
            &[("s", "height", "70px")],
        ],
        &[(185, 85), (185, 85)],
    ),
    (
        "a horizontal bar that makes the columns wrap",
        false,
        &[
            &[
                ("wide", "width", "900px"),
                ("s", "display", "none"),
                ("row", "display", "none"),
                ("cols", "display", "flex"),
            ],
            &[("wide", "width", "10px")],
        ],
        &[(200, 85), (200, 85)],
    ),
    (
        "height from the width, too tall only without the bar",
        false,
        &[
            &[
                ("row", "display", "none"),
                ("s", "aspect-ratio", "1 / 0.52"),
            ],
            &[("s", "opacity", "0.5")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "from scroll to auto",
        false,
        &[
            &[("s", "height", "70px"), ("port", "overflow-y", "scroll")],
            &[("port", "overflow-y", "auto")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "through hidden without a layout",
        false,
        &[
            &[("s", "height", "90px")],
            &[
                ("s", "height", "70px"),
                ("port", "overflow", "hidden"),
                ("port", "overflow", "auto"),
            ],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "through hidden with a layout",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("port", "overflow", "hidden")],
            &[("port", "overflow", "auto")],
        ],
        &[(185, 100), (200, 100), (200, 100)],
    ),
    (
        "a taller port",
        false,
        &[
            &[("s", "height", "70px"), ("port", "height", "85px")],
            &[("port", "height", "100px")],
        ],
        &[(185, 85), (185, 100)],
    ),
    (
        "another color",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("port", "color", "red")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "another position",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("port", "position", "absolute")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "another direction",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("port", "direction", "rtl")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "another display",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("port", "display", "flow-root")],
        ],
        &[(185, 100), (200, 100)],
    ),
    (
        "another display around it",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("outer", "display", "grid")],
        ],
        &[(185, 100), (200, 100)],
    ),
    (
        "moved",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("port", "move", "")],
        ],
        &[(185, 100), (200, 100)],
    ),
    (
        "moved with the box around it",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("outer", "move", "")],
        ],
        &[(185, 100), (200, 100)],
    ),
    (
        "other content",
        false,
        &[
            &[("s", "height", "90px")],
            &[("s", "height", "70px"), ("row", "move", "")],
        ],
        &[(185, 100), (185, 100)],
    ),
    (
        "the box around it loses its bar",
        false,
        &[
            &[
                ("s", "height", "70px"),
                ("outer", "width", "215px"),
                ("outer", "height", "200px"),
                ("outer", "overflow", "auto"),
                ("port", "width", "auto"),
                ("after", "height", "300px"),
            ],
            &[("after", "height", "0")],
        ],
        &[(200, 100), (215, 100)],
    ),
    (
        "page: the content still needs the bar it has",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
            ],
            &[("s", "height", "300px")],
        ],
        &[(625, 480), (625, 480)],
    ),
    (
        "page: it fits beside the bar",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
            ],
            &[("s", "height", "200px")],
        ],
        &[(625, 480), (640, 480)],
    ),
    (
        "page: new styles on the body",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
            ],
            &[("s", "height", "300px"), ("body", "color", "red")],
        ],
        &[(625, 480), (625, 480)],
    ),
    (
        "page: new styles on the root",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
            ],
            &[("s", "height", "300px"), ("html", "color", "red")],
        ],
        &[(625, 480), (625, 480)],
    ),
    (
        "page: another display of the root",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
            ],
            &[("s", "height", "300px"), ("html", "display", "flow-root")],
        ],
        &[(625, 480), (625, 480)],
    ),
    (
        "page: a larger window",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
                ("window", "", "640x380"),
            ],
            &[("s", "height", "300px")],
            &[("window", "", "640x480")],
        ],
        &[(625, 380), (625, 380), (625, 480)],
    ),
    (
        "a horizontal bar makes the content low enough",
        false,
        &[
            &[
                ("s", "height", "calc(max(0px, 100% - 90px) * 100 + 10px)"),
                ("s", "width", "10px"),
                ("row", "display", "none"),
            ],
            &[("s", "width", "195px")],
        ],
        &[(185, 100), (200, 85)],
    ),
    (
        "page: a vertical bar makes the content narrow enough",
        true,
        &[
            &[
                ("s", "height", "100px"),
                ("s", "width", "calc(max(0px, 100% - 380px) * 100 + 10px)"),
                ("row", "display", "none"),
            ],
            &[("s", "height", "470px"), ("window", "size", "394x480")],
        ],
        &[(640, 465), (379, 480)],
    ),
    (
        "page: two bars that need each other",
        true,
        &[
            &[
                ("s", "height", "600px"),
                ("s", "width", "630px"),
                ("row", "display", "none"),
            ],
            &[("s", "height", "470px")],
        ],
        &[(625, 465), (640, 480)],
    ),
    (
        "page: it grows",
        true,
        &[
            &[
                ("s", "height", "300px"),
                ("a", "width", "315px"),
                ("b", "width", "315px"),
                ("a", "height", "100px"),
                ("b", "height", "100px"),
            ],
            &[("s", "height", "400px")],
        ],
        &[(640, 480), (625, 480)],
    ),
];

/// A scrollbar stays as long as the content overflows beside it, also when
/// the content would fit without it. The sizes are Chromium's.
#[test]
fn a_scrollbar_goes_when_the_content_fits_beside_it() {
    let pack = Fixture::new(KEPT_CSS).pack();
    let mut wrong = Vec::new();
    for &(name, page, steps, expected) in KEPT {
        for full in [false, true] {
            let (send, _updates) = resource_channel();
            let mut engine =
                StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send)
                    .unwrap()
                    .with_visible_scrollbars(true)
                    .with_full_layout(full);
            let mut edits = Edits::new();
            let app = edits.element(BODY, "div", &[]);
            let mut ids = HashMap::from([("html", (0, super::HTML)), ("body", (0, BODY))]);
            let mut add = |edits: &mut Edits, name, parent| {
                let node = edits.element(parent, "div", &[("id", name)]);
                ids.insert(name, (parent, node));
                node
            };
            let mut around = app;
            if !page {
                let outer = add(&mut edits, "outer", app);
                around = add(&mut edits, "port", outer);
                add(&mut edits, "after", outer);
            }
            add(&mut edits, "s", around);
            let row = add(&mut edits, "row", around);
            add(&mut edits, "a", row);
            add(&mut edits, "b", row);
            let columns = add(&mut edits, "cols", around);
            for _ in 0..3 {
                edits.element(columns, "div", &[]);
            }
            add(&mut edits, "wide", around);
            edits.element(app, "div", &[]);
            let measured = if page { super::HTML } else { ids["port"].1 };
            let mut frame = input(ScrollbarTheme::Fluent);
            let mut sizes = Vec::new();
            for &step in steps {
                for &(id, property, value) in step {
                    if id == "window" {
                        let (width, height) = value.split_once('x').unwrap();
                        frame.tick.viewport.css = Size {
                            width: width.parse().unwrap(),
                            height: height.parse().unwrap(),
                        };
                        continue;
                    }
                    let (parent, node) = ids[id];
                    if property == "move" {
                        edits.remove(parent, node);
                        edits.insert(parent, node, 0);
                    } else {
                        edits.inline_style(node, property, value);
                    }
                }
                edits.flush(&mut [&mut engine]);
                engine.update_layout(&frame).unwrap();
                let query = Query::BoxMetrics(NodeId::from_raw(measured));
                let QueryValue::BoxMetrics(metrics) = engine.query(&frame, query).unwrap() else {
                    panic!()
                };
                sizes.push((metrics.client_width, metrics.client_height));
            }
            if sizes != expected {
                wrong.push(format!("{name}, full {full}: {sizes:?}, not {expected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// An edit on a page that keeps its scrollbar lays out one path of the page,
/// also when the page is hardly longer than the window.
#[test]
fn an_edit_beside_a_kept_scrollbar_lays_out_one_path() {
    let pack =
        Fixture::new("body { margin: 0 } p { margin: 0; font: 15px/20px sans-serif }").pack();
    for blocks in [30, 10_000] {
        let (send, _updates) = resource_channel();
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send)
                .unwrap()
                .with_visible_scrollbars(true);
        let frame = input(ScrollbarTheme::Fluent);
        let mut edits = Edits::new();
        let page = edits.element(BODY, "div", &[]);
        let mut texts = Vec::new();
        for block in 0..blocks {
            let paragraph = edits.element(page, "p", &[]);
            texts.push(edits.text(paragraph, &sentence(block, 8)));
        }
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        // The second one makes the page longer.
        for words in [7, 60] {
            edits.set_text(texts[blocks / 2], &sentence(1, words));
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
            let counts = engine.layout_counts();
            assert!(
                counts.layouts_recomputed <= 8,
                "{blocks}, {words}: {counts}"
            );
            assert!(
                counts.segments_recomputed <= 4,
                "{blocks}, {words}: {counts}"
            );
        }
    }
}

/// The width of the box around the scroller follows from its scrollbars, and
/// theirs from half of that. The page is measured all the same.
#[test]
fn a_scroller_as_wide_as_its_scrollbars_leaves_the_page_its_own() {
    let mut f = Fixture::new(
        "body { margin: 0 } #around { display: table-cell } #tall { height: 481px }
        p { width: 50%; margin: 0; overflow: scroll }",
    );
    f.element(BODY, "div", &[("id", "tall")]);
    let around = f.element(BODY, "div", &[("id", "around")]);
    f.element(around, "p", &[]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    engine
        .update_layout(&input(ScrollbarTheme::Fluent))
        .unwrap();
    let tree = engine.snapshot().0;
    let gutter = tree.nodes[&tree.root].scroll.as_deref().unwrap().gutter;
    assert_eq!((gutter.right, gutter.bottom), (15.0, 0.0));
}

/// A transform changes what a box scrolls without a layout. Scrollbars that
/// take up no room show and go with it, and a track gets its other style.
#[test]
fn a_transform_changes_scrollbars_that_leave_the_layout_alone() {
    let css = "body { margin: 0 } .port { width: 100px; height: 60px; overflow: auto }
        .port div { width: 40px; height: 40px }
        .own { overflow: scroll } .own::-webkit-scrollbar { width: 10px; height: 10px }
        .own::-webkit-scrollbar-track:disabled { background: red }
        .own::-webkit-scrollbar-track:enabled { background: lime }";
    let pack = Fixture::new(css).pack();
    for theme in [ScrollbarTheme::MacOverlay, ScrollbarTheme::Fluent] {
        let engine = |full| {
            let (send, updates) = resource_channel();
            std::mem::forget(updates);
            StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send)
                .unwrap()
                .with_visible_scrollbars(true)
                .with_full_layout(full)
        };
        let (mut updated, mut reference) = (engine(false), engine(true));
        let mut edits = Edits::new();
        let ports = ["port", "port own"].map(|class| {
            let port = edits.element(BODY, "div", &[("class", class)]);
            let around = edits.element(port, "div", &[]);
            (port, edits.element(around, "div", &[]))
        });
        let mut looks = Vec::new();
        for transform in ["none", "translateY(100px)", "none"] {
            for (_, inner) in ports {
                edits.inline_style(inner, "transform", transform);
            }
            edits.flush(&mut [&mut updated, &mut reference]);
            let [new, expected] = [&mut updated, &mut reference].map(|engine| {
                engine.update_layout(&input(theme)).unwrap();
                ports.map(|(port, _)| {
                    let fragment = super::find(engine.snapshot().0, port);
                    fragment.style.box_paint.scrollbars.clone()
                })
            });
            assert_eq!(new, expected, "{theme:?}, {transform}");
            looks.push(new);
        }
        let [before, moved, after] = &looks[..] else {
            unreachable!()
        };
        assert_eq!(before, after, "{theme:?}");
        assert_eq!(before[0], None, "{theme:?}");
        let thickness = moved[0].as_ref().unwrap().thickness;
        assert_eq!(thickness, [0.0, 15.0], "{theme:?}");
        assert!(before[1].is_some() && before[1] != moved[1], "{theme:?}");
    }
}

/// `scrollbar-gutter: stable` leaves room at the side, and content that ends
/// there needs no scrollbar unless there is a vertical one in it. The sizes are
/// Chromium's.
#[test]
fn content_that_ends_in_an_empty_gutter_needs_no_scrollbar() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    for (gutter, size, expected) in [
        ("stable", (95, 20), (85, 60)),
        ("stable", (110, 20), (85, 45)),
        ("stable", (80, 90), (85, 60)),
        ("stable; direction: rtl", (95, 20), (85, 60)),
        ("stable; direction: rtl", (110, 20), (85, 45)),
        ("stable both-edges", (95, 20), (70, 60)),
        ("stable both-edges", (110, 20), (70, 45)),
        ("stable both-edges", (80, 90), (70, 60)),
        ("stable both-edges; overflow-y: hidden", (95, 20), (70, 60)),
        ("stable both-edges; overflow-y: scroll", (80, 20), (70, 60)),
        ("stable both-edges; overflow-y: scroll", (95, 20), (70, 45)),
    ] {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let style =
            format!("width: 100px; height: 60px; overflow: auto; scrollbar-gutter: {gutter}");
        let port = edits.element(BODY, "div", &[("style", &style)]);
        let style = format!("width: {}px; height: {}px", size.0, size.1);
        edits.element(port, "div", &[("style", &style)]);
        edits.flush(&mut [&mut engine]);
        let query = Query::BoxMetrics(NodeId::from_raw(port));
        let frame = input(ScrollbarTheme::Fluent);
        let QueryValue::BoxMetrics(found) = engine.query(&frame, query).unwrap() else {
            panic!()
        };
        let found = (found.client_width, found.client_height);
        assert_eq!(found, expected, "{gutter}, {size:?}");
    }
}

/// Without scrollbars both boxes are on one line and stick out, and beside the
/// vertical one they are not. The horizontal one stays until the next layout,
/// so an edited page can have other scrollbars than a new one in Chromium too.
#[test]
fn a_scrollbar_with_nothing_to_scroll_goes_at_the_next_layout() {
    let pack = Fixture::new(KEPT_CSS).pack();
    let open = |edits: &mut Edits, height| {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let port = edits.element(BODY, "div", &[("id", "port")]);
        let tall = edits.element(port, "div", &[("style", height)]);
        let row = edits.element(port, "div", &[("id", "row")]);
        let first = edits.element(row, "div", &[]);
        edits.element(row, "div", &[("style", "position: relative; left: 15px")]);
        edits.flush(&mut [&mut engine]);
        (engine, port, tall, first)
    };
    let client = |engine: &mut StaticDocument<'_>, port| {
        let query = Query::BoxMetrics(NodeId::from_raw(port));
        let frame = input(ScrollbarTheme::Fluent);
        let QueryValue::BoxMetrics(found) = engine.query(&frame, query).unwrap() else {
            panic!()
        };
        (found.client_width, found.client_height)
    };
    let mut edits = Edits::new();
    let (mut engine, port, tall, first) = open(&mut edits, "height: 90px");
    assert_eq!(client(&mut engine, port), (185, 85));
    edits.inline_style(first, "color", "red");
    edits.flush(&mut [&mut engine]);
    assert_eq!(client(&mut engine, port), (185, 85));
    edits.inline_style(tall, "height", "91px");
    edits.flush(&mut [&mut engine]);
    assert_eq!(client(&mut engine, port), (185, 100));
    let (mut engine, port, ..) = open(&mut Edits::new(), "height: 91px");
    assert_eq!(client(&mut engine, port), (185, 85));
}

/// Content that needed both scrollbars gets smaller. Chromium takes both away
/// only if it fits without them to the fraction of a pixel. The numbers are
/// Chromium's.
#[test]
fn both_scrollbars_stay_for_a_fraction_of_a_pixel() {
    let pack = Fixture::new("").pack();
    let frame = input(ScrollbarTheme::Fluent);
    for (port, content, expected) in [
        ("width: 100.45px; height: 60.5px", [100.49, 60.45], (85, 46)),
        ("width: 100.2px; height: 60.55px", [100.2, 61.0], (85, 46)),
        ("width: 100.2px; height: 60.55px", [100.2, 60.5], (100, 61)),
        (
            "width: 100.5px; height: 60.3px; direction: rtl",
            [100.55, 60.0],
            (86, 45),
        ),
        (
            "width: 100.5px; height: 60.3px; direction: rtl",
            [100.5, 60.3],
            (101, 60),
        ),
    ] {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let style = format!("overflow: auto; {port}");
        let port = edits.element(BODY, "div", &[("style", &style)]);
        let child = edits.element(port, "div", &[("style", "width: 130px; height: 90px")]);
        for size in [[130.0, 90.0], content] {
            edits.inline_style(child, "width", &format!("{}px", size[0]));
            edits.inline_style(child, "height", &format!("{}px", size[1]));
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
        }
        let query = Query::BoxMetrics(NodeId::from_raw(port));
        let QueryValue::BoxMetrics(found) = engine.query(&frame, query).unwrap() else {
            panic!()
        };
        let found = (found.client_width, found.client_height);
        assert_eq!(found, expected, "{style}, {content:?}");
    }
}

/// The scroll and client size of a box, after each of its styles in turn. The
/// numbers are Chromium's, which are the same for a new page with that style.
#[test]
fn edited_boxes_have_the_scrollbars_of_new_ones() {
    type Steps = &'static [(&'static str, [i32; 4])];
    let cases: &[(&str, Steps)] = &[
        // An empty flex container answers its parent as before.
        (
            "",
            &[
                ("display: flex; height: 60px", [100, 60, 100, 60]),
                (
                    "display: flex; height: 60px; scrollbar-gutter: stable",
                    [85, 60, 85, 60],
                ),
                (
                    "display: flex; height: 60px; scrollbar-gutter: stable both-edges",
                    [70, 60, 70, 60],
                ),
                ("display: flex; height: 60px", [100, 60, 100, 60]),
                (
                    "display: flex; height: 60px; overflow: scroll",
                    [85, 45, 85, 45],
                ),
            ],
        ),
        // Each scrollbar is only there for the other one.
        (
            "width: 174px; height: 103px",
            &[
                (
                    "width: 71px; height: 110px; scrollbar-gutter: stable",
                    [174, 103, 56, 95],
                ),
                (
                    "width: 177.55px; height: 110px; scrollbar-gutter: stable",
                    [174, 110, 163, 110],
                ),
            ],
        ),
    ];
    let pack = Fixture::new("body { margin: 0 } #port { width: 100px; overflow: auto }").pack();
    let frame = input(ScrollbarTheme::Fluent);
    for (child, steps) in cases {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let port = edits.element(BODY, "div", &[("id", "port")]);
        if !child.is_empty() {
            edits.element(port, "div", &[("style", child)]);
        }
        for (style, expected) in *steps {
            edits.attribute(port, "style", style);
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
            assert_eq!(sizes(&mut engine, &frame, port), *expected, "{style}");
        }
    }
}

/// A box as wide as the one around it, which gets narrower than a scrollbar.
#[test]
fn a_scrollbar_gets_as_narrow_as_an_edited_box() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    let frame = input(ScrollbarTheme::Fluent);
    let (send, _updates) = resource_channel();
    let url = "https://app.test/".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let outer = edits.element(BODY, "div", &[]);
    let middle = edits.element(outer, "div", &[("style", "overflow: scroll")]);
    let style = "height: 38px; overflow: auto; padding: 2.7px";
    let inner = edits.element(middle, "div", &[("style", style)]);
    edits.element(inner, "div", &[("style", "width: 85px; height: 152px")]);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    edits.inline_style(inner, "width", "100%");
    edits.inline_style(outer, "width", "26.45px");
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    assert_eq!(sizes(&mut engine, &frame, middle), [17, 43, 11, 43]);
}

/// The percentages of an absolute box are of the padding box around it, which
/// need not be its parent's. The sizes are Chromium's.
#[test]
fn scrollbars_of_an_absolute_box_leave_room_by_its_containing_block() {
    let pack = Fixture::new(
        "body { margin: 0 } .around { position: relative; padding: 6px }
         .port { position: absolute; overflow: scroll; height: 20px }",
    )
    .pack();
    let frame = input(ScrollbarTheme::Fluent);
    for (around, between, width, expected) in [
        (25, 25, "30%", (0, 5)),
        (25, 25, "100%", (22, 5)),
        (125, 10, "10%", (0, 5)),
        (200, 10, "10%", (6, 5)),
    ] {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let style = format!("width: {around}px");
        let outer = edits.element(BODY, "div", &[("class", "around"), ("style", &style)]);
        let style = format!("width: {between}px");
        let between = edits.element(outer, "div", &[("style", &style)]);
        let style = format!("width: {width}");
        let port = edits.element(between, "div", &[("class", "port"), ("style", &style)]);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        let [_, _, x, y] = sizes(&mut engine, &frame, port);
        assert_eq!((x, y), expected, "{around}px, {width}");
    }
}

/// The tracks have the sizes that they have in Chromium.
#[test]
fn a_track_does_not_grow_for_the_scrollbars_of_an_item() {
    for (rows, height) in [
        ("minmax(auto, 0px)", 10.0),
        ("subgrid", 10.0),
        ("auto", 45.0),
    ] {
        let mut fixture = Fixture::new(
            "body { margin: 0 } div { display: grid }
            p { margin: 0; padding: 4px; border: 1px solid; overflow: scroll; line-height: 20px }",
        );
        let style = format!("grid-template-rows: {rows}");
        let grid = fixture.element(BODY, "div", &[("style", &style)]);
        let item = fixture.element(grid, "p", &[]);
        fixture.text(item, "a");
        let pack = fixture.pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let query = Query::BoundingRect(NodeId::from_raw(grid));
        let frame = input(ScrollbarTheme::Fluent);
        let QueryValue::Rect(rect) = engine.query(&frame, query).unwrap() else {
            panic!("a rect");
        };
        assert_eq!(rect.size.height, height, "{rows}");
    }
}
