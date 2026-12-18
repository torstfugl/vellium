// SPDX-License-Identifier: MIT

use super::*;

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
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        move || origin,
    )
    .unwrap();
    runner.eval(PAGE).unwrap();
    let mut frame = 0;
    let mut close = |runner: &mut DocumentRunner<'_>, keep: bool| {
        runner.eval(&format!("cycle({keep})")).unwrap();
        frame += 1;
        runner.frame(tick(origin, frame, 16 * frame)).unwrap();
        runner.eval("gc()").unwrap();
        runner.run_ready().unwrap();
        frame += 1;
        runner.frame(tick(origin, frame, 16 * frame)).unwrap();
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
