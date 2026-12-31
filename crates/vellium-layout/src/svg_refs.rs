// SPDX-License-Identifier: MIT
//! The elements that boxes draw with by their ids, from anywhere on the page: a
//! change in one of them paints those boxes again.

use rustc_hash::{FxHashMap, FxHashSet};
use vellium_mirror::{Document, LayoutChanges};
use vellium_types::NodeId;

use crate::svg::Reference;

#[derive(Debug, Default)]
pub(crate) struct References {
    /// By the element of the box.
    of: FxHashMap<NodeId, Vec<Reference>>,
    /// The other way around, until one of them is new.
    index: Option<Index>,
    /// The count of changes to the style sheets that the boxes were painted by.
    sheets: u64,
}

#[derive(Debug, Default)]
struct Index {
    users: FxHashMap<NodeId, Vec<NodeId>>,
    /// The elements around those that are referred to, whose own styles can show
    /// or hide them, or change them where nothing is displayed.
    around: FxHashMap<NodeId, Vec<NodeId>>,
    /// Those of them that a filter is in which is not displayed. No restyle tells
    /// of what their attributes do to it.
    around_hidden: FxHashMap<NodeId, Vec<NodeId>>,
    /// By id, whatever has it.
    named: FxHashMap<String, Vec<NodeId>>,
}

impl References {
    /// Notes all that a box refers to.
    pub fn set(&mut self, owner: NodeId, references: Vec<Reference>) {
        let changed = if references.is_empty() {
            self.of.remove(&owner).is_some()
        } else {
            let old = self.of.get(&owner);
            let changed = old != Some(&references);
            self.of.insert(owner, references);
            changed
        };
        if changed {
            self.index = None;
        }
    }

    /// The elements of the boxes that may draw something else after these changes,
    /// by style sheets that changed as often as `sheets` says.
    pub fn affected(
        &mut self,
        document: &Document,
        sheets: u64,
        changes: &LayoutChanges,
    ) -> FxHashSet<NodeId> {
        let mut found = FxHashSet::default();
        let same_sheets = std::mem::replace(&mut self.sheets, sheets) == sheets;
        if self.of.is_empty() {
            return found;
        }
        self.of.retain(|&owner, _| document.contains(owner));
        if !same_sheets {
            return self.of.keys().copied().collect();
        }
        let of = &self.of;
        let index = self.index.get_or_insert_with(|| Index::new(document, of));
        let styled = changes.styles.iter().chain(&changes.unseen);
        let nodes = (changes.content.iter())
            .chain(changes.children.keys())
            .chain(styled.clone());
        let mut seen = FxHashSet::default();
        for &node in nodes {
            // Most changes are in elements next to each other.
            let around = std::iter::successors(Some(node), |&id| document.parent(id));
            for id in around.take_while(|&id| seen.insert(id)) {
                found.extend(index.users.get(&id).into_iter().flatten());
                if of.contains_key(&id) {
                    found.insert(id);
                }
            }
        }
        for id in styled {
            found.extend(index.around.get(id).into_iter().flatten());
        }
        // Other elements can have the ids by now.
        let mut names = FxHashSet::default();
        let mut inserted: Vec<NodeId> = Vec::new();
        let mut removed = false;
        for change in changes.children.values() {
            inserted.extend(&change.inserted);
            removed |= !change.removed.is_empty();
        }
        while let Some(id) = inserted.pop() {
            names.extend(document.attribute_str(id, "id"));
            inserted.extend(document.children(id).unwrap_or_default());
        }
        for &id in &changes.attributes {
            found.extend(index.around_hidden.get(&id).into_iter().flatten());
            names.extend(document.attribute_str(id, "id"));
            found.extend(index.users.get(&id).into_iter().flatten());
        }
        for name in names {
            found.extend(index.named.get(name).into_iter().flatten());
        }
        if removed {
            for (target, users) in &index.users {
                if !document.is_connected(*target) {
                    found.extend(users);
                }
            }
        }
        found
    }
}

impl Index {
    fn new(document: &Document, of: &FxHashMap<NodeId, Vec<Reference>>) -> Self {
        let mut index = Self::default();
        for (&owner, references) in of {
            for reference in references {
                let named = index.named.entry(reference.id.clone()).or_default();
                named.push(owner);
                let Some(target) = reference.target else {
                    continue;
                };
                index.users.entry(target).or_default().push(owner);
                let is_hidden = document.svg_element(target) == Some("filter")
                    && document.computed_style(target).is_none();
                let mut around = document.parent(target);
                while let Some(id) = around {
                    let add = |all: &mut FxHashMap<_, Vec<_>>| {
                        let users = all.entry(id).or_default();
                        if users.last() != Some(&owner) {
                            users.push(owner);
                        }
                    };
                    add(&mut index.around);
                    if is_hidden {
                        add(&mut index.around_hidden);
                    }
                    around = document.parent(id);
                }
            }
        }
        index
    }
}
