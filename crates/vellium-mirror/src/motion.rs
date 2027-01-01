// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
};

use style::{
    Atom,
    animation::{
        Animation, AnimationSetKey, AnimationState, DocumentAnimationSet, ElementAnimationSet,
        KeyframesIterationState, Transition,
    },
    dom::OpaqueNode,
    properties::{LonghandId, PropertyDeclarationId},
    stylesheets::keyframes_rule::KeyframesAnimation,
    stylist::Stylist,
    values::computed::{AnimationDirection, AnimationFillMode},
};
use vellium_types::{
    NodeId,
    engine::{AnimationEvent, AnimationEventType::*},
};

use crate::{Document, script_motion::Scripts, timelines::Timelines};
use rustc_hash::{FxHashMap, FxHashSet};
use style_traits::ToCss;

#[derive(Default)]
pub(crate) struct Motion {
    pub sets: DocumentAnimationSet,
    pub owners: RefCell<BTreeMap<usize, NodeId>>,
    pub events: Vec<(f64, AnimationEvent)>,
    pub now: f64,
    pub scripts: Scripts,
    pub timelines: Timelines,
    /// The elements with transitions that ended in this traversal and left a
    /// trace in the style.
    pub ended: Vec<NodeId>,
    /// Those that are styled again without it.
    pub dropping: FxHashSet<NodeId>,
    /// The `@keyframes` rules that the animations go by.
    rules: RefCell<FxHashMap<Atom, KeyframesAnimation>>,
    /// The style sheets that they are from.
    rebuilds: Cell<usize>,
    /// Whether the style sheets of shadow trees changed, which can have some too.
    pub has_other_shadow_rules: Cell<bool>,
    /// The elements with an animation that no rule gives keyframes.
    pub missing: RefCell<FxHashSet<NodeId>>,
}

impl std::fmt::Debug for Motion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Motion")
            .field("now", &self.now)
            .field("events", &self.events)
            .finish_non_exhaustive()
    }
}

impl Document {
    /// The elements whose animations have other keyframes since the style sheets
    /// changed.
    pub(crate) fn reanimated(&self, stylist: &Stylist) -> FxHashSet<NodeId> {
        let in_shadow = self.motion.has_other_shadow_rules.take();
        let rebuilds = stylist.num_rebuilds();
        if self.motion.rebuilds.replace(rebuilds) == rebuilds && !in_shadow {
            return FxHashSet::default();
        }
        let rules = stylist.keyframes_rules();
        let rules = rules.map(|(name, rule)| (name.clone(), rule.clone()));
        let rules = rules.collect::<FxHashMap<_, _>>();
        let old = self.motion.rules.replace(rules);
        let rules = self.motion.rules.borrow();
        let changed = |name: &Atom| match (old.get(name), rules.get(name)) {
            (Some(old), Some(new)) => !old.is_same_rule(new),
            (None, None) => false,
            _ => true,
        };
        if !in_shadow && !old.keys().chain(rules.keys()).any(changed) {
            return FxHashSet::default();
        }
        let mut reanimated = self.motion.missing.take();
        let owners = self.motion.owners.borrow();
        for (key, set) in &*self.motion.sets.sets.read() {
            let mut names = set.animations.iter().filter(|a| a.script.is_none());
            if names.any(|animation| in_shadow || changed(&animation.name)) {
                reanimated.extend(owners.get(&key.node.0));
            }
        }
        reanimated
    }

    pub fn set_animation_time(&mut self, seconds: f64) -> bool {
        if seconds <= self.motion.now {
            return false;
        }
        self.motion.now = seconds;
        self.queried.get_mut().clear();
        self.has_running_animations()
    }

    /// Whether any element has animations or transitions, running or not.
    pub fn has_animations(&self) -> bool {
        !self.motion.owners.borrow().is_empty()
    }

    pub fn has_running_animations(&self) -> bool {
        self.motion
            .sets
            .sets
            .read()
            .values()
            .any(ElementAnimationSet::needs_animation_ticks)
    }

    /// The child indices from the root to a node, which sort in tree order.
    pub fn tree_position(&self, mut id: NodeId) -> Vec<usize> {
        let mut path = Vec::new();
        while let Some(parent) = self.composed_parent(id) {
            let index = self
                .children(parent)
                .unwrap_or_default()
                .iter()
                .position(|&child| child == id)
                .unwrap_or(usize::MAX);
            path.push(index);
            id = parent;
        }
        path.reverse();
        path
    }

    pub fn take_animation_events(&mut self) -> Vec<AnimationEvent> {
        let mut events = std::mem::take(&mut self.motion.events);
        let mut order = BTreeMap::new();
        for (_, event) in &events {
            order
                .entry(event.target)
                .or_insert_with(|| self.tree_position(event.target));
        }
        events.sort_by(|a, b| {
            let transition = |event: &AnimationEvent| {
                matches!(
                    event.kind,
                    TransitionRun | TransitionStart | TransitionEnd | TransitionCancel
                )
            };
            a.0.total_cmp(&b.0)
                .then_with(|| order[&a.1.target].cmp(&order[&b.1.target]))
                .then_with(|| a.1.pseudo.cmp(&b.1.pseudo))
                .then_with(|| transition(&b.1).cmp(&transition(&a.1)))
                .then_with(|| {
                    if transition(&a.1) && transition(&b.1) {
                        a.1.name.cmp(&b.1.name)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
        });
        events.into_iter().map(|(_, event)| event).collect()
    }

    pub fn with_animation_set<R>(
        &self,
        id: NodeId,
        pseudo: Option<style::selector_parser::PseudoElement>,
        read: impl FnOnce(&ElementAnimationSet) -> R,
    ) -> Option<R> {
        let node = self.node(id)?;
        let address = std::ptr::from_ref(node).addr();
        if !self.motion.owners.borrow().contains_key(&address) {
            return None;
        }
        let key = AnimationSetKey::new(OpaqueNode(address), pseudo);
        self.motion.sets.sets.read().get(&key).map(read)
    }

    /// Whether the element or one around it is among those that were taken out
    /// of their parent.
    pub(crate) fn is_taken_out(&self, id: NodeId, taken_out: &FxHashSet<NodeId>) -> bool {
        !taken_out.is_empty()
            && std::iter::successors(Some(id), |&id| self.composed_parent(id))
                .any(|id| taken_out.contains(&id))
    }

    /// Ends the CSS animations and transitions of elements that were taken out
    /// of their parent, as also happens when they go back in at once.
    pub(crate) fn cancel_taken_out(&mut self) {
        if self.taken_out.is_empty() {
            return;
        }
        let owners = self.motion.owners.borrow();
        for (key, set) in self.motion.sets.sets.write().iter_mut() {
            let owner = owners.get(&key.node.0);
            if !owner.is_some_and(|&owner| self.is_taken_out(owner, &self.taken_out)) {
                continue;
            }
            for transition in &mut set.transitions {
                transition.state = AnimationState::Canceled;
            }
            for animation in &mut set.animations {
                if animation.script.is_none() {
                    animation.state = AnimationState::Canceled;
                }
            }
        }
    }

    /// Advance lifetimes before sampling so Stylo sees the right iteration.
    /// Retire completed effects after recascade so transitions can still use
    /// their finish value when comparing the before- and after-change styles.
    pub(crate) fn advance_animations(&mut self, finish: bool) -> BTreeSet<NodeId> {
        if !finish {
            self.drop_orphaned_script_effects();
        }
        let now = self.motion.now;
        let owners = self.motion.owners.borrow();
        let mut targets = if finish {
            BTreeSet::new()
        } else {
            std::mem::take(&mut self.motion.scripts.touched)
        };
        let sets = self.motion.sets.clone();
        let mut sets = sets.sets.write();
        let mut events = Vec::new();
        let mut ended = Vec::new();
        let mut uses_timelines = false;
        let mut has_changed_timelines = false;
        let mut gone_from_timelines = Vec::new();
        let count = sets.len();
        // Animated elements often are in a row, with the same ones around them.
        let mut around = (None, false);
        let mut has_rendered_parent = |id| {
            let parent = if finish {
                self.flat_parent(id)
            } else {
                self.composed_parent(id)
            };
            if parent.is_none() || around.0 != Some(parent) {
                let is_hidden = |node| {
                    self.computed_style(node)
                        .is_some_and(|css| css.get_display().is_none())
                };
                let is_rendered = self.is_connected(id)
                    && !(finish
                        && std::iter::successors(parent, |node| self.flat_parent(*node))
                            .any(is_hidden));
                around = (Some(parent), is_rendered);
            }
            around.1
        };
        sets.retain(|key, set| {
            let Some(&id) = owners.get(&key.node.0) else {
                return false;
            };
            let gone = !has_rendered_parent(id)
                || finish
                    && (self
                        .computed_style(id)
                        .is_none_or(|css| css.get_display().is_none() && !set.hides_element)
                        || key
                            .pseudo_element
                            .is_some_and(|pseudo| self.pseudo_style(id, pseudo).is_none()));
            if gone && !finish {
                set.cancel_all_animations();
            }
            if set.needs_animation_ticks() {
                targets.insert(id);
            }
            let pseudo = key
                .pseudo_element
                .as_ref()
                .map(cssparser::ToCss::to_css_string);
            let mut emit = |at, kind, name, elapsed_time| {
                events.push((
                    at,
                    AnimationEvent {
                        target: id,
                        pseudo: pseudo.clone(),
                        kind,
                        name,
                        elapsed_time,
                    },
                ));
            };
            for transition in &mut set.transitions {
                transition_events(transition, now, finish, &mut emit);
            }
            // The transition of `display` that ended took the element away, and
            // the others that ended with it did so too.
            if gone && finish {
                set.transitions
                    .retain(|effect| effect.state != AnimationState::Canceled);
                set.cancel_all_animations();
                for transition in &mut set.transitions {
                    transition_events(transition, now, finish, &mut emit);
                }
            }
            for animation in &mut set.animations {
                if let Some(timing) = animation
                    .script_timing
                    .take_if(|_| animation.state != AnimationState::Canceled)
                {
                    animation.set_script_timing(timing, now);
                }
                animation_events(animation, now, finish, &mut emit);
            }
            for animation in set.animations.iter().filter(|it| it.by_timeline) {
                if animation.state == AnimationState::Canceled {
                    gone_from_timelines.push((id, key.pseudo_element, animation.name.clone()));
                } else {
                    uses_timelines = true;
                    has_changed_timelines |= animation.is_changed;
                }
            }
            set.clear_canceled_animations();
            if finish {
                set.transitions.retain(|effect| {
                    let over = effect.state == AnimationState::Finished;
                    if over && leaves_a_trace(effect) {
                        ended.push(id);
                    }
                    !over
                });
            }
            !set.is_empty()
        });
        let live = (sets.len() != count || owners.len() > count)
            .then(|| sets.keys().map(|key| key.node.0).collect::<BTreeSet<_>>());
        drop(owners);
        if let Some(live) = live {
            self.motion
                .owners
                .get_mut()
                .retain(|address, _| live.contains(address));
        }
        let timelines = &mut self.motion.timelines;
        timelines.used = uses_timelines;
        timelines.has_changed = has_changed_timelines;
        timelines.gone.extend(gone_from_timelines);
        self.motion.events.extend(events);
        self.motion.ended.extend(ended);
        targets
    }
}

/// Whether the last value of a transition is not the one that the rules give. The
/// value of `display` also counts as the one that was set, and what goes to `none`
/// ends with a transform, filter or shadow that does nothing.
fn leaves_a_trace(effect: &Transition) -> bool {
    use LonghandId::{
        BackdropFilter, BoxShadow, Display, Filter, Rotate, Scale, Transform, Translate,
    };
    matches!(
        effect.property_animation.property_id(),
        PropertyDeclarationId::Longhand(
            Display | Transform | Translate | Rotate | Scale | Filter | BackdropFilter | BoxShadow
        )
    )
}

type Emit<'a> = dyn FnMut(f64, vellium_types::engine::AnimationEventType, String, f64) + 'a;

fn transition_events(effect: &mut Transition, now: f64, finish: bool, emit: &mut Emit<'_>) {
    if effect.state == AnimationState::Finished
        || effect.script_timing.is_some() && effect.state != AnimationState::Canceled
    {
        return;
    }
    let name = effect.property_animation.property_id().to_css_string();
    let duration = effect.property_animation.duration;
    let initial = (-effect.delay).clamp(0.0, duration);
    if effect.state == AnimationState::Canceled {
        if !effect.is_new {
            emit(
                now,
                TransitionCancel,
                name,
                (now - effect.start_time).clamp(0.0, duration),
            );
        }
        return;
    }
    if effect.is_new {
        effect.is_new = false;
        emit(
            effect.start_time - effect.delay,
            TransitionRun,
            name.clone(),
            initial,
        );
    }
    if effect.state == AnimationState::Pending && now >= effect.start_time {
        effect.state = AnimationState::Running;
        emit(
            effect.start_time.max(effect.start_time - effect.delay),
            TransitionStart,
            name.clone(),
            initial,
        );
    }
    if finish && effect.state == AnimationState::Running && effect.has_ended(now) {
        effect.state = AnimationState::Finished;
        emit(
            (effect.start_time + duration).max(effect.start_time - effect.delay),
            TransitionEnd,
            name,
            duration,
        );
    }
}

/// The current iteration of a CSS animation and its iteration count.
pub fn iteration(effect: &Animation) -> (f64, f64) {
    match effect.iteration_state {
        KeyframesIterationState::Finite(current, count) => (current, count),
        KeyframesIterationState::Infinite(current) => (current, f64::INFINITY),
    }
}

fn animation_events(effect: &mut Animation, now: f64, finish: bool, emit: &mut Emit<'_>) {
    // Script tells what happens to one that goes by a timeline.
    let steered = effect.by_timeline
        || effect.script_timing.is_some() && effect.state != AnimationState::Canceled;
    if effect.state == AnimationState::Finished || effect.script.is_some() || steered {
        return;
    }
    let (current, count) = iteration(effect);
    let origin = effect.started_at - current * effect.duration;
    let active_time = (now - origin).max(0.0).min(count * effect.duration);
    if effect.state == AnimationState::Canceled {
        // One that was over has had its last event.
        if !effect.ended {
            emit(now, AnimationCancel, effect.name.to_string(), active_time);
        }
        return;
    }
    if effect.state == AnimationState::Pending && now >= effect.started_at {
        effect.state = AnimationState::Running;
    }
    if effect.is_new
        && (effect.state == AnimationState::Running
            || matches!(effect.state, AnimationState::Paused(progress) if progress >= 0.0))
    {
        effect.is_new = false;
        emit(
            origin.max(origin - effect.delay),
            AnimationStart,
            effect.name.to_string(),
            (-effect.delay).max(0.0).min(count * effect.duration),
        );
    }
    if effect.state != AnimationState::Running {
        return;
    }
    let next = ((now - origin) / effect.duration)
        .floor()
        .min((count.ceil() - 1.0).max(0.0));
    if next > current {
        effect.started_at = origin + next * effect.duration;
        effect.iteration_state = if count.is_infinite() {
            KeyframesIterationState::Infinite(next)
        } else {
            KeyframesIterationState::Finite(next, count)
        };
        let reverse = match effect.direction {
            AnimationDirection::Normal => false,
            AnimationDirection::Reverse => true,
            AnimationDirection::Alternate => next % 2.0 == 1.0,
            AnimationDirection::AlternateReverse => next % 2.0 == 0.0,
        };
        effect.current_direction = if reverse {
            AnimationDirection::Reverse
        } else {
            AnimationDirection::Normal
        };
        if now < origin + count * effect.duration {
            let elapsed = (current + 1.0) * effect.duration;
            emit(
                origin + elapsed,
                AnimationIteration,
                effect.name.to_string(),
                elapsed,
            );
        }
    }
    if finish && effect.has_ended(now) {
        let duration = count * effect.duration;
        let forwards = matches!(
            effect.fill_mode,
            AnimationFillMode::Forwards | AnimationFillMode::Both
        );
        effect.ended = true;
        effect.state = if forwards {
            AnimationState::Paused(effect.current_iteration_end_progress())
        } else {
            AnimationState::Finished
        };
        emit(
            (origin + duration).max(origin - effect.delay),
            AnimationEnd,
            effect.name.to_string(),
            duration,
        );
    }
}
