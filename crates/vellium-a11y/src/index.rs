// SPDX-License-Identifier: MIT
//! Which elements the IDs and labels of a document lead to, and which
//! elements read them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use vellium_mirror::Document;
use vellium_types::{NodeId, journal::ElementState};

use crate::names::{labelable, normalize, raw_text};

/// The attributes that name other elements by ID.
const READS: [&str; 7] = [
    "aria-labelledby",
    "aria-describedby",
    "aria-details",
    "aria-controls",
    "aria-activedescendant",
    "aria-owns",
    "for",
];

/// An ID and the root of the tree it is in.
type Key = (NodeId, Box<str>);

/// The elements that an ID names or that read it, by the root of their tree.
#[derive(Debug, Default)]
struct ById(HashMap<NodeId, HashMap<Box<str>, Vec<NodeId>>>);

impl ById {
    fn get(&self, scope: NodeId, id: &str) -> &[NodeId] {
        self.0
            .get(&scope)
            .and_then(|ids| ids.get(id))
            .map_or(&[], Vec::as_slice)
    }

    fn entry(&mut self, (scope, id): Key) -> &mut Vec<NodeId> {
        self.0.entry(scope).or_default().entry(id).or_default()
    }
}

#[derive(Debug, Default)]
pub(crate) struct Index {
    /// The elements with each ID, in tree order.
    ids: ById,
    readers: ById,
    /// The ID of each element that has one.
    named: HashMap<NodeId, Key>,
    /// The labels of each control, in tree order.
    labels: HashMap<NodeId, Vec<NodeId>>,
    /// Every label, with its control.
    controls: HashMap<NodeId, Option<NodeId>>,
    /// The `base` and `title` elements in the document's tree, in its order.
    heads: Vec<NodeId>,
    dialogs: BTreeSet<NodeId>,
}

/// The root of the tree that an element's IDs resolve in.
pub(crate) fn scope(doc: &Document, id: NodeId) -> NodeId {
    doc.containing_shadow_root(id).unwrap_or(doc.root())
}

// Sparse candidates arrive in mirror-ID order. Resolve ambiguities with one
// preorder walk, including each connected shadow tree in its own DOM order.
fn tree_ranks(doc: &Document) -> BTreeMap<NodeId, usize> {
    let mut ranks = BTreeMap::new();
    let mut pending = vec![doc.root()];
    while let Some(id) = pending.pop() {
        ranks.insert(id, ranks.len());
        pending.extend(doc.children(id).unwrap_or_default().iter().rev().copied());
        pending.extend(doc.shadow_root(id));
    }
    ranks
}

impl Index {
    /// Goes through the document, or only through the elements that the
    /// mirror knows can be of interest if `sparse`.
    pub fn of(doc: &Document, sparse: bool, mut visit: impl FnMut(NodeId)) -> Self {
        let mut index = Self::default();
        let mut labels = Vec::new();
        let candidates = doc.accessibility_name_candidates().filter(|_| sparse);
        if let Some(candidates) = candidates {
            for &id in candidates {
                if doc.is_connected(id) {
                    index.record(doc, id, scope(doc, id), &mut labels);
                }
            }
        } else {
            let mut stack = vec![(doc.root(), doc.root())];
            while let Some((id, scope)) = stack.pop() {
                visit(id);
                index.record(doc, id, scope, &mut labels);
                stack.extend(
                    doc.children(id)
                        .unwrap_or_default()
                        .iter()
                        .rev()
                        .map(|&c| (c, scope)),
                );
                if let Some(shadow) = doc.shadow_root(id) {
                    stack.push((shadow, shadow));
                }
            }
        }
        let ranks = std::cell::OnceCell::new();
        let sort = |nodes: &mut Vec<NodeId>| {
            if candidates.is_some() && nodes.len() > 1 {
                let ranks = ranks.get_or_init(|| tree_ranks(doc));
                nodes.sort_by_cached_key(|id| ranks[id]);
            }
        };
        index
            .ids
            .0
            .values_mut()
            .flat_map(HashMap::values_mut)
            .for_each(sort);
        sort(&mut index.heads);
        for label in labels {
            let control = index.control(doc, label);
            index.controls.insert(label, control);
            if let Some(control) = control {
                index.labels.entry(control).or_default().push(label);
            }
        }
        index.labels.values_mut().for_each(sort);
        index
    }

    fn record(&mut self, doc: &Document, id: NodeId, scope: NodeId, labels: &mut Vec<NodeId>) {
        if let Some(value) = doc.attribute_str(id, "id").filter(|s| !s.is_empty()) {
            let key = (scope, Box::from(value));
            self.ids.entry(key.clone()).push(id);
            self.named.insert(id, key);
        }
        match doc.html_element(id) {
            Some("label") => labels.push(id),
            Some("dialog") => {
                self.dialogs.insert(id);
            }
            Some("base" | "title") if scope == doc.root() => self.heads.push(id),
            _ => {}
        }
    }

    /// Notes which IDs an element reads.
    fn note_reads(&mut self, doc: &Document, id: NodeId) {
        let mut reads = Vec::new();
        for attr in READS {
            for value in doc
                .attribute_str(id, attr)
                .unwrap_or_default()
                .split_ascii_whitespace()
            {
                let key = (scope(doc, id), Box::from(value));
                if !reads.contains(&key) {
                    self.readers.entry(key.clone()).push(id);
                    reads.push(key);
                }
            }
        }
    }

    /// [`Self::note_reads`] for the exposed elements and every label.
    pub fn note_all_reads(&mut self, doc: &Document, exposed: impl Iterator<Item = NodeId>) {
        for id in exposed {
            if !self.controls.contains_key(&id) {
                self.note_reads(doc, id);
            }
        }
        let labels: Vec<_> = self.controls.keys().copied().collect();
        for id in labels {
            self.note_reads(doc, id);
        }
    }

    /// The control that a label names.
    fn control(&self, doc: &Document, label: NodeId) -> Option<NodeId> {
        if let Some(target) = doc.attribute_str(label, "for") {
            return self
                .by_id(scope(doc, label), target)
                .filter(|&id| labelable(doc, id));
        }
        let mut nodes = doc.children(label).unwrap_or_default().to_vec();
        nodes.reverse();
        std::iter::from_fn(|| {
            let id = nodes.pop()?;
            nodes.extend(doc.children(id).unwrap_or_default().iter().rev().copied());
            Some(id)
        })
        .find(|&id| labelable(doc, id))
    }

    pub fn by_id(&self, scope: NodeId, id: &str) -> Option<NodeId> {
        self.ids.get(scope, id).first().copied()
    }

    pub fn labels(&self, control: NodeId) -> &[NodeId] {
        self.labels.get(&control).map_or(&[], Vec::as_slice)
    }

    /// The elements that can take a name from `id` without containing it.
    pub fn readers(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let key = self.named.get(&id);
        let by_id = key.map_or(&[][..], |(scope, id)| self.readers.get(*scope, id));
        let control = self.controls.get(&id).copied().flatten();
        by_id.iter().copied().chain(control)
    }

    pub fn base_href<'a>(&self, doc: &'a Document) -> Option<&'a str> {
        self.heads
            .iter()
            .filter(|&&id| doc.html_element(id) == Some("base"))
            .find_map(|&id| doc.attribute_str(id, "href"))
    }

    pub fn title(&self, doc: &Document) -> String {
        self.heads
            .iter()
            .filter(|&&id| doc.html_element(id) == Some("title"))
            .map(|&id| normalize(&raw_text(doc, id)))
            .find(|title| !title.is_empty())
            .unwrap_or_default()
    }

    /// The dialog that hides the rest of the document.
    pub fn modal(&self, doc: &Document) -> Option<NodeId> {
        let topmost = ElementState::TOPMOST_MODAL.bits();
        self.dialogs
            .iter()
            .copied()
            .rfind(|&id| doc.control_state(id).bits() & topmost != 0)
    }
}
