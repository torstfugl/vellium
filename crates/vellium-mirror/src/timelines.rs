// SPDX-License-Identifier: MIT

//! Finds the timelines that styles name in `animation-timeline`.

use std::cell::{Cell, RefCell};

use rustc_hash::FxHashSet;
use style::{
    Atom,
    animation::{Animation, AnimationState},
    properties::{ComputedValues, style_structs::UI},
    selector_parser::PseudoElement,
    values::{
        computed::{AnimationTimeline, ScrollAxis, ViewTimelineInset},
        specified::animation::Scroller,
    },
};
use vellium_types::NodeId;

use crate::Document;

#[derive(Debug, Default)]
pub(crate) struct Timelines {
    /// The elements whose styles name timelines.
    named: RefCell<FxHashSet<NodeId>>,
    /// Whether any style had to do with timelines so far.
    met: Cell<bool>,
    /// Whether a name came, went or changed since script asked.
    renamed: Cell<bool>,
    /// Whether any animation goes by another timeline than the clock.
    pub used: bool,
    /// Whether the style changed any of these since script asked.
    pub has_changed: bool,
    /// Those that the style took away since then.
    pub gone: Vec<(NodeId, Option<PseudoElement>, Atom)>,
}

impl Timelines {
    pub fn note_names(&self, id: NodeId, old: &UI, new: &UI) {
        // Most pages have no timelines. To read the old style of each element
        // as well would take longer.
        if !self.met.get() {
            if !names_timelines(new) && !takes_timelines(new) {
                return;
            }
            self.met.set(true);
        }
        let [had, has] = [old, new].map(names_timelines);
        if had != has {
            let mut named = self.named.borrow_mut();
            if has {
                named.insert(id);
            } else {
                named.remove(&id);
            }
        }
        if (had || has || takes_timelines(old) || takes_timelines(new)) && old != new {
            self.renamed.set(true);
        }
    }

    /// An element got a box or lost it, without which it has no timelines.
    pub fn note_shown(&self, id: NodeId) {
        if self.named.borrow().contains(&id) {
            self.renamed.set(true);
        }
    }

    /// Elements moved to another place, with the names that they have.
    pub fn note_moves(&self) {
        if !self.named.borrow().is_empty() {
            self.renamed.set(true);
        }
    }

    pub fn forget(&self, id: NodeId) {
        if self.named.borrow_mut().remove(&id) {
            self.renamed.set(true);
        }
    }
}

/// What an animation of a style goes by.
#[derive(Clone, Debug)]
pub enum Timeline {
    Clock,
    /// None, so that the animation is not applied.
    Missing,
    /// A name that `timeline-scope` declares and not exactly one timeline has.
    Waiting,
    Scroll {
        element: NodeId,
        scroller: Scroller,
        axis: ScrollAxis,
    },
    View {
        subject: NodeId,
        /// Whether the subject is the pseudo-element that is animated.
        of_pseudo: bool,
        axis: ScrollAxis,
        inset: ViewTimelineInset,
    },
}

/// An animation of a style that goes by a timeline, or did before.
#[derive(Debug)]
pub struct TimelineAnimation<'a> {
    pub target: NodeId,
    pub pseudo: Option<PseudoElement>,
    pub animation: &'a Animation,
    /// The place of its name in the style.
    pub index: usize,
    pub css: &'a ComputedValues,
    pub timeline: Timeline,
}

impl Document {
    /// Whether any animation goes by another timeline than the clock.
    pub fn uses_timelines(&self) -> bool {
        self.motion.timelines.used
    }

    /// Whether script has to look at the animations with timelines again.
    pub fn has_changed_timelines(&self) -> bool {
        let timelines = &self.motion.timelines;
        timelines.has_changed
            || !timelines.gone.is_empty()
            || timelines.used && timelines.renamed.get()
    }

    /// Calls `visit` for each animation that can have another timeline or
    /// timing since the last time, and returns those that are gone.
    pub fn take_changed_timelines(
        &mut self,
        mut visit: impl FnMut(TimelineAnimation<'_>),
    ) -> Vec<(NodeId, Option<PseudoElement>, Atom)> {
        let renamed = self.motion.timelines.renamed.take();
        self.motion.timelines.has_changed = false;
        let gone = std::mem::take(&mut self.motion.timelines.gone);
        if !self.motion.timelines.used {
            return gone;
        }
        let owners = self.motion.owners.borrow();
        for (key, set) in &mut *self.motion.sets.sets.write() {
            let Some(&target) = owners.get(&key.node.0) else {
                continue;
            };
            let is_asked_for = |animation: &&mut Animation| {
                animation.by_timeline
                    && (animation.is_changed || renamed && animation.names_timeline())
                    && animation.state != AnimationState::Canceled
            };
            for animation in set.animations.iter_mut().filter(is_asked_for) {
                animation.is_changed = false;
                let pseudo = key.pseudo_element;
                let css = match pseudo {
                    Some(pseudo) => self.pseudo_style(target, pseudo),
                    None => self.computed_style(target),
                };
                let Some(css) = css else {
                    continue;
                };
                let index = css
                    .get_ui()
                    .animation_name_iter()
                    .position(|name| name.as_atom() == Some(&animation.name));
                let Some(index) = index else {
                    continue;
                };
                let timeline = self.timeline(target, pseudo, &css, index);
                visit(TimelineAnimation {
                    target,
                    pseudo,
                    animation,
                    index,
                    css: &css,
                    timeline,
                });
            }
        }
        drop(owners);
        gone
    }

    fn timeline(
        &self,
        target: NodeId,
        pseudo: Option<PseudoElement>,
        css: &ComputedValues,
        index: usize,
    ) -> Timeline {
        match css.get_ui().animation_timeline_mod(index) {
            AnimationTimeline::Auto => Timeline::Clock,
            AnimationTimeline::Timeline(name) if name.value.is_none() => Timeline::Missing,
            AnimationTimeline::Timeline(name) => self.named_timeline(target, name.value.name()),
            AnimationTimeline::Scroll(scroll) => Timeline::Scroll {
                element: target,
                scroller: scroll.scroller,
                axis: scroll.axis,
            },
            AnimationTimeline::View(view) => Timeline::View {
                subject: target,
                of_pseudo: pseudo.is_some(),
                axis: view.axis,
                inset: view.inset,
            },
        }
    }

    /// The timeline of an element or the closest one around it that has the
    /// name or takes it in from what it contains.
    fn named_timeline(&self, from: NodeId, name: &Atom) -> Timeline {
        for id in std::iter::successors(Some(from), |&id| self.flat_parent(id)) {
            let Some(css) = self.computed_style(id) else {
                continue;
            };
            if let Some(own) = own_timeline(id, &css, name) {
                return own;
            }
            if css.get_ui().timeline_scope.value.contains(name) {
                return self.scoped_timeline(id, name).unwrap_or(Timeline::Waiting);
            }
        }
        Timeline::Missing
    }

    /// The one timeline below `scope` with a name that no other scope takes.
    fn scoped_timeline(&self, scope: NodeId, name: &Atom) -> Option<Timeline> {
        let mut found = None;
        for &id in &*self.motion.timelines.named.borrow() {
            let own = self
                .computed_style(id)
                .and_then(|css| own_timeline(id, &css, name));
            let Some(own) = own else {
                continue;
            };
            let takes_name = |id: &NodeId| {
                self.computed_style(*id)
                    .is_some_and(|css| css.get_ui().timeline_scope.value.contains(name))
            };
            let holder = std::iter::successors(Some(id), |&id| self.flat_parent(id))
                .find(|id| takes_name(id));
            if holder != Some(scope) {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(own);
        }
        found
    }
}

/// Whether a style gives its element timelines that others can go by.
fn names_timelines(ui: &UI) -> bool {
    ui.specifies_scroll_timelines() || ui.specifies_view_timelines()
}

/// Whether a style makes the timelines of some names known around the element.
fn takes_timelines(ui: &UI) -> bool {
    !ui.timeline_scope.value.is_none()
}

fn own_timeline(id: NodeId, css: &ComputedValues, name: &Atom) -> Option<Timeline> {
    if css.get_display().is_none() {
        return None;
    }
    let ui = css.get_ui();
    // The last of a name counts, and scrolling comes before a view.
    let scroll = (0..ui.scroll_timeline_name_count())
        .rfind(|&index| ui.scroll_timeline_name_at(index).value.name() == name);
    if let Some(index) = scroll {
        return Some(Timeline::Scroll {
            element: id,
            scroller: Scroller::SelfElement,
            axis: ui.scroll_timeline_axis_mod(index),
        });
    }
    let view = (0..ui.view_timeline_name_count())
        .rfind(|&index| ui.view_timeline_name_at(index).value.name() == name)?;
    Some(Timeline::View {
        subject: id,
        of_pseudo: false,
        axis: ui.view_timeline_axis_mod(view),
        inset: ui.view_timeline_inset_mod(view),
    })
}
