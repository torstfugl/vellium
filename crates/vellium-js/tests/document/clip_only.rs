// SPDX-License-Identifier: MIT

use std::sync::Mutex;
use vellium_journal::{JournalTap, TapFrame};
use vellium_types::DocumentId;

use super::{domparser_tests::open_basic_pack, *};

#[derive(Default)]
struct Sink {
    frames: Mutex<Vec<TapFrame>>,
}

impl JournalTap for Sink {
    fn batch(&self, _: DocumentId, _: &[u8], _: &[(u32, &[u8])]) {}
    fn frame(&self, frame: TapFrame) {
        self.frames.lock().unwrap().push(frame);
    }
    fn note(&self, _: u32) {}
}

fn runner(pack: &Arc<Pack>, sink: Arc<Sink>) -> (DocumentRunner<'_>, Instant) {
    support::initialize_v8();
    let origin = Instant::now();
    let (resources, updates) = resource_channel();
    std::mem::forget(updates);
    let mailbox = Arc::new(FrameMailbox::default());
    let engine = StaticDocument::from_pack(pack, URL.parse().unwrap(), resources.clone()).unwrap();
    let painter = Painter::new(mailbox, resources);
    let sources = sources({
        let pack = pack.clone();
        move |path| {
            let asset = pack.entry(path)?;
            Some((asset.mime.into(), asset.bytes.to_vec()))
        }
    })
    .with_journal_tap(sink);
    let runner = DocumentRunner::new(
        options(origin, true),
        pack.document_bytes().unwrap(),
        sources,
        Box::new(engine),
        Box::new(painter),
        Instant::now,
    )
    .unwrap();
    (runner, origin)
}

/// The y offsets of the scroll boxes a document syncs with the compositor,
/// after `clips` boxes that only clip and one scrolled pane were added.
fn synced_offsets(clips: u32) -> Vec<f32> {
    let pack = open_basic_pack();
    let sink = Arc::new(Sink::default());
    let (mut runner, origin) = runner(&pack, sink.clone());
    runner.frame(tick(origin, 1, 16)).unwrap();
    let reads = runner
        .eval(&format!(
            r#"
        const clips = [];
        for (let i = 0; i < {clips}; i++) {{
          const box = document.body.appendChild(document.createElement("div"));
          box.style.cssText = i % 2 ? "overflow: clip; height: 20px" : "contain: paint; height: 20px";
          box.appendChild(document.createElement("div")).style.height = "80px";
          clips.push(box);
        }}
        const pane = document.body.appendChild(document.createElement("div"));
        pane.style.cssText = "width: 100px; height: 100px; overflow: auto";
        pane.appendChild(document.createElement("div")).style.height = "400px";
        pane.scrollTop = 30;
        clips.forEach((box) => {{ box.scrollTop = 40; }});
        [pane.scrollTop, ...new Set(clips.map((box) => box.scrollTop))]"#
        ))
        .unwrap();
    assert_eq!(reads, if clips == 0 { "[30]" } else { "[30,0]" });
    for sequence in 2..5 {
        runner.frame(tick(origin, sequence, sequence * 16)).unwrap();
    }
    let frames = sink.frames.lock().unwrap();
    let mut offsets: Vec<_> = frames
        .last()
        .unwrap()
        .scroll
        .iter()
        .map(|scroll| scroll.y)
        .collect();
    offsets.sort_by(f32::total_cmp);
    offsets
}

#[test]
fn only_boxes_that_scroll_sync_their_offsets() {
    // A box that only clips reads 0 and ignores writes, and adds nothing to
    // what the document syncs: the viewport, the pane and what the page has.
    let without = synced_offsets(0);
    assert!(without.contains(&30.0));
    assert_eq!(synced_offsets(100), without);
}

#[test]
fn switching_overflow_leaves_the_offsets_and_positions_chromium_reports() {
    let pack = open_basic_pack();
    let (mut runner, origin) = runner(&pack, Arc::default());
    runner.frame(tick(origin, 1, 16)).unwrap();
    let result = runner
        .eval(include_str!("../fixtures/clip-transitions.js"))
        .unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/clip-transitions.json")).unwrap();
    let actual: serde_json::Value = serde_json::from_str(&result).unwrap();
    let mut differing = Vec::new();
    for (name, expected) in expected.as_object().unwrap() {
        if actual[name] != *expected {
            differing.push(format!(
                "{name}\n  chromium {expected}\n  vellium  {}",
                actual[name]
            ));
        }
    }
    assert!(differing.is_empty(), "{}", differing.join("\n"));
}

/// The check after each layout looks for the box of the focused element first.
#[test]
fn a_frame_blurs_a_focused_element_that_is_not_rendered_or_is_inert() {
    let pack = open_basic_pack();
    let (mut runner, origin) = runner(&pack, Arc::default());
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            r#"
        const outer = document.body.appendChild(document.createElement("div"));
        const field = outer.appendChild(document.createElement("div"));
        field.tabIndex = 0;
        globalThis.focused = change => {
          outer.removeAttribute("style"); outer.removeAttribute("hidden"); outer.removeAttribute("inert");
          field.removeAttribute("style");
          field.focus();
          if (document.activeElement !== field) throw new Error("no focus");
          change(outer, field);
        }; 0"#,
        )
        .unwrap();
    let cases = [
        ("() => {}", true),
        // A focused box with nothing in it still has a box.
        (
            "(outer, field) => { field.style.cssText = 'height: 0' }",
            true,
        ),
        (
            "(outer, field) => { field.style.display = 'contents' }",
            true,
        ),
        ("(outer) => { outer.style.display = 'contents' }", true),
        ("(outer) => { outer.style.display = 'none' }", false),
        ("(outer, field) => { field.style.display = 'none' }", false),
        (
            "(outer, field) => { field.style.visibility = 'hidden' }",
            false,
        ),
        // Rendered by its style in spite of the attribute.
        (
            "(outer) => { outer.hidden = true; outer.style.display = 'block' }",
            false,
        ),
        ("(outer) => { outer.setAttribute('inert', '') }", false),
    ];
    for (sequence, (change, keeps)) in (2..).zip(cases) {
        runner.eval(&format!("focused({change})")).unwrap();
        runner.frame(tick(origin, sequence, 16 * sequence)).unwrap();
        assert_eq!(
            runner
                .eval("document.activeElement !== document.body")
                .unwrap(),
            keeps.to_string(),
            "{change}"
        );
    }
}
