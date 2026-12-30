// SPDX-License-Identifier: MIT

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Builds a long document of blocks, shows it, takes it out again and keeps
/// it only when `keep` is true, the way a page opens and closes a document.
const PAGE: &str = r#"
    globalThis.kept = [];
    globalThis.cycle = keep => {
      const view = document.createElement("article");
      for (let i = 0; i < 200; i++) {
        const block = document.createElement("p");
        block.className = "block";
        block.dataset.index = String(i);
        const mark = block.appendChild(document.createElement("span"));
        mark.style.cssText = "height: 1.2em; vertical-align: -0.25em";
        mark.textContent = "block " + i;
        block.append(" and some text after it");
        view.append(block);
      }
      document.body.append(view);
      document.body.offsetHeight;
      view.remove();
      if (keep) kept.push(view);
    };
"#;

/// Nodes the page created that the engine has not been told to release.
fn live(journal: &RefCell<JournalLog>) -> usize {
    let journal = journal.borrow();
    let count = |op| journal.records.iter().filter(|r| r.op == op).count();
    count(Opcode::CreateElement) + count(Opcode::CreateText) - count(Opcode::Release)
}

#[test]
fn closing_a_document_many_times_releases_every_node_the_page_drops() {
    support::initialize_v8();
    let trace = Trace::default();
    let engine = Engine::new(trace.clone());
    let journal = engine.journal.clone();
    let origin = Instant::now();
    let now = Arc::new(AtomicU64::new(0));
    let clock = now.clone();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        move || origin + Duration::from_millis(clock.load(Ordering::Relaxed)),
    )
    .unwrap();
    runner.eval(PAGE).unwrap();
    let mut frame = 0;
    let mut close = |runner: &mut DocumentRunner<'_>, keep: bool| {
        runner.eval(&format!("cycle({keep})")).unwrap();
        frame += 1;
        runner
            .frame(tick(origin, frame, now.load(Ordering::Relaxed)))
            .unwrap();
        runner.eval("gc()").unwrap();
        // Each idle period lasts up to 50 ms and releases some of the nodes.
        for _ in 0..4 {
            now.fetch_add(60, Ordering::Relaxed);
            runner.run_ready().unwrap();
        }
        frame += 1;
        runner
            .frame(tick(origin, frame, now.load(Ordering::Relaxed)))
            .unwrap();
        live(&journal)
    };

    let settled = close(&mut runner, false);
    for round in 0..20 {
        assert_eq!(close(&mut runner, false), settled, "round {round}");
    }
    // A page that holds on to a closed document keeps its nodes, as in Chromium.
    let held = close(&mut runner, true);
    assert_eq!(held - settled, 1 + 200 * 4);
    for round in 0..5 {
        assert_eq!(
            close(&mut runner, false),
            held,
            "round {round} after one kept"
        );
    }
    runner.eval("kept.length = 0").unwrap();
    assert_eq!(close(&mut runner, false), settled);
}

/// One collection finds all nodes of the page. Between two parts of the
/// release, input and frames get their turn.
#[test]
fn collected_nodes_are_released_in_parts() {
    support::initialize_v8();
    let trace = Trace::default();
    let engine = Engine::new(trace.clone());
    let journal = engine.journal.clone();
    let origin = Instant::now();
    let now = Arc::new(AtomicU64::new(0));
    let clock = now.clone();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        move || origin + Duration::from_millis(clock.load(Ordering::Relaxed)),
    )
    .unwrap();
    runner.eval(PAGE).unwrap();
    let settled = live(&journal);
    runner
        .eval("for (let i = 0; i < 10; i++) cycle(false)")
        .unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    let mut left = live(&journal);
    assert_eq!(left - settled, 10 * (1 + 200 * 4));
    runner.eval("gc()").unwrap();
    let mut parts = 0;
    while left > settled + 200 {
        // An idle period lasts 50 ms, and what is left waits for the next.
        now.fetch_add(60, Ordering::Relaxed);
        runner.run_ready().unwrap();
        let rest = live(&journal);
        assert!(left - rest <= 1100, "{} at once", left - rest);
        left = rest;
        parts += 1;
        assert!(parts < 100, "{left} left");
    }
    assert!(parts >= 8);
}

/// What a page drops is collected in a long pause, and the engine lets go of it
/// in the same pause, though nothing else happens.
#[test]
fn a_long_pause_releases_the_nodes_it_collects() {
    use std::sync::atomic::AtomicBool;
    static DONE: AtomicBool = AtomicBool::new(false);
    support::initialize_v8();
    let trace = Trace::default();
    let engine = Engine::new(trace.clone());
    let journal = engine.journal.clone();
    let origin = Instant::now();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        Instant::now,
    )
    .unwrap();
    runner.eval(PAGE).unwrap();
    let settled = live(&journal);
    runner
        .eval("for (let i = 0; i < 10; i++) cycle(false)")
        .unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(live(&journal) - settled, 10 * (1 + 200 * 4));
    runner.set_memory_release(|| DONE.store(true, Ordering::Release));
    let (send, receive) = mpsc::channel();
    let watch = std::thread::spawn(move || {
        while !DONE.load(Ordering::Acquire) && origin.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = send.send(DocumentTask::Shutdown);
    });
    runner.run(receive, |_| {}).unwrap();
    watch.join().unwrap();
    assert!(DONE.load(Ordering::Acquire), "no memory was given back");
    let left = live(&journal) - settled;
    assert!(left <= 200, "{left} nodes left");
}
