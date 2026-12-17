// SPDX-License-Identifier: MIT

use super::{
    domparser_tests::{open_basic_pack, real_engine_runner},
    *,
};

#[test]
fn animate_runs_through_the_engine_on_the_frame_clock() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            r#"
        globalThis.box = document.body.appendChild(document.createElement("div"));
        box.style.cssText = "width: 5px; height: 5px";
        globalThis.width = () => getComputedStyle(box).width;
        globalThis.events = [];
        globalThis.animation = box.animate([{ width: "10px" }, { width: "110px" }], 100);
        animation.onfinish = event => events.push([event.type, event.currentTime]);
        animation.finished.then(() => events.push("finished"));
        requestAnimationFrame(time => events.push(["raf", time === document.timeline.currentTime, animation.pending]));
        null"#,
        )
        .unwrap();
    runner.frame(tick(origin, 2, 100)).unwrap();
    let state = "[width(), animation.currentTime, animation.playState, events]";
    assert_eq!(
        runner.eval(state).unwrap(),
        r#"["10px",0,"running",[["raf",true,false]]]"#
    );
    runner.frame(tick(origin, 3, 150)).unwrap();
    assert_eq!(
        runner
            .eval("[width(), animation.currentTime, box.getAnimations()[0] === animation]")
            .unwrap(),
        r#"["60px",50,true]"#
    );
    runner.frame(tick(origin, 4, 216)).unwrap();
    assert_eq!(
        runner.eval(state).unwrap(),
        r#"["5px",100,"finished",[["raf",true,false],"finished",["finish",100]]]"#
    );
    assert_eq!(runner.eval("document.getAnimations().length").unwrap(), "0");
}

#[test]
fn css_transitions_are_animation_objects_that_script_can_wait_for() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, origin) = real_engine_runner(&pack, "");
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            r#"
        globalThis.box = document.body.appendChild(document.createElement("div"));
        box.style.cssText = "opacity: 0; transition: opacity 200ms linear";
        globalThis.events = [];
        box.ontransitionend = event => events.push(event.propertyName);
        null"#,
        )
        .unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();
    assert_eq!(
        runner
            .eval(
                r#"
        box.style.opacity = "1";
        globalThis.transition = box.getAnimations()[0];
        transition.finished.then(() => events.push("finished"));
        [transition instanceof CSSTransition, transition.transitionProperty, transition.playState,
         transition.effect.getTiming().duration, transition.effect.getKeyframes().map(frame => frame.opacity)]"#
            )
            .unwrap(),
        r#"[true,"opacity","running",200,["0","1"]]"#
    );
    runner.frame(tick(origin, 3, 132)).unwrap();
    assert_eq!(
        runner
            .eval("[getComputedStyle(box).opacity, transition.currentTime]")
            .unwrap(),
        r#"["0.5",100]"#
    );
    runner.eval("transition.pause(); null").unwrap();
    runner.frame(tick(origin, 4, 148)).unwrap();
    runner.frame(tick(origin, 5, 400)).unwrap();
    assert_eq!(
        runner
            .eval("[getComputedStyle(box).opacity, transition.playState, events]")
            .unwrap(),
        r#"["0.58","paused",[]]"#
    );
    runner.eval("transition.finish(); null").unwrap();
    runner.frame(tick(origin, 6, 416)).unwrap();
    assert_eq!(
        runner
            .eval("[getComputedStyle(box).opacity, box.getAnimations().length, events]")
            .unwrap(),
        r#"["1",0,["finished","opacity"]]"#
    );
}
