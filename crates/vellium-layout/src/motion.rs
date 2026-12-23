// SPDX-License-Identifier: MIT

use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use style::{
    animation::{
        Animation, AnimationState, ElementAnimationSet, KeyframesIterationState, Transition,
    },
    properties::{ComputedValues, LonghandId, PropertyDeclarationId},
    script_animation::ScriptTiming,
    selector_parser::PseudoElement,
    shared_lock::SharedRwLockReadGuard,
    stylesheets::keyframes_rule::{KeyframesAnimation, KeyframesStepValue},
    values::{
        computed::{
            AnimationComposition, AnimationDirection as CssDirection, AnimationFillMode,
            TimingFunction,
        },
        generics::easing::TimingKeyword,
    },
};
use style_traits::ToCss;
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Size,
    fragment::{
        AnimationDirection, AnimationFill, AnimationKeyframe, CompositorAnimation, DisplayKind,
        Easing, Fragment, FragmentId, FragmentKind, FragmentTree,
    },
};

use crate::paint::animated_value;

const PROPERTIES: [LonghandId; 3] = [
    LonghandId::Transform,
    LonghandId::Opacity,
    LonghandId::Filter,
];

/// The fragments that carry animations for the compositor.
#[derive(Debug, Default)]
pub(crate) struct Published(BTreeSet<FragmentId>);

impl Published {
    /// Writes the running animations into the fragments that show them, and
    /// takes those that ended back out. Returns the fragments of both.
    pub fn publish(
        &mut self,
        tree: &mut FragmentTree,
        document: &Document,
        cascade: &Cascade<'_>,
        origin: Instant,
    ) -> Vec<FragmentId> {
        let mut animated = BTreeSet::new();
        let mut changed = Vec::new();
        if document.has_running_animations() {
            for id in tree
                .nodes
                .values()
                .map(|fragment| fragment.id)
                .collect::<Vec<_>>()
            {
                let fragment = &tree.nodes[&id];
                let Some(animations) = animations(fragment, document, cascade, origin) else {
                    continue;
                };
                animated.insert(id);
                if *fragment.style.properties.animations != *animations {
                    if fragment.style.properties.animations.is_empty() {
                        changed.push(id);
                    }
                    set(tree, id, animations);
                }
            }
        }
        for &id in self.0.difference(&animated) {
            if tree
                .nodes
                .get(&id)
                .is_some_and(|fragment| !fragment.style.properties.animations.is_empty())
            {
                set(tree, id, Box::default());
            }
        }
        // A compositor animation can take what it moves anywhere. Layout can
        // also have given a fragment its style again without animations, so
        // one that stops may have none to clear.
        changed.extend(self.0.symmetric_difference(&animated));
        crate::fragments::ink::refresh(&mut tree.nodes, &changed);
        let touched = self.0.union(&animated).copied().collect();
        self.0 = animated;
        touched
    }
}

fn set(tree: &mut FragmentTree, id: FragmentId, animations: Box<[CompositorAnimation]>) {
    let fragment = tree.nodes.get_mut(&id).expect("an animated fragment");
    Arc::make_mut(&mut fragment.style).properties.animations = animations;
}

fn animations(
    fragment: &Fragment,
    document: &Document,
    cascade: &Cascade<'_>,
    origin: Instant,
) -> Option<Box<[CompositorAnimation]>> {
    let pseudo = match fragment.kind {
        FragmentKind::Box | FragmentKind::Replaced | FragmentKind::EmbeddedDocument => None,
        FragmentKind::Before => Some(PseudoElement::Before),
        FragmentKind::After => Some(PseudoElement::After),
        _ => return None,
    };
    let owner = fragment.owner;
    // A transform does not apply to an inline box, animated or not.
    let inline =
        fragment.style.stacking.display == DisplayKind::Inline && !fragment.kind.is_replaced();
    let descriptors = document
        .with_animation_set(owner, pseudo, |set| {
            let css = match pseudo {
                Some(pseudo) => document.pseudo_style(owner, pseudo),
                None => document.computed_style(owner),
            }?;
            let guard = document.style_lock().read();
            let project = Projection {
                owner,
                pseudo,
                css: &css,
                size: fragment.border_box.size,
                origin,
            };
            Some(
                PROPERTIES
                    .into_iter()
                    .filter(|&property| !(inline && property == LonghandId::Transform))
                    .filter_map(|property| {
                        if let Some(transition) = set.transitions.iter().rev().find(|transition| {
                            transition.property_animation.property_id()
                                == PropertyDeclarationId::Longhand(property)
                                && live(&transition.state)
                        }) {
                            return project.transition(transition, property);
                        }
                        let mut candidates = set.animations.iter().filter_map(|animation| {
                            let rule = match animation.script {
                                Some(key) => document.script_keyframes(owner, pseudo, key),
                                None => cascade.keyframes(document, owner, &animation.name),
                            }?;
                            rule.properties_changed
                                .iter()
                                .any(|id| id == PropertyDeclarationId::Longhand(property))
                                .then_some((animation, rule))
                        });
                        let (animation, rule) = candidates.next()?;
                        (live(&animation.state) && candidates.next().is_none())
                            .then(|| project.animation(animation, &rule, property, &guard))
                            .flatten()
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .flatten();
    descriptors
        .filter(|descriptors| !descriptors.is_empty())
        .map(Vec::into_boxed_slice)
}

struct Projection<'a> {
    owner: NodeId,
    pseudo: Option<PseudoElement>,
    css: &'a ComputedValues,
    size: Size,
    origin: Instant,
}

impl Projection<'_> {
    fn transition(
        &self,
        transition: &Transition,
        property: LonghandId,
    ) -> Option<CompositorAnimation> {
        let ui = self.css.get_ui();
        let index = ui
            .transition_property_iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_all() || entry.to_css_string() == property.name())
            .map(|(index, _)| index)
            .last()?;
        if transition.script_timing.is_some() {
            return None;
        }
        let easing = easing(&ui.transition_timing_function_mod(index))?;
        let duration = transition.property_animation.duration;
        if duration <= 0.0 {
            return None;
        }
        let start = transition.start_time;
        let from = transition.calculate_value(start);
        let to = transition.calculate_value(start + duration);
        Some(CompositorAnimation {
            id: self.id(property, "", start),
            start: instant(self.origin, start - transition.delay)?,
            delay_seconds: transition.delay,
            duration: Duration::try_from_secs_f64(duration).ok()?,
            iterations: 1.0,
            direction: AnimationDirection::Normal,
            fill: AnimationFill::Both,
            keyframes: Box::new([
                AnimationKeyframe {
                    offset: 0.0,
                    value: animated_value(&from, self.css, self.size)?,
                    easing,
                },
                AnimationKeyframe {
                    offset: 1.0,
                    value: animated_value(&to, self.css, self.size)?,
                    easing: Easing::Linear,
                },
            ]),
        })
    }

    fn animation(
        &self,
        effect: &Animation,
        rule: &KeyframesAnimation,
        property: LonghandId,
        guard: &SharedRwLockReadGuard<'_>,
    ) -> Option<CompositorAnimation> {
        let timing = match &effect.script_timing {
            Some(timing) => Track::scripted(timing, rule, guard)?,
            None => Track::styled(effect, self.css)?,
        };
        let mut sampler = ElementAnimationSet::default();
        let mut unit = effect.clone();
        unit.started_at = 0.0;
        unit.duration = 1.0;
        unit.iteration_state = KeyframesIterationState::Finite(0.0, 1.0);
        unit.current_direction = CssDirection::Normal;
        unit.fill_mode = AnimationFillMode::Both;
        unit.script_timing = None;
        sampler.animations.push(unit);
        let mut keyframes: Vec<AnimationKeyframe> = Vec::new();
        let property = PropertyDeclarationId::Longhand(property);
        for step in &rule.steps {
            let offset = step.start_offset.percentage.0;
            if offset != 0.0
                && offset != 1.0
                && let KeyframesStepValue::Declarations { block } = &step.value
                && block.read_with(guard).get(property).is_none()
            {
                continue;
            }
            let own = step.get_animation_timing_function(guard).map_or_else(
                || timing.easing.clone(),
                |timing| timing.to_computed_value_without_context(),
            );
            let easing = easing(timing.whole_easing.as_ref().unwrap_or(&own))?;
            sampler.animations[0].state = AnimationState::Paused(f64::from(offset));
            let values = sampler.get_value_map_for_active_animations(0.0)?;
            let value = values.values().find(|value| value.id() == property)?;
            let frame = AnimationKeyframe {
                offset,
                value: animated_value(value, self.css, self.size)?,
                easing,
            };
            if let Some(last) = keyframes.last_mut().filter(|f| f.offset == offset) {
                *last = frame;
            } else {
                keyframes.push(frame);
            }
        }
        if keyframes.first()?.offset != 0.0 || keyframes.last()?.offset != 1.0 {
            return None;
        }
        Some(CompositorAnimation {
            id: match effect.script {
                Some(key) => self.id(
                    property.as_longhand()?,
                    &format!("script {}", key.id),
                    timing.start,
                ),
                None => self.id(property.as_longhand()?, effect.name.as_str(), timing.start),
            },
            start: instant(self.origin, timing.start - timing.delay)?,
            delay_seconds: timing.delay,
            duration: Duration::try_from_secs_f64(timing.duration).ok()?,
            iterations: timing.iterations,
            direction: match timing.direction {
                CssDirection::Normal => AnimationDirection::Normal,
                CssDirection::Reverse => AnimationDirection::Reverse,
                CssDirection::Alternate => AnimationDirection::Alternate,
                CssDirection::AlternateReverse => AnimationDirection::AlternateReverse,
            },
            fill: match timing.fill {
                AnimationFillMode::None => AnimationFill::None,
                AnimationFillMode::Forwards => AnimationFill::Forwards,
                AnimationFillMode::Backwards => AnimationFill::Backwards,
                AnimationFillMode::Both => AnimationFill::Both,
            },
            keyframes: keyframes.into_boxed_slice(),
        })
    }

    fn id(&self, property: LonghandId, name: &str, active_start: f64) -> u64 {
        let mut hash = DefaultHasher::new();
        (
            self.owner,
            self.pseudo,
            property,
            name,
            instant(self.origin, active_start),
        )
            .hash(&mut hash);
        hash.finish()
    }
}

/// The timing the compositor needs, with `start` after the delay.
struct Track {
    start: f64,
    delay: f64,
    duration: f64,
    iterations: f64,
    direction: CssDirection,
    fill: AnimationFillMode,
    /// The easing of a keyframe that has none of its own.
    easing: TimingFunction,
    /// An easing over the whole iteration, which replaces the keyframes' own.
    whole_easing: Option<TimingFunction>,
}

impl Track {
    fn styled(effect: &Animation, css: &ComputedValues) -> Option<Self> {
        let ui = css.get_ui();
        let index = ui
            .animation_name_iter()
            .position(|name| name.as_atom() == Some(&effect.name))?;
        if ui.animation_composition_mod(index) != AnimationComposition::Replace {
            return None;
        }
        let (iteration, iterations) = vellium_mirror::iteration(effect);
        Some(Self {
            start: effect.started_at - iteration * effect.duration,
            delay: effect.delay,
            duration: effect.duration,
            iterations,
            direction: effect.direction,
            fill: effect.fill_mode,
            easing: ui.animation_timing_function_mod(index),
            whole_easing: None,
        })
    }

    /// Script can ask for more than the compositor samples. Such effects stay
    /// on the document thread.
    fn scripted(
        timing: &ScriptTiming,
        rule: &KeyframesAnimation,
        guard: &SharedRwLockReadGuard<'_>,
    ) -> Option<Self> {
        let linear = TimingFunction::Keyword(TimingKeyword::Linear);
        let eased = timing.easing != linear;
        let ends_only = rule.steps.iter().all(|step| {
            matches!(step.start_offset.percentage.0, 0.0 | 1.0)
                && step
                    .get_animation_timing_function(guard)
                    .is_none_or(|own| own.to_computed_value_without_context() == linear)
        });
        let replaces = rule.steps.iter().all(|step| {
            step.get_animation_composition(guard)
                .is_none_or(|own| own == AnimationComposition::Replace)
        });
        if timing.hold.is_some()
            || timing.rate <= 0.0
            || timing.iteration_start != 0.0
            || timing.end_delay != 0.0
            || timing.duration <= 0.0
            || eased && !ends_only
            || !replaces
        {
            return None;
        }
        Some(Self {
            start: timing.start? + timing.delay / timing.rate,
            delay: timing.delay / timing.rate,
            duration: timing.duration / timing.rate,
            iterations: timing.iterations,
            direction: timing.direction,
            fill: timing.fill,
            easing: linear,
            whole_easing: eased.then(|| timing.easing.clone()),
        })
    }
}

fn live(state: &AnimationState) -> bool {
    matches!(state, AnimationState::Pending | AnimationState::Running)
}

fn instant(origin: Instant, seconds: f64) -> Option<Instant> {
    let duration = Duration::try_from_secs_f64(seconds.abs()).ok()?;
    if seconds >= 0.0 {
        origin.checked_add(duration)
    } else {
        origin.checked_sub(duration)
    }
}

fn easing(timing: &TimingFunction) -> Option<Easing> {
    let bezier = match *timing {
        TimingFunction::Keyword(keyword) => match keyword {
            TimingKeyword::Linear => return Some(Easing::Linear),
            TimingKeyword::Ease => [0.25, 0.1, 0.25, 1.0],
            TimingKeyword::EaseIn => [0.42, 0.0, 1.0, 1.0],
            TimingKeyword::EaseOut => [0.0, 0.0, 0.58, 1.0],
            TimingKeyword::EaseInOut => [0.42, 0.0, 0.58, 1.0],
        },
        TimingFunction::CubicBezier { x1, y1, x2, y2 } => [x1, y1, x2, y2],
        // The sampled endpoints of a step function may already have jumped.
        // Keep those tracks on the document thread where Stylo knows the
        // original keyframe values and boundary flags.
        TimingFunction::Steps(..) | TimingFunction::LinearFunction(_) => return None,
    };
    Some(Easing::CubicBezier(bezier))
}
