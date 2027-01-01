// SPDX-License-Identifier: MIT
//! New pages, with the numbers that Chromium gives. The comparison that found
//! them is `tests/reftests/src/new-pages.mjs`, and `measures_pages` is its part
//! in here.
use std::{fmt::Write as _, io::Write as _};

use serde_json::Value;
use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point,
    engine::{DocumentEngine, Query, QueryValue},
    render::resource_channel,
};

use super::{
    BODY, Fixture,
    editor::Edits,
    inline_tests::{SANS, build as parse},
    query_tests::input,
    transform_overflow_tests::sizes,
};

pub(super) const MONO: &[u8] = include_bytes!(
    "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.woff2"
);

/// Reads the pages in the file `VELLIUM_PAGES`, one in each line, and writes a
/// line to the same name with `.out` for each: the rect, client size and
/// scroll size of all elements. With `VELLIUM_PAGES_TEXT` the rects of all
/// characters follow, a list for each text. A node of a page is its text, or a
/// list of a tag, a style and what is in it.
#[test]
#[ignore = "needs a file of pages, see tests/reftests/src/new-pages.mjs"]
fn measures_pages() {
    let path = std::env::var("VELLIUM_PAGES").expect("VELLIUM_PAGES");
    let pages = std::fs::read_to_string(&path).unwrap();
    let css = std::env::var("VELLIUM_PAGES_CSS").unwrap_or_default();
    let pages: Vec<_> = pages.lines().collect();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let measured: Vec<_> = std::thread::scope(|scope| {
        let runs: Vec<_> = pages
            .chunks(pages.len().div_ceil(threads).max(1))
            .map(|pages| {
                let css = &css;
                scope.spawn(move || {
                    let pack = Fixture::new(css).pack();
                    pages
                        .iter()
                        .map(|page| {
                            let page = serde_json::from_str(page).unwrap();
                            std::panic::catch_unwind(|| measure(&pack, &page))
                                .unwrap_or_else(|_| "null".into())
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap())
            .collect()
    });
    let mut out = std::fs::File::create(format!("{path}.out")).unwrap();
    writeln!(out, "{}", measured.join("\n")).unwrap();
}

fn measure(pack: &Pack, page: &Value) -> String {
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(pack, url, send).unwrap();
    let mut edits = Edits::new();
    let mut nodes = Vec::new();
    let mut texts = Vec::new();
    build(&mut edits, BODY, page, &mut nodes, &mut texts);
    edits.flush(&mut [&mut engine]);
    let order = nodes.clone();
    let mut boxes: Vec<_> = nodes
        .into_iter()
        .map(|node| {
            let (rect, sizes) = measure_element(&mut engine, node);
            let mut all = rect.to_vec();
            all.extend(sizes.map(|size| size as f32));
            all
        })
        .collect();
    if std::env::var_os("VELLIUM_PAGES_TEXT").is_some() {
        let texts = texts.iter();
        boxes.extend(texts.map(|(node, text)| characters(&mut engine, *node, text)));
    }
    if let Ok(steps) = std::env::var("VELLIUM_PAGES_HITS") {
        let (x, y) = steps.split_once(',').unwrap();
        boxes.push(hits(
            &engine,
            &order,
            [x, y].map(|step| step.parse().unwrap()),
        ));
    }
    serde_json::to_string(&boxes).unwrap()
}

/// The places in `nodes` of the elements at points in rows that are `steps` apart, or -1.
fn hits(engine: &StaticDocument<'_>, nodes: &[u32], steps: [f32; 2]) -> Vec<f32> {
    let (tree, mirror) = engine.snapshot();
    let (hit, properties) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
    let [xs, ys] = [(640.0, steps[0]), (480.0, steps[1])].map(|(end, step)| {
        std::iter::successors(Some(0.0), move |at| Some(at + step)).take_while(move |at| *at < end)
    });
    ys.flat_map(|y| xs.clone().map(move |x| Point { x, y }))
        .map(|point| {
            let all = vellium_paint::hit_test_tree_all(&hit, &properties, point);
            let found = all.first().and_then(|top| {
                let same = |&node: &u32| NodeId::from_raw(node) == *top;
                nodes.iter().position(same)
            });
            found.map_or(-1.0, |index| index as f32)
        })
        .collect()
}

/// The client rect of each character of a text, the last if it has more than
/// one. One that is not rendered has a width of -1.
fn characters(engine: &mut StaticDocument<'_>, node: u32, text: &str) -> Vec<f32> {
    let mut start_utf16 = 0;
    let mut all = Vec::new();
    for char in text.chars() {
        let end_utf16 = start_utf16 + char.len_utf16() as u32;
        let query = Query::TextRects {
            node: NodeId::from_raw(node),
            start_utf16,
            end_utf16,
        };
        start_utf16 = end_utf16;
        let QueryValue::Rects(rects) = engine.query(&input(), query).unwrap() else {
            panic!("rects")
        };
        all.extend(rects.last().map_or([0.0, 0.0, -1.0, 0.0], |rect| {
            let vellium_types::Rect { origin, size } = *rect;
            [origin.x, origin.y, size.width, size.height]
        }));
    }
    all
}

/// The client rect, and the client size and then the scroll size.
pub fn measure_element(engine: &mut StaticDocument<'_>, node: u32) -> ([f32; 4], [i32; 4]) {
    let query = Query::BoundingRect(NodeId::from_raw(node));
    let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
        panic!("a rect")
    };
    let [scroll_width, scroll_height, width, height] = sizes(engine, &input(), node);
    (
        [
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        ],
        [width, height, scroll_width, scroll_height],
    )
}

fn build(
    edits: &mut Edits,
    parent: u32,
    children: &Value,
    nodes: &mut Vec<u32>,
    texts: &mut Vec<(u32, String)>,
) {
    for child in children.as_array().unwrap() {
        if let Some(text) = child.as_str() {
            texts.push((edits.text(parent, text), text.to_owned()));
            continue;
        }
        let text = |value: &'_ Value| value.as_str().unwrap().to_owned();
        let mut attributes = vec![("style".to_owned(), text(&child[1]))];
        let others = child[3].as_array().into_iter().flatten();
        attributes.extend(others.map(|pair| (text(&pair[0]), text(&pair[1]))));
        let attributes = attributes
            .iter()
            .map(|(name, value)| (&**name, &**value))
            .collect::<Vec<_>>();
        let node = edits.element(parent, child[0].as_str().unwrap(), &attributes);
        nodes.push(node);
        build(edits, node, &child[2], nodes, texts);
    }
}

/// Markup, and what `measure_element` gives for each element in it.
type Page<'a> = (&'a str, &'a [([f32; 4], [i32; 4])]);

pub(super) fn check(pages: &[Page<'_>]) {
    let mut wrong = String::new();
    for (markup, expected) in pages {
        let mut fixture = Fixture::new(
            "@font-face { font-family: Sans; src: url(/sans.woff2) }
             body { margin: 0; overflow: hidden; font: 15px/20px Sans }",
        );
        let (_, texts) = parse(&mut fixture, markup);
        let elements: Vec<_> = (BODY + 1..=fixture.next)
            .filter(|node| !texts.contains(node))
            .collect();
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        assert_eq!(elements.len(), expected.len(), "{markup}");
        for (index, (&node, &(rect, sizes))) in elements.iter().zip(*expected).enumerate() {
            let found = measure_element(&mut engine, node);
            // Chromium's lengths are in 64ths of a pixel, for each character
            // too, and it rounds the edges of a box.
            let near = |(a, b): (&f32, &f32)| (a - b).abs() < 0.15;
            let same = found.0.iter().zip(&rect).all(near)
                && found.1.iter().zip(&sizes).all(|(a, b)| (a - b).abs() <= 1);
            if !same {
                let expected = (rect, sizes);
                writeln!(wrong, "{markup}\n  {index}: {found:?}, not {expected:?}").unwrap();
            }
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// The numbers for ideographs, kana, hangul and signs on Linux are for these fonts.
fn require_fonts_for_ideographs() {
    use parley::fontique::{Collection, FallbackKey, Script};

    let mut fonts = Collection::default();
    let has_signs = fonts.family_id("DejaVu Sans").is_some();
    let han = FallbackKey::new(Script::from_bytes(*b"Hani"), None);
    let first = fonts.fallback_families(han).next();
    let found = first.and_then(|id| fonts.family_name(id));
    assert!(
        has_signs && found == Some("WenQuanYi Zen Hei"),
        "these cases need DejaVu Sans, and WenQuanYi Zen Hei as the font for ideographs, which \
         is {found:?} here: install fonts-dejavu-core and fonts-wqy-zenhei"
    );
}

/// Each line of the file has markup and what Chromium measures for it: the
/// numbers of `measure_element` for all elements, and then those of
/// `characters` for all texts. `new-pages.mjs --record` writes them.
fn check_cases(cases: &str) {
    let needs_other_fonts = |text: &str| text.contains(|char| char >= '\u{2e80}');
    if cfg!(target_os = "linux") && needs_other_fonts(cases) {
        require_fonts_for_ideographs();
    }
    let mut wrong = String::new();
    for case in cases.lines() {
        let case: Value = serde_json::from_str(case).unwrap();
        let [about, markup] = ["about", "html"].map(|key| case[key].as_str().unwrap());
        let mut fixture = Fixture::new(
            &("@font-face { font-family: Liberation Sans; src: url(/sans.woff2) }
             @font-face { font-family: Liberation Mono; src: url(/mono.woff2) }
             @position-try --x { position-area: bottom right; margin: 3px; width: 60px }
             @position-try --y { inset: auto; top: anchor(bottom); right: anchor(right);
                                 width: 80px; min-height: 30px }
             body { margin: 0; overflow: hidden; font: 15px/20px Liberation Sans }"
                .to_owned()
                + case["css"].as_str().unwrap_or_default()),
        );
        // The system has the font of ideographs, and the numbers are for one on
        // Linux. Elsewhere only boxes for one character have the same lines.
        let has_other_fonts = !cfg!(target_os = "linux") && needs_other_fonts(markup);
        if has_other_fonts && !markup.contains("width: 1px") {
            continue;
        }
        // Text fields are as wide as the font that the system has for them says.
        let has_fields = markup.contains("<input style") || markup.contains("<textarea");
        if !cfg!(target_os = "linux") && has_fields {
            continue;
        }
        let (_, texts) = parse(&mut fixture, markup);
        let elements = (BODY + 1..=fixture.next).filter(|node| !texts.contains(node));
        let nodes: Vec<_> = elements.chain(texts.iter().copied()).collect();
        let contents: Vec<_> = markup.split(['<', '>']).step_by(2).collect();
        let mut contents = contents.into_iter().filter(|text| !text.is_empty());
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS), ("/mono.woff2", 5, MONO)]);
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let expected: Vec<Vec<f32>> = serde_json::from_value(case["boxes"].clone()).unwrap();
        assert_eq!(nodes.len(), expected.len(), "{markup}");
        for (index, (&node, expected)) in nodes.iter().zip(expected).enumerate() {
            let is_text = texts.contains(&node);
            let found = if is_text {
                characters(&mut engine, node, contents.next().unwrap())
            } else {
                let (rect, sizes) = measure_element(&mut engine, node);
                let sizes = sizes.map(|size| size as f32);
                rect.into_iter().chain(sizes).collect()
            };
            assert_eq!(found.len(), expected.len(), "{markup}");
            if has_other_fonts && !is_text {
                continue;
            }
            let differs = |&at: &usize| {
                let [a, b] = [found[at], expected[at]];
                if !is_text {
                    // Chromium rounds the edges of a box for the client size.
                    return (a - b).abs() > if at < 4 { 0.2 } else { 1.0 };
                }
                if has_other_fonts {
                    return at % 4 == 1 && (a - b).abs() > 5.0;
                }
                // Chromium takes an `initial-letter` to be as wide as its glyph.
                if at == 2
                    && case["css"]
                        .as_str()
                        .is_some_and(|css| css.contains("initial-letter"))
                {
                    return false;
                }
                // What has no width has no place.
                let width = at / 4 * 4 + 2;
                at % 4 != 3 && (found[width] > 0.0 || expected[width] > 0.0) && (a - b).abs() > 0.3
            };
            if let Some(at) = (0..found.len()).find(differs) {
                let [found, expected] = [found[at], expected[at]];
                let what = if is_text { "text" } else { "element" };
                writeln!(
                    wrong,
                    "{about}: {markup}\n  {what} {index}, number {at}: {found}, not {expected}"
                )
                .unwrap();
            }
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

#[test]
fn tabs_reach_to_the_stops_of_their_line() {
    check_cases(include_str!("tabs.jsonl"));
}

#[test]
fn indents_go_to_the_first_line_or_the_others() {
    check_cases(include_str!("indents.jsonl"));
}

#[test]
fn a_clamp_ends_a_box_with_its_last_line() {
    check_cases(include_str!("clamps.jsonl"));
}

/// Long lists are laid out in groups, which a clamp does not cut off.
#[test]
fn a_clamp_ends_a_long_list_as_it_does_a_short_one() {
    let css = "body { margin: 0; overflow: hidden; font: 15px/20px sans-serif } p { margin: 0 }";
    let pack = Fixture::new(css).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let style = "display: -webkit-box; -webkit-box-orient: vertical";
    let list = edits.element(BODY, "div", &[("style", style)]);
    let items: Vec<_> = (0..300)
        .map(|_| {
            let item = edits.element(list, "p", &[]);
            edits.text(item, "a");
            edits.element(item, "br", &[]);
            edits.text(item, "b");
            item
        })
        .collect();
    for clamp in [1_usize, 3, 40, 41, 377, 599, 600, 5] {
        edits.inline_style(list, "-webkit-line-clamp", &clamp.to_string());
        edits.flush(&mut [&mut engine]);
        let height = measure_element(&mut engine, list).0[3];
        assert_eq!(height, clamp as f32 * 20.0, "{clamp}");
        let mut top = 0.0;
        for (index, &item) in items.iter().enumerate() {
            let rect = measure_element(&mut engine, item).0;
            // After the last line that counts, each ends with its first line.
            let lines = clamp.saturating_sub(index * 2).clamp(1, 2);
            let expected = [0.0, top, 640.0, lines as f32 * 20.0];
            assert_eq!(rect, expected, "{clamp}: {index}");
            top += expected[3];
        }
    }
}

#[test]
fn markers_and_what_is_beside_them_are_where_they_are_in_chromium() {
    check_cases(include_str!("lists.jsonl"));
}

/// The elements that Chromium finds at places in a row, for the text and the pixels of
/// a marker.
#[test]
fn a_pointer_finds_an_item_at_its_marker_only() {
    let row = |css: &str, y: f32| {
        let mut fixture = Fixture::new(&format!(
            "@font-face {{ font-family: Sans; src: url(/sans.woff2) }}
             body {{ margin: 0; font: 14px/18px Sans }} ul {{ margin: 0 8px; {css} }}"
        ));
        let (_, _) = parse(&mut fixture, "<ul><li>text</li></ul>");
        let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        engine
            .query(&input(), Query::BoundingRect(NodeId::from_raw(BODY)))
            .unwrap();
        let (tree, mirror) = engine.snapshot();
        let (hit, properties) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
        let item = NodeId::from_raw(BODY + 2);
        let found = |x: &i32| {
            let point = Point { x: *x as f32, y };
            vellium_paint::hit_test_tree_all(&hit, &properties, point).first() == Some(&item)
        };
        (0..48).filter(found).collect::<Vec<_>>()
    };
    let range = |from: i32, to: i32| (from..to).collect::<Vec<_>>();
    assert_eq!(row("", 9.0), range(32, 38));
    assert_eq!(row("list-style-type: square", 0.0), range(32, 38));
    assert_eq!(row("list-style-type: decimal", 9.0), range(32, 48));
    assert_eq!(row("list-style-type: disclosure-open", 9.0), range(30, 40));
    assert_eq!(row("list-style-type: none", 9.0), Vec::<i32>::new());
    assert_eq!(row("list-style-position: inside", 9.0), range(47, 48));
}

#[test]
fn balanced_and_pretty_lines_break_where_they_do_in_chromium() {
    check_cases(include_str!("wraps.jsonl"));
}

#[test]
fn lines_beside_floats_are_as_in_chromium() {
    check_cases(include_str!("beside.jsonl"));
}

#[test]
fn aligned_boxes_out_of_the_flow_are_at_their_place_in_the_text() {
    check_cases(include_str!("static_places.jsonl"));
}

#[test]
fn a_button_is_as_wide_as_its_text_where_a_block_is_as_wide_as_the_page() {
    check_cases(include_str!("buttons.jsonl"));
}

#[test]
fn lines_break_where_they_do_in_chromium() {
    check_cases(include_str!("breaks.jsonl"));
}

#[test]
fn words_are_hyphenated_where_they_are_in_chromium() {
    check_cases(include_str!("hyphens.jsonl"));
}

#[test]
fn captions_go_above_and_below_a_table() {
    check_cases(include_str!("captions.jsonl"));
}

#[test]
fn a_table_takes_its_width_from_keywords_and_cells() {
    check_cases(include_str!("tables.jsonl"));
}

#[test]
fn rows_share_the_height_of_a_table() {
    check_cases(include_str!("table_heights.jsonl"));
}

#[test]
fn a_table_is_no_smaller_than_its_content_as_an_item() {
    check_cases(include_str!("table_items.jsonl"));
}

#[test]
fn an_item_larger_than_its_place_reaches_out_at_the_end() {
    check_cases(include_str!("margins.jsonl"));
}

#[test]
fn inline_boxes_without_text_make_their_line_higher() {
    check_cases(include_str!("struts.jsonl"));
}

#[test]
fn a_line_places_aligned_inline_boxes_by_their_content() {
    check_cases(include_str!("aligned.jsonl"));
}

#[test]
fn text_in_a_flex_box_keeps_its_line_breaks() {
    check_cases(include_str!("flex_text.jsonl"));
}

#[test]
fn grids_measure_as_in_chromium() {
    check_cases(include_str!("grids.jsonl"));
}

#[test]
fn subgrids_measure_as_in_chromium() {
    check_cases(include_str!("subgrids.jsonl"));
}

#[test]
fn anchored_boxes_measure_as_in_chromium() {
    check_cases(include_str!("anchors.jsonl"));
}

#[test]
fn lines_go_around_shapes_as_in_chromium() {
    check_cases(include_str!("shapes.jsonl"));
}

#[test]
fn kerning_and_first_letters_are_as_in_chromium() {
    check_cases(include_str!("characters.jsonl"));
}

#[test]
fn small_capitals_are_made_from_the_capitals_of_the_font() {
    check_cases(include_str!("capitals.jsonl"));
}

#[test]
fn inline_boxes_reach_over_justified_text() {
    check_cases(include_str!("justified.jsonl"));
}

#[test]
fn extreme_sizes_end_where_they_do_in_chromium() {
    check_cases(include_str!("extremes.jsonl"));
}

#[test]
fn sizes_by_content_limit_boxes_as_in_chromium() {
    check_cases(include_str!("limits.jsonl"));
}

/// As in Chromium, whose numbers these are.
#[test]
fn lengths_are_whole_64ths_of_a_pixel() {
    let pack = Fixture::new("body { margin: 0 } div { height: 9px; clear: both }").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let cases = [
        ("width: 33.3%", 0.0, 99.890625),
        ("width: 57%", 0.0, 171.0),
        ("margin-left: 33.3%", 99.890625, 12807.0 / 64.0),
        ("margin-left: -3.33%", -9.984375, 19839.0 / 64.0),
        ("position: relative; left: 3.33%", 9.984375, 300.0),
        ("width: calc(33.3% - 1.1px)", 0.0, 98.796875),
        ("width: 100.3px", 0.0, 100.296875),
        ("width: auto; max-width: 33.3%", 0.0, 99.890625),
        ("float: left; padding-left: 33.3%", 0.0, 99.890625),
        (
            "height: 100.3px; width: auto; aspect-ratio: 1.7; float: left",
            0.0,
            170.5,
        ),
    ];
    let around = edits.element(BODY, "div", &[("style", "width: 300px")]);
    let boxes = cases.map(|(style, ..)| edits.element(around, "div", &[("style", style)]));
    edits.flush(&mut [&mut engine]);
    for (node, (style, x, width)) in boxes.into_iter().zip(cases) {
        let (rect, _) = measure_element(&mut engine, node);
        assert_eq!((rect[0], rect[2]), (x, width), "{style}");
    }
}

#[test]
fn legends_stand_on_the_border_of_a_fieldset() {
    check_cases(include_str!("fieldsets.jsonl"));
}

/// The numbers are those of Chromium.
#[test]
fn a_fieldset_with_size_containment_can_end_above_its_legend() {
    let grid = "display: grid; contain: size; grid-template: 40px 50px / 100px 120px; float: left";
    let cases = [
        (grid, "20px", [26.5, 18.625], [23, 15]),
        ("contain: size", "20px", [636.0, 18.625], [632, 15]),
        (
            "contain: size; min-height: 30px",
            "50px",
            [636.0, 48.625],
            [632, 45],
        ),
    ];
    for (style, height, [width, tall], client) in cases {
        let mut fixture = Fixture::new("body { margin: 0; font-size: 15px }");
        let fieldset = fixture.element(BODY, "fieldset", &[("style", style)]);
        let legend = format!("height: {height}");
        fixture.element(fieldset, "legend", &[("style", &legend)]);
        let child = "width: 300px; height: 70px";
        fixture.element(fieldset, "div", &[("style", child)]);
        let pack = fixture.pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let (rect, sizes) = measure_element(&mut engine, fieldset);
        assert_eq!([rect[2], rect[3]], [width, tall], "{style}");
        assert_eq!([sizes[0], sizes[1]], client, "{style}");
    }
}

#[test]
fn first_letters_have_a_style_of_their_own() {
    check_cases(include_str!("first_letters.jsonl"));
}

#[test]
fn boxes_can_be_smaller_than_their_scrollbars() {
    check_cases(include_str!("tight.jsonl"));
}

/// `width: stretch`, controls between two insets, `field-sizing` and
/// `contain-intrinsic-size`.
#[test]
fn boxes_stretch_and_fields_fit_their_text() {
    check_cases(include_str!("fits.jsonl"));
}

/// What is in a box can make it larger than its ratio, and takes percentages of its
/// height without that.
#[test]
fn boxes_with_a_ratio_grow_with_their_content() {
    check_cases(include_str!("ratios.jsonl"));
}

/// Generated content with nothing in it makes no line, and a box after a line break or
/// around one has a place.
#[test]
fn inline_boxes_with_little_in_them_are_where_chromium_has_them() {
    check_cases(include_str!("empties.jsonl"));
}

/// An inline `::before` or `::after` has no sizes, takes no room above and below its text
/// and wraps with the text beside it.
#[test]
fn generated_content_is_inline_as_in_chromium() {
    check_cases(include_str!("generated.jsonl"));
}

/// Block elements that are inline keep the direction of their text to themselves,
/// also after a block in them, and need no line when they are empty.
#[test]
fn inline_block_elements_keep_their_text_apart() {
    check_cases(include_str!("isolates.jsonl"));
}

#[test]
fn controls_and_boxes_stand_on_lines_as_in_chromium() {
    check_cases(include_str!("controls.jsonl"));
}

#[test]
fn a_line_follows_the_alignment_of_a_box_on_it() {
    let pack = Fixture::new("body { margin: 0; font: 15px/20px sans-serif }").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let line = edits.element(BODY, "div", &[]);
    edits.text(line, "a");
    let style = "display: inline-block; width: 5px; height: 20px";
    let on_line = edits.element(line, "i", &[("style", style)]);
    edits.flush(&mut [&mut engine]);
    let before = measure_element(&mut engine, line).0[3];
    edits.inline_style(on_line, "vertical-align", "top");
    edits.flush(&mut [&mut engine]);
    let after = measure_element(&mut engine, line).0[3];
    assert!(before > 20.0, "{before}");
    assert_eq!(after, 20.0);
}

#[test]
fn an_inline_box_with_nothing_in_it_has_a_place() {
    check(&[
        (
            r#"<div>aa <span></span> bb</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([20.86, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>aa<span style="padding: 3px; border: 1px solid"></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 22]),
                ([16.69, -3.0, 8.0, 25.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>aa</div><span></span><div>bb</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 20.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 20.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="padding: 10px"><span><div style="position: absolute; width: 5px; height: 5px"></div></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([10.0, 10.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([10.0, 10.0, 5.0, 5.0], [5, 5, 5, 5]),
            ],
        ),
        (
            r#"<div style="padding: 10px"><span style="position: relative; left: 7px"></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([17.0, 10.0, 0.0, 0.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 60px">typing <span></span> again</div>"#,
            &[
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 60, 40]),
                ([40.03, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn a_box_with_contained_size_lays_out_what_overflows_it() {
    check(&[
        (
            r#"<div style="display: flex; contain: inline-size">in note</div>"#,
            &[([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20])],
        ),
        (
            r#"<div style="display: inline-grid; grid-template-columns: 60px minmax(40px, 1fr); gap: 5px; contain: inline-size">text</div>"#,
            &[([0.0, 0.0, 105.0, 20.0], [105, 20, 105, 20])],
        ),
        (
            r#"<div style="display: grid; grid-template-rows: 50px 30%; contain: size"><div></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column-reverse; contain: size"><div style="flex: 1 1 40px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 40]),
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
            ],
        ),
        (
            r#"<div style="display: flex; align-items: flex-end; contain: size"><div>again</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, -20.0, 36.7, 20.0], [37, 20, 37, 20]),
            ],
        ),
        (
            r#"<div style="min-height: 40px; contain: size"><div style="height: 50%">block</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
    ]);
}

#[test]
fn containment_keeps_the_background_of_the_body_from_the_viewport_only() {
    let is_painted = |css: &str| {
        let pack = Fixture::new(css).pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        engine.update_layout(&input()).unwrap();
        let (tree, _) = engine.snapshot();
        tree.nodes[&tree.root].style.art.background_color.alpha != 0.0
    };
    assert!(is_painted("body { background: red }"));
    assert!(!is_painted("body { background: red; contain: size }"));
    assert!(!is_painted(
        "html { contain: size } body { background: red }"
    ));
    assert!(is_painted("html { contain: size; background: red }"));
}

#[test]
fn an_inline_box_has_the_height_of_its_own_font() {
    check(&[
        (
            r#"<div>a<span>b<b style="font-size: 28px">c</b></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 24.0], [640, 24, 640, 25]),
                ([8.34, 5.0, 22.34, 17.0], [0, 0, 0, 0]),
                ([16.69, -6.0, 14.0, 31.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<span>b<i style="display: inline-block; width: 4px; height: 50px"></i></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 55.0], [640, 55, 640, 55]),
                ([8.34, 36.0, 12.34, 17.0], [0, 0, 0, 0]),
                ([16.69, 0.0, 4.0, 50.0], [4, 50, 4, 50]),
            ],
        ),
        (
            r#"<div><span><i style="display: inline-block; width: 4px; height: 50px"></i></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 55.0], [640, 55, 640, 55]),
                ([0.0, 36.0, 4.0, 17.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 4.0, 50.0], [4, 50, 4, 50]),
            ],
        ),
        // Without a box of its own it covers what the boxes in it cover.
        (
            r#"<div>a<span>b<i style="padding: 5px">c</i></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 23]),
                ([8.34, -4.0, 25.84, 27.0], [0, 0, 0, 0]),
                ([16.69, -4.0, 17.5, 27.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<span style="border: 1px solid">b<i style="padding: 5px">c</i></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 23]),
                ([8.34, 0.0, 27.84, 19.0], [0, 0, 0, 0]),
                ([17.69, -4.0, 17.5, 27.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<span>b<i style="padding: 5px; font-size: 20px">c</i></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 22.0], [640, 22, 640, 26]),
                ([8.34, 3.0, 28.34, 17.0], [0, 0, 0, 0]),
                ([16.69, -6.0, 20.0, 32.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn an_inline_box_goes_on_over_the_blocks_in_it() {
    check(&[
        (
            r#"<div style="padding: 10px"><span><div style="width: 30px; height: 20px"></div></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([10.0, 10.0, 620.0, 20.0], [0, 0, 0, 0]),
                ([10.0, 10.0, 30.0, 20.0], [30, 20, 30, 20]),
            ],
        ),
        (
            r#"<div>aa<span>bb<div style="margin: 5px 0; height: 20px"></div>cc</span>dd</div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([0.0, 1.0, 640.0, 67.0], [0, 0, 0, 0]),
                ([0.0, 25.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="padding: 10px"><span style="position: relative; left: 7px"><div style="width: 30px; height: 20px"></div></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([17.0, 10.0, 620.0, 20.0], [0, 0, 0, 0]),
                ([17.0, 10.0, 30.0, 20.0], [30, 20, 30, 20]),
            ],
        ),
        (
            r#"<div><span><div style="position: relative; top: 9px; height: 20px"></div></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 29]),
                ([0.0, 0.0, 640.0, 20.0], [0, 0, 0, 0]),
                ([0.0, 9.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<span><b style="display: contents; position: fixed"><div style="width: 50px; height: 10px"></div></b></span>"#,
            &[
                ([0.0, 0.0, 640.0, 10.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 50.0, 10.0], [50, 10, 50, 10]),
            ],
        ),
        (
            r#"<span><b style="display: contents; position: relative; left: 5px; top: 7px"><div style="width: 50px; height: 10px"></div></b></span>"#,
            &[
                ([0.0, 0.0, 640.0, 10.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 50.0, 10.0], [50, 10, 50, 10]),
            ],
        ),
    ]);
}

#[test]
fn the_space_where_a_line_wraps_is_not_in_an_inline_box() {
    check(&[
        (
            r#"<div style="width: 60px"><span>aaaa bbb </span>cccc dddd</div>"#,
            &[
                ([0.0, 0.0, 60.0, 60.0], [60, 60, 60, 60]),
                ([0.0, 1.0, 33.38, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 60px">a<span>aaaa bbbb cccc</span></div>"#,
            &[
                ([0.0, 0.0, 60.0, 60.0], [60, 60, 60, 60]),
                ([0.0, 1.0, 41.72, 57.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn a_space_before_the_edge_of_an_inline_box_is_in_it() {
    check(&[
        (
            r#"<div><span style="margin-right: 10px">keeps </span>in</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 1.0, 44.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><span style="padding: 0 4px">keeps </span> in</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 1.0, 52.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>keeps <span style="padding: 0 4px"></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([40.03, 1.0, 8.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><span style="padding: 0 4px">keeps </span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 1.0, 48.03, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: max-content"><span style="padding: 0 4px">keeps </span></div>"#,
            &[
                ([0.0, 0.0, 48.03, 20.0], [48, 20, 48, 20]),
                ([0.0, 1.0, 48.03, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn padded_inline_boxes_count_in_what_scrolls() {
    check(&[
        (
            r#"<div>a<span style="padding: 10px">b</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 28]),
                ([8.34, -9.0, 28.34, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="overflow: auto; height: 20px; width: 100px">a<span style="padding: 1px 4px">b</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 20.0], [100, 20, 100, 20]),
                ([8.34, 0.0, 16.34, 19.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="overflow: auto; height: 60px; width: 60px">aaaa <span style="padding: 4px; border: 1px solid">bbbb</span></div>"#,
            &[
                ([0.0, 0.0, 60.0, 60.0], [60, 60, 60, 60]),
                ([0.0, 16.0, 43.38, 27.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn text_that_wraps_takes_the_width_it_could_have() {
    check(&[
        (
            r#"<div style="width: 100px"><div style="width: fit-content">aaaa bbbbb cccccc dd</div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
            ],
        ),
        (
            r#"<div style="width: 100px; display: flex; flex-direction: column; align-items: center"><div>aaaa bbbbb cccccc dd</div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
            ],
        ),
        (
            r#"<div style="width: 100px; display: flex; flex-direction: column; align-items: center"><div style="display: flex">aaaa bbbbb cccccc dd</div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
            ],
        ),
        (
            r#"<div style="width: 100px; display: flex; flex-direction: column; align-items: center"><div style="display: flex; gap: 4px"><i>aaaa</i><b style="font-weight: 400">bbbbb cccccc dd</b></div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 60.0], [100, 60, 100, 60]),
                ([0.0, 0.0, 100.0, 60.0], [100, 60, 100, 60]),
                ([0.0, 0.0, 33.38, 60.0], [33, 60, 33, 60]),
                ([37.38, 0.0, 62.63, 60.0], [63, 60, 63, 60]),
            ],
        ),
        (
            r#"<div style="width: 100px; display: flex; flex-direction: column; align-items: center"><div style="display: grid; grid-template-columns: auto 1fr"><i>aaaa</i><i>bbbbb cccccc dd</i></div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([0.0, 0.0, 33.38, 40.0], [33, 40, 33, 40]),
                ([33.38, 0.0, 66.63, 40.0], [67, 40, 67, 40]),
            ],
        ),
        (
            r#"<div style="width: 30px; display: flex; flex-direction: column; align-items: flex-start"><div>aaaa bbbbb cc</div></div>"#,
            &[
                ([0.0, 0.0, 30.0, 60.0], [30, 60, 42, 60]),
                ([0.0, 0.0, 41.7, 60.0], [42, 60, 42, 60]),
            ],
        ),
    ]);
}

#[test]
fn percentages_in_a_box_as_wide_as_its_content_use_that_width() {
    check(&[
        (
            r#"<div style="display: grid; justify-items: center"><div><div style="width: 50%">aa bb</div>cc dd ee</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 60.0], [640, 60, 640, 60]),
                ([291.64, 0.0, 56.72, 60.0], [57, 60, 57, 60]),
                ([291.64, 0.0, 28.36, 40.0], [28, 40, 28, 40]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column; align-items: center"><div><div style="width: 50%">aa bb</div>cc dd ee</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 60.0], [640, 60, 640, 60]),
                ([291.64, 0.0, 56.72, 60.0], [57, 60, 57, 60]),
                ([291.64, 0.0, 28.36, 40.0], [28, 40, 28, 40]),
            ],
        ),
    ]);
}

#[test]
fn rows_have_a_client_size_and_tables_count_their_border() {
    check(&[
        (
            r#"<table style="border: 3px solid"><tbody><tr><td style="width: 20px; height: 20px"></td><td style="width: 30px"></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 66.0, 32.0], [66, 32, 60, 26]),
                ([5.0, 5.0, 56.0, 22.0], [56, 22, 56, 22]),
                ([5.0, 5.0, 56.0, 22.0], [56, 22, 56, 22]),
                ([5.0, 5.0, 22.0, 22.0], [22, 22, 22, 22]),
                ([29.0, 5.0, 32.0, 22.0], [32, 22, 32, 22]),
            ],
        ),
        (
            r#"<table style="overflow: hidden; width: 90px; height: 50px"><tbody><tr><td></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 90.0, 50.0], [90, 50, 90, 50]),
                ([2.0, 2.0, 86.0, 46.0], [86, 46, 86, 46]),
                ([2.0, 2.0, 86.0, 46.0], [86, 46, 86, 46]),
                ([2.0, 2.0, 86.0, 46.0], [86, 46, 86, 46]),
            ],
        ),
    ]);
}

#[test]
fn a_cell_is_no_wider_than_its_max_width() {
    check(&[
        (
            r#"<table><tbody><tr><td style="max-width: 30px; overflow: hidden">continues</td><td>aa</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 56.69, 26.0], [57, 26, 57, 26]),
                ([2.0, 2.0, 52.69, 22.0], [53, 22, 53, 22]),
                ([2.0, 2.0, 52.69, 22.0], [53, 22, 53, 22]),
                ([2.0, 2.0, 32.0, 22.0], [32, 22, 66, 22]),
                ([36.0, 2.0, 18.69, 22.0], [19, 22, 19, 22]),
            ],
        ),
        (
            r#"<table><tbody><tr><td style="max-width: 60px; overflow: hidden; white-space: nowrap; text-overflow: ellipsis">aaaa bbbb cccc dddd</td><td>aa</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 86.69, 26.0], [87, 26, 87, 26]),
                ([2.0, 2.0, 82.69, 22.0], [83, 22, 83, 22]),
                ([2.0, 2.0, 82.69, 22.0], [83, 22, 83, 22]),
                ([2.0, 2.0, 62.0, 22.0], [62, 22, 145, 22]),
                ([66.0, 2.0, 18.69, 22.0], [19, 22, 19, 22]),
            ],
        ),
        (
            r#"<table><tbody><tr><td style="max-width: 30px; min-width: 50px; overflow: hidden">continues</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 56.0, 26.0], [56, 26, 56, 26]),
                ([2.0, 2.0, 52.0, 22.0], [52, 22, 52, 22]),
                ([2.0, 2.0, 52.0, 22.0], [52, 22, 52, 22]),
                ([2.0, 2.0, 52.0, 22.0], [52, 22, 66, 22]),
            ],
        ),
    ]);
}

#[test]
fn margins_stay_in_a_box_that_max_height_cuts_off() {
    check(&[
        (
            r#"<div><div style="max-height: 30px"><div style="height: 130px; margin-bottom: 15px"></div></div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 130]),
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 130]),
                ([0.0, 0.0, 640.0, 130.0], [640, 130, 640, 130]),
                ([0.0, 30.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
        (
            r#"<div><div style="max-height: 30px; margin-bottom: 10px"><div style="height: 130px; margin-bottom: 15px"></div></div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 130]),
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 130]),
                ([0.0, 0.0, 640.0, 130.0], [640, 130, 640, 130]),
                ([0.0, 40.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
        (
            r#"<div><div style="max-height: 30px"><div style="height: 30px; margin-bottom: 15px"></div></div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 55.0], [640, 55, 640, 55]),
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 30]),
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 30]),
                ([0.0, 45.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
    ]);
}

#[test]
fn space_between_packs_to_the_start_of_a_reversed_row_or_column() {
    check(&[
        (
            r#"<div style="height: 60px; display: flex; flex-direction: column-reverse; justify-content: space-between"><div style="flex: none; height: 40px"></div><div style="flex: none; height: 50px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 60.0], [640, 60, 640, 60]),
                ([0.0, 20.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([0.0, -30.0, 640.0, 50.0], [640, 50, 640, 50]),
            ],
        ),
        (
            r#"<div style="width: 60px; display: flex; flex-direction: row-reverse; justify-content: space-between"><div style="flex: none; width: 40px"></div><div style="flex: none; width: 50px"></div></div>"#,
            &[
                ([0.0, 0.0, 60.0, 0.0], [60, 0, 60, 0]),
                ([20.0, 0.0, 40.0, 0.0], [40, 0, 40, 0]),
                ([-30.0, 0.0, 50.0, 0.0], [50, 0, 50, 0]),
            ],
        ),
        (
            r#"<div style="height: 60px; width: 60px; display: flex; flex-wrap: wrap-reverse; align-content: space-between"><div style="flex: none; width: 40px; height: 50px"></div><div style="flex: none; width: 50px; height: 50px"></div></div>"#,
            &[
                ([0.0, 0.0, 60.0, 60.0], [60, 60, 60, 60]),
                ([0.0, 10.0, 40.0, 50.0], [40, 50, 40, 50]),
                ([0.0, -40.0, 50.0, 50.0], [50, 50, 50, 50]),
            ],
        ),
        (
            r#"<div style="height: 60px; display: flex; flex-direction: column-reverse; justify-content: space-around"><div style="flex: none; height: 40px"></div><div style="flex: none; height: 50px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 60.0], [640, 60, 640, 90]),
                ([0.0, 50.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
            ],
        ),
    ]);
}

#[test]
fn a_column_is_as_high_as_what_its_items_start_from() {
    check(&[
        (
            r#"<div style="display: flex; flex-direction: column"><div style="height: 89px; flex: 1"></div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 10.0], [640, 10, 640, 10]),
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, 0.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column"><div style="flex: 1 1 0px; min-height: 0">text</div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 10.0], [640, 10, 640, 20]),
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 20]),
                ([0.0, 0.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column"><div style="flex: 1; min-height: 0">text</div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 30]),
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 20.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column"><div style="height: 130px; flex: 1 1 40px"></div><div style="height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([0.0, 40.0, 640.0, 10.0], [640, 10, 640, 10]),
            ],
        ),
    ]);
}

#[test]
fn percentages_of_a_height_that_is_not_definite_are_none() {
    check(&[
        (
            r#"<div style="display: flex; flex-direction: column"><div style="min-height: 100%; display: flex"></div><div style="height: 20px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column"><div style="min-height: 100%; display: grid"></div><div style="height: 20px"></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column"><div style="display: flex"><div style="height: 100%"></div><div style="height: 20px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 0.0, 20.0], [0, 20, 0, 20]),
            ],
        ),
        (
            r#"<div style="display: flex; flex-direction: column; height: 100px"><div style="display: flex; flex: 1"><div style="height: 100%"></div><div style="height: 20px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 100.0], [640, 100, 640, 100]),
                ([0.0, 0.0, 640.0, 100.0], [640, 100, 640, 100]),
                ([0.0, 0.0, 0.0, 100.0], [0, 100, 0, 100]),
                ([0.0, 0.0, 0.0, 20.0], [0, 20, 0, 20]),
            ],
        ),
    ]);
}

#[test]
fn flex_items_take_percentages_of_padding_into_account() {
    check(&[
        (
            r#"<div style="display: flex"><div style="padding: 0 5%">block</div><div style="padding: 0 5%; box-sizing: border-box">a</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 99.03, 20.0], [99, 20, 99, 20]),
                ([99.03, 0.0, 72.34, 20.0], [72, 20, 72, 20]),
            ],
        ),
        (
            r#"<div style="display: flex; width: 90px"><div style="padding: 0 20%">block</div><div style="padding: 0 5%">keeps a b</div></div>"#,
            &[
                ([0.0, 0.0, 90.0, 40.0], [90, 40, 120, 40]),
                ([0.0, 0.0, 71.03, 40.0], [71, 40, 71, 40]),
                ([71.03, 0.0, 49.03, 40.0], [49, 40, 49, 40]),
            ],
        ),
    ]);
}

#[test]
fn flex_boxes_sized_by_their_content_keep_what_cannot_shrink() {
    check(&[
        (
            r#"<div style="display: inline-flex"><div style="flex: 0 0 40px">a</div><div style="flex: 0 1 40px">a</div><div style="flex: 1 0 40px">a</div></div>"#,
            &[
                ([0.0, 0.0, 88.34, 20.0], [88, 20, 88, 20]),
                ([0.0, 0.0, 40.0, 20.0], [40, 20, 40, 20]),
                ([40.0, 0.0, 8.34, 20.0], [8, 20, 8, 20]),
                ([48.34, 0.0, 40.0, 20.0], [40, 20, 40, 20]),
            ],
        ),
        (
            r#"<div style="display: inline-flex; width: max-content"><div style="flex: 1 1 40px">a</div></div>"#,
            &[
                ([0.0, 0.0, 8.34, 20.0], [8, 20, 8, 20]),
                ([0.0, 0.0, 8.34, 20.0], [8, 20, 8, 20]),
            ],
        ),
        (
            r#"<div style="display: inline-grid; width: min-content">aa bbbb</div>"#,
            &[([0.0, 0.0, 33.38, 40.0], [33, 40, 33, 40])],
        ),
        (
            r#"<div style="display: flex; flex-direction: column"><div style="width: min-content">aa bbbb</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([0.0, 0.0, 33.38, 40.0], [33, 40, 33, 40]),
            ],
        ),
    ]);
}

#[test]
fn flex_and_grid_boxes_have_the_height_of_their_ratio() {
    check(&[
        (
            r#"<div style="display: flex; aspect-ratio: 2"></div>"#,
            &[([0.0, 0.0, 640.0, 320.0], [640, 320, 640, 320])],
        ),
        (
            r#"<div style="display: grid; aspect-ratio: 2"></div>"#,
            &[([0.0, 0.0, 640.0, 320.0], [640, 320, 640, 320])],
        ),
        (
            r#"<div style="width: 100px"><div style="display: flex; aspect-ratio: 2; padding: 10px; box-sizing: border-box; align-items: center; justify-content: center"><div>a</div></div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 50.0], [100, 50, 100, 50]),
                ([0.0, 0.0, 100.0, 50.0], [100, 50, 100, 50]),
                ([45.83, 15.0, 8.34, 20.0], [8, 20, 8, 20]),
            ],
        ),
        (
            r#"<div style="width: 100px"><div style="aspect-ratio: 2; padding: 10px"><div style="height: 50%"></div></div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 60.0], [100, 60, 100, 60]),
                ([0.0, 0.0, 100.0, 60.0], [100, 60, 100, 60]),
                ([10.0, 10.0, 80.0, 20.0], [80, 20, 80, 20]),
            ],
        ),
    ]);
}

#[test]
fn a_box_with_a_ratio_grows_with_its_content() {
    check(&[
        (
            r#"<div style="width: 50px; aspect-ratio: 1"><div style="height: 80px"></div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
            ],
        ),
        (
            r#"<div style="width: 50px; aspect-ratio: 1; overflow: hidden"><div style="height: 80px"></div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 80]),
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
            ],
        ),
        (
            r#"<div style="width: 50px; aspect-ratio: 1; min-height: 0"><div style="height: 80px"></div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 80]),
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
            ],
        ),
        (
            r#"<div style="display: flex; width: 50px"><div style="aspect-ratio: 1; flex: 1; min-width: 0"><div style="height: 80px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
                ([0.0, 0.0, 50.0, 80.0], [50, 80, 50, 80]),
            ],
        ),
    ]);
}

#[test]
fn a_ratio_carries_max_height_over_only_to_an_auto_width() {
    check(&[
        (
            r#"<div style="width: 300px; aspect-ratio: 1; max-height: 100px"></div>"#,
            &[([0.0, 0.0, 300.0, 100.0], [300, 100, 300, 100])],
        ),
        (
            r#"<div style="width: 100%; display: flex; aspect-ratio: 1; max-height: 100px"></div>"#,
            &[([0.0, 0.0, 640.0, 100.0], [640, 100, 640, 100])],
        ),
        (
            r#"<div style="aspect-ratio: 1; max-height: 100px"></div>"#,
            &[([0.0, 0.0, 100.0, 100.0], [100, 100, 100, 100])],
        ),
    ]);
}

#[test]
fn a_column_of_all_the_width_fills_the_space_there_is() {
    check(&[
        (
            r#"<table><tbody><tr><td>a</td><td style="width: 100%">b</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 640.0, 26.0], [640, 26, 640, 26]),
                ([2.0, 2.0, 636.0, 22.0], [636, 22, 636, 22]),
                ([2.0, 2.0, 636.0, 22.0], [636, 22, 636, 22]),
                ([2.0, 2.0, 10.34, 22.0], [10, 22, 10, 22]),
                ([14.34, 2.0, 623.66, 22.0], [624, 22, 624, 22]),
            ],
        ),
        (
            r#"<table><tbody><tr><td style="width: 50%">a</td><td style="width: 50%">b</td><td></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 640.0, 26.0], [640, 26, 640, 26]),
                ([2.0, 2.0, 636.0, 22.0], [636, 22, 636, 22]),
                ([2.0, 2.0, 636.0, 22.0], [636, 22, 636, 22]),
                ([2.0, 2.0, 315.0, 22.0], [315, 22, 315, 22]),
                ([319.0, 2.0, 315.0, 22.0], [315, 22, 315, 22]),
                ([636.0, 2.0, 2.0, 22.0], [2, 22, 2, 22]),
            ],
        ),
        (
            r#"<div style="display: flex"><table><tbody><tr><td style="width: 10%">aaaa</td><td>b</td></tr></tbody></table></div>"#,
            &[
                ([0.0, 0.0, 640.0, 26.0], [640, 26, 640, 26]),
                ([0.0, 0.0, 51.72, 26.0], [52, 26, 52, 26]),
                ([2.0, 2.0, 47.72, 22.0], [48, 22, 48, 22]),
                ([2.0, 2.0, 47.72, 22.0], [48, 22, 48, 22]),
                ([2.0, 2.0, 35.38, 22.0], [35, 22, 35, 22]),
                ([39.38, 2.0, 10.34, 22.0], [10, 22, 10, 22]),
            ],
        ),
        (
            r#"<div style="display: grid; justify-items: start"><div><table><tbody><tr><td style="width: 10%">aaaa</td><td>b</td></tr></tbody></table></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 26.0], [640, 26, 640, 26]),
                ([0.0, 0.0, 51.72, 26.0], [52, 26, 52, 26]),
                ([0.0, 0.0, 51.72, 26.0], [52, 26, 52, 26]),
                ([2.0, 2.0, 47.72, 22.0], [48, 22, 48, 22]),
                ([2.0, 2.0, 47.72, 22.0], [48, 22, 48, 22]),
                ([2.0, 2.0, 35.38, 22.0], [35, 22, 35, 22]),
                ([39.38, 2.0, 10.34, 22.0], [10, 22, 10, 22]),
            ],
        ),
        (
            r#"<table><tbody><tr><td><table><tbody><tr><td style="width: 10%">aaaa</td><td>b</td></tr></tbody></table></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 57.72, 32.0], [58, 32, 58, 32]),
                ([2.0, 2.0, 53.72, 28.0], [54, 28, 54, 28]),
                ([2.0, 2.0, 53.72, 28.0], [54, 28, 54, 28]),
                ([2.0, 2.0, 53.72, 28.0], [54, 28, 54, 28]),
                ([3.0, 3.0, 51.72, 26.0], [52, 26, 52, 26]),
                ([5.0, 5.0, 47.72, 22.0], [48, 22, 48, 22]),
                ([5.0, 5.0, 47.72, 22.0], [48, 22, 48, 22]),
                ([5.0, 5.0, 35.38, 22.0], [35, 22, 35, 22]),
                ([42.38, 5.0, 10.34, 22.0], [10, 22, 10, 22]),
            ],
        ),
    ]);
}

#[test]
fn shifts_of_nested_inline_boxes_add_up() {
    check(&[
        (
            r#"<div>a<sup>1</sup></div>"#,
            &[
                ([0.0, 0.0, 640.0, 25.0], [640, 25, 640, 25]),
                ([8.34, 3.0, 6.95, 14.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<sup><a>1</a></sup> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 25.0], [640, 25, 640, 25]),
                ([8.34, 3.0, 6.95, 14.0], [0, 0, 0, 0]),
                ([8.34, 3.0, 6.95, 14.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<sub><b style="font-weight: 400">2</b></sub></div>"#,
            &[
                ([0.0, 0.0, 640.0, 25.0], [640, 25, 640, 25]),
                ([8.34, 8.0, 6.95, 14.0], [0, 0, 0, 0]),
                ([8.34, 8.0, 6.95, 14.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<span style="vertical-align: 6px">c<b style="font-weight: 400; vertical-align: 3px">b</b></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 29.0], [640, 29, 640, 29]),
                ([8.34, 4.0, 15.84, 17.0], [0, 0, 0, 0]),
                ([15.84, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<span style="vertical-align: middle"><b style="font-weight: 400">b</b></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 21.03], [640, 21, 640, 21]),
                ([8.34, 2.03, 8.34, 17.0], [0, 0, 0, 0]),
                ([8.34, 2.03, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a<sup>b<span style="display: inline-block; width: 5px; height: 5px"></span></sup></div>"#,
            &[
                ([0.0, 0.0, 640.0, 25.0], [640, 25, 640, 25]),
                ([8.34, 3.0, 11.95, 14.0], [0, 0, 0, 0]),
                ([15.3, 9.0, 5.0, 5.0], [5, 5, 5, 5]),
            ],
        ),
    ]);
}

#[test]
fn padding_follows_text_that_sticks_out_of_a_scroller() {
    check(&[
        (
            r#"<div style="width: 40px; padding: 10px; overflow: hidden; white-space: pre">continues a the b</div>"#,
            &[([0.0, 0.0, 60.0, 40.0], [60, 40, 134, 40])],
        ),
        (
            r#"<pre style="width: 40px; margin: 0; padding: 10px; overflow: hidden; font: inherit"><code style="font: inherit">continues a the b</code></pre>"#,
            &[
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 134, 40]),
                ([10.0, 11.0, 114.27, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 40px; padding: 10px; overflow: hidden"><i style="display: inline-block; width: 90px; height: 5px"></i></div>"#,
            &[
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 110, 40]),
                ([10.0, 20.0, 90.0, 5.0], [90, 5, 90, 5]),
            ],
        ),
        (
            r#"<div style="width: 40px; padding: 10px; overflow: hidden">continues<div>a</div></div>"#,
            &[
                ([0.0, 0.0, 60.0, 60.0], [60, 60, 74, 60]),
                ([10.0, 30.0, 40.0, 20.0], [40, 20, 40, 20]),
            ],
        ),
        (
            r#"<div style="width: 40px; padding: 10px; overflow: hidden"><div>continues</div></div>"#,
            &[
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 74, 40]),
                ([10.0, 10.0, 40.0, 20.0], [40, 20, 64, 20]),
            ],
        ),
    ]);
}

#[test]
fn text_higher_than_its_line_counts_in_what_scrolls() {
    check(&[
        (
            r#"<div style="font-size: 28px; line-height: 1; overflow: auto">while</div>"#,
            &[([0.0, 0.0, 640.0, 28.0], [625, 28, 625, 29])],
        ),
        (
            r#"<div style="font-size: 28px; line-height: 20px">a</div>"#,
            &[([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 25])],
        ),
        (
            r#"<div style="font-size: 28px; line-height: normal; overflow: auto">while</div>"#,
            &[([0.0, 0.0, 640.0, 32.0], [640, 32, 640, 32])],
        ),
    ]);
}

#[test]
fn a_transform_of_a_block_does_not_move_the_inline_box_around_it() {
    check(&[
        (
            r#"<div><span><div style="height: 20px; transform: translateX(50px)"></div></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 690, 20]),
                ([0.0, 0.0, 640.0, 20.0], [0, 0, 0, 0]),
                ([50.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="padding: 10px"><span>a<div style="height: 20px; transform: scale(2)"></div></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 60.0], [640, 60, 940, 60]),
                ([10.0, 11.0, 620.0, 39.0], [0, 0, 0, 0]),
                ([-300.0, 20.0, 1240.0, 40.0], [620, 20, 620, 20]),
            ],
        ),
    ]);
}

#[test]
fn content_in_percent_does_not_make_a_box_with_a_ratio_grow() {
    check(&[
        (
            r#"<div style="width: 90px; aspect-ratio: 3"><div style="height: 100%"><div style="height: 80px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 90.0, 30.0], [90, 30, 90, 80]),
                ([0.0, 0.0, 90.0, 30.0], [90, 30, 90, 80]),
                ([0.0, 0.0, 90.0, 80.0], [90, 80, 90, 80]),
            ],
        ),
        (
            r#"<div style="width: 90px; aspect-ratio: 3; display: flex"><div style="height: 100%"><div style="height: 80px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 90.0, 30.0], [90, 30, 90, 30]),
                ([0.0, 0.0, 0.0, 30.0], [0, 30, 0, 30]),
                ([0.0, 0.0, 0.0, 80.0], [0, 80, 0, 80]),
            ],
        ),
        (
            r#"<div style="width: 50px; display: flex; aspect-ratio: 5"><div>keeps</div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 10.0], [50, 10, 50, 20]),
                ([0.0, 0.0, 40.03, 10.0], [40, 10, 40, 20]),
            ],
        ),
        (
            r#"<div style="width: 50px; display: flex; aspect-ratio: 5; align-items: center"><div>keeps</div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 20.0], [50, 20, 50, 20]),
                ([0.0, 0.0, 40.03, 20.0], [40, 20, 40, 20]),
            ],
        ),
    ]);
}

#[test]
fn a_flex_box_is_no_smaller_than_its_padding_or_its_widest_item() {
    check(&[
        (
            r#"<div style="width: 10px; box-sizing: border-box; padding: 10px; display: flex"></div>"#,
            &[([0.0, 0.0, 20.0, 20.0], [20, 20, 20, 20])],
        ),
        (
            r#"<div style="height: 10px; box-sizing: border-box; padding: 8px 1px; border: 4px solid; display: flex">a</div>"#,
            &[([0.0, 0.0, 640.0, 24.0], [632, 16, 632, 28])],
        ),
        (
            r#"<div style="width: min-content; display: flex; flex-wrap: wrap"><div style="flex: 1">continues a</div><div style="flex: 1">a</div></div>"#,
            &[
                ([0.0, 0.0, 64.22, 60.0], [64, 60, 64, 60]),
                ([0.0, 0.0, 64.22, 40.0], [64, 40, 64, 40]),
                ([0.0, 40.0, 64.22, 20.0], [64, 20, 64, 20]),
            ],
        ),
        (
            r#"<div style="width: min-content; display: flex; flex-wrap: wrap"><div style="flex: 1; width: 200px"><div style="width: 250px; height: 5px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 5.0], [200, 5, 250, 5]),
                ([0.0, 0.0, 200.0, 5.0], [200, 5, 250, 5]),
                ([0.0, 0.0, 250.0, 5.0], [250, 5, 250, 5]),
            ],
        ),
    ]);
}

#[test]
fn a_table_takes_content_widths_and_shares_of_at_most_all_of_it() {
    check(&[
        (
            r#"<table style="width: min-content"><tbody><tr><td>a bb</td><td>cc dd</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 43.38, 46.0], [43, 46, 43, 46]),
                ([2.0, 2.0, 39.38, 42.0], [39, 42, 39, 42]),
                ([2.0, 2.0, 39.38, 42.0], [39, 42, 39, 42]),
                ([2.0, 2.0, 18.69, 42.0], [19, 42, 19, 42]),
                ([22.69, 2.0, 18.69, 42.0], [19, 42, 19, 42]),
            ],
        ),
        (
            r#"<table style="width: max-content"><tbody><tr><td>a bb</td><td>cc dd</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 75.06, 26.0], [75, 26, 75, 26]),
                ([2.0, 2.0, 71.06, 22.0], [71, 22, 71, 22]),
                ([2.0, 2.0, 71.06, 22.0], [71, 22, 71, 22]),
                ([2.0, 2.0, 31.2, 22.0], [31, 22, 31, 22]),
                ([35.2, 2.0, 37.86, 22.0], [38, 22, 38, 22]),
            ],
        ),
        (
            r#"<table style="width: 300px"><tbody><tr><td style="width: 70%">a</td><td style="width: 100%">b</td><td>c</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 26.0], [300, 26, 300, 26]),
                ([2.0, 2.0, 296.0, 22.0], [296, 22, 296, 22]),
                ([2.0, 2.0, 296.0, 22.0], [296, 22, 296, 22]),
                ([2.0, 2.0, 197.59, 22.0], [198, 22, 198, 22]),
                ([201.59, 2.0, 84.91, 22.0], [85, 22, 85, 22]),
                ([288.5, 2.0, 9.5, 22.0], [10, 22, 10, 22]),
            ],
        ),
    ]);
}

fn width(engine: &mut StaticDocument<'_>, node: u32) -> f32 {
    let query = Query::BoundingRect(NodeId::from_raw(node));
    let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
        panic!("a rect");
    };
    rect.size.width
}

#[test]
fn a_table_is_measured_again_when_a_box_far_around_it_becomes_flex_or_no_longer_is() {
    let pack = Fixture::new("body { margin: 0; font: 15px/20px monospace }").pack();
    let build = |display: &str| {
        let (send, updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let outer = edits.element(BODY, "div", &[("style", &format!("display: {display}"))]);
        let wide = edits.element(outer, "div", &[("style", "width: 400px")]);
        let inline = edits.element(wide, "div", &[("style", "display: inline-block")]);
        let table = edits.element(inline, "table", &[]);
        let group = edits.element(table, "tbody", &[]);
        let row = edits.element(group, "tr", &[]);
        let cell = edits.element(row, "td", &[("style", "width: 100%")]);
        edits.text(cell, "a");
        let cell = edits.element(row, "td", &[]);
        edits.text(cell, "b");
        edits.flush(&mut [&mut engine]);
        let measured = width(&mut engine, table);
        (engine, edits, outer, table, measured, updates)
    };
    let block = build("block").4;
    assert_eq!(block, 400.0);
    for display in ["flex", "grid"] {
        let (mut engine, mut edits, outer, table, inside, _updates) = build(display);
        assert!(inside < 50.0, "{inside}");
        for (display, expected) in [("block", block), (display, inside)] {
            edits.inline_style(outer, "display", display);
            edits.flush(&mut [&mut engine]);
            assert_eq!(width(&mut engine, table), expected, "{display}");
        }
    }
}

#[test]
fn boxes_that_fit_their_content_do_not_multiply_the_work_of_those_around_them() {
    let pack = Fixture::new("body { margin: 0; font: 15px/20px monospace }").pack();
    let calls = |depth: usize| {
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let styles = [
            "display: flex; flex-direction: column; align-items: center",
            "display: flex; padding: 3px",
            "display: grid; justify-items: start",
        ];
        let inner = (0..depth).fold(BODY, |around, index| {
            edits.element(around, "div", &[("style", styles[index % styles.len()])])
        });
        let text = edits.text(inner, &"some words that wrap ".repeat(9));
        edits.flush(&mut [&mut engine]);
        width(&mut engine, inner);
        edits.set_text(text, &"some other words that wrap ".repeat(9));
        edits.flush(&mut [&mut engine]);
        width(&mut engine, inner);
        engine.layout_counts().taffy_calls
    };
    let (shallow, deep) = (calls(12), calls(24));
    assert!(deep < shallow * 3, "{shallow} calls, then {deep}");
}

#[test]
fn a_calculated_height_in_percent_does_not_make_a_box_with_a_ratio_grow() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let boxes = ["100%", "calc(100% - 8px)"].map(|height| {
        let style = "display: flex; aspect-ratio: 1; width: 100px";
        let around = edits.element(BODY, "div", &[("style", style)]);
        let style = format!("height: {height}; width: 10px");
        let inner = edits.element(around, "div", &[("style", &style)]);
        edits.element(inner, "div", &[("style", "height: 150px")]);
        around
    });
    edits.flush(&mut [&mut engine]);
    for node in boxes {
        let query = Query::BoundingRect(NodeId::from_raw(node));
        let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
            panic!("a rect");
        };
        assert_eq!(rect.size.height, 100.0);
    }
}

#[test]
fn percentages_of_cells_are_of_the_row() {
    check(&[
        (
            r#"<table style="width: 300px; border-spacing: 0"><tbody><tr><td style="padding: 10%">a</td><td>b</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 80.0], [300, 80, 300, 80]),
                ([0.0, 0.0, 300.0, 80.0], [300, 80, 300, 80]),
                ([0.0, 0.0, 300.0, 80.0], [300, 80, 300, 80]),
                ([0.0, 0.0, 133.94, 80.0], [134, 80, 134, 80]),
                ([133.94, 0.0, 166.06, 80.0], [166, 80, 166, 80]),
            ],
        ),
        (
            r#"<table style="width: 300px; border-spacing: 10px; padding: 7px; border: 3px solid"><tbody><tr><td style="padding: 10%">a</td><td>b</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 116.0], [300, 116, 294, 110]),
                ([20.0, 20.0, 260.0, 76.0], [260, 76, 260, 76]),
                ([20.0, 20.0, 260.0, 76.0], [260, 76, 260, 76]),
                ([20.0, 20.0, 111.61, 76.0], [112, 76, 112, 76]),
                ([141.61, 20.0, 138.39, 76.0], [138, 76, 138, 76]),
            ],
        ),
        (
            r#"<div style="width: 200px"><table style="border-spacing: 0"><tbody><tr><td style="padding-left: 10%">a note keeps every block in order while</td></tr></tbody></table></div>"#,
            &[
                ([0.0, 0.0, 200.0, 42.0], [200, 42, 200, 42]),
                ([0.0, 0.0, 200.0, 42.0], [200, 42, 200, 42]),
                ([0.0, 0.0, 200.0, 42.0], [200, 42, 200, 42]),
                ([0.0, 0.0, 200.0, 42.0], [200, 42, 200, 42]),
                ([0.0, 0.0, 200.0, 42.0], [200, 42, 200, 42]),
            ],
        ),
        (
            r#"<table style="width: 300px; table-layout: fixed; border-spacing: 4px"><tbody><tr><td style="padding: 10%; position: relative; left: 10%">a</td><td>b</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 88.0], [300, 88, 300, 88]),
                ([4.0, 4.0, 292.0, 80.0], [292, 80, 292, 80]),
                ([4.0, 4.0, 292.0, 80.0], [292, 80, 292, 80]),
                ([33.19, 4.0, 144.0, 80.0], [144, 80, 144, 80]),
                ([152.0, 4.0, 144.0, 80.0], [144, 80, 144, 80]),
            ],
        ),
        (
            r#"<table style="border-spacing: 0"><tbody><tr><td style="padding: 10%">a</td><td>note keeps</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 83.73, 36.72], [84, 37, 84, 37]),
                ([0.0, 0.0, 83.73, 36.72], [84, 37, 84, 37]),
                ([0.0, 0.0, 83.73, 36.72], [84, 37, 84, 37]),
                ([0.0, 0.0, 8.34, 36.72], [8, 37, 17, 37]),
                ([8.34, 0.0, 75.39, 36.72], [75, 37, 75, 37]),
            ],
        ),
        (
            r#"<table style="width: 300px; border-spacing: 20px"><tbody><tr><td style="padding: 10%; vertical-align: bottom"><div>a</div></td><td style="vertical-align: baseline"><div>b</div></td><td style="padding: 5%; vertical-align: baseline"><div>c</div></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 120.0], [300, 120, 300, 120]),
                ([20.0, 20.0, 260.0, 80.0], [260, 80, 260, 80]),
                ([20.0, 20.0, 260.0, 80.0], [260, 80, 260, 80]),
                ([20.0, 20.0, 70.09, 80.0], [70, 80, 70, 80]),
                ([46.0, 54.0, 18.09, 20.0], [18, 20, 18, 20]),
                ([110.09, 20.0, 86.89, 80.0], [87, 80, 87, 80]),
                ([111.09, 35.0, 84.89, 20.0], [85, 20, 85, 20]),
                ([216.98, 20.0, 63.02, 80.0], [63, 80, 63, 80]),
                ([229.98, 35.0, 37.02, 20.0], [37, 20, 37, 20]),
            ],
        ),
        (
            r#"<table style="width: 300px; border-spacing: 20px; height: 200px"><tbody><tr><td style="padding: 10%; height: 9px; vertical-align: bottom"><div style="height: 100%">a</div></td><td style="vertical-align: bottom"><div>b</div></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 200.0], [300, 200, 300, 200]),
                ([20.0, 20.0, 260.0, 160.0], [260, 160, 260, 160]),
                ([20.0, 20.0, 260.0, 160.0], [260, 160, 260, 160]),
                ([20.0, 20.0, 107.16, 160.0], [107, 160, 107, 160]),
                ([46.0, 46.0, 55.16, 108.0], [55, 108, 55, 108]),
                ([147.16, 20.0, 132.84, 160.0], [133, 160, 133, 160]),
                ([148.16, 159.0, 130.84, 20.0], [131, 20, 131, 20]),
            ],
        ),
        (
            r#"<table style="width: 300px; border-spacing: 20px"><tbody><tr><td style="padding: 10%; vertical-align: top"><div>a</div></td><td rowspan="2" style="padding: 20% 0 0"><div>b</div></td></tr><tr><td>x</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 300.0, 162.0], [300, 162, 300, 162]),
                ([20.0, 20.0, 260.0, 122.0], [260, 122, 260, 122]),
                ([20.0, 20.0, 260.0, 80.0], [260, 80, 260, 122]),
                ([20.0, 20.0, 127.77, 80.0], [128, 80, 128, 80]),
                ([46.0, 46.0, 75.77, 20.0], [76, 20, 76, 20]),
                ([167.77, 20.0, 112.23, 122.0], [112, 122, 112, 122]),
                ([167.77, 97.0, 112.23, 20.0], [112, 20, 112, 20]),
                ([20.0, 120.0, 260.0, 22.0], [260, 22, 260, 22]),
                ([20.0, 120.0, 127.77, 22.0], [128, 22, 128, 22]),
            ],
        ),
    ]);
}

#[test]
fn cells_have_no_least_height() {
    check(&[(
        r#"<table><tbody><tr><td style="min-height: 60px">a</td><td style="height: 30px; max-height: 9px">b</td></tr><tr><td style="min-height: 60px">c</td></tr></tbody></table>"#,
        &[
            ([0.0, 0.0, 26.69, 60.0], [27, 60, 27, 60]),
            ([2.0, 2.0, 22.69, 56.0], [23, 56, 23, 56]),
            ([2.0, 2.0, 22.69, 32.0], [23, 32, 23, 32]),
            ([2.0, 2.0, 10.34, 32.0], [10, 32, 10, 32]),
            ([14.34, 2.0, 10.34, 32.0], [10, 32, 10, 32]),
            ([2.0, 36.0, 22.69, 22.0], [23, 22, 23, 22]),
            ([2.0, 36.0, 10.34, 22.0], [10, 22, 10, 22]),
        ],
    )]);
}

#[test]
fn rows_scroll_to_what_sticks_out_of_their_cells() {
    check(&[
        (
            r#"<table style="width: 50px; border-spacing: 3px; table-layout: fixed"><tbody><tr><td style="padding: 0; height: 20px"><div style="width: 120px; height: 39px; margin-bottom: -20px"></div></td></tr><tr><td>x</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 50.0, 51.0], [50, 51, 123, 51]),
                ([3.0, 3.0, 44.0, 45.0], [44, 45, 120, 45]),
                ([3.0, 3.0, 44.0, 20.0], [44, 20, 120, 40]),
                ([3.0, 3.0, 44.0, 20.0], [44, 20, 120, 40]),
                ([3.0, 3.5, 120.0, 39.0], [120, 39, 120, 39]),
                ([3.0, 26.0, 44.0, 22.0], [44, 22, 44, 22]),
                ([3.0, 26.0, 44.0, 22.0], [44, 22, 44, 22]),
            ],
        ),
        (
            r#"<table style="width: 50px; border-spacing: 3px; table-layout: fixed"><tbody><tr style="position: relative"><td style="padding: 0; height: 20px"><div style="width: 120px; height: 39px; margin-bottom: -20px"></div></td></tr><tr><td>x</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 50.0, 51.0], [50, 51, 123, 51]),
                ([3.0, 3.0, 44.0, 45.0], [44, 45, 120, 45]),
                ([3.0, 3.0, 44.0, 20.0], [44, 20, 120, 40]),
                ([3.0, 3.0, 44.0, 20.0], [44, 20, 120, 40]),
                ([3.0, 3.5, 120.0, 39.0], [120, 39, 120, 39]),
                ([3.0, 26.0, 44.0, 22.0], [44, 22, 44, 22]),
                ([3.0, 26.0, 44.0, 22.0], [44, 22, 44, 22]),
            ],
        ),
        (
            r#"<table style="width: 50px; border-spacing: 3px; table-layout: fixed"><tbody><tr><td style="padding: 0; height: 20px; overflow: hidden"><div style="width: 120px; height: 39px"></div></td></tr><tr><td style="position: relative; left: 30px">x</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 50.0, 70.0], [50, 70, 77, 70]),
                ([3.0, 3.0, 44.0, 64.0], [44, 64, 74, 64]),
                ([3.0, 3.0, 44.0, 39.0], [44, 39, 44, 39]),
                ([3.0, 3.0, 44.0, 39.0], [44, 39, 120, 39]),
                ([3.0, 3.0, 120.0, 39.0], [120, 39, 120, 39]),
                ([3.0, 45.0, 44.0, 22.0], [44, 22, 74, 22]),
                ([33.0, 45.0, 44.0, 22.0], [44, 22, 44, 22]),
            ],
        ),
        (
            r#"<table style="width: 50px; border-spacing: 3px; table-layout: fixed"><tbody><tr><td rowspan="2" style="padding: 0"><div style="width: 20px; height: 60px"></div></td><td>x</td></tr><tr><td>y</td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 50.0, 66.0], [50, 66, 50, 66]),
                ([3.0, 3.0, 44.0, 60.0], [44, 60, 44, 60]),
                ([3.0, 3.0, 44.0, 28.5], [44, 29, 44, 60]),
                ([3.0, 3.0, 20.5, 60.0], [21, 60, 21, 60]),
                ([3.0, 3.0, 20.0, 60.0], [20, 60, 20, 60]),
                ([26.5, 3.0, 20.5, 28.5], [21, 29, 21, 29]),
                ([3.0, 34.5, 44.0, 28.5], [44, 29, 44, 29]),
                ([26.5, 34.5, 20.5, 28.5], [21, 29, 21, 29]),
            ],
        ),
        (
            r#"<div style="display: table; width: 50px; table-layout: fixed"><div style="display: table-row"><div style="width: 120px; height: 9px"></div></div></div>"#,
            &[
                ([0.0, 0.0, 50.0, 9.0], [50, 9, 120, 9]),
                ([0.0, 0.0, 50.0, 9.0], [50, 9, 120, 9]),
                ([0.0, 0.0, 120.0, 9.0], [120, 9, 120, 9]),
            ],
        ),
    ]);
}

#[test]
fn spaces_collapse_around_the_edges_of_inline_boxes() {
    check(&[
        (
            r#"<div>a <span style="padding: 3px"> c</span> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 21]),
                ([12.52, -2.0, 13.5, 23.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>every <span dir="rtl"><i> note</i> x </span> <i>b</i></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([40.86, 1.0, 45.05, 17.0], [0, 0, 0, 0]),
                ([45.03, 1.0, 29.2, 17.0], [0, 0, 0, 0]),
                ([85.91, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><span style="padding: 3px"> c</span> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 21]),
                ([0.0, -2.0, 13.5, 23.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn inline_boxes_have_their_edges_on_both_sides_of_text_in_any_direction() {
    check(&[
        (
            r#"<div dir="rtl">every <span style="border: 2px solid; border-left-width: 6px; padding: 0 3px 0 9px; margin: 0 1px 0 4px">note</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([589.8, -1.0, 49.2, 21.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl">every <span style="border: 2px solid; border-left-width: 6px">note <i style="padding-left: 9px">b</i></span> end</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([552.08, -1.0, 58.72, 21.0], [0, 0, 0, 0]),
                ([591.45, 1.0, 17.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl" style="width: 60px"><span style="border-left: 6px solid; border-right: 2px solid">note keeps</span></div>"#,
            &[
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 60, 40]),
                ([13.97, 1.0, 46.03, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl">שלום <span style="border: 2px solid; border-left-width: 6px; padding: 0 3px 0 9px">עולם</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([552.41, -1.0, 50.45, 21.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>every <span dir="rtl" style="border: 2px solid; border-left-width: 6px; padding: 0 3px 0 9px">note</span> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([40.86, -1.0, 49.2, 21.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl">every <span dir="ltr" style="border: 2px solid; border-left-width: 6px; padding: 0 3px 0 9px">note</span> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([578.28, -1.0, 49.2, 21.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl">every <span dir="ltr" style="border-left: 6px solid; padding: 0 3px 0 9px">note שלום</span> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([543.14, 1.0, 84.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl"><span style="border-left: 6px solid; padding: 0 3px 0 9px">note שלום b</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([543.14, 1.0, 96.86, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl">a<span style="border-left: 6px solid; padding: 0 3px 0 9px"></span>b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([613.66, 1.0, 18.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div dir="rtl" style="width: 60px"><span dir="ltr" style="border-left: 6px solid; border-right: 2px solid">note keeps</span></div>"#,
            &[
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 60, 40]),
                ([17.97, 1.0, 42.03, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>a <span style="border-left: 6px solid; padding: 0 3px 0 9px">שלום</span> b</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([12.52, 1.0, 50.97, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>שלום <span style="border-left: 6px solid; padding: 0 3px 0 9px">עולם</span> שלום</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([37.14, 1.0, 48.45, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>שלום a<span style="border-left: 6px solid; padding: 0 3px 0 9px">b עולם</span> שלום</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([45.48, 1.0, 98.11, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn inline_boxes_with_nothing_in_them_go_along_with_the_text_after_them() {
    check(&[
        (
            r#"<span style="margin-right: 10%; direction: rtl">while</span>"#,
            &[([0.0, 1.0, 34.19, 17.0], [0, 0, 0, 0])],
        ),
        (
            r#"<span style="margin: 10px 10px; direction: rtl"></span>"#,
            &[([10.0, 1.0, 0.0, 17.0], [0, 0, 0, 0])],
        ),
        (
            r#"<span><span style="margin: 10px 10px"></span></span>"#,
            &[
                ([0.0, 1.0, 20.0, 17.0], [0, 0, 0, 0]),
                ([10.0, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<span>a<span style="margin: 0 7px 0 10px">b</span></span>"#,
            &[
                ([0.0, 1.0, 33.69, 17.0], [0, 0, 0, 0]),
                ([18.34, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl">typing<span></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([599.97, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl"><span></span>typing</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([599.97, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl">typing<span style="padding: 10px 10px"></span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 28]),
                ([579.97, -9.0, 20.0, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl"><span style="padding: 10px 10px 10px 4px"></span>in</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 28]),
                ([614.31, -9.0, 14.0, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl">ab<span style="padding: 0 10px 0 4px"></span>שלום</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([609.31, 1.0, 14.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl">שלום<span style="padding: 0 10px 0 4px"></span>ab</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([576.34, 1.0, 14.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>ab<span style="padding: 0 10px 0 4px"></span>שלום</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([49.66, 1.0, 14.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div>שלום<span style="padding: 0 10px 0 4px"></span>ab</div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([32.97, 1.0, 14.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn text_from_the_right_scrolls_to_the_left() {
    check(&[
        (
            r#"<div style="width: 30px"><div style="padding: 10px 10px; direction: rtl">order</div></div>"#,
            &[
                ([0.0, 0.0, 30.0, 40.0], [30, 40, 30, 40]),
                ([0.0, 0.0, 30.0, 40.0], [30, 40, 45, 40]),
            ],
        ),
        (
            r#"<div style="width: 30px; box-sizing: border-box; padding: 10px 10px"><div style="direction: rtl">order</div></div>"#,
            &[
                ([0.0, 0.0, 30.0, 40.0], [30, 40, 30, 40]),
                ([10.0, 10.0, 10.0, 20.0], [10, 20, 35, 20]),
            ],
        ),
        (
            r#"<div style="width: 20px; direction: rtl; overflow: hidden">order</div>"#,
            &[([0.0, 0.0, 20.0, 20.0], [20, 20, 35, 20])],
        ),
        (
            r#"<div style="width: 20px; direction: rtl">order שלוםשלום</div>"#,
            &[([0.0, 0.0, 20.0, 40.0], [20, 40, 66, 40])],
        ),
        (
            r#"<div style="width: 20px; direction: rtl; white-space: nowrap">שלוםשלום order</div>"#,
            &[([0.0, 0.0, 20.0, 20.0], [20, 20, 105, 20])],
        ),
        (
            r#"<div style="width: 20px"><p style="margin: 0; direction: rtl; padding: 3px">order</p></div>"#,
            &[
                ([0.0, 0.0, 20.0, 26.0], [20, 26, 20, 26]),
                ([0.0, 0.0, 20.0, 26.0], [20, 26, 38, 26]),
            ],
        ),
    ]);
}

#[test]
fn a_box_with_a_natural_size_does_not_scroll_to_it() {
    check(&[
        (
            r#"<div style="overflow: auto; width: 200px"><canvas style="width: 120px; aspect-ratio: 4; overflow: auto; display: block"></canvas></div>"#,
            &[
                ([0.0, 0.0, 200.0, 30.0], [200, 30, 200, 30]),
                ([0.0, 0.0, 120.0, 30.0], [120, 30, 120, 30]),
            ],
        ),
        (
            r#"<div style="overflow: auto; width: 200px; height: 30px"><canvas style="width: 120px; aspect-ratio: 4; display: block"></canvas></div>"#,
            &[
                ([0.0, 0.0, 200.0, 30.0], [200, 30, 200, 30]),
                ([0.0, 0.0, 120.0, 30.0], [120, 30, 120, 30]),
            ],
        ),
    ]);
}

#[test]
fn shapes_take_their_strokes_from_stylesheets() {
    use vellium_types::fragment::{FillRule, FragmentContent, LineCap};
    let mut edits = Edits::new();
    let pack = Fixture::new(
        "svg { width: 200px; height: 50px; stroke: red; stroke-width: 3 }
         .shape { stroke-dasharray: 4 2; stroke-linecap: round; vector-effect: non-scaling-stroke; fill-rule: evenodd }
         .thick { stroke-width: 7px } .gone { display: none }",
    )
    .pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let ns = "http://www.w3.org/2000/svg";
    let svg = edits.create_in(ns, "svg");
    for (name, value) in [("viewBox", "0 0 1 1"), ("preserveAspectRatio", "none")] {
        edits.attribute(svg, name, value);
    }
    let path = edits.create_in(ns, "path");
    edits.attribute(path, "d", "M0 0L1 1");
    edits.attribute(path, "class", "shape");
    // A stylesheet wins over the attribute.
    edits.attribute(path, "stroke-linecap", "square");
    edits.insert(svg, path, 0);
    edits.insert(BODY, svg, 0);
    edits.flush(&mut [&mut engine]);
    let mut drawn = |edits: &mut Edits, class: &str| {
        edits.attribute(path, "class", class);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let svg = NodeId::from_raw(svg);
        let mut boxes = engine.snapshot().0.nodes.values();
        let content = boxes.find_map(|fragment| match &fragment.content {
            FragmentContent::Svg(drawing) if fragment.owner == svg => Some(drawing.clone()),
            _ => None,
        });
        content.expect("a drawing").paths.to_vec()
    };
    let paths = drawn(&mut edits, "shape");
    let stroke = paths[0].stroke.as_ref().unwrap();
    assert_eq!((stroke.width, stroke.line_cap), (3.0, LineCap::Round));
    assert_eq!(stroke.dash_array.as_ref(), [4.0, 2.0]);
    let paths = drawn(&mut edits, "shape thick");
    assert_eq!(paths[0].stroke.as_ref().unwrap().width, 7.0);
    let fill = drawn(&mut edits, "")[0].fill_rule;
    assert_eq!(fill, FillRule::NonZero);
    assert!(drawn(&mut edits, "gone").is_empty());
}

/// The distances from the baseline are those in Chromium.
#[test]
fn an_underline_without_an_offset_follows_its_thickness() {
    use vellium_types::fragment::FragmentContent;
    let mut fixture = Fixture::new("body { font-size: 40px } span { text-decoration: underline }");
    let styles = [
        "text-decoration-thickness: 1px",
        "text-decoration-thickness: 4px",
        "text-decoration-thickness: 5px",
        "",
        "text-underline-offset: 8px",
    ];
    let texts = styles.map(|style| {
        let span = fixture.element(BODY, "span", &[("style", style)]);
        fixture.text(span, "Tax")
    });
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    engine.update_layout(&input()).unwrap();
    let nodes = &engine.snapshot().0.nodes;
    let offsets = texts.map(|text| {
        let text = NodeId::from_raw(text);
        let mut runs = nodes.values().filter(|fragment| fragment.owner == text);
        let Some(FragmentContent::Text(runs)) = runs.next().map(|fragment| &fragment.content)
        else {
            panic!("text")
        };
        runs[0].decoration_spans[0].y - runs[0].baseline
    });
    assert_eq!(offsets, [1.0, 2.0, 3.0, 2.0, 8.0]);
}

/// Where the lines break and how far they are from the baseline, in Chromium.
#[test]
fn text_lines_break_at_descenders() {
    use vellium_types::fragment::{DecorationSpan, FragmentContent};
    let mut fixture = Fixture::new(
        "@font-face { font-family: Sans; src: url(/sans.woff2) }
         body { font: 30px/40px Sans }",
    );
    let styles = [
        ("noon", "underline"),
        ("nopn", "underline"),
        ("nopn", "underline; text-decoration-skip-ink: none"),
        ("nopn", "line-through"),
        ("noon", "overline"),
    ];
    let texts = styles.map(|(text, line)| {
        let style = format!("text-decoration: {line}");
        let block = fixture.element(BODY, "div", &[("style", &style)]);
        fixture.text(block, text)
    });
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    engine.update_layout(&input()).unwrap();
    let nodes = &engine.snapshot().0.nodes;
    let lines: Vec<(DecorationSpan, f32, Vec<f32>)> = texts
        .iter()
        .map(|&text| {
            let text = NodeId::from_raw(text);
            let fragment = nodes.values().find(|fragment| fragment.owner == text);
            let FragmentContent::Text(runs) = &fragment.unwrap().content else {
                panic!("text")
            };
            let glyphs = runs[0].glyphs.iter().map(|glyph| glyph.position.x);
            let line = runs[0].decoration_spans[0].clone();
            (line, runs[0].baseline, glyphs.collect())
        })
        .collect();
    let gaps = lines.iter().map(|(line, ..)| line.gaps.len());
    assert_eq!(gaps.collect::<Vec<_>>(), [0, 1, 0, 0, 0]);
    let (line, _, glyphs) = &lines[1];
    // The stem of the p, with the thickness of the line on both sides.
    let [start, end] = line.gaps[0];
    assert!(start > glyphs[2] - 3.0 && end < glyphs[3], "{line:?}");
    let offset = |index: usize| lines[index].0.y - lines[index].1;
    assert_eq!(offset(0), 2.0);
    assert!(offset(4) < -20.0 && offset(3) < -9.0 && offset(3).fract() == 0.0);
}
