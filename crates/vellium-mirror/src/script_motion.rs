// SPDX-License-Identifier: MIT

//! The effects of the Web Animations API: those script creates, and CSS
//! transitions and animations that script steers.

use std::collections::{BTreeMap, BTreeSet};

use style::{
    animation::{
        Animation, AnimationSetKey, AnimationState, ElementAnimationSet, KeyframesIterationState,
        Transition,
    },
    dom::OpaqueNode,
    properties::animated_properties::AnimationValue,
    script_animation::{ScriptEffect, ScriptKey, ScriptTiming},
    selector_parser::PseudoElement,
    stylesheets::keyframes_rule::KeyframesAnimation,
    values::computed::AnimationDirection,
};
use style_traits::ToCss;
use vellium_types::{
    NodeId,
    engine::{AnimationEvent, AnimationEventType},
};

use crate::{Document, motion::iteration};

#[derive(Debug, Default)]
pub(crate) struct Scripts {
    owners: BTreeMap<u32, (NodeId, AnimationSetKey)>,
    /// Elements to style again because script changed an effect.
    pub touched: BTreeSet<NodeId>,
    revision: u32,
}

/// What script does to a CSS transition or animation.
#[derive(Debug)]
pub enum Steer {
    Time {
        timing: ScriptTiming,
        /// Where the keyframes are that the rule puts in ranges of a timeline.
        offsets: Box<[f64]>,
        /// Whether script has told of the start.
        started: bool,
    },
    Finish,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
pub enum CssEffect<'a> {
    Transition(&'a Transition),
    Animation(&'a Animation),
}

impl Document {
    /// Plays an effect on an element. Without `keyframes` an effect that is
    /// already there only takes a new timing.
    pub fn show_script_effect(
        &mut self,
        target: NodeId,
        pseudo: Option<PseudoElement>,
        id: u32,
        keyframes: Option<KeyframesAnimation>,
        timing: ScriptTiming,
    ) {
        let Some(key) = self.animation_key(target, pseudo) else {
            return;
        };
        let now = self.motion.now;
        let animations = self.motion.sets.clone();
        if let Some(keyframes) = keyframes {
            self.hide_script_effect(id);
            self.motion.scripts.revision += 1;
            let effect = ScriptEffect {
                key: ScriptKey {
                    id,
                    revision: self.motion.scripts.revision,
                },
                keyframes,
                timing,
            };
            let mut scripts = animations.scripts.write();
            let effects = scripts.entry(key.clone()).or_default();
            effects.push(effect);
            effects.sort_by_key(|effect| effect.key.id);
            self.motion.scripts.owners.insert(id, (target, key));
        } else {
            for effect in animations
                .scripts
                .write()
                .get_mut(&key)
                .into_iter()
                .flatten()
            {
                if effect.key.id == id {
                    effect.timing = timing.clone();
                }
            }
            if let Some(set) = animations.sets.write().get_mut(&key) {
                for animation in &mut set.animations {
                    if animation.script.is_some_and(|key| key.id == id) {
                        animation.set_script_timing(timing.clone(), now);
                    }
                }
            }
        }
        self.motion.scripts.touched.insert(target);
    }

    pub fn hide_script_effect(&mut self, id: u32) {
        let Some((target, key)) = self.motion.scripts.owners.remove(&id) else {
            return;
        };
        let mut scripts = self.motion.sets.scripts.write();
        if let Some(effects) = scripts.get_mut(&key) {
            effects.retain(|effect| effect.key.id != id);
            if effects.is_empty() {
                scripts.remove(&key);
            }
        }
        drop(scripts);
        if let Some(set) = self.motion.sets.sets.write().get_mut(&key) {
            set.animations
                .retain(|animation| animation.script.is_none_or(|key| key.id != id));
        }
        self.motion.scripts.touched.insert(target);
    }

    /// Forgets the effects of nodes that script released. Effects are keyed by
    /// a node's address, which another node can take over.
    pub(crate) fn drop_orphaned_script_effects(&mut self) {
        let orphans: Vec<_> = self
            .motion
            .scripts
            .owners
            .iter()
            .filter(|(_, (target, _))| self.node(*target).is_none())
            .map(|(&id, _)| id)
            .collect();
        for id in orphans {
            self.hide_script_effect(id);
        }
    }

    pub fn steer_css_animation(
        &mut self,
        target: NodeId,
        pseudo: Option<PseudoElement>,
        transition: bool,
        name: &str,
        steer: Steer,
    ) {
        let Some(key) = self.animation_key(target, pseudo) else {
            return;
        };
        let now = self.motion.now;
        let animations = self.motion.sets.clone();
        let mut sets = animations.sets.write();
        let Some(set) = sets.get_mut(&key) else {
            return;
        };
        if transition {
            let found = set.transitions.iter_mut().find(|effect| {
                effect.state != AnimationState::Canceled
                    && effect.property_animation.property_id().to_css_string() == name
            });
            if let Some(effect) = found {
                if matches!(steer, Steer::Cancel) {
                    let elapsed = now - effect.start_time;
                    let event = AnimationEvent {
                        target,
                        pseudo: pseudo.as_ref().map(cssparser::ToCss::to_css_string),
                        kind: AnimationEventType::TransitionCancel,
                        name: name.to_owned(),
                        elapsed_time: elapsed.clamp(0.0, effect.property_animation.duration),
                    };
                    self.motion.events.push((now, event));
                }
                steer_transition(effect, steer, now);
            }
        } else {
            let found = set.animations.iter_mut().find(|effect| {
                effect.script.is_none()
                    && effect.state != AnimationState::Canceled
                    && &*effect.name == name
            });
            if let Some(effect) = found {
                steer_animation(effect, steer, now);
            }
        }
        self.motion.scripts.touched.insert(target);
    }

    /// Calls `visit` for each CSS transition and animation in effect, with its
    /// element and pseudo-element.
    pub fn visit_css_animations(
        &self,
        mut visit: impl FnMut(NodeId, Option<PseudoElement>, CssEffect<'_>),
    ) {
        let owners = self.motion.owners.borrow();
        let sets = self.motion.sets.sets.read();
        for (key, set) in &*sets {
            let Some(&target) = owners.get(&key.node.0) else {
                continue;
            };
            let in_effect = |state: &AnimationState| {
                !matches!(state, AnimationState::Canceled | AnimationState::Finished)
            };
            for effect in set.transitions.iter().filter(|e| in_effect(&e.state)) {
                visit(target, key.pseudo_element, CssEffect::Transition(effect));
            }
            for effect in &set.animations {
                if effect.script.is_none() && in_effect(&effect.state) {
                    visit(target, key.pseudo_element, CssEffect::Animation(effect));
                }
            }
        }
    }

    /// The values that script effect `id` animates on `target`, with the
    /// effects over it left out.
    pub fn script_values(&self, target: NodeId, id: u32) -> Vec<AnimationValue> {
        let values = self.with_animation_set(target, None, |set| {
            let end = set
                .animations
                .iter()
                .position(|animation| animation.script.is_some_and(|key| key.id == id))?;
            let below = ElementAnimationSet {
                animations: set.animations[..=end].to_vec(),
                ..Default::default()
            };
            let values = below.get_value_map_for_active_animations(self.motion.now)?;
            Some(
                values
                    .into_values()
                    .filter(|value| set.animations[end].animates(value.id()))
                    .collect(),
            )
        });
        values.flatten().unwrap_or_default()
    }

    /// The keyframes of an effect that script created.
    pub fn script_keyframes(
        &self,
        owner: NodeId,
        pseudo: Option<PseudoElement>,
        key: ScriptKey,
    ) -> Option<KeyframesAnimation> {
        let set = self.animation_key(owner, pseudo)?;
        let scripts = self.motion.sets.scripts.read();
        scripts
            .get(&set)?
            .iter()
            .find(|effect| effect.key == key)
            .map(|effect| effect.keyframes.clone())
    }

    fn animation_key(
        &self,
        node: NodeId,
        pseudo: Option<PseudoElement>,
    ) -> Option<AnimationSetKey> {
        let address = std::ptr::from_ref(self.node(node)?).addr();
        Some(AnimationSetKey::new(OpaqueNode(address), pseudo))
    }
}

fn steer_transition(effect: &mut Transition, steer: Steer, now: f64) {
    match steer {
        Steer::Time { timing, .. } => {
            effect.state = if timing.is_running(now) {
                AnimationState::Running
            } else {
                AnimationState::Paused(0.0)
            };
            effect.script_timing = Some(timing);
        }
        Steer::Finish => {
            effect.script_timing = None;
            effect.start_time = now - effect.property_animation.duration;
            effect.state = AnimationState::Running;
        }
        // As a completed transition it keeps the jump to the end value from
        // starting another one.
        Steer::Cancel => effect.state = AnimationState::Finished,
    }
}

fn steer_animation(effect: &mut Animation, steer: Steer, now: f64) {
    match steer {
        Steer::Time {
            timing,
            offsets,
            started,
        } => {
            effect.is_new &= !started;
            effect.is_known |= effect.by_timeline;
            effect.set_range_offsets(offsets);
            effect.set_script_timing(timing, now);
        }
        Steer::Finish => {
            let (_, count) = iteration(effect);
            if count.is_infinite() {
                return;
            }
            let last = (count.ceil() - 1.0).max(0.0);
            effect.script_timing = None;
            effect.by_timeline = false;
            effect.iteration_state = KeyframesIterationState::Finite(last, count);
            let odd = last % 2.0 == 1.0;
            let reverse = match effect.direction {
                AnimationDirection::Normal => false,
                AnimationDirection::Reverse => true,
                AnimationDirection::Alternate => odd,
                AnimationDirection::AlternateReverse => !odd,
            };
            effect.current_direction = if reverse {
                AnimationDirection::Reverse
            } else {
                AnimationDirection::Normal
            };
            effect.started_at = now - effect.current_iteration_duration();
            effect.state = AnimationState::Running;
        }
        Steer::Cancel => effect.state = AnimationState::Canceled,
    }
}
