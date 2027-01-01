// SPDX-License-Identifier: MIT
//! Node storage by slot number. Layout and style look nodes up constantly,
//! and a slot is an index, so no search is needed. Pages keep a document
//! that uses a few high slots small.

const PAGE: usize = 256;

#[derive(Debug)]
pub(crate) struct Arena<T> {
    pages: Vec<Option<Box<[Option<T>]>>>,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self { pages: Vec::new() }
    }
}

impl<T> Arena<T> {
    pub fn get(&self, slot: &u32) -> Option<&T> {
        let index = *slot as usize;
        self.pages.get(index / PAGE)?.as_ref()?[index % PAGE].as_ref()
    }

    pub fn get_mut(&mut self, slot: &u32) -> Option<&mut T> {
        let index = *slot as usize;
        self.pages.get_mut(index / PAGE)?.as_mut()?[index % PAGE].as_mut()
    }

    /// Returns what was there.
    pub fn insert(&mut self, slot: u32, value: T) -> Option<T> {
        let index = slot as usize;
        if self.pages.len() <= index / PAGE {
            self.pages.resize_with(index / PAGE + 1, || None);
        }
        let page = self.pages[index / PAGE]
            .get_or_insert_with(|| std::iter::repeat_with(|| None).take(PAGE).collect());
        page[index % PAGE].replace(value)
    }

    /// How many values there is room for, which is close to how many there are.
    pub fn capacity(&self) -> usize {
        self.pages.iter().flatten().count() * PAGE
    }

    /// The values in slot order.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.pages
            .iter()
            .flatten()
            .flat_map(|page| page.iter().flatten())
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.pages
            .iter_mut()
            .flatten()
            .flat_map(|page| page.iter_mut().flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::Arena;

    #[test]
    fn keeps_values_by_slot_across_pages() {
        let mut arena = Arena::default();
        for slot in [1, 70_000, 255, 256] {
            arena.insert(slot, slot);
        }
        *arena.get_mut(&256).unwrap() += 1;
        assert_eq!(
            arena.values().copied().collect::<Vec<_>>(),
            [1, 255, 257, 70_000]
        );
        assert_eq!(arena.get(&2), None);
        assert_eq!(arena.get(&1_000_000), None);
    }
}
