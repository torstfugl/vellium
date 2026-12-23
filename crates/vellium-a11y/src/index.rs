// SPDX-License-Identifier: MIT
//! Which elements the IDs and labels of a document lead to, and which
//! elements read them. A change of the document updates the parts it reaches.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap},
};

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

    fn remove(&mut self, (scope, id): &Key, node: NodeId) {
        let Some(ids) = self.0.get_mut(scope) else {
            return;
        };
        if let Some(nodes) = ids.get_mut(id) {
            nodes.retain(|&other| other != node);
            if nodes.is_empty() {
                ids.remove(id);
            }
        }
        if ids.is_empty() {
            self.0.remove(scope);
        }
    }
}

/// What the index holds of one element.
#[derive(Debug, Default)]
struct Entry {
    id: Option<Key>,
    reads: Vec<Key>,
}

#[derive(Debug, Default)]
pub(crate) struct Index {
    /// The elements with each ID, in tree order.
    ids: ById,
    readers: ById,
    entries: HashMap<NodeId, Entry>,
    /// The labels of each control, in tree order.
    labels: HashMap<NodeId, Vec<NodeId>>,
    /// Every label, with its control.
    controls: HashMap<NodeId, Option<NodeId>>,
    /// The `base` and `title` elements in the document's tree, in its order.
    heads: Vec<NodeId>,
    dialogs: BTreeSet<NodeId>,
    /// The elements with a `popovertarget`.
    pub invokers: BTreeSet<NodeId>,
}

/// What a change of the index reaches.
#[derive(Debug, Default)]
pub(crate) struct Reached {
    ids: BTreeSet<Key>,
    labels: BTreeSet<NodeId>,
    /// The elements that read an ID or have a label that changed.
    pub readers: BTreeSet<NodeId>,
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

/// The order of two nodes of one tree.
fn tree_order(doc: &Document, a: NodeId, b: NodeId) -> Ordering {
    let path = |id| {
        let mut path: Vec<_> = std::iter::successors(Some(id), |&id| doc.parent(id)).collect();
        path.reverse();
        path
    };
    let (a, b) = (path(a), path(b));
    let shared = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    match (a.get(shared), b.get(shared)) {
        (Some(a), Some(b)) => {
            let siblings = doc.parent(*a).and_then(|parent| doc.children(parent));
            let first = siblings
                .unwrap_or_default()
                .iter()
                .find(|&id| id == a || id == b);
            if first == Some(a) {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (a, b) => a.is_some().cmp(&b.is_some()),
    }
}

fn put_in_order(doc: &Document, nodes: &mut Vec<NodeId>, id: NodeId) {
    let index = nodes.partition_point(|&other| tree_order(doc, other, id).is_lt());
    nodes.insert(index, id);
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
            self.entries.entry(id).or_default().id = Some(key);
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
    pub fn note_reads(&mut self, doc: &Document, id: NodeId) {
        if doc.attribute_str(id, "popovertarget").is_some() {
            self.invokers.insert(id);
        }
        let mut reads: Vec<Key> = Vec::new();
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
        if !reads.is_empty() {
            self.entries.entry(id).or_default().reads = reads;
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

    /// Adds an element that came into the document. Its labels follow in
    /// [`Self::settle`].
    pub fn insert(&mut self, doc: &Document, id: NodeId, reached: &mut Reached) {
        let scope = scope(doc, id);
        if let Some(value) = doc.attribute_str(id, "id").filter(|s| !s.is_empty()) {
            let key = (scope, Box::from(value));
            put_in_order(doc, self.ids.entry(key.clone()), id);
            self.entries.entry(id).or_default().id = Some(key.clone());
            reached.ids.insert(key);
        }
        match doc.html_element(id) {
            Some("label") => {
                self.controls.insert(id, None);
                reached.labels.insert(id);
            }
            Some("dialog") => {
                self.dialogs.insert(id);
            }
            Some("base" | "title") if scope == doc.root() => put_in_order(doc, &mut self.heads, id),
            _ => {}
        }
        self.note_reads(doc, id);
    }

    /// Removes an element, before the document is asked about its order again.
    pub fn remove(&mut self, id: NodeId, reached: &mut Reached) {
        if let Some(entry) = self.entries.remove(&id) {
            if let Some(key) = entry.id {
                self.ids.remove(&key, id);
                reached.ids.insert(key);
            }
            for key in entry.reads {
                self.readers.remove(&key, id);
            }
        }
        if let Some(Some(control)) = self.controls.remove(&id) {
            self.unlabel(id, control);
            reached.readers.insert(control);
        }
        self.heads.retain(|&head| head != id);
        self.dialogs.remove(&id);
        self.invokers.remove(&id);
    }

    fn unlabel(&mut self, label: NodeId, control: NodeId) {
        if let Some(labels) = self.labels.get_mut(&control) {
            labels.retain(|&other| other != label);
            if labels.is_empty() {
                self.labels.remove(&control);
            }
        }
    }

    /// Finds the controls of the labels around a node again, as the first one
    /// in a label can have changed.
    pub fn relabel_around(&self, doc: &Document, id: NodeId, reached: &mut Reached) {
        let around = std::iter::successors(Some(id), |&id| doc.parent(id));
        reached
            .labels
            .extend(around.filter(|id| self.controls.contains_key(id)));
    }

    /// Follows the changed IDs to their readers, and the changed labels to
    /// the controls they had and have.
    pub fn settle(&mut self, doc: &Document, reached: &mut Reached) {
        for (scope, id) in &reached.ids {
            for &reader in self.readers.get(*scope, id) {
                if self.controls.contains_key(&reader) {
                    reached.labels.insert(reader);
                }
                reached.readers.insert(reader);
            }
        }
        for &label in &reached.labels {
            let new = self.control(doc, label);
            let Some(control) = self.controls.get_mut(&label) else {
                continue;
            };
            let old = std::mem::replace(control, new);
            if old == new {
                continue;
            }
            if let Some(old) = old {
                self.unlabel(label, old);
            }
            if let Some(new) = new {
                put_in_order(doc, self.labels.entry(new).or_default(), label);
            }
            reached.readers.extend(old.into_iter().chain(new));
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
        let key = self.entries.get(&id).and_then(|entry| entry.id.as_ref());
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
