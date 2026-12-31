// SPDX-License-Identifier: MIT
//! Words that lines hyphenate: what is in the text, and what an edit costs. Where the
//! hyphens go is in `hyphens.jsonl`, which `pages.rs` reads.
use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point,
    a11y::accesskit as ax,
    engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
        DocumentEngine, Query, QueryValue,
    },
};

use super::{
    BODY, Fixture, HTML,
    accessibility::{Client, engine},
    editor::Edits,
    incremental::Random,
    inline_tests::SANS,
    query_tests::input,
};

const TEXT: &str = "an association of international understanding for it";

fn pack() -> Pack {
    let css = "@font-face { font-family: Sans; src: url(/sans.woff2) }
        body { margin: 0; font: 15px/20px Sans; width: 90px; hyphens: auto }
        p { margin: 0 } .wide { width: 400px }";
    Fixture::new(css).pack_with_assets(&[("/sans.woff2", 5, SANS)])
}

/// The rects of the characters from `start` to `end`.
fn rects(engine: &mut StaticDocument<'_>, node: u32, start: u32, end: u32) -> Vec<[f32; 4]> {
    let query = Query::TextRects {
        node: NodeId::from_raw(node),
        start_utf16: start,
        end_utf16: end,
    };
    let QueryValue::Rects(rects) = engine.query(&input(), query).unwrap() else {
        panic!("rects")
    };
    let rects = rects.iter();
    rects
        .map(|rect| {
            let (origin, size) = (rect.origin, rect.size);
            [origin.x, origin.y, size.width, size.height]
        })
        .collect()
}

/// The first line is "an associa-" here.
#[test]
fn a_hyphen_on_a_line_is_not_in_the_text() {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let block = edits.element(BODY, "p", &[("lang", "en")]);
    let text = edits.text(block, TEXT);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    let node = NodeId::from_raw(text);
    let end = "an associa".len() as u32;

    // The hyphen has a rect of its own, which goes with the letter before it.
    let letter = rects(&mut engine, text, end - 1, end);
    let [last, hyphen] = letter[..] else {
        panic!("a letter and a hyphen: {letter:?}")
    };
    assert!((hyphen[0] - last[0] - last[2]).abs() < 0.01 && hyphen[2] > 4.0);
    assert_eq!(rects(&mut engine, text, end - 2, end - 1).len(), 1);
    let next = rects(&mut engine, text, end, end + 1);
    assert_eq!([next[0][0], next[0][1]], [0.0, last[1] + 20.0]);

    // What a selection copies.
    let all = Query::SelectionText {
        anchor: (node, 0),
        focus: (node, TEXT.len() as u32),
    };
    let QueryValue::String(copied) = engine.query(&input(), all).unwrap() else {
        panic!("text")
    };
    assert_eq!(copied, TEXT);

    // A click on the hyphen, and the keys for the end of the line and the next character.
    let on_hyphen = Query::CaretAtHit {
        hit: NodeId::from_raw(block),
        point: Point {
            x: hyphen[0] + 3.0,
            y: hyphen[1] + 5.0,
        },
    };
    let caret = engine.query(&input(), on_hyphen);
    assert_eq!(caret.unwrap(), QueryValue::Caret(Some((node, end))));
    let mut go = |from: CaretPosition, granularity| {
        let request = CaretMove {
            anchor: from,
            from,
            scope: None,
            alter: CaretAlter::Move,
            direction: CaretDirection::Forward,
            granularity,
            x_hint: None,
        };
        match engine.query(&input(), Query::CaretMove(request)).unwrap() {
            QueryValue::CaretMove(Some(moved)) => moved.focus,
            other => panic!("a caret, not {other:?}"),
        }
    };
    let start = CaretPosition {
        node,
        offset: 1,
        affinity: Affinity::Downstream,
    };
    let at_end = go(start, CaretGranularity::LineBoundary);
    assert_eq!((at_end.node, at_end.offset), (node, end));
    let after = go(at_end, CaretGranularity::Character);
    assert_eq!((after.node, after.offset), (node, end + 1));

    // What a screen reader gets.
    let mut client = Client::new();
    client.update(&mut engine);
    let runs = |node: &&ax::Node| node.role() == ax::Role::TextRun;
    let is_first = |node: &&ax::Node| node.value().is_some_and(|text| text.starts_with("an"));
    let nodes = client.nodes.values().filter(runs);
    let read: usize = nodes
        .map(|node| node.value().unwrap_or_default().len())
        .sum();
    assert_eq!(read, TEXT.len());
    let first = client.nodes.values().filter(runs).find(is_first).unwrap();
    assert_eq!(first.value(), Some("an associa"));
}

/// The language and the text nodes decide where words are hyphenated, also where the
/// text and its style stay the same.
#[test]
fn other_places_in_the_same_text_are_noticed() {
    let pack = pack();
    type Edit = fn(&mut Edits, [u32; 3]);
    // The rects of both texts after an edit, or in a page made with it.
    let shown = |edit: Edit, fresh: bool| {
        let mut engine = engine(&pack);
        let mut page = Edits::new();
        let block = page.element(BODY, "p", &[("lang", "en")]);
        let texts =
            ["inter", "national association of understanding"].map(|text| page.text(block, text));
        let nodes = [block, texts[0], texts[1]];
        if !fresh {
            page.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
        }
        edit(&mut page, nodes);
        page.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        texts.map(|node| {
            let length = page.texts[&node].len() as u32;
            rects(&mut engine, node, 0, length)
        })
    };
    let edits: [Edit; 5] = [
        |page, [_, first, second]| {
            page.set_text(first, "internatio");
            page.set_text(second, "nal association of understanding");
        },
        |page, [block, _, _]| page.attribute(block, "lang", "fi"),
        |page, [block, _, _]| page.attribute(block, "lang", "nb"),
        |page, [block, _, _]| page.inline_style(block, "hyphenate-limit-chars", "20"),
        |page, [block, _, _]| page.inline_style(block, "hyphenate-character", "'===='"),
    ];
    let before = shown(|_, _| {}, true);
    for edit in edits {
        let after = shown(edit, false);
        assert_eq!(after, shown(edit, true));
        assert_ne!(after, before);
    }
}

/// An edit shapes and visits no more in a long page of hyphenated text than in a short one.
#[test]
fn an_edit_of_hyphenated_text_costs_the_same_in_a_long_page() {
    let pack = pack();
    let counts = |blocks: usize| {
        let mut engine = engine(&pack);
        let mut edits = Edits::new();
        let root = edits.element(BODY, "div", &[("lang", "en")]);
        let texts: Vec<_> = (0..blocks)
            .map(|_| {
                let block = edits.element(root, "p", &[]);
                edits.text(block, TEXT)
            })
            .collect();
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        edits.set_text(texts[blocks / 2], &TEXT.replace("for it", "for us"));
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let counts = engine.layout_counts();
        assert_eq!(counts.paragraphs_shaped, 1);
        counts.fragments_changed
    };
    assert_eq!(counts(300), counts(3000));
}

/// Another width breaks the lines again with the text shaped as it was.
#[test]
fn another_width_shapes_no_hyphenated_text_again() {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let around = edits.element(BODY, "div", &[]);
    let block = edits.element(around, "p", &[("lang", "en")]);
    let text = edits.text(block, &[TEXT; 9].join(" "));
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    let count = |engine: &mut StaticDocument<'_>| rects(engine, text, 0, 400).len();
    let narrow = count(&mut engine);
    edits.attribute(around, "class", "wide");
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    assert_eq!(engine.layout_counts().paragraphs_shaped, 0);
    assert!(count(&mut engine) < narrow / 2);
}

/// A `<meta>` names the language of a page that has none of its own.
#[test]
fn a_page_can_have_its_language_from_a_meta_element() {
    let pack = pack();
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let blocks = [None, Some(""), Some("fi")].map(|language| {
        let block = edits.element(BODY, "p", &[]);
        if let Some(language) = language {
            edits.attribute(block, "lang", language);
        }
        edits.text(block, "an international association for us")
    });
    let mut lines = |edits: &mut Edits| {
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        blocks.map(|text| rects(&mut engine, text, 0, 35).len())
    };
    let whole = lines(&mut edits);
    let meta = [("http-equiv", "Content-Language"), ("content", "en")];
    let meta = edits.element(HTML, "meta", &meta);
    // Each hyphen is a rect too.
    let hyphenated = lines(&mut edits);
    assert!(hyphenated[0] > whole[0] && hyphenated[1..] == whole[1..]);
    edits.attribute(meta, "content", "en, nb");
    assert_eq!(lines(&mut edits), whole);
    edits.attribute(meta, "content", "en");
    assert_eq!(lines(&mut edits), hyphenated);
    edits.attribute(HTML, "lang", "fi");
    assert_eq!(lines(&mut edits), whole);
}

/// Words that are too short to matter are not hyphenated to measure a text. Its least
/// width is that of its widest word all the same.
#[test]
fn a_text_is_as_wide_as_its_widest_word() {
    const WORDS: [&str; 12] = [
        "of",
        "strengths",
        "through",
        "international",
        "considerations",
        "tab\tstop",
        "(understanding)",
        "well-known",
        "associ\u{ad}ation",
        "Representation",
        "a",
        "typographical",
    ];
    let css = "@font-face { font-family: Sans; src: url(/sans.woff2) }
        body { font: 15px/20px Sans; hyphens: auto; white-space: pre-wrap }
        p { margin: 0; width: min-content } .long { hyphenate-character: '=====' }
        .spaced { letter-spacing: 1px }";
    let pack = Fixture::new(css).pack_with_assets(&[("/sans.woff2", 5, SANS)]);
    let mut engine = engine(&pack);
    let mut edits = Edits::new();
    let mut random = Random(7);
    let mut block = |class: &str, text: &str| {
        let block = edits.element(BODY, "p", &[("lang", "en"), ("class", class)]);
        edits.text(block, text);
        block
    };
    let texts: Vec<_> = (0..500)
        .map(|_| {
            let class = ["", "long", "spaced"][random.below(3)];
            let words: Vec<_> = (0..=random.below(7))
                .map(|_| WORDS[random.below(WORDS.len())])
                .collect();
            let alone: Vec<_> = words.iter().map(|word| block(class, word)).collect();
            let text = words.join(" ");
            (block(class, &text), text, alone)
        })
        .collect();
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    let mut width = |node: u32| {
        let query = Query::BoundingRect(NodeId::from_raw(node));
        match engine.query(&input(), query).unwrap() {
            QueryValue::Rect(rect) => rect.size.width,
            other => panic!("a rect, not {other:?}"),
        }
    };
    for (block, text, alone) in texts {
        let widest = alone.into_iter().map(&mut width).fold(0.0, f32::max);
        let width = width(block);
        assert!(
            (width - widest).abs() < 0.02,
            "{text:?}: {width}, not {widest}"
        );
    }
}
