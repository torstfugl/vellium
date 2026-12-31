/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The structure that contains the custom properties of a given element.

use crate::custom_properties::Name;
use crate::properties_and_values::value::ComputedValue as ComputedRegisteredValue;
use crate::selector_map::PrecomputedHasher;
use indexmap::IndexMap;
use servo_arc::Arc;
use std::hash::BuildHasherDefault;
use std::sync::LazyLock;

/// A map for a set of custom properties, which implements copy-on-write behavior on insertion with
/// cheap copying.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomPropertiesMap(Arc<Inner>);

impl Default for CustomPropertiesMap {
    fn default() -> Self {
        Self(EMPTY.clone())
    }
}

/// We use None in the value to represent a removed entry.
pub type OwnMap =
    IndexMap<Name, Option<ComputedRegisteredValue>, BuildHasherDefault<PrecomputedHasher>>;

static EMPTY: LazyLock<Arc<Inner>> = LazyLock::new(|| {
    Arc::new_leaked(Inner {
        own_properties: Default::default(),
        parent: None,
        len: 0,
        ancestor_count: 0,
    })
});

#[derive(Debug, Clone)]
struct Inner {
    own_properties: OwnMap,
    parent: Option<Arc<Inner>>,
    /// The number of custom properties we store. Note that this is different from the sum of our
    /// own and our parent's length, since we might store duplicate entries.
    len: usize,
    /// The number of ancestors we have.
    ancestor_count: u8,
}

/// A not-too-large, not too small ancestor limit, to prevent creating too-big chains.
const ANCESTOR_COUNT_LIMIT: usize = 4;

/// An iterator over the custom properties.
pub struct Iter<'a> {
    current: &'a Inner,
    current_iter: indexmap::map::Iter<'a, Name, Option<ComputedRegisteredValue>>,
    descendants: smallvec::SmallVec<[&'a Inner; ANCESTOR_COUNT_LIMIT]>,
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Name, &'a Option<ComputedRegisteredValue>);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (name, value) = match self.current_iter.next() {
                Some(v) => v,
                None => {
                    let parent = self.current.parent.as_deref()?;
                    self.descendants.push(self.current);
                    self.current = parent;
                    self.current_iter = parent.own_properties.iter();
                    continue;
                },
            };
            // If the property is overridden by a descendant we've already visited it.
            for descendant in &self.descendants {
                if descendant.own_properties.contains_key(name) {
                    continue;
                }
            }
            return Some((name, value));
        }
    }
}

#[inline]
fn can_deduplicate_values(
    a: Option<&ComputedRegisteredValue>,
    b: Option<&ComputedRegisteredValue>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            // TODO(emilio): Seems we should compare `url_data` as well? It doesn't seem to matter
            // much in practice since url values would be already-computed against the right base
            // URI here, I think...
            a == b && a.attr_tainted == b.attr_tainted
        },
        (None, None) => true,
        _ => false,
    }
}

impl PartialEq for Inner {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        }
        // NOTE(emilio): In order to speed up custom property comparison when tons of custom
        // properties are involved, we return false in some cases where the ordering might be
        // different, but the computed values end up being the same.
        //
        // This is a performance trade-off, on the assumption that if the ordering is different,
        // there's likely a different value as well, but might over-invalidate.
        //
        // Doing the slow thing (checking all the keys) shows up a lot in profiles, see bug 1926423.
        //
        // Note that self.own_properties != other.own_properties is not the same, as by default
        // IndexMap comparison is not order-aware.
        //
        // Note also that for this comparison we do care about e.g. attribute-tainting being
        // different.
        {
            let own = self.own_properties.as_slice();
            let other = other.own_properties.as_slice();
            if own.len() != other.len() {
                return false;
            }
            for ((own_k, own_v), (other_k, other_v)) in own.iter().zip(other.iter()) {
                if own_k != other_k || !can_deduplicate_values(own_v.as_ref(), other_v.as_ref()) {
                    return false;
                }
            }
        }
        self.parent == other.parent
    }
}

impl Inner {
    fn iter(&self) -> Iter<'_> {
        Iter {
            current: self,
            current_iter: self.own_properties.iter(),
            descendants: Default::default(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn len(&self) -> usize {
        self.len
    }

    fn get(&self, name: &Name) -> Option<&ComputedRegisteredValue> {
        if let Some(p) = self.own_properties.get(name) {
            return p.as_ref();
        }
        self.parent.as_ref()?.get(name)
    }

    fn insert(&mut self, name: &Name, value: Option<ComputedRegisteredValue>) {
        let new = self.own_properties.insert(name.clone(), value).is_none();
        if new && self.parent.as_ref().is_none_or(|p| p.get(name).is_none()) {
            self.len += 1;
        }
    }

    /// Whether we should expand the chain, or just copy-on-write.
    fn should_expand_chain(&self) -> bool {
        const SMALL_THRESHOLD: usize = 8;
        if self.own_properties.len() <= SMALL_THRESHOLD {
            return false; // Just copy, to avoid very long chains.
        }
        self.ancestor_count < ANCESTOR_COUNT_LIMIT as u8
    }
}

impl CustomPropertiesMap {
    /// Returns whether the map has no properties in it.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether both are the same map, not only maps with the same properties.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Where the map is, which tells it from others while it is kept.
    pub fn address(&self) -> usize {
        self.0.heap_ptr().addr()
    }

    /// The first property that the map itself holds, if it holds only a few.
    pub fn first_own_name(&self) -> Option<&Name> {
        const FEW: usize = 32;
        let own = &self.0.own_properties;
        Some(own.get_index(0).filter(|_| own.len() <= FEW)?.0)
    }

    /// Whether both add the same to the same map, as far as anything can tell.
    pub fn is_same_addition(&self, other: &Self) -> bool {
        let same_parent = match (&self.0.parent, &other.0.parent) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        let [own, other] = [self, other].map(|map| map.0.own_properties.as_slice());
        same_parent
            && own.len() == other.len()
            && own.iter().zip(other).all(|((name, own), (other_name, other))| {
                name == other_name
                    && can_deduplicate_values(own.as_ref(), other.as_ref())
                    && own.as_ref().map(|value| value.url_data())
                        == other.as_ref().map(|value| value.url_data())
            })
    }

    /// Whether these properties have the same values in both. One that waits for
    /// others to be substituted has none yet.
    pub fn has_same(&self, names: &[Name], other: &Self) -> bool {
        let [own, others] = [&*self.0, &*other.0];
        // Mostly one adds a few to the other, or both do to the same one.
        let [parent, other_parent] = [own, others].map(|map| map.parent.as_deref());
        let is = |a: Option<&Inner>, b: &Inner| a.is_some_and(|a| std::ptr::eq(a, b));
        let [near, other_near] = if parent.is_some_and(|parent| is(other_parent, parent)) {
            [Some(own), Some(others)]
        } else if is(parent, others) {
            [Some(own), None]
        } else if is(other_parent, own) {
            [None, Some(others)]
        } else {
            return names.iter().all(|name| Self::is_same(self.get(name), other.get(name)));
        };
        names.iter().all(|name| {
            let holds = |map: Option<&Inner>| {
                map.is_some_and(|map| map.own_properties.contains_key(name))
            };
            !holds(near) && !holds(other_near)
                || Self::is_same(self.get(name), other.get(name))
        })
    }

    fn is_same(own: Option<&ComputedRegisteredValue>, other: Option<&ComputedRegisteredValue>) -> bool {
        let waits = own
            .and_then(|value| value.as_universal())
            .is_some_and(|value| value.has_references());
        !waits
            && can_deduplicate_values(own, other)
            && own.map(|value| value.url_data()) == other.map(|value| value.url_data())
    }

    /// Whether both have the same properties, in whatever order and maps they are.
    #[cfg(debug_assertions)]
    pub fn has_same_values(&self, other: &Self) -> bool {
        let mut names = self.iter().chain(other.iter()).map(|(name, _)| name);
        names.all(|name| can_deduplicate_values(self.get(name), other.get(name)))
    }

    /// Returns the amount of different properties in the map.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns the property name and value at a given index.
    pub fn get_index(&self, index: usize) -> Option<(&Name, &Option<ComputedRegisteredValue>)> {
        if index >= self.len() {
            return None;
        }
        // FIXME: This is O(n) which is a bit unfortunate.
        self.0.iter().nth(index)
    }

    /// Returns a given property value by name.
    pub fn get(&self, name: &Name) -> Option<&ComputedRegisteredValue> {
        self.0.get(name)
    }

    fn do_insert(&mut self, name: &Name, value: Option<ComputedRegisteredValue>) {
        if let Some(inner) = Arc::get_mut(&mut self.0) {
            return inner.insert(name, value);
        }
        if self.get(name) == value.as_ref() {
            return;
        }
        if !self.0.should_expand_chain() {
            return Arc::make_mut(&mut self.0).insert(name, value);
        }
        let len = self.0.len;
        let ancestor_count = self.0.ancestor_count + 1;
        let mut new_inner = Inner {
            own_properties: Default::default(),
            // FIXME: Would be nice to avoid this clone.
            parent: Some(self.0.clone()),
            len,
            ancestor_count,
        };
        new_inner.insert(name, value);
        self.0 = Arc::new(new_inner);
    }

    /// Inserts an element in the map.
    pub fn insert(&mut self, name: &Name, value: ComputedRegisteredValue) {
        self.do_insert(name, Some(value))
    }

    /// Removes an element from the map.
    pub fn remove(&mut self, name: &Name) {
        self.do_insert(name, None)
    }

    /// Shrinks the map as much as possible.
    pub fn shrink_to_fit(&mut self) {
        if let Some(inner) = Arc::get_mut(&mut self.0) {
            inner.own_properties.shrink_to_fit()
        }
    }

    /// Return iterator to go through all properties.
    pub fn iter(&self) -> Iter<'_> {
        self.0.iter()
    }
}
