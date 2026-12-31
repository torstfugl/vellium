// SPDX-License-Identifier: MIT
//! Transforms, positions and effects on table rows, row groups and cells, and
//! the collapsed borders that stay behind. The numbers are Chromium's.
use std::{sync::mpsc, time::Duration};

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point, Rect,
    a11y::accesskit::Role,
    engine::{DocumentEngine, Query, QueryValue},
    fragment::{CollapsedBorder, Fragment, FragmentContent, Visibility},
    render::{ResourceMessage, resource_channel},
};

use super::{
    BODY, Fixture, HTML, editor::Edits, query_tests::input, transform_overflow_tests::sizes,
};

const CSS: &str = "body { margin: 0 } table { border-spacing: 4px }
    td, th { width: 20px; height: 10px; padding: 0 }
    .fade { animation: fade 1s linear } @keyframes fade { from { opacity: 1 } to { opacity: 0 } }
    .move { animation: move 1s linear } @keyframes move { to { transform: translateX(100px) } }";

/// The styles of the row groups, the rows in them and the cells in those.
type Groups<'a> = &'a [(&'a str, &'a [(&'a str, &'a [&'a str])])];

struct Page<'a> {
    engine: StaticDocument<'a>,
    edits: Edits,
    table: u32,
    groups: Vec<u32>,
    rows: Vec<u32>,
    cells: Vec<u32>,
    _updates: mpsc::Receiver<ResourceMessage>,
}

impl<'a> Page<'a> {
    fn new(pack: &'a Pack, table: &str, groups: Groups<'_>) -> Self {
        let (send, updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(pack, url, send).unwrap();
        let mut edits = Edits::new();
        let table = edits.element(BODY, "table", &[("style", table)]);
        let (mut made, mut rows, mut cells) = (Vec::new(), Vec::new(), Vec::new());
        for (style, inside) in groups {
            let group = edits.element(table, "tbody", &[("style", style)]);
            made.push(group);
            for (style, inside) in *inside {
                let row = edits.element(group, "tr", &[("style", style)]);
                rows.push(row);
                cells.extend(
                    inside
                        .iter()
                        .map(|style| edits.element(row, "td", &[("style", style)])),
                );
            }
        }
        edits.flush(&mut [&mut engine]);
        Self {
            engine,
            edits,
            table,
            groups: made,
            rows,
            cells,
            _updates: updates,
        }
    }

    fn style(&mut self, node: u32, style: &str) {
        self.edits.attribute(node, "style", style);
        self.edits.flush(&mut [&mut self.engine]);
    }

    fn rect(&mut self, node: u32) -> [f32; 4] {
        let query = Query::BoundingRect(NodeId::from_raw(node));
        let QueryValue::Rect(rect) = self.engine.query(&input(), query).unwrap() else {
            panic!("a rect");
        };
        [
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        ]
    }

    /// `offsetLeft`, `offsetTop`, `offsetWidth` and `offsetHeight`.
    fn offsets(&mut self, node: u32) -> [i32; 4] {
        let query = Query::BoxMetrics(NodeId::from_raw(node));
        let QueryValue::BoxMetrics(found) = self.engine.query(&input(), query).unwrap() else {
            panic!("box metrics");
        };
        [
            found.offset_left,
            found.offset_top,
            found.offset_width,
            found.offset_height,
        ]
    }

    fn hit(&mut self, x: f32, y: f32) -> u32 {
        self.engine.update_layout(&input()).unwrap();
        let (tree, mirror) = self.engine.snapshot();
        let (hits, trees) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
        vellium_paint::hit_test_tree(&hits, &trees, Point { x, y }).map_or(0, NodeId::raw)
    }

    fn fragments(&mut self, node: u32) -> Vec<Fragment> {
        self.engine.update_layout(&input()).unwrap();
        let (tree, _) = self.engine.snapshot();
        let nodes = tree.nodes.values();
        let own = nodes.filter(|fragment| fragment.owner.raw() == node);
        own.cloned().collect()
    }

    fn borders(&mut self) -> Vec<CollapsedBorder> {
        let content = self.fragments(self.table).pop().unwrap().content;
        match content {
            FragmentContent::Collapsed(borders) => borders.into_vec(),
            content => panic!("collapsed borders, not {content:?}"),
        }
    }
}

#[test]
fn rows_and_groups_move_what_is_in_them() {
    let pack = Fixture::new(CSS).pack();
    let moved = "transform: translate(30px, 50px)";
    let mut page = Page::new(&pack, "", &[("", &[(moved, &["", ""]), ("", &["", ""])])]);
    let (table, group) = (page.table, page.groups[0]);
    let (rows, cells) = (page.rows.clone(), page.cells.clone());
    for (node, rect, offsets) in [
        (table, [0., 0., 52., 32.], [0, 0, 52, 32]),
        (group, [4., 4., 44., 24.], [4, 4, 44, 24]),
        (rows[0], [34., 54., 44., 10.], [4, 4, 44, 10]),
        (cells[0], [34., 54., 20., 10.], [0, 0, 20, 10]),
        (cells[1], [58., 54., 20., 10.], [24, 0, 20, 10]),
        // A row without a box has the same sizes as one with it.
        (rows[1], [4., 18., 44., 10.], [4, 18, 44, 10]),
        (cells[3], [28., 18., 20., 10.], [28, 18, 20, 10]),
    ] {
        assert_eq!(page.rect(node), rect);
        assert_eq!(page.offsets(node), offsets);
    }
    // Only cells take hits, and what is between them goes to the table.
    assert_eq!(page.hit(60., 60.), cells[1]);
    assert!(!cells.contains(&page.hit(56., 60.)));
    assert_eq!(page.hit(10., 8.), table);
    assert_eq!(page.hit(10., 20.), cells[2]);

    let scaled = "transform: scale(2); transform-origin: 0 0";
    let relative = "position: relative; top: 5px; left: 7px";
    let cell = "position: relative; left: 3px";
    let inside: Groups<'_> = &[(scaled, &[("", &["", ""]), (relative, &["", cell])])];
    let mut page = Page::new(&pack, "", inside);
    let (rows, cells) = (page.rows.clone(), page.cells.clone());
    for (node, rect, offsets) in [
        (page.groups[0], [4., 4., 88., 48.], [4, 4, 44, 24]),
        (rows[0], [4., 4., 88., 20.], [0, 0, 44, 10]),
        (rows[1], [18., 42., 88., 20.], [7, 19, 44, 10]),
        (cells[2], [18., 42., 40., 20.], [0, 0, 20, 10]),
        (cells[3], [72., 42., 40., 20.], [27, 0, 20, 10]),
    ] {
        assert_eq!(page.rect(node), rect);
        assert_eq!(page.offsets(node), offsets);
    }
}

#[test]
fn a_row_that_changes_ends_up_where_a_new_one_does() {
    let pack = Fixture::new(CSS).pack();
    let styles = [
        "",
        "transform: translate(9px, 8px)",
        "transform: scale(2); opacity: 0.5",
        "position: relative; top: 6px",
        "position: relative; top: 9px; z-index: 2",
        "background: red",
        "height: 30px; will-change: transform",
        "outline: 2px solid red",
        "",
    ];
    let mut kept = Page::new(&pack, "", &[("", &[("", &["", ""]), ("", &["", ""])])]);
    for style in styles {
        let row = kept.rows[0];
        kept.style(row, style);
        let mut new = Page::new(&pack, "", &[("", &[(style, &["", ""]), ("", &["", ""])])]);
        let nodes = |page: &Page<'_>| {
            let all = [&page.groups, &page.rows, &page.cells];
            let nodes = all.into_iter().flatten().copied();
            nodes.chain([page.table]).collect::<Vec<_>>()
        };
        for (old, new_node) in nodes(&kept).into_iter().zip(nodes(&new)) {
            assert_eq!(kept.rect(old), new.rect(new_node), "{style}");
            assert_eq!(kept.offsets(old), new.offsets(new_node), "{style}");
        }
    }
}

#[test]
fn assistive_technology_finds_a_row_where_it_shows() {
    let pack = Fixture::new(CSS).pack();
    let row = ("transform: translate(30px, 50px)", &["", ""][..]);
    let mut page = Page::new(&pack, "", &[("", &[row, ("", &["", ""])])]);
    for cell in page.cells.clone() {
        let text = page.edits.create_text("a");
        page.edits.insert(cell, text, 0);
    }
    page.edits.flush(&mut [&mut page.engine]);
    let mut client = super::accessibility::Client::new();
    for style in [row.0, "transform: translate(3px, 60px)", ""] {
        page.style(page.rows[0], style);
        page.engine.update_layout(&input()).unwrap();
        client.update(&mut page.engine);
        let nodes = super::accessibility::list(client.tree().unwrap());
        let rows = nodes.iter().filter(|(_, node, _)| node.role() == Role::Row);
        let bounds: Vec<_> = rows
            .map(|(_, _, bounds)| bounds.map(|b| [b.x0, b.y0, b.width(), b.height()]))
            .collect();
        let expected = page.rows.clone().into_iter().map(|row| page.rect(row));
        let expected = expected.map(|rect| Some(rect.map(f64::from)));
        assert_eq!(bounds, expected.collect::<Vec<_>>(), "{style}");
    }
}

#[test]
fn a_dragged_row_does_not_lay_out_its_table() {
    let pack = Fixture::new(CSS).pack();
    let row = |style| (style, &["", ""][..]);
    let mut rows = vec![row(""); 500];
    rows[250] = row("transform: translateY(1px)");
    let mut page = Page::new(&pack, "", &[("", &rows)]);
    let (dragged, table) = (page.rows[250], page.table);
    let before = page.rect(dragged)[1];
    assert_eq!(page.rect(table)[3], 500. * 14. + 4.);
    page.style(dragged, "transform: translateY(41px); opacity: 0.8");
    assert_eq!(page.rect(dragged)[1], before + 40.);
    let counts = page.engine.layout_counts();
    assert_eq!(counts.layouts_recomputed, 0, "{counts}");
    assert!(counts.boxes_visited < 20, "{counts}");
}

#[test]
fn animations_on_rows_and_groups_run_in_the_compositor() {
    let pack = Fixture::new(CSS).pack();
    let rows = vec![("", &["", ""][..]); 100];
    let mut page = Page::new(&pack, "", &[("", &rows), ("", &[("", &[""])])]);
    let targets = [page.rows[50], page.groups[1]];
    for (node, class) in targets.into_iter().zip(["move", "fade"]) {
        page.edits.attribute(node, "class", class);
    }
    page.edits.flush(&mut [&mut page.engine]);
    let mut frame = input();
    let start = frame.tick.vsync;
    page.engine.set_time_origin(start);
    for ms in [0, 16, 500] {
        frame.tick.vsync = start + Duration::from_millis(ms);
        page.engine.update_layout(&frame).unwrap();
        let (tree, _) = page.engine.snapshot();
        for node in targets {
            let runs = tree.nodes.values().any(|fragment| {
                fragment.owner.raw() == node && !fragment.style.properties.animations.is_empty()
            });
            assert!(runs, "at {ms} ms");
        }
    }
    let counts = page.engine.layout_counts();
    assert_eq!(counts.layouts_recomputed, 0, "{counts}");
}

#[test]
fn rows_contain_the_absolute_boxes_in_them_and_make_the_box_around_scroll() {
    let pack = Fixture::new(CSS).pack();
    let (send, _) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let style = "position: relative; width: 100px; height: 60px; overflow: auto";
    let around = edits.element(BODY, "div", &[("style", style)]);
    let table = edits.element(around, "table", &[]);
    let row = edits.element(table, "tr", &[("style", "position: relative; left: 5px")]);
    let cell = edits.element(row, "td", &[]);
    edits.element(row, "td", &[]);
    let inset = "position: absolute; right: 0; bottom: 0; width: 6px; height: 6px";
    let inner = edits.element(cell, "div", &[("style", inset)]);
    edits.flush(&mut [&mut engine]);
    let rect = |engine: &mut StaticDocument<'_>, node| {
        let query = Query::BoundingRect(NodeId::from_raw(node));
        let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
            panic!("a rect");
        };
        rect
    };
    assert_eq!(rect(&mut engine, inner), Rect::new(47., 8., 6., 6.));
    assert_eq!(sizes(&mut engine, &input(), around), [100, 60, 100, 60]);
    edits.attribute(row, "style", "transform: translate(120px, 90px)");
    edits.flush(&mut [&mut engine]);
    assert_eq!(rect(&mut engine, inner), Rect::new(162., 98., 6., 6.));
    assert_eq!(sizes(&mut engine, &input(), around), [168, 104, 85, 45]);
}

#[test]
fn a_row_draws_its_background_in_each_visible_cell() {
    let pack = Fixture::new(CSS).pack();
    let hidden = "visibility: hidden";
    let moved = "position: relative; top: 3px";
    let turned = "transform: translateY(9px)";
    let cells = ["", hidden, moved, turned];
    let mut page = Page::new(&pack, "", &[("", &[("background: red", &cells)])]);
    let content = page.fragments(page.rows[0]).pop().unwrap().content;
    let FragmentContent::Cells(cells) = content else {
        panic!("the cells, not {content:?}");
    };
    // A transform moves the cell, but not what the row draws under it.
    let rects: Vec<_> = cells.iter().map(|cell| cell.rect).collect();
    let cell = |x, y| Rect::new(x, y, 20., 10.);
    assert_eq!(rects, [cell(0., 0.), cell(48., 3.), cell(72., 0.)]);
    // A hidden row shows it in a visible cell, and its shadow, but no outline.
    let row = "visibility: hidden; background: red; outline: 1px solid; box-shadow: 0 0 9px";
    let mut page = Page::new(&pack, "", &[("", &[(row, &["", "visibility: visible"])])]);
    let row = page.fragments(page.rows[0]).pop().unwrap();
    assert!(matches!(&row.content, FragmentContent::Cells(cells) if cells.len() == 1));
    assert_eq!(row.style.stacking.visibility, Visibility::Visible);
    assert_eq!(row.style.art.box_shadows.len(), 1);
    assert_eq!(row.style.box_paint.outline, Default::default());
}

#[test]
fn collapsed_borders_stay_when_a_row_moves() {
    let pack = Fixture::new(CSS).pack();
    let collapse = "border-collapse: collapse; border: 2px solid";
    let page = |style, group| {
        let rows: Groups<'_> = &[(
            group,
            &[(style, &["", "border: 4px solid"]), ("", &["", ""])],
        )];
        let mut page = Page::new(&pack, collapse, rows);
        let borders = page.borders();
        (page, borders)
    };
    let row = "border: 6px solid";
    let (mut moved, borders) = page("transform: translate(30px, 50px); border: 6px solid", "");
    let (rows, cells) = (moved.rows.clone(), moved.cells.clone());
    for (node, rect, offsets) in [
        (moved.table, [0., 0., 56., 34.], [0, 0, 56, 34]),
        (moved.groups[0], [3., 3., 50., 30.], [0, 0, 50, 30]),
        (rows[0], [33., 53., 50., 16.], [0, 0, 50, 16]),
        // The offsets start inside the borders that the row has in its style.
        (cells[0], [33., 53., 25., 16.], [-6, -6, 25, 16]),
        (cells[1], [58., 53., 25., 16.], [19, -6, 25, 16]),
        (rows[1], [3., 19., 50., 14.], [0, 16, 50, 14]),
        (cells[3], [28., 19., 25., 14.], [25, 16, 25, 14]),
    ] {
        assert_eq!(moved.rect(node), rect);
        assert_eq!(moved.offsets(node), offsets);
    }
    assert_eq!(page(row, "").1, borders);
    // They go with a relative row group, though.
    let shifted = page(row, "position: relative; top: 5px; left: 1px").1;
    let expected = borders.iter().map(|border| CollapsedBorder {
        rect: Rect {
            origin: border.rect.origin.offset(Point { x: 1., y: 5. }),
            ..border.rect
        },
        ..*border
    });
    assert_eq!(shifted, expected.collect::<Vec<_>>());
    let empty: Groups<'_> = &[("", &[("", &[])])];
    assert_eq!(Page::new(&pack, collapse, empty).borders(), []);
    let widest = borders.iter().map(|border| border.side.width);
    assert_eq!(widest.fold(0., f32::max), 6.);
}

#[test]
fn an_absolute_box_in_an_aligned_cell_goes_with_its_content_or_stays_in_place() {
    let pack = Fixture::new(CSS).pack();
    // The cell is 40 pixels high and aligns its content in the middle.
    let cell = "position: relative; height: 40px";
    let inside = |style: &str| {
        let mut page = Page::new(&pack, "", &[("", &[("", &[cell])])]);
        let style = format!("position: absolute; width: 6px; height: 6px; {style}");
        let cell = page.cells[0];
        page.edits
            .element(cell, "div", &[("style", "height: 10px")]);
        let inner = page.edits.element(cell, "div", &[("style", &style)]);
        page.edits.flush(&mut [&mut page.engine]);
        let QueryValue::BoxMetrics(metrics) = page
            .engine
            .query(&input(), Query::BoxMetrics(NodeId::from_raw(page.table)))
            .unwrap()
        else {
            panic!("box metrics");
        };
        (page.rect(inner)[1], metrics.scroll_height)
    };
    assert_eq!(inside(""), (29., 48));
    assert_eq!(inside("bottom: 0"), (38., 48));
    assert_eq!(inside("top: 44px"), (48., 54));
}

#[test]
fn offsets_round_halves_up() {
    let pack = Fixture::new(CSS).pack();
    let half = "position: relative; left: -4.5px; top: 0.5px";
    let mut page = Page::new(&pack, "", &[("", &[(half, &[""])])]);
    let row = page.rows[0];
    assert_eq!(page.offsets(row)[..2], [0, 5]);
    page.style(row, "position: relative; left: -6.5px");
    assert_eq!(page.offsets(row)[..2], [-2, 4]);
}

#[test]
fn will_change_keeps_what_is_behind_a_box_in_front_of_its_background() {
    let pack = Fixture::new(CSS).pack();
    for (style, inside) in [
        ("", false),
        ("will-change: transform", true),
        ("will-change: opacity", true),
        ("will-change: color", false),
    ] {
        let style = format!("background: red; {style}");
        let mut page = Page::new(&pack, "", &[("", &[("", &[&style])])]);
        let cell = page.cells[0];
        let behind = "position: absolute; z-index: -1; width: 9px; height: 9px";
        let behind = page.edits.element(cell, "div", &[("style", behind)]);
        page.edits.flush(&mut [&mut page.engine]);
        let [x, y, ..] = page.rect(behind);
        let expected = if inside { behind } else { cell };
        assert_eq!(page.hit(x + 1., y + 1.), expected, "{style}");
    }
}

/// As in Chromium, whether or not each row has a box.
#[test]
fn keywords_do_not_limit_the_width_of_cells() {
    let pack = Fixture::new("body { margin: 0 } table { border-spacing: 0 }").pack();
    let mut widths = Vec::new();
    for count in [3, 100] {
        for limit in [
            "",
            "max-width: min-content",
            "min-width: max-content",
            "max-width: stretch",
        ] {
            let mut rows: Vec<(&str, &[&str])> = vec![("", &["", ""]); count];
            let cells = [limit, ""];
            rows[1].1 = &cells;
            let mut page = Page::new(&pack, "width: 120px", &[("", &rows)]);
            for cell in [page.cells[2], page.cells[3]] {
                page.edits.text(cell, "one two three");
            }
            page.edits.flush(&mut [&mut page.engine]);
            let [_, _, width, height] = page.rect(page.cells[2]);
            widths.push([width, height]);
        }
    }
    assert_eq!(widths, [[60.0, widths[0][1]]; 8]);
}

/// The rows in the groups of a long table still count for what the page scrolls once a
/// transform has it added up again.
#[test]
fn a_transform_in_a_long_table_leaves_what_the_other_rows_reach() {
    let pack = Fixture::new(CSS).pack();
    for count in [100, 200, 900] {
        let mut page = Page::new(&pack, "", &[("", &vec![("", &["", ""][..]); count])]);
        let wide = page.edits.element(page.cells[20], "div", &[]);
        page.edits
            .attribute(wide, "style", "width: 1500px; height: 5px");
        page.edits.flush(&mut [&mut page.engine]);
        let before = sizes(&mut page.engine, &input(), HTML)[0];
        assert!(before > 1500, "{before}");
        page.style(page.cells[99], "transform: translate(1px, 0)");
        assert_eq!(
            sizes(&mut page.engine, &input(), HTML)[0],
            before,
            "{count} rows"
        );
    }
}

/// The rows are in groups in a long table, and what they reach is in those.
#[test]
fn a_row_group_scrolls_as_far_as_its_rows_reach_in_a_long_table() {
    let pack = Fixture::new(CSS).pack();
    let deep = "height: 10px; line-height: 90px; font-size: 5px";
    let measured = [40, 300].map(|count| {
        let mut rows: Vec<(&str, &[&str])> = vec![("", &["", ""]); count];
        let cells = ["", ""];
        rows[count - 2].1 = &cells;
        let mut page = Page::new(&pack, "", &[("", &rows)]);
        let inside = page
            .edits
            .element(page.cells[2 * count - 3], "div", &[("style", deep)]);
        page.edits.text(inside, "a");
        page.edits.flush(&mut [&mut page.engine]);
        let group = page.groups[0];
        let [width, height, ..] = sizes(&mut page.engine, &input(), group);
        let [_, _, _, own] = page.offsets(group);
        [width, height - own]
    });
    assert!(measured[0][1] > 40, "{measured:?}");
    assert_eq!(measured[0], measured[1]);
}
