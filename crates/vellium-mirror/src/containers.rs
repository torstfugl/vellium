// SPDX-License-Identifier: MIT
//! Size containers. Layout decides their sizes, and the styles inside them
//! depend on those.
//!
//! A new container keeps its children for a later traversal, when layout knows
//! its size. After each layout the document compares the sizes with those that
//! the styles went by, and marks only the elements that a change can reach.

use std::cell::{Cell, RefCell};

use app_units::{AU_PER_PX, Au};
use rustc_hash::{FxHashMap, FxHashSet};
use style::{
    animation::{AnimationSetKey, ElementAnimationSet},
    computed_value_flags::ComputedValueFlags,
    data::ElementStyles,
    dom::OpaqueNode,
    properties::ComputedValues,
    selector_parser::PseudoElement,
};
use vellium_types::NodeId;

use crate::{Document, motion::Motion};

/// The size of a container's content box, on the axes that it answers for.
pub type ContainerSize = euclid::default::Size2D<Option<Au>>;

/// The size from what layout measured. It is rounded down, or parts that fill
/// the container would come out too wide. Sums in single precision can be a bit
/// under a whole pixel.
pub fn container_size(width: f32, height: Option<f32>) -> ContainerSize {
    let units = |px: f32| Au(((px.max(0.0) + 1.0 / 256.0) * AU_PER_PX as f32) as i32);
    ContainerSize::new(Some(units(width)), height.map(units))
}

pub(crate) const UNITS: ComputedValueFlags = ComputedValueFlags::USES_CONTAINER_UNITS;
pub(crate) const QUERIES: ComputedValueFlags = ComputedValueFlags::DEPENDS_ON_CONTAINER_SIZE_QUERY;

/// Stands for an element that has an animation.
pub(crate) const ANIMATED: ComputedValueFlags = ComputedValueFlags::empty();

#[derive(Debug, Default)]
pub(crate) struct Containers {
    /// Whether a layout follows that tells the sizes.
    pub measured: bool,
    /// The sizes that the styles in the containers went by.
    pub sizes: RefCell<FxHashMap<NodeId, ContainerSize>>,
    /// Containers whose children have no styles for their size yet.
    pub postponed: RefCell<FxHashSet<NodeId>>,
    /// Elements in a container that use its size, and in which way.
    dependents: RefCell<FxHashMap<NodeId, ComputedValueFlags>>,
    /// Elements whose animations go by another size of a container from the next
    /// traversal on.
    pub reanimated: RefCell<FxHashSet<NodeId>>,
    /// Set while one update of the document can take several traversals.
    pub update: Option<Update>,
}

/// What the elements in containers had before an update. Of the styles that
/// the traversals of one update give an element only the last one counts, so
/// each starts its transitions and animations from here.
#[derive(Debug, Default)]
pub(crate) struct Update {
    before: RefCell<FxHashMap<NodeId, Before>>,
    /// The element that is styled another time.
    again: Cell<Option<NodeId>>,
    /// The elements that were.
    restarted: RefCell<FxHashSet<NodeId>>,
    /// How many animation events there were before.
    events: usize,
    /// The elements that were taken out of their parent before the update. Their
    /// animations and transitions start anew in each traversal.
    taken_out: FxHashSet<NodeId>,
    /// The sizes that each container had so far.
    sizes: FxHashMap<NodeId, Vec<ContainerSize>>,
    /// Whether one came back to such a size.
    repeats: bool,
}

impl Update {
    /// Notes another size of a container.
    pub fn resized(&mut self, id: NodeId, old: ContainerSize, new: ContainerSize) {
        let sizes = self.sizes.entry(id).or_default();
        self.repeats |= sizes.contains(&new);
        sizes.push(old);
    }

    /// Has the sizes so far not count for whether one comes back.
    pub fn forget_sizes(&mut self) {
        self.sizes.clear();
    }
}

struct Before {
    styles: ElementStyles,
    motion: Vec<(AnimationSetKey, Option<ElementAnimationSet>)>,
}

impl std::fmt::Debug for Before {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Before").finish_non_exhaustive()
    }
}

/// Whether an element is or can be a container that answers for its size.
pub(crate) fn is_container(css: &ComputedValues) -> bool {
    css.flags
        .contains(ComputedValueFlags::SELF_OR_ANCESTOR_HAS_SIZE_CONTAINER_TYPE)
        && css.get_container_type().is_size_container_type()
        && !css.get_display().is_none()
        && !css.get_display().is_contents()
}

fn is_inside(styles: &ElementStyles) -> bool {
    styles.get_primary().is_some_and(|css| {
        css.flags
            .contains(ComputedValueFlags::SELF_OR_ANCESTOR_HAS_SIZE_CONTAINER_TYPE)
    })
}

impl Containers {
    /// Notes what a traversal made of an element. `is_lazy` tells whether layout
    /// asks for pseudo-elements whose rules nothing has matched yet.
    pub fn note(
        &self,
        id: NodeId,
        before: &ElementStyles,
        after: &ElementStyles,
        is_lazy: impl FnOnce() -> bool,
    ) {
        if !is_inside(after) {
            if is_inside(before) {
                self.forget(id);
            }
            return;
        }
        let primary = after.primary();
        if is_container(primary) {
            if !self.postponed.borrow().contains(&id) {
                self.sizes.borrow_mut().entry(id).or_default();
            }
        } else if before.get_primary().is_some_and(|css| is_container(css)) {
            self.sizes.borrow_mut().remove(&id);
            self.postponed.borrow_mut().remove(&id);
        }
        let pseudos = after.pseudos.as_array().iter().flatten();
        let mut flags = pseudos.fold(primary.flags, |flags, css| flags | css.flags);
        flags &= UNITS | QUERIES;
        flags.set(QUERIES, flags.contains(QUERIES) || is_lazy());
        let mut dependents = self.dependents.borrow_mut();
        if !flags.is_empty() {
            dependents.insert(id, flags);
        } else if !dependents.is_empty() {
            dependents.remove(&id);
        }
    }

    /// Forgets an element that has no style any more.
    pub fn forget(&self, id: NodeId) {
        if self.measured {
            self.sizes.borrow_mut().remove(&id);
            self.postponed.borrow_mut().remove(&id);
            self.dependents.borrow_mut().remove(&id);
        }
    }

    /// Keeps what an element in a container had before this update, or takes it
    /// back to that. Returns whether it was styled in this update before.
    pub fn start_again(
        &self,
        id: NodeId,
        address: usize,
        styles: &ElementStyles,
        motion: &Motion,
    ) -> bool {
        let Some(update) = &self.update else {
            return false;
        };
        let keys = || {
            let node = OpaqueNode(address);
            [
                AnimationSetKey::new_for_non_pseudo(node),
                AnimationSetKey::new_for_pseudo(node, PseudoElement::Before),
                AnimationSetKey::new_for_pseudo(node, PseudoElement::After),
            ]
        };
        let mut before = update.before.borrow_mut();
        if let Some(before) = before.get(&id) {
            let mut sets = motion.sets.sets.write();
            for key in keys() {
                sets.remove(&key);
            }
            for (key, set) in &before.motion {
                if let Some(set) = set {
                    sets.insert(key.clone(), copy(set));
                }
            }
            update.again.set(Some(id));
            update.restarted.borrow_mut().insert(id);
            return true;
        }
        let animated = motion.owners.borrow().contains_key(&address);
        let motion = if animated {
            let sets = motion.sets.sets.read();
            keys()
                .into_iter()
                .map(|key| (key.clone(), sets.get(&key).map(copy)))
                .collect()
        } else {
            Vec::new()
        };
        let styles = styles.clone();
        before.insert(id, Before { styles, motion });
        false
    }

    /// The styles before this update of an element that it styles again.
    pub fn before_change(&self, id: NodeId) -> Option<ElementStyles> {
        let update = self.update.as_ref()?;
        if update.again.get() != Some(id) {
            return None;
        }
        Some(update.before.borrow().get(&id)?.styles.clone())
    }

    pub fn note_taken_out(&mut self, nodes: FxHashSet<NodeId>) {
        if let Some(update) = &mut self.update {
            update.taken_out.extend(nodes);
        }
    }

    pub fn taken_out(&self) -> Option<&FxHashSet<NodeId>> {
        Some(&self.update.as_ref()?.taken_out)
    }

    /// Has an element start from what it has now in the rest of this update.
    pub fn go_on(&mut self, id: NodeId) {
        if let Some(update) = &mut self.update {
            update.before.get_mut().remove(&id);
        }
    }

    /// Ends the styling of an element.
    pub fn end_again(&self) {
        if let Some(update) = &self.update {
            update.again.set(None);
        }
    }

    pub fn is_dependent(&self, id: NodeId) -> bool {
        self.dependents.borrow().contains_key(&id)
    }

    /// The elements that use the sizes of containers.
    pub fn dependents(&self) -> Vec<(NodeId, ComputedValueFlags)> {
        let dependents = self.dependents.borrow();
        dependents.iter().map(|(&id, &flags)| (id, flags)).collect()
    }
}

fn copy(set: &ElementAnimationSet) -> ElementAnimationSet {
    ElementAnimationSet {
        animations: set.animations.clone(),
        transitions: set.transitions.clone(),
        dirty: set.dirty,
        hides_element: set.hides_element,
        inherited_from: set.inherited_from.clone(),
    }
}

impl Document {
    /// Notes the events that no traversal of this update led to.
    pub(crate) fn note_earlier_events(&mut self) {
        if let Some(update) = &mut self.containers.update
            && update.before.get_mut().is_empty()
        {
            update.events = self.motion.events.len();
        }
    }

    /// Drops the events of elements that an earlier traversal of this update
    /// started transitions or animations on, and this one did again.
    pub(crate) fn drop_restarted_events(&mut self) {
        let Some(update) = &mut self.containers.update else {
            return;
        };
        let restarted = std::mem::take(update.restarted.get_mut());
        if restarted.is_empty() {
            return;
        }
        let mut index = 0;
        self.motion.events.retain(|(_, event)| {
            index += 1;
            index <= update.events || !restarted.contains(&event.target)
        });
    }

    /// Has the children of new containers wait for [`Self::resize_containers`],
    /// for a document whose layout measures them.
    pub fn measure_containers(&mut self) {
        self.containers.measured = true;
    }

    /// Whether any element is a container with a size to ask for.
    pub fn has_containers(&self) -> bool {
        !self.containers.sizes.borrow().is_empty() || !self.containers.postponed.borrow().is_empty()
    }

    /// Whether the children of a container wait for its size.
    pub fn awaits_containers(&self) -> bool {
        !self.containers.postponed.borrow().is_empty()
    }

    pub fn is_container(&self, id: NodeId) -> bool {
        self.containers.sizes.borrow().contains_key(&id)
    }

    /// The containers whose children wait for a size, and with `all` the others
    /// as well.
    pub fn containers(&self, all: bool) -> Vec<NodeId> {
        let postponed = self.containers.postponed.borrow();
        let sizes = self.containers.sizes.borrow();
        let known = sizes.keys().filter(|_| all);
        postponed.iter().chain(known).copied().collect()
    }

    pub fn container_count(&self) -> usize {
        self.containers.sizes.borrow().len()
    }

    /// Whether a container went back to a size that it had in this update, as when
    /// a scrollbar comes with one answer to a query and goes with the other.
    pub fn containers_repeat(&self) -> bool {
        let update = self.containers.update.as_ref();
        update.is_some_and(|update| update.repeats)
    }

    /// Starts or ends an update of the document that can take several
    /// traversals, one for each time layout finds another size of a container.
    pub fn follow_containers(&mut self, follow: bool) {
        if !follow {
            self.containers.update = None;
        } else if self.containers.update.is_none() {
            self.containers.update = Some(Update::default());
        }
    }
}
