// SPDX-License-Identifier: MIT

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use vellium_layout::StaticDocument;
use vellium_types::{
    engine::{
        AnimationEventType as Event, DecodedBatch, DocumentEngine, FrameInput, Query, QueryValue,
    },
    fragment::{AnimatedValue, CompositorAnimation, Easing},
    journal::{Opcode, Record},
    render::{FrameTick, Viewport, resource_channel},
};

use super::{BODY, Fixture, NodeId, VIEWPORT};

struct Player<'a> {
    engine: StaticDocument<'a>,
    origin: Instant,
    /// The last atom for a property name.
    atom: u32,
}

impl Player<'_> {
    fn at(&self, ms: u64) -> FrameInput<'static> {
        let now = self.origin + Duration::from_millis(ms);
        FrameInput {
            tick: FrameTick {
                sequence: 1,
                vsync: now,
                present_at: now,
                commit_deadline: now,
                viewport: Viewport {
                    css: VIEWPORT,
                    device: [640, 480],
                    scale: 1.0,
                    epoch: 1,
                },
            },
            media: Default::default(),
            scroll: Default::default(),
        }
    }

    fn animate(&mut self, ms: u64, target: NodeId, command: Value) {
        let command = command.to_string();
        let query = Query::Animate {
            target,
            command: &command,
        };
        self.engine.query(&self.at(ms), query).unwrap();
    }

    fn style(&mut self, ms: u64, node: NodeId, property: &str) -> String {
        let query = Query::ComputedStyle {
            node,
            pseudo: None,
            property,
        };
        match self.engine.query(&self.at(ms), query).unwrap() {
            QueryValue::String(value) => value,
            value => panic!("expected a computed value, got {value:?}"),
        }
    }

    fn set_inline(&mut self, node: NodeId, property: &str, value: &str) {
        let strings = [property, value].map(|text| text.encode_utf16().collect::<Vec<_>>());
        self.atom += 1;
        let record = |op, a, b, c| Record {
            op,
            flags: 0,
            a,
            b,
            c,
        };
        self.engine
            .flush(DecodedBatch {
                records: &[
                    record(Opcode::DefineAtom, self.atom, 0, 3),
                    record(Opcode::SetStyle, node.raw(), self.atom, 1),
                ],
                strings: &[&strings[0], &strings[1]],
                staged_bytes: &[],
            })
            .unwrap();
    }

    fn running(&mut self, ms: u64) -> Value {
        let root = self.engine.snapshot().1.document();
        match self.engine.query(&self.at(ms), Query::CssAnimations(root)) {
            Ok(QueryValue::String(value)) => serde_json::from_str(&value).unwrap(),
            value => panic!("expected the running animations, got {value:?}"),
        }
    }

    fn tracks(&mut self, ms: u64, target: NodeId) -> Vec<CompositorAnimation> {
        let input = self.at(ms);
        self.engine.update_layout(&input).unwrap();
        let (tree, _) = self.engine.snapshot();
        tree.nodes
            .values()
            .filter(|fragment| fragment.owner == target)
            .flat_map(|fragment| fragment.style.properties.animations.to_vec())
            .collect()
    }
}

/// Runs `check` against an element with the id `box` in a page styled by `css`.
fn play(css: &str, check: impl FnOnce(&mut Player<'_>, NodeId)) {
    let mut fixture = Fixture::new(css);
    let target = NodeId::from_raw(fixture.element(BODY, "div", &[("id", "box")]));
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut player = Player {
        engine: StaticDocument::from_pack(&pack, url, send).unwrap(),
        origin: Instant::now(),
        atom: 1000,
    };
    player.engine.set_time_origin(player.origin);
    let first = player.at(0);
    player.engine.update_layout(&first).unwrap();
    check(&mut player, target);
}

/// A timing that starts at `start` milliseconds, with `changes` over the defaults.
fn timing(start: u64, duration: u64, changes: Value) -> Value {
    let mut timing = json!({
        "start": start, "hold": null, "rate": 1, "delay": 0, "endDelay": 0, "fill": "auto",
        "iterationStart": 0, "iterations": 1, "duration": duration, "direction": "normal",
        "easing": "linear",
    });
    timing
        .as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    timing
}

fn frame(offset: f64, css: &str) -> Value {
    json!({ "offset": offset, "easing": "linear", "composite": "auto", "css": css })
}

fn show(id: u32, keyframes: Value, timing: Value) -> Value {
    json!({
        "op": "show", "id": id, "pseudo": null, "keyframes": keyframes,
        "composite": "replace", "timing": timing,
    })
}

#[test]
fn script_effects_sample_seek_and_stop_without_animation_events() {
    play("#box { width: 10px }", |player, node| {
        let frames = json!([frame(0.0, "width: 100px"), frame(1.0, "width: 200px")]);
        player.animate(0, node, show(1, frames, timing(100, 1000, json!({}))));
        assert_eq!(player.style(50, node, "width"), "10px");
        assert_eq!(player.style(600, node, "width"), "150px");
        assert!(player.engine.has_running_animations());

        let held = timing(0, 1000, json!({ "start": null, "hold": 250 }));
        player.animate(600, node, show(1, Value::Null, held));
        assert_eq!(player.style(700, node, "width"), "125px");
        assert!(!player.engine.has_running_animations());

        let backwards = timing(800, 1000, json!({ "rate": -2, "iterations": 2 }));
        player.animate(700, node, show(1, Value::Null, backwards));
        assert_eq!(player.style(700, node, "width"), "120px");

        player.animate(700, node, json!({ "op": "hide", "id": 1 }));
        assert_eq!(player.style(800, node, "width"), "10px");
        assert!(player.engine.take_animation_events().is_empty());
    });
}

#[test]
fn script_effects_apply_over_css_animations_and_in_order() {
    let css = "#box { animation: css 1s linear infinite; font-size: 10px }
        @keyframes css { from, to { width: 1px; height: 5px } }";
    play(css, |player, node| {
        let held = |id, css: &str| {
            let held = timing(0, 1000, json!({ "start": null, "hold": 0 }));
            show(id, json!([frame(0.0, css), frame(1.0, css)]), held)
        };
        player.animate(0, node, held(2, "width: 3em"));
        player.animate(0, node, held(1, "width: 2px"));
        assert_eq!(player.style(0, node, "width"), "30px");
        assert_eq!(player.style(0, node, "height"), "5px");
        player.animate(0, node, json!({ "op": "hide", "id": 2 }));
        assert_eq!(player.style(16, node, "width"), "2px");
    });
}

#[test]
fn easing_composition_and_missing_keyframes_follow_web_animations() {
    play("#box { width: 100px; opacity: 0.5 }", |player, node| {
        let mut add = frame(1.0, "width: 50px");
        add["composite"] = "add".into();
        let stepped = timing(0, 1000, json!({ "easing": "steps(2, start)" }));
        player.animate(0, node, show(1, json!([add]), stepped));
        assert_eq!(player.style(100, node, "width"), "125px");
        assert_eq!(player.style(600, node, "width"), "150px");
    });
}

#[test]
fn the_compositor_takes_simple_effects_and_leaves_the_rest() {
    play("#box { width: 10px; height: 10px }", |player, node| {
        let fade = json!([frame(0.0, "opacity: 0"), frame(1.0, "opacity: 1")]);
        let eased = json!({ "easing": "ease-in", "rate": 2, "delay": 100 });
        player.animate(0, node, show(1, fade.clone(), timing(50, 1000, eased)));
        let tracks = player.tracks(100, node);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].start, player.origin + Duration::from_millis(50));
        assert_eq!(tracks[0].delay_seconds, 0.05);
        assert_eq!(tracks[0].duration, Duration::from_millis(500));
        assert_eq!(tracks[0].keyframes[0].value, AnimatedValue::Opacity(0.0));
        assert_eq!(
            tracks[0].keyframes[0].easing,
            Easing::CubicBezier([0.42, 0.0, 1.0, 1.0])
        );

        let shifted = timing(50, 1000, json!({ "iterationStart": 0.5 }));
        player.animate(100, node, show(1, Value::Null, shifted));
        assert!(player.tracks(116, node).is_empty());
        assert_eq!(player.style(300, node, "opacity"), "0.75");
    });
}

#[test]
fn css_animations_are_listed_and_steered() {
    let css = "#box { width: 10px; animation: grow 1s linear 100ms 2 alternate }
        @keyframes grow { from { width: 0 } to { width: 100px } }";
    play(css, |player, node| {
        let running = player.running(200);
        assert_eq!(running.as_array().unwrap().len(), 1);
        let grow = &running[0];
        assert_eq!(
            [&grow["kind"], &grow["name"], &grow["target"]],
            [&json!("animation"), &json!("grow"), &json!(node.raw())]
        );
        assert_eq!(grow["start"], 0.0);
        assert_eq!(grow["timing"]["delay"], 100.0);
        assert_eq!(grow["timing"]["iterations"], 2.0);
        assert_eq!(grow["keyframes"][1]["width"], "100px");

        let css_name = json!({ "kind": "animation", "name": "grow", "pseudo": null });
        let with = |changes: Value| {
            let mut command = css_name.clone();
            let changes = changes.as_object().unwrap().clone();
            command.as_object_mut().unwrap().extend(changes);
            command
        };
        let held = timing(
            0,
            1000,
            json!({ "start": null, "hold": 500, "iterations": 2 }),
        );
        player.animate(300, node, with(json!({ "op": "steer", "timing": held })));
        assert_eq!(player.style(900, node, "width"), "50px");
        player.engine.take_animation_events();

        player.animate(900, node, with(json!({ "op": "finish" })));
        assert_eq!(player.style(916, node, "width"), "10px");
        let events = player.engine.take_animation_events();
        assert_eq!(events.last().unwrap().kind, Event::AnimationEnd);
        assert_eq!(player.running(932), json!([]));
    });
}

#[test]
fn a_canceled_transition_jumps_to_its_end_without_a_new_one() {
    let css = "#box { opacity: 0.5; transition: opacity 1s linear }";
    play(css, |player, node| {
        player.set_inline(node, "opacity", "1");
        assert_eq!(player.style(0, node, "opacity"), "0.5");
        assert_eq!(player.style(500, node, "opacity"), "0.75");
        assert_eq!(player.running(500)[0]["name"], "opacity");
        let cancel =
            json!({ "op": "cancel", "kind": "transition", "name": "opacity", "pseudo": null });
        player.animate(500, node, cancel);
        assert_eq!(player.style(516, node, "opacity"), "1");
        assert_eq!(player.running(516), json!([]));
        let events = player.engine.take_animation_events();
        assert_eq!(events.last().unwrap().kind, Event::TransitionCancel);
    });
}

#[test]
fn committed_values_stop_at_the_effect_that_asks() {
    play("#box { width: 10px; font-size: 10px }", |player, node| {
        let held = |id, css: &str| {
            let held = timing(0, 1000, json!({ "start": null, "hold": 500 }));
            show(id, json!([frame(1.0, css)]), held)
        };
        player.animate(0, node, held(1, "width: 3em; height: 4px"));
        player.animate(0, node, held(2, "width: 500px"));
        let commit = Query::CommitStyles {
            target: node,
            id: 1,
        };
        let Ok(QueryValue::String(values)) = player.engine.query(&player.at(0), commit) else {
            panic!("expected the committed values");
        };
        let values: Value = serde_json::from_str(&values).unwrap();
        assert_eq!(values["width"], "20px");
        assert_eq!(values.as_object().unwrap().len(), 2);
    });
}

#[test]
fn an_effect_that_starts_with_a_style_change_keeps_transitions_out() {
    let css = "#box { opacity: 1; transition: opacity 1s linear }";
    play(css, |player, node| {
        player.set_inline(node, "opacity", "0.5");
        let fade = json!([frame(0.0, "opacity: 0"), frame(1.0, "opacity: 1")]);
        player.animate(0, node, show(1, fade, timing(0, 1000, json!({}))));
        assert_eq!(player.style(500, node, "opacity"), "0.5");
        assert_eq!(player.running(500), json!([]));
        assert!(player.engine.take_animation_events().is_empty());
    });
}

/// The parts of the list for script that a test is about.
fn on_timelines(player: &mut Player<'_>, ms: u64) -> (Vec<String>, Vec<String>) {
    let root = player.engine.snapshot().1.document();
    let query = Query::TimelineAnimations(root);
    let told = match player.engine.query(&player.at(ms), query) {
        Ok(QueryValue::String(value)) => serde_json::from_str::<Value>(&value).unwrap(),
        value => panic!("expected the animations with timelines, got {value:?}"),
    };
    let text = |part: &str, fields: &[&str]| {
        let items = told[part].as_array().unwrap().iter();
        let line = |item: &Value| {
            let fields = fields.iter().map(|field| item[field].to_string());
            fields.collect::<Vec<_>>().join(" ")
        };
        items.map(line).collect::<Vec<_>>()
    };
    let changed = text(
        "changed",
        &["name", "known", "steered", "paused", "offsets"],
    );
    (text("gone", &["name"]), changed)
}

#[test]
fn an_animation_with_a_timeline_waits_for_script_to_say_where_it_is() {
    let css = "#box { animation: fade 1s linear both; animation-timeline: scroll() }
        @media (prefers-reduced-motion) { #box { animation: none } }
        @keyframes fade { from { opacity: 0 } entry 40% { opacity: 0.5 } }";
    play(css, |player, node| {
        let none = (vec![], vec![]);
        assert!(player.engine.take_timeline_changes());
        let (gone, changed) = on_timelines(player, 0);
        assert_eq!(gone, [""; 0]);
        let offsets = r#"[["entry",0.4000000059604645]]"#;
        assert_eq!(changed, [format!(r#""fade" false false false {offsets}"#)]);
        assert_eq!(on_timelines(player, 0), none);
        assert_eq!(player.style(500, node, "opacity"), "1");
        assert!(!player.engine.has_running_animations());

        let held = timing(0, 100, json!({ "start": null, "hold": 25, "fill": "both" }));
        let steer = json!({
            "op": "steer", "kind": "animation", "name": "fade", "pseudo": null,
            "timing": held, "offsets": [0.5], "started": true,
        });
        player.animate(500, node, steer);
        assert_eq!(player.style(600, node, "opacity"), "0.25");
        player.style(5000, node, "opacity");
        assert!(player.engine.take_animation_events().is_empty());

        // Another range or fill keeps it where it is, and another timeline does not.
        player.set_inline(node, "animation-range", "entry");
        assert_eq!(player.style(5000, node, "opacity"), "0.25");
        let (_, changed) = on_timelines(player, 5000);
        assert_eq!(changed, [format!(r#""fade" true true false {offsets}"#)]);
        player.set_inline(node, "animation-timeline", "view()");
        assert_eq!(player.style(5000, node, "opacity"), "1");
        let (_, changed) = on_timelines(player, 5000);
        assert_eq!(changed, [format!(r#""fade" true false false {offsets}"#)]);

        let mut reduced = player.at(6000);
        reduced.media.reduced_motion = true;
        player.engine.update_layout(&reduced).unwrap();
        assert!(player.engine.take_timeline_changes());
        let query = Query::TimelineAnimations(player.engine.snapshot().1.document());
        let told = player.engine.query(&reduced, query).unwrap();
        let QueryValue::String(told) = told else {
            panic!("expected the animations with timelines")
        };
        assert!(
            told.contains(r#""gone":[{"kind":"animation","name":"fade""#),
            "{told}"
        );
    });
}

#[test]
fn keyframes_build_on_the_style_and_on_the_animations_below() {
    let css =
        "#box { opacity: 0.8; animation: out 1s linear -0.5s paused, in 1s linear -0.5s paused }
        @keyframes out { to { opacity: 0.4 } } @keyframes in { from { opacity: 0 } }
        @keyframes wide { from { width: 10px } to { width: 30px } }";
    play(css, |player, node| {
        // Half way from 0 to what is half way from 0.8 to 0.4.
        assert_eq!(player.style(0, node, "opacity"), "0.3");
        player.set_inline(node, "opacity", "0.4");
        assert_eq!(player.style(10, node, "opacity"), "0.2");
        player.set_inline(
            node,
            "animation",
            "out 1s linear -0.5s paused, wide 1s linear -0.5s paused",
        );
        assert_eq!(player.style(20, node, "opacity"), "0.4");
        assert_eq!(player.style(20, node, "width"), "20px");
        // Only the one that changed does.
        player.set_inline(
            node,
            "animation",
            "out 1s linear -0.5s paused, wide 1s linear -0.75s paused",
        );
        assert_eq!(player.style(30, node, "width"), "25px");
    });
}

#[test]
fn an_animation_that_is_over_is_listed_with_its_start() {
    let css = "#box { animation: wide 100ms both }
        @keyframes wide { from { width: 10px } to { width: 30px } }";
    play(css, |player, node| {
        for ms in [50, 200] {
            player.style(ms, node, "width");
            let running = player.running(ms);
            assert_eq!(running[0]["hold"], Value::Null, "{running}");
            assert_eq!(running[0]["start"], 0.0);
            // As the style says, and not as `ease` where that says nothing.
            assert_eq!(running[0]["keyframes"][0]["easing"], "ease");
        }
    });
}
