// SPDX-License-Identifier: MIT

//! Decodes the Web Animations commands of vellium-dom's `animation/engine.ts`
//! and lists the running CSS animations for `getAnimations()`.

use serde::Deserialize;
use serde_json::{Value, json};
use style::{
    animation::{Animation, AnimationState, Transition},
    context::QuirksMode,
    properties::{
        PropertyDeclaration, PropertyDeclarationBlock, parse_style_attribute, style_structs,
    },
    script_animation::ScriptTiming,
    selector_parser::PseudoElement,
    servo_arc::Arc,
    shared_lock::{SharedRwLock, SharedRwLockReadGuard},
    stylesheets::{
        CssRuleType, UrlExtraData,
        keyframes_rule::{
            Keyframe, KeyframePercentage, KeyframeSelectors, KeyframesAnimation, KeyframesStepValue,
        },
    },
    values::{
        computed::{
            AnimationDirection, AnimationDuration, AnimationFillMode, AnimationPlayState,
            LengthPercentage, LengthPercentageOrAuto, TimingFunction,
        },
        generics::animation::AnimationRangeValue,
    },
};
use style_traits::ToCss;
use vellium_mirror::{CssEffect, Document, Steer, Timeline};
use vellium_style::Cascade;
use vellium_types::{NodeId, engine::EngineError};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Command {
    #[serde(rename_all = "camelCase")]
    Show {
        id: u32,
        pseudo: Option<PseudoName>,
        keyframes: Option<Vec<ScriptKeyframe>>,
        composite: String,
        timing: Timing,
    },
    Hide {
        id: u32,
    },
    Steer {
        #[serde(flatten)]
        css: CssName,
        timing: Timing,
        /// Where the keyframes are that the rule puts in ranges of a timeline.
        #[serde(default)]
        offsets: Box<[f64]>,
        /// Whether script has told of its start.
        #[serde(default)]
        started: bool,
    },
    Finish {
        #[serde(flatten)]
        css: CssName,
    },
    Cancel {
        #[serde(flatten)]
        css: CssName,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PseudoName {
    Before,
    After,
}

impl From<PseudoName> for PseudoElement {
    fn from(name: PseudoName) -> Self {
        match name {
            PseudoName::Before => Self::Before,
            PseudoName::After => Self::After,
        }
    }
}

#[derive(Deserialize)]
struct CssName {
    kind: String,
    name: String,
    pseudo: Option<PseudoName>,
}

#[derive(Deserialize)]
struct ScriptKeyframe {
    offset: f32,
    easing: String,
    composite: String,
    css: String,
}

/// Times in milliseconds. JSON has no infinity, so `null` stands for it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timing {
    start: Option<f64>,
    hold: Option<f64>,
    rate: f64,
    /// Whether it is at the end of its timeline, where it still applies.
    #[serde(default)]
    at_edge: bool,
    delay: f64,
    end_delay: f64,
    fill: String,
    iteration_start: f64,
    iterations: Option<f64>,
    duration: Option<f64>,
    direction: String,
    easing: String,
}

struct Parser<'a> {
    lock: &'a SharedRwLock,
    url: UrlExtraData,
    quirks: QuirksMode,
}

impl Parser<'_> {
    fn block(&self, css: &str) -> PropertyDeclarationBlock {
        parse_style_attribute(css, &self.url, None, self.quirks, CssRuleType::Keyframe)
    }

    fn easing(&self, text: &str) -> Option<TimingFunction> {
        let block = self.block(&format!("animation-timing-function: {text}"));
        block
            .declarations()
            .iter()
            .find_map(|declaration| match declaration {
                PropertyDeclaration::AnimationTimingFunction(value) => {
                    Some(value.0.first()?.to_computed_value_without_context())
                }
                _ => None,
            })
    }

    fn timing(&self, timing: Timing) -> Option<ScriptTiming> {
        Some(ScriptTiming {
            start: timing.start.map(seconds),
            hold: timing.hold.map(seconds),
            rate: timing.rate,
            at_edge: timing.at_edge,
            delay: seconds(timing.delay),
            end_delay: seconds(timing.end_delay),
            duration: timing.duration.map_or(f64::INFINITY, seconds),
            iterations: timing.iterations.unwrap_or(f64::INFINITY),
            iteration_start: timing.iteration_start,
            direction: match timing.direction.as_str() {
                "reverse" => AnimationDirection::Reverse,
                "alternate" => AnimationDirection::Alternate,
                "alternate-reverse" => AnimationDirection::AlternateReverse,
                _ => AnimationDirection::Normal,
            },
            fill: match timing.fill.as_str() {
                "forwards" => AnimationFillMode::Forwards,
                "backwards" => AnimationFillMode::Backwards,
                "both" => AnimationFillMode::Both,
                _ => AnimationFillMode::None,
            },
            easing: self.easing(&timing.easing)?,
        })
    }

    fn keyframes(&self, keyframes: Vec<ScriptKeyframe>, composite: &str) -> KeyframesAnimation {
        let keyframes: Vec<_> = keyframes
            .into_iter()
            .map(|frame| {
                let composite = match frame.composite.as_str() {
                    "auto" => composite,
                    own => own,
                };
                let block = self.block(&format!(
                    "{}; animation-timing-function: {}; animation-composition: {composite}",
                    frame.css, frame.easing
                ));
                Arc::new(self.lock.wrap(Keyframe {
                    selector: KeyframeSelectors::new_for_unit_testing(vec![
                        KeyframePercentage::new(frame.offset),
                    ]),
                    block: Arc::new(self.lock.wrap(block)),
                    source_location: cssparser::SourceLocation { line: 0, column: 0 },
                }))
            })
            .collect();
        KeyframesAnimation::from_keyframes(&keyframes, None, &self.lock.read())
    }
}

fn seconds(milliseconds: f64) -> f64 {
    milliseconds / 1000.0
}

/// Computed CSS times are single precision, so this rounds to the microsecond
/// for a duration of 0.1s to read as 100.
fn milliseconds(seconds: f64) -> f64 {
    (seconds * 1e6).round() / 1e3
}

/// Applies one command to the effects of `target`.
pub(crate) fn apply(
    document: &mut Document,
    cascade: &Cascade<'_>,
    target: NodeId,
    command: &str,
) -> Result<(), EngineError> {
    let command = serde_json::from_str(command)
        .map_err(|error| EngineError::Resource(format!("animation command: {error}")))?;
    let lock = document.style_lock().clone();
    let parser = Parser {
        lock: &lock,
        url: cascade.resources().document_url.clone().into(),
        quirks: document.quirks(),
    };
    let invalid = || EngineError::Resource("animation command: invalid easing".into());
    let mut steer = |css: CssName, steer| {
        document.steer_css_animation(
            target,
            css.pseudo.map(Into::into),
            css.kind == "transition",
            &css.name,
            steer,
        );
    };
    match command {
        Command::Show {
            id,
            pseudo,
            keyframes,
            composite,
            timing,
        } => {
            let timing = parser.timing(timing).ok_or_else(invalid)?;
            let keyframes = keyframes.map(|frames| parser.keyframes(frames, &composite));
            document.show_script_effect(target, pseudo.map(Into::into), id, keyframes, timing);
        }
        Command::Hide { id } => document.hide_script_effect(id),
        Command::Steer {
            css,
            timing,
            offsets,
            started,
        } => {
            let timing = parser.timing(timing).ok_or_else(invalid)?;
            let steering = Steer::Time {
                timing,
                offsets,
                started,
            };
            steer(css, steering);
        }
        Command::Finish { css } => steer(css, Steer::Finish),
        Command::Cancel { css } => steer(css, Steer::Cancel),
    }
    Ok(())
}

pub(crate) fn committed(document: &Document, target: NodeId, id: u32) -> String {
    let values = document.script_values(target, id);
    let values: serde_json::Map<_, _> = values
        .iter()
        .map(|value| {
            let declaration = value.uncompute();
            let name = declaration.id().to_css_string();
            (name, declared_value(&declaration).into())
        })
        .collect();
    Value::Object(values).to_string()
}

/// The document's CSS transitions, then its CSS animations, each in the order
/// `Animation`'s composite order gives them.
pub(crate) fn running(document: &Document, cascade: &Cascade<'_>) -> String {
    let guard = document.style_lock().read();
    let mut found = Vec::new();
    document.visit_css_animations(|target, pseudo, effect| {
        let mut ends = Value::Null;
        let (name, start, timing, keyframes) = match effect {
            CssEffect::Transition(transition) => describe_transition(transition),
            CssEffect::Animation(animation) => {
                let rule = cascade.keyframes(document, target, &animation.name);
                let css = match pseudo {
                    Some(pseudo) => document.pseudo_style(target, pseudo),
                    None => document.computed_style(target),
                };
                let easing = css.and_then(|css| {
                    let ui = css.get_ui();
                    let mut names = ui.animation_name_iter();
                    let index = names.position(|name| name.as_atom() == Some(&animation.name))?;
                    ends = range(ui, index);
                    Some(ui.animation_timing_function_mod(index).to_css_string())
                });
                let easing = easing.as_deref().unwrap_or("ease");
                describe_animation(animation, rule.as_ref(), easing, &guard)
            }
        };
        let transition = matches!(effect, CssEffect::Transition(_));
        let steered = match effect {
            CssEffect::Transition(transition) => transition.script_timing.is_some(),
            CssEffect::Animation(animation) => animation.script_timing.is_some(),
        };
        let goes_by_timeline =
            matches!(effect, CssEffect::Animation(animation) if animation.by_timeline);
        let pseudo = pseudo_name(pseudo);
        let order = document.tree_position(target);
        found.push((
            (!transition, order, pseudo),
            json!({
                "kind": if transition { "transition" } else { "animation" },
                "name": name,
                "steered": steered,
                "goesByTimeline": goes_by_timeline,
                "range": ends,
                "pseudo": pseudo,
                "target": target.raw(),
                "start": start.ok(),
                "hold": start.err(),
                "timing": timing,
                "keyframes": keyframes,
            }),
        ));
    });
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Array(found.into_iter().map(|(_, value)| value).collect()).to_string()
}

fn pseudo_name(pseudo: Option<PseudoElement>) -> Option<&'static str> {
    pseudo.and_then(|pseudo| match pseudo {
        PseudoElement::Before => Some("before"),
        PseudoElement::After => Some("after"),
        _ => None,
    })
}

/// The range that the style gives an animation on its timeline.
fn range(ui: &style_structs::UI, index: usize) -> Value {
    let end = |end: &AnimationRangeValue<LengthPercentage>| {
        if end.is_normal() {
            return Value::Null;
        }
        let name = (!end.name.is_none()).then(|| end.name.to_css_string());
        json!({ "name": name, "offset": end.lp.to_css_string() })
    };
    json!([
        end(&ui.animation_range_start_mod(index).0),
        end(&ui.animation_range_end_mod(index).0),
    ])
}

/// The animations whose timeline or timing the style changed since the last
/// time, and those that it took away.
pub(crate) fn on_timelines(document: &mut Document) -> String {
    let mut changed = Vec::new();
    let gone = document.take_changed_timelines(|it| {
        let (ui, index) = (it.css.get_ui(), it.index);
        let inset = |inset: &LengthPercentageOrAuto| inset.to_css_string();
        let timeline = match &it.timeline {
            Timeline::Clock => "clock".into(),
            Timeline::Missing => Value::Null,
            Timeline::Waiting => "waiting".into(),
            Timeline::Scroll {
                element,
                scroller,
                axis,
            } => json!({
                "element": element.raw(),
                "scroller": scroller.to_css_string(),
                "axis": axis.to_css_string(),
            }),
            Timeline::View {
                subject,
                of_pseudo,
                axis,
                inset: both,
            } => json!({
                "element": subject.raw(),
                "ofPseudo": of_pseudo,
                "axis": axis.to_css_string(),
                "inset": [inset(&both.start), inset(&both.end)],
            }),
        };
        let duration = ui.animation_duration_mod(index);
        let (_, count) = vellium_mirror::iteration(it.animation);
        let offsets = it.animation.range_selectors();
        let offsets = offsets.map(|at| json!([at.range_name.to_css_string(), at.percentage.0]));
        changed.push((
            (it.target, pseudo_name(it.pseudo), index),
            json!({
                "kind": "animation",
                "name": &*it.animation.name,
                "pseudo": pseudo_name(it.pseudo),
                "target": it.target.raw(),
                "known": it.animation.is_known,
                "steered": it.animation.script_timing.is_some(),
                "started": !it.animation.is_new,
                "paused": ui.animation_play_state_mod(index) == AnimationPlayState::Paused,
                "timeline": timeline,
                "range": range(ui, index),
                "offsets": offsets.collect::<Vec<_>>(),
                "timing": {
                    "delay": milliseconds(it.animation.delay),
                    "endDelay": 0,
                    "iterationStart": 0,
                    "iterations": count.is_finite().then_some(count),
                    "duration": match duration {
                        AnimationDuration::Auto => "auto".into(),
                        AnimationDuration::Time(time) => json!(milliseconds(time.seconds().into())),
                    },
                    "direction": it.animation.direction.to_css_string(),
                    "fill": it.animation.fill_mode.to_css_string(),
                    "easing": "linear",
                },
            }),
        ));
    });
    // Nodes are mostly in the order of the document.
    changed.sort_by(|a, b| a.0.cmp(&b.0));
    let gone = gone.into_iter().map(|(target, pseudo, name)| {
        json!({
            "kind": "animation",
            "name": &*name,
            "pseudo": pseudo_name(pseudo),
            "target": target.raw(),
        })
    });
    json!({
        "gone": gone.collect::<Vec<_>>(),
        "changed": changed.into_iter().map(|(_, value)| value).collect::<Vec<_>>(),
    })
    .to_string()
}

/// A name, the start time or else the held local time, the timing and the keyframes.
type Description = (String, Result<f64, f64>, Value, Value);

fn timing(delay: f64, duration: f64, easing: &str, rest: Value) -> Value {
    let mut timing = json!({
        "delay": milliseconds(delay), "endDelay": 0, "fill": "backwards", "iterationStart": 0,
        "iterations": 1, "duration": milliseconds(duration), "direction": "normal", "easing": easing,
    });
    if let (Value::Object(timing), Value::Object(rest)) = (&mut timing, rest) {
        timing.extend(rest);
    }
    timing
}

fn describe_transition(transition: &Transition) -> Description {
    let name = transition.property_animation.property_id().to_css_string();
    let duration = transition.property_animation.duration;
    let start = transition.start_time;
    let keyframes = transition
        .endpoints()
        .map(|value| json!({ name.clone(): declared_value(&value.uncompute()) }));
    (
        name,
        Ok(milliseconds(start - transition.delay)),
        timing(
            transition.delay,
            duration,
            &transition.timing_function().to_css_string(),
            Value::Null,
        ),
        Value::Array(keyframes.into()),
    )
}

fn describe_animation(
    animation: &Animation,
    rule: Option<&KeyframesAnimation>,
    own_easing: &str,
    guard: &SharedRwLockReadGuard<'_>,
) -> Description {
    let (current, count) = vellium_mirror::iteration(animation);
    let start = match animation.state {
        // One that is over stays where its end was, and is not paused.
        AnimationState::Paused(progress) if !animation.ended => Err(milliseconds(
            (current + progress) * animation.duration + animation.delay,
        )),
        _ => Ok(milliseconds(
            animation.started_at - current * animation.duration - animation.delay,
        )),
    };
    let steps = rule
        .into_iter()
        .flat_map(|rule| rule.steps.iter().chain(&rule.steps_with_range_name));
    let keyframes = steps.filter_map(|step| {
        let KeyframesStepValue::Declarations { block } = &step.value else {
            return None;
        };
        let easing = step
            .get_animation_timing_function(guard)
            .map_or_else(|| own_easing.to_owned(), |easing| easing.to_css_string());
        let at = step.start_offset;
        let mut frame = json!({ "offset": at.percentage.0, "easing": easing });
        if !at.range_name.is_none() {
            frame["rangeName"] = at.range_name.to_css_string().into();
        }
        for declaration in block.read_with(guard).normal_declaration_iter() {
            let name = declaration.id().to_css_string();
            if !name.starts_with("animation-") {
                frame[name] = declared_value(declaration).into();
            }
        }
        Some(frame)
    });
    (
        animation.name.to_string(),
        start,
        timing(
            animation.delay,
            animation.duration,
            "linear",
            json!({
                "iterations": count.is_finite().then_some(count),
                "direction": animation.direction.to_css_string(),
                "fill": animation.fill_mode.to_css_string(),
            }),
        ),
        Value::Array(keyframes.collect()),
    )
}

fn declared_value(declaration: &PropertyDeclaration) -> String {
    let mut text = String::new();
    let _ = declaration.to_css(&mut text);
    text
}
