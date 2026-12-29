// SPDX-License-Identifier: MIT

use super::input_tests::key_task;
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
                        text: None,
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
fn a_key_that_came_during_another_goes_before_what_that_one_posted() {
    support::initialize_v8();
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
        .eval(
            "globalThis.order = [];
             globalThis.ends = [];
             globalThis.came = 0;
             onkeydown = ({ key, timeStamp }) => {
               order.push(key);
               came = timeStamp;
               setTimeout(() => order.push('task of ' + key), 0);
               const start = performance.now();
               while (performance.now() < start + 150);
               ends.push(performance.now());
             };",
        )
        .unwrap();
    let (send, receive) = mpsc::channel();
    let user = std::thread::spawn(move || {
        // A busy machine can send the second key after the first is done. That
        // says nothing about the order, so it goes again.
        for _ in 0..10 {
            for (key, wait) in [("a", 50), ("b", 600)] {
                send.send(DocumentTask::Input {
                    coordinates: None,
                    task: key_task(Instant::now(), key, "KeyA", 0),
                    reply: None,
                })
                .unwrap();
                std::thread::sleep(Duration::from_millis(wait));
            }
            let (reply, response) = mpsc::channel();
            let script = "(() => {
                const during = came < ends[0] - 20;
                return [during, order.splice(0).join(), ends.splice(0).length];
            })()"
                .into();
            send.send(DocumentTask::Eval { script, reply }).unwrap();
            let seen = response.recv().unwrap().unwrap();
            if seen.starts_with("[true") {
                return seen;
            }
        }
        panic!("the second key never came during the first");
    });
    runner.run(receive, |_| {}).unwrap();
    assert_eq!(
        user.join().unwrap(),
        r#"[true,"a,b,task of a,task of b",2]"#
    );
}

#[test]
fn idle_callbacks_run_right_after_a_key_is_shown_and_not_before_the_next() {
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
    let press = |runner: &mut DocumentRunner<'_>, ms: u64| {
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
                repeat: false,
                composing: false,
                text: None,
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
             const work = () => { ran.push(1); globalThis.last = requestIdleCallback(work); };
             requestIdleCallback(work);",
        )
        .unwrap();
    assert!(ran(&mut runner, 1000));

    press(&mut runner, 2000);
    press(&mut runner, 2200);
    assert!(!ran(&mut runner, 2204), "the key has not been shown");
    at(2210);
    runner.frame(tick(origin, 2, 2216)).unwrap();
    assert!(ran(&mut runner, 2212));
    assert!(!ran(&mut runner, 2400), "the next key can come");
    assert!(!ran(&mut runner, 3199));
    assert!(ran(&mut runner, 3200));

    // No time is left before the next key here. One that would have to run in
    // the middle of it goes right after this one.
    let request = |runner: &mut DocumentRunner<'_>, timeout: u32| {
        let script = format!("requestIdleCallback(() => ran.push(1), {{ timeout: {timeout} }})");
        runner.eval(&script).unwrap();
    };
    runner.eval("cancelIdleCallback(last); ran = []").unwrap();
    for (frame, timeout, runs) in [(3, 400, false), (4, 50, true)] {
        let start = 4000 + u64::from(timeout) * 10;
        for key in 0..8 {
            press(&mut runner, start + key * 30);
        }
        request(&mut runner, timeout);
        at(start + 245);
        runner.frame(tick(origin, frame, start + 245)).unwrap();
        assert_eq!(ran(&mut runner, start + 246), runs, "{timeout}");
        assert_eq!(ran(&mut runner, start + 1300), !runs);
    }
}

#[test]
fn idle_callbacks_wait_until_a_view_stops_scrolling() {
    use vellium_types::{Point, ScrollOffset};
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
    runner.frame(tick(origin, 1, 16)).unwrap();
    // Work that is always asked for again, with a timeout or without one.
    let mut ran = |start: u64, options: &str| {
        let ask = format!("requestIdleCallback(work, {options})");
        let script = format!("globalThis.ran = 0; globalThis.work = () => {{ ran++; }}; {ask}");
        clock.set(origin + Duration::from_millis(start));
        runner.eval(&script).unwrap();
        let mut at = Vec::new();
        for frame in 0..40 {
            let ms = frame * 16;
            clock.set(origin + Duration::from_millis(start + ms));
            if ms < 480 {
                let offset = ScrollOffset {
                    owner: vellium_types::DocumentId::ROOT.node(NodeId::from_raw(1)),
                    offset: Point {
                        x: 0.0,
                        y: ms as f32,
                    },
                    generation: start + ms,
                };
                runner.scroll_sync(FrameId(1), ms, &[offset]).unwrap();
            }
            runner.run_ready().unwrap();
            if runner.eval("ran && (ran = 0, true)").unwrap() == "true" {
                at.push(ms);
                runner.eval(&ask).unwrap();
            }
        }
        runner.eval("work = () => {}").unwrap();
        clock.set(origin + Duration::from_millis(start + 2000));
        runner.run_ready().unwrap();
        at
    };
    // The last step comes at 464 ms.
    assert!(ran(1000, "{}")[0] >= 464 + 150);
    let late = ran(4000, "{ timeout: 200 }");
    assert!((200..=232).contains(&late[0]), "{late:?}");
    assert_eq!(late.iter().filter(|&&ms| ms < 464).count(), 2, "{late:?}");
}

#[test]
fn a_timer_gets_its_frame_while_a_view_scrolls() {
    use vellium_types::{Point, ScrollOffset, render::FrameDemand};
    support::initialize_v8();
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let demand = FrameDemand::default();
    let mut runner = DocumentRunner::new(
        DocumentOptions {
            frame_demand: demand.clone(),
            ..options(origin, true)
        },
        &fixture(&[]),
        sources(|_| None),
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    let at = |ms: u64| clock.set(origin + Duration::from_millis(ms));
    for (index, change) in [
        "requestAnimationFrame(() => {})",
        "document.body.append('text')",
        "document.body.scrollTop = 20",
    ]
    .into_iter()
    .enumerate()
    {
        let start = 1000 * (index as u64 + 1);
        at(start);
        let offset = ScrollOffset {
            owner: vellium_types::DocumentId::ROOT.node(NodeId::from_raw(1)),
            offset: Point {
                x: 0.0,
                y: start as f32,
            },
            generation: start,
        };
        runner.scroll_sync(FrameId(1), start, &[offset]).unwrap();
        runner
            .eval(&format!("setTimeout(() => {{ {change}; }}, 40)"))
            .unwrap();
        for frame in 0..2 {
            let ms = start + 1 + frame;
            at(ms);
            runner.frame(tick(origin, ms, ms + 16)).unwrap();
        }
        runner.run_ready().unwrap();
        assert!(!demand.has_work(), "nothing changed before {change}");
        at(start + 45);
        runner.run_ready().unwrap();
        assert!(demand.has_work(), "{change}");
    }
}

#[test]
fn work_that_v8_posts_waits_for_the_frame_of_a_key() {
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
    runner.frame(tick(origin, 1, 16)).unwrap();
    // V8 posts a task to settle the promise.
    runner
        .eval(
            "globalThis.log = [];
             const cell = new Int32Array(new SharedArrayBuffer(4));
             addEventListener('keydown', () => {
               Atomics.waitAsync(cell, 0, 0).value.then(() => log.push('v8'));
               Atomics.notify(cell, 0);
               requestAnimationFrame(() => log.push('frame'));
             });",
        )
        .unwrap();
    let press = |runner: &mut DocumentRunner<'_>, ms: u64| {
        let time = origin + Duration::from_millis(ms);
        clock.set(time);
        let task = InputTask {
            document: vellium_types::DocumentId::ROOT,
            request: 1,
            target: NodeId::NONE,
            find_target: false,
            related: NodeId::NONE,
            time,
            modifiers: Default::default(),
            input: Input::Key {
                kind: KeyKind::Down,
                key: "a".into(),
                code: "KeyA".into(),
                location: 0,
                repeat: false,
                composing: false,
                text: None,
            },
        };
        runner.input(&task).unwrap();
        runner.run_ready().unwrap();
    };
    press(&mut runner, 1000);
    assert_eq!(runner.eval("log.join()").unwrap(), r#""""#);
    clock.set(origin + Duration::from_millis(1005));
    runner.frame(tick(origin, 2, 1016)).unwrap();
    assert_eq!(runner.eval("log.join()").unwrap(), r#""frame""#);
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("log.join()").unwrap(), r#""frame,v8""#);

    // No frame comes in a hidden window.
    press(&mut runner, 2000);
    clock.set(origin + Duration::from_millis(2050));
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("log.join()").unwrap(), r#""frame,v8,v8""#);
}

#[test]
fn a_timer_from_before_a_key_waits_for_its_frame() {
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
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            "globalThis.log = [];
             onkeydown = ({ key }) => {
               log.push(key);
               if (key !== 'c') requestAnimationFrame(() => log.push('frame'));
               if (key === 'b') setTimeout(() => log.push('new'), 1);
             };
             globalThis.old = () => setTimeout(() => log.push('old'), 400);",
        )
        .unwrap();
    let at = |ms| origin + Duration::from_millis(ms);
    // Sets a timer that is due 2 ms after the key, and looks 3 ms after it.
    let press = |runner: &mut DocumentRunner<'_>, key: &str, ms: u64| {
        clock.set(at(ms - 398));
        runner.eval("old(); log.length = 0").unwrap();
        clock.set(at(ms));
        let task = key_task(origin, key, "KeyA", ms as u32);
        runner.input(&task).unwrap();
        clock.set(at(ms + 3));
        runner.run_ready().unwrap();
        runner.eval("log.join()").unwrap()
    };
    assert_eq!(press(&mut runner, "a", 1000), r#""a""#);
    clock.set(at(1005));
    runner.frame(tick(origin, 2, 1016)).unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("log.join()").unwrap(), r#""a,frame,old""#);

    // What the key itself starts does not wait.
    assert_eq!(press(&mut runner, "b", 2000), r#""b,new""#);
    clock.set(at(2005));
    runner.frame(tick(origin, 3, 2016)).unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("log.join()").unwrap(), r#""b,new,frame,old""#);

    // Nothing to wait for.
    assert_eq!(press(&mut runner, "c", 3000), r#""c,old""#);

    // No frame comes in a hidden window.
    assert_eq!(press(&mut runner, "a", 4000), r#""a""#);
    clock.set(at(4050));
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("log.join()").unwrap(), r#""a,old""#);

    // Keys that come faster than their frames hold it up only so long, also
    // when something else had held it up before.
    clock.set(at(4400));
    runner.eval("old(); log.length = 0").unwrap();
    assert_eq!(press(&mut runner, "a", 5000), r#""a""#);
    for ms in (5030..5230).step_by(30) {
        clock.set(at(ms));
        let task = key_task(origin, "d", "KeyD", ms as u32);
        runner.input(&task).unwrap();
        runner.run_ready().unwrap();
    }
    assert_eq!(runner.eval("log.at(-1)").unwrap(), r#""old""#);
}
