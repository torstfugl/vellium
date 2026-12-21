// SPDX-License-Identifier: MIT
//! A scroll that nothing else comes with reuses the previous paint. After it,
//! what a page reads equals what it reads when the same scroll comes with a
//! change that forces the full path.

use vellium_js::document::ChildDocumentServices;

use super::{domparser_tests::open_basic_pack, *};

const SETUP: &str = r#"
    document.body.innerHTML = '';
    document.body.style.margin = '0';
    const make = (parent, tag, id, css) => {
      const element = parent.appendChild(parent.ownerDocument.createElement(tag));
      element.id = id;
      element.style.cssText = css;
      return element;
    };
    const sticky = make(document.body, 'div', 'sticky', 'position: sticky; top: 0; height: 10px; width: 150px; background: #36c');
    const fixed = make(document.body, 'div', 'fixed', 'position: fixed; top: 5px; right: 5px; width: 20px; height: 20px; background: #c33');
    const blocks = [];
    for (let i = 0; i < 40; i++) blocks.push(make(document.body, 'div', 'b' + i, 'height: 40px; width: 150px; background: ' + (i % 2 ? '#ddd' : '#eee')));
    const pane = make(document.body, 'div', 'pane', 'position: absolute; left: 160px; top: 30px; width: 100px; height: 80px; overflow: auto');
    const paneItems = [];
    for (let i = 0; i < 20; i++) paneItems.push(make(pane, 'div', 'p' + i, 'height: 30px; width: 80px'));
    const frame = make(document.body, 'iframe', 'frame', 'position: absolute; left: 160px; top: 120px; width: 100px; height: 100px; border: 0');
    const inner = frame.contentDocument;
    inner.body.style.margin = '0';
    const innerItems = [];
    for (let i = 0; i < 30; i++) innerItems.push(make(inner.body, 'div', 'i' + i, 'height: 20px; width: 90px'));

    const events = [];
    addEventListener('scroll', () => events.push('window'));
    pane.addEventListener('scroll', () => events.push('pane'));
    inner.addEventListener('scroll', () => events.push('frame'));
    const seen = [];
    const observer = typeof IntersectionObserver === 'function'
      ? new IntersectionObserver(entries => entries.forEach(e => seen.push([e.target.id, e.isIntersecting])))
      : null;
    observer?.observe(blocks[10]);
    observer?.observe(blocks[39]);

    const rect = element => { const r = element.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; };
    const name = element => element === null ? null : element.id || element.localName;
    const probe = () => JSON.stringify({
      top: document.scrollingElement.scrollTop,
      pane: pane.scrollTop,
      frame: inner.scrollingElement.scrollTop,
      rects: [blocks[3], blocks[20], sticky, fixed, pane, paneItems[4], frame, innerItems[9]].map(rect),
      hits: [[10, 5], [290, 10], [50, 60], [50, 200], [200, 60], [200, 170]].map(([x, y]) => name(document.elementFromPoint(x, y))),
      stack: document.elementsFromPoint(50, 60).map(name),
      inside: [[10, 10], [10, 50]].map(([x, y]) => name(inner.elementFromPoint(x, y))),
    });
"#;

/// Scroll states a page is taken through: the page, the pane and the frame.
const STEPS: [(u32, u32, u32); 5] = [
    (37, 0, 0),
    (400, 60, 40),
    (37, 60, 40),
    (1500, 400, 300),
    (0, 0, 0),
];

struct Page<'a> {
    runner: DocumentRunner<'a>,
    mailbox: Arc<FrameMailbox>,
    origin: Instant,
    sequence: u64,
    /// How many frames the page has asked for.
    requests: Arc<std::sync::atomic::AtomicUsize>,
}

impl<'a> Page<'a> {
    fn new(pack: &'a Arc<Pack>) -> Self {
        support::initialize_v8();
        let origin = Instant::now();
        let (resources, updates) = resource_channel();
        std::mem::forget(updates);
        let mailbox = Arc::new(FrameMailbox::default());
        let engine =
            StaticDocument::from_pack(pack, URL.parse().unwrap(), resources.clone()).unwrap();
        let sources = sources({
            let pack = pack.clone();
            move |path| {
                let asset = pack.entry(path)?;
                Some((asset.mime.into(), asset.bytes.to_vec()))
            }
        });
        let child_resources = resources.clone();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::default());
        let mut options = options(origin, true);
        options.frame_demand = vellium_types::render::FrameDemand::new({
            let requests = requests.clone();
            move || {
                requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
        let mut runner = DocumentRunner::new_with_frame_factory(
            options,
            pack.document_bytes().unwrap(),
            sources,
            Box::new(engine),
            Box::new(Painter::new(mailbox.clone(), resources)),
            Instant::now,
            Default::default(),
            Some(Box::new(move |root, quirks, base| {
                let resources = child_resources.child_document().unwrap();
                Ok(ChildDocumentServices {
                    canvas: None,
                    engine: Box::new(
                        StaticDocument::blank(pack, root, quirks, base.clone(), resources.clone())
                            .unwrap(),
                    ),
                    painter: Box::new(Painter::new(Arc::default(), resources)),
                })
            })),
        )
        .unwrap();
        runner.eval(SETUP).unwrap();
        let mut page = Self {
            runner,
            mailbox,
            origin,
            sequence: 0,
            requests,
        };
        page.frame();
        page.frame();
        page
    }

    /// Runs a frame and returns the frame the painter committed.
    fn frame(&mut self) -> Arc<vellium_paint::CommittedFrame> {
        self.sequence += 1;
        self.runner
            .frame(tick(self.origin, self.sequence, self.sequence * 16))
            .unwrap();
        // The frame's task budget ends at its synthetic deadline, which a slow
        // machine has already passed. Run the tasks that deliver observer
        // entries here, as the event loop would between frames.
        self.runner.run_ready().unwrap();
        self.mailbox.take_latest().unwrap()
    }

    /// Sets the scroll offsets in one script task and reads the page at once,
    /// with `change` as a change of the document that comes with them.
    fn scroll(&mut self, (top, pane, frame): (u32, u32, u32), change: Option<u32>) -> String {
        let change = change.map_or(String::new(), |n| {
            format!("document.documentElement.setAttribute('data-step', '{n}');")
        });
        let script = format!(
            "document.scrollingElement.scrollTop = {top}; pane.scrollTop = {pane};
             inner.scrollingElement.scrollTop = {frame}; {change} probe()"
        );
        serde_json::from_str(&self.runner.eval(&script).unwrap()).unwrap()
    }

    fn read(&mut self) -> String {
        serde_json::from_str(&self.runner.eval("probe()").unwrap()).unwrap()
    }
}

/// What a page reads and commits when taken through `STEPS`.
struct Run {
    /// For each step, the read made in the task that scrolled and the read
    /// made after the frame.
    reads: Vec<(String, String)>,
    /// The frame before the first step, then one after each step.
    frames: Vec<Arc<vellium_paint::CommittedFrame>>,
    /// The scroll events and observer entries the page saw.
    report: String,
}

/// One page at a time, as V8 allows. `rebuild` has a change of the document
/// come with every scroll, which sends the engine and the painter down the
/// full path.
fn run(pack: &Arc<Pack>, rebuild: bool) -> Run {
    let mut page = Page::new(pack);
    page.runner
        .eval("events.length = 0; seen.length = 0")
        .unwrap();
    let mut frames = vec![page.frame()];
    let mut reads = Vec::new();
    for (index, step) in STEPS.into_iter().enumerate() {
        let at_once = page.scroll(step, rebuild.then_some(index as u32));
        frames.push(page.frame());
        reads.push((at_once, page.read()));
    }
    page.frame();
    let report = serde_json::from_str(
        &page
            .runner
            .eval(
                "JSON.stringify([events.filter(e => e === 'window').length,
                events.filter(e => e === 'pane').length,
                events.filter(e => e === 'frame').length, seen])",
            )
            .unwrap(),
    )
    .unwrap();
    Run {
        reads,
        frames,
        report,
    }
}

#[test]
fn a_page_reads_the_same_after_a_scroll_that_reuses_the_paint_as_after_one_that_rebuilds_it() {
    let pack = open_basic_pack();
    let reusing = run(&pack, false);
    let rebuilding = run(&pack, true);

    for (index, (reused, rebuilt)) in reusing.reads.iter().zip(&rebuilding.reads).enumerate() {
        assert_eq!(reused.0, rebuilt.0, "step {index}, read in the same task");
        assert_eq!(reused.1, rebuilt.1, "step {index}, read after the frame");
        assert_eq!(reused.0, reused.1, "step {index}, the read stays the same");
    }
    assert_eq!(reusing.report, rebuilding.report);
    let counts: serde_json::Value = serde_json::from_str(&reusing.report).unwrap();
    assert!(
        counts.as_array().unwrap()[..3]
            .iter()
            .all(|count| count.as_u64().unwrap() > 0),
        "every scroller reports its scroll: {}",
        reusing.report
    );
    assert!(
        !counts[3].as_array().unwrap().is_empty(),
        "the observer reports the scrolls: {}",
        reusing.report
    );

    for (index, pair) in reusing.frames.windows(2).enumerate() {
        // The page under test kept the display list and the reference built it.
        assert!(
            Arc::ptr_eq(&pair[0].frame.display_list, &pair[1].frame.display_list),
            "step {index}"
        );
    }
    for (index, pair) in rebuilding.frames.windows(2).enumerate() {
        assert!(
            !Arc::ptr_eq(&pair[0].frame.display_list, &pair[1].frame.display_list),
            "step {index}"
        );
    }
    for (index, (reused, built)) in reusing
        .frames
        .iter()
        .zip(&rebuilding.frames)
        .enumerate()
        .skip(1)
    {
        let (reused, built) = (&reused.frame, &built.frame);
        assert_eq!(reused.property_trees, built.property_trees, "step {index}");
        assert_eq!(reused.display_list, built.display_list, "step {index}");
        assert_eq!(reused.ime_area, built.ime_area, "step {index}");
        assert_eq!(
            format!("{:?}", reused.hit_test),
            format!("{:?}", built.hit_test),
            "step {index}"
        );
    }
}

#[test]
fn a_scroll_with_a_change_of_the_tree_takes_the_full_path() {
    let pack = open_basic_pack();
    let mut page = Page::new(&pack);
    let before = page.frame();
    page.scroll(STEPS[1], Some(1));
    let after = page.frame();
    assert!(!Arc::ptr_eq(
        &before.frame.display_list,
        &after.frame.display_list
    ));
    page.scroll(STEPS[2], None);
    let scrolled = page.frame();
    assert!(Arc::ptr_eq(
        &after.frame.display_list,
        &scrolled.frame.display_list
    ));
    assert_eq!(
        scrolled.frame.property_trees.scrolls[1].initial_offset.y,
        37.0
    );
}

/// The compositor echoes a view again under a newer generation when the
/// presented list does not cover it. The page asks for a frame for that echo
/// alone, and the frame carries the new generation to paint.
#[test]
fn an_echo_of_the_same_offset_under_a_newer_generation_is_committed() {
    use std::sync::atomic::Ordering;
    let pack = open_basic_pack();
    let mut page = Page::new(&pack);
    page.scroll(STEPS[1], None);
    let shown = page.frame().frame.property_trees.scrolls[1].clone();
    let echo = |generation| ScrollOffset {
        owner: shown.owner,
        offset: shown.initial_offset,
        generation,
    };
    for (generation, asks) in [
        (shown.generation + 1, true),
        (shown.generation + 1, false),
        (shown.generation + 2, true),
    ] {
        let before = page.requests.load(Ordering::Relaxed);
        page.runner
            .scroll_sync(FrameId(page.sequence), page.sequence, &[echo(generation)])
            .unwrap();
        assert_eq!(
            page.requests.load(Ordering::Relaxed) > before,
            asks,
            "{generation}"
        );
        let scroll = page.frame().frame.property_trees.scrolls[1].clone();
        assert_eq!(
            (scroll.initial_offset, scroll.generation),
            (shown.initial_offset, generation)
        );
    }
}
