// SPDX-License-Identifier: MIT
//! Tables by numbers that are handed out one after the other. Neighbours are
//! next to each other in memory, which makes going through many of them much
//! cheaper than in a hash table.
use rustc_hash::FxHashMap;

const PAGE: u64 = 64;

fn split(id: u64) -> (u64, usize) {
    (id / PAGE, (id % PAGE) as usize)
}

#[derive(Clone, Debug)]
struct Page<T> {
    slots: [Option<T>; PAGE as usize],
    used: usize,
}

/// Values by id.
#[derive(Clone, Debug)]
pub struct Pages<T> {
    pages: FxHashMap<u64, Box<Page<T>>>,
    len: usize,
}

impl<T> Default for Pages<T> {
    fn default() -> Self {
        Self {
            pages: FxHashMap::default(),
            len: 0,
        }
    }
}

impl<T> Pages<T> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[cfg(test)]
    pub(crate) fn pages(&self) -> usize {
        self.pages.len()
    }

    pub fn get(&self, id: u64) -> Option<&T> {
        let (page, slot) = split(id);
        self.pages.get(&page)?.slots[slot].as_ref()
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut T> {
        let (page, slot) = split(id);
        self.pages.get_mut(&page)?.slots[slot].as_mut()
    }

    pub fn insert(&mut self, id: u64, value: T) -> Option<T> {
        let (page, slot) = split(id);
        let page = self.pages.entry(page).or_insert_with(|| {
            Box::new(Page {
                slots: [const { None }; PAGE as usize],
                used: 0,
            })
        });
        let old = page.slots[slot].replace(value);
        if old.is_none() {
            page.used += 1;
            self.len += 1;
        }
        old
    }

    pub fn remove(&mut self, id: u64) -> Option<T> {
        let (number, slot) = split(id);
        let page = self.pages.get_mut(&number)?;
        let old = page.slots[slot].take()?;
        page.used -= 1;
        self.len -= 1;
        if page.used == 0 {
            self.pages.remove(&number);
        }
        Some(old)
    }

    /// The values in the order of their ids.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &T)> {
        let mut pages: Vec<_> = self.pages.iter().collect();
        pages.sort_unstable_by_key(|&(&number, _)| number);
        pages.into_iter().flat_map(|(number, page)| {
            let slots = page.slots.iter().enumerate();
            slots.filter_map(move |(slot, value)| {
                Some((number * PAGE + slot as u64, value.as_ref()?))
            })
        })
    }
}

/// A set of ids.
#[derive(Clone, Debug, Default)]
pub struct IdSet {
    pages: FxHashMap<u64, u64>,
    len: usize,
}

impl IdSet {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn contains(&self, id: u64) -> bool {
        let (page, slot) = split(id);
        self.pages
            .get(&page)
            .is_some_and(|bits| bits & (1 << slot) != 0)
    }

    /// Returns whether the id is new.
    pub fn insert(&mut self, id: u64) -> bool {
        let (page, slot) = split(id);
        let bits = self.pages.entry(page).or_default();
        let new = *bits & (1 << slot) == 0;
        *bits |= 1 << slot;
        self.len += usize::from(new);
        new
    }

    /// Returns whether the id was there.
    pub fn remove(&mut self, id: u64) -> bool {
        let (page, slot) = split(id);
        let Some(bits) = self.pages.get_mut(&page) else {
            return false;
        };
        let known = *bits & (1 << slot) != 0;
        *bits &= !(1 << slot);
        if *bits == 0 {
            self.pages.remove(&page);
        }
        self.len -= usize::from(known);
        known
    }

    /// The ids in their order.
    pub fn iter(&self) -> impl Iterator<Item = u64> + use<> {
        let mut pages: Vec<_> = self
            .pages
            .iter()
            .map(|(&page, &bits)| (page, bits))
            .collect();
        pages.sort_unstable();
        pages.into_iter().flat_map(|(page, bits)| {
            (0..PAGE)
                .filter(move |slot| bits & (1 << slot) != 0)
                .map(move |slot| page * PAGE + slot)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn tables_hold_what_ordered_ones_do() {
        let mut state = 1u64;
        let mut next = move |below: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % below
        };
        let (mut pages, mut map) = (Pages::default(), BTreeMap::new());
        let (mut ids, mut set) = (IdSet::default(), BTreeSet::new());
        for step in 0..20_000 {
            // Some near each other, some far out, up to the last there is.
            let id = match next(8) {
                0 => u64::MAX - next(100),
                1 => next(1 << 31) << 20,
                _ => next(500),
            };
            if next(5) < 3 {
                assert_eq!(pages.insert(id, step), map.insert(id, step));
                assert_eq!(ids.insert(id), set.insert(id));
            } else {
                assert_eq!(pages.remove(id), map.remove(&id));
                assert_eq!(ids.remove(id), set.remove(&id));
            }
            let id = next(500);
            assert_eq!(pages.get(id), map.get(&id));
            assert_eq!(pages.get_mut(id), map.get_mut(&id));
            assert_eq!(ids.contains(id), set.contains(&id));
            assert_eq!((pages.len(), ids.len()), (map.len(), set.len()));
        }
        assert!(pages.iter().eq(map.iter().map(|(&id, value)| (id, value))));
        assert!(ids.iter().eq(set.iter().copied()));
        for id in set {
            assert!(pages.remove(id).is_some() && ids.remove(id));
        }
        assert!(pages.is_empty() && pages.pages.is_empty());
        assert!(ids.is_empty() && ids.pages.is_empty());
    }
}
