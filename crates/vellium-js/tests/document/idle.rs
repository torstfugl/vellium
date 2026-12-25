// SPDX-License-Identifier: MIT

use super::*;

#[test]
fn idle_callbacks_run_once_the_document_task_turn_has_nothing_ready() {
    support::initialize_v8();
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    clock.set(origin + Duration::from_millis(16));
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            r#"globalThis.idle = [];
            requestIdleCallback(deadline => {
              idle.push(["idle", deadline.didTimeout, deadline.timeRemaining() <= 50]);
              requestIdleCallback(() => idle.push(["next period"]));
            });
            setTimeout(() => idle.push(["timer"]), 0);"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(
        runner.eval("idle").unwrap(),
        r#"[["timer"],["idle",false,true]]"#,
        "the ready timer runs first and the idle period follows it"
    );
    clock.set(clock.get() + Duration::from_millis(50));
    runner.run_ready().unwrap();
    assert_eq!(
        runner.eval("idle.slice(2)").unwrap(),
        r#"[["next period"]]"#
    );
}

#[test]
fn a_key_waits_for_one_callback_and_not_for_the_ones_after_it() {
    use vellium_types::host::{Input, InputTask, KeyKind};
    support::initialize_v8();
    // What is ready when the key comes: idle callbacks, then timers.
    for (queue, each) in [("requestIdleCallback", 4.0), ("setTimeout", 1.0)] {
        let origin = Instant::now();
        let trace = Trace::default();
        let mut runner = DocumentRunner::new(
            options(origin, true),
            &fixture(&[]),
            sources(|_| None),
            Box::new(Engine::new(trace.clone())),
            Box::new(Paint(trace)),
            Instant::now,
        )
        .unwrap();
        runner.frame(tick(origin, 1, 16)).unwrap();
        runner
            .eval(&format!(
                "globalThis.started = []; globalThis.key = null;
                 addEventListener('keydown', event => {{ key ??= [event.timeStamp, performance.now()]; }});
                 for (let count = 0; count < 60; count++) {queue}(() => {{
                   const start = performance.now();
                   started.push(start);
                   while (performance.now() < start + {each});
                 }});"
            ))
            .unwrap();
        let (send, receive) = mpsc::channel();
        let (reply, response) = mpsc::channel();
        let user = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(14));
            send.send(DocumentTask::Input {
                coordinates: None,
                task: InputTask {
                    document: vellium_types::DocumentId::ROOT,
                    request: 1,
                    target: NodeId::NONE,
                    find_target: false,
                    related: NodeId::NONE,
                    time: Instant::now(),
                    modifiers: Default::default(),
                    input: Input::Key {
                        kind: KeyKind::Down,
                        key: "a".into(),
                        code: "KeyA".into(),
                        location: 0,
                        repeat: false,
                        composing: false,
                    },
                },
                reply: None,
            })
            .unwrap();
            let script = "[key !== null, started.filter(at => at > key[0] && at < key[1]).length]";
            send.send(DocumentTask::Eval {
                script: script.into(),
                reply,
            })
            .unwrap();
        });
        runner.run(receive, |_| {}).unwrap();
        user.join().unwrap();
        let seen = response.recv().unwrap().unwrap();
        assert!(
            ["[true,0]", "[true,1]"].contains(&seen.as_str()),
            "{queue}: {seen}"
        );
    }
}

#[test]
fn idle_callbacks_run_right_after_a_key_is_shown_or_once_typing_stops() {
    use vellium_types::host::{Input, InputTask, KeyKind};
    support::initialize_v8();
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    let at = |ms: u64| clock.set(origin + Duration::from_millis(ms));
    let press = |runner: &mut DocumentRunner<'_>, ms: u64, repeat: bool| {
        at(ms);
        let task = InputTask {
            document: vellium_types::DocumentId::ROOT,
            request: 1,
            target: NodeId::NONE,
            find_target: false,
            related: NodeId::NONE,
            time: origin + Duration::from_millis(ms),
            modifiers: Default::default(),
            input: Input::Key {
                kind: KeyKind::Down,
                key: "a".into(),
                code: "KeyA".into(),
                location: 0,
                repeat,
                composing: false,
            },
        };
        runner.input(&task).unwrap();
    };
    let ran = |runner: &mut DocumentRunner<'_>, ms: u64| {
        at(ms);
        runner.run_ready().unwrap();
        runner.eval("ran.splice(0).length").unwrap() == "1"
    };
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            "globalThis.ran = [];
             const work = () => { ran.push(1); requestIdleCallback(work); };
             requestIdleCallback(work);",
        )
        .unwrap();
    assert!(ran(&mut runner, 1000));

    press(&mut runner, 2000, false);
    assert!(!ran(&mut runner, 2004), "the key has not been shown");
    at(2010);
    runner.frame(tick(origin, 2, 2016)).unwrap();
    assert!(ran(&mut runner, 2012));
    assert!(!ran(&mut runner, 2070), "the next key can come");
    assert!(!ran(&mut runner, 2499));
    assert!(ran(&mut runner, 2500));

    // A key that is held down comes again too soon.
    press(&mut runner, 3000, true);
    at(3010);
    runner.frame(tick(origin, 3, 3016)).unwrap();
    assert!(!ran(&mut runner, 3012));
    assert!(ran(&mut runner, 3500));
}
