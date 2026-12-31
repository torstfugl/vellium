// SPDX-License-Identifier: MIT
//! Which elements have an attribute or a class, so that a selector query
//! after an edit does not walk the whole document.

use std::collections::BTreeSet;

use markup5ever::LocalName;

use super::{Document, DomNode, Node, NodeId, Slot};

/// How many keys the index holds. One more takes the place of the key that
/// was asked for longest ago.
const KEYS: usize = 32;

/// How far a child is searched for around its last known place before the
/// places of all its siblings are noted again.
const NEAR: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Key {
    /// An attribute's name in lowercase, which stands for every case of it.
    Attribute(LocalName),
    Class(style::Atom),
}

type Entry = (Key, BTreeSet<NodeId>);

/// Runs `edit` on the set of each key that the node holds.
fn for_each_held(
    entries: &mut [Entry],
    node: &DomNode,
    edit: impl Fn(&mut BTreeSet<NodeId>, NodeId),
) {
    let Some(element) = node.element() else {
        return;
    };
    for attr in &element.attrs {
        for (key, holders) in &mut *entries {
            if matches!(key, Key::Attribute(name) if attr.name.eq_ignore_ascii_case(name)) {
                edit(holders, node.id);
            }
        }
    }
    for class in element.class_names() {
        for (key, holders) in &mut *entries {
            if matches!(key, Key::Class(name) if **name == *class) {
                edit(holders, node.id);
            }
        }
    }
}

/// The live elements that hold each key, connected or not, so that moving
/// nodes changes nothing here. A query fills a key when it first needs it, and
/// each commit keeps it up to date. The key asked for last is at the end.
#[derive(Debug, Default)]
pub(crate) struct Holders(Vec<Entry>);

impl Holders {
    /// Follows a slot from the node it held to the one it holds now.
    pub fn update(&mut self, old: Option<&DomNode>, new: Option<&DomNode>) {
        if let Some(old) = old {
            for_each_held(&mut self.0, old, |holders, id| {
                holders.remove(&id);
            });
        }
        if let Some(new) = new {
            for_each_held(&mut self.0, new, |holders, id| {
                holders.insert(id);
            });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn has(&self, keys: &[Key]) -> bool {
        let held = |key| self.0.iter().any(|(held, _)| held == key);
        keys.iter().all(held)
    }

    fn of(&self, key: &Key) -> impl Iterator<Item = NodeId> {
        self.0
            .iter()
            .filter(move |(held, _)| held == key)
            .flat_map(|(_, holders)| holders.iter().copied())
    }
}

impl Document {
    /// Fills the keys that are not in the index yet, and counts the holders of
    /// all of them. `None` when they are more than the index can hold.
    pub(crate) fn count_holders(&self, keys: &[Key]) -> Option<usize> {
        if keys.len() > KEYS {
            return None;
        }
        let index = &mut self.holders.borrow_mut().0;
        let (mut wanted, mut missing) = (Vec::new(), Vec::new());
        for key in keys {
            match index.iter().position(|(held, _)| held == key) {
                Some(place) => wanted.push(index.remove(place)),
                None => missing.push((key.clone(), BTreeSet::new())),
            }
        }
        if !missing.is_empty() {
            for slot in self.slots.values() {
                let Slot::Live(node) = slot else { continue };
                for_each_held(&mut missing, node, |holders, id| {
                    holders.insert(id);
                });
            }
        }
        wanted.append(&mut missing);
        let count = wanted.iter().map(|(_, holders)| holders.len()).sum();
        index.append(&mut wanted);
        index.drain(..index.len().saturating_sub(KEYS));
        Some(count)
    }

    /// The elements below `scope` that hold any of the keys, which the index
    /// has to have, in tree order.
    pub(crate) fn holders_below(&self, scope: NodeId, keys: &[Key]) -> Vec<&Node> {
        let index = self.holders.borrow();
        let mut found: Vec<(Vec<u32>, &Node)> = keys
            .iter()
            .flat_map(|key| index.of(key))
            .filter_map(|id| Some((self.path(scope, id)?, self.node(id)?)))
            .collect();
        found.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        found.dedup_by_key(|(_, node)| node.id);
        found.into_iter().map(|(_, node)| node).collect()
    }

    /// The first holder of a key below `scope` that `matches`.
    pub(crate) fn first_holder(
        &self,
        scope: NodeId,
        key: &Key,
        matches: impl Fn(&Node) -> bool,
    ) -> Option<NodeId> {
        let index = self.holders.borrow();
        let found = index
            .of(key)
            .filter(|&id| self.node(id).is_some_and(&matches))
            .filter_map(|id| Some((self.path(scope, id)?, id)));
        found.min().map(|(_, id)| id)
    }

    /// The place of each ancestor among its siblings, from the child of
    /// `scope` down to the node itself, when the node is below `scope`.
    /// Comparing two paths gives the tree order.
    fn path(&self, scope: NodeId, id: NodeId) -> Option<Vec<u32>> {
        let mut path = Vec::new();
        let mut node = self.node(id)?;
        while node.id != scope {
            let parent = self.node(node.parent?)?;
            path.push(self.place(parent, node));
            node = parent;
        }
        path.reverse();
        (!path.is_empty()).then_some(path)
    }

    /// The place of each ancestor of a node in its tree, from the root down.
    /// Comparing those of two nodes in one tree gives their order.
    pub fn tree_path(&self, id: NodeId) -> Vec<u32> {
        let root = std::iter::successors(Some(id), |&id| self.parent(id)).last();
        root.and_then(|root| self.path(root, id))
            .unwrap_or_default()
    }

    /// The place of a child in its parent's list. Edits elsewhere in the list
    /// shift it a little, so the search starts where the child was last.
    fn place(&self, parent: &Node, child: &Node) -> u32 {
        let last = child.place.get() as usize;
        if parent.children.get(last) != Some(&child.id) {
            let first = last.saturating_sub(NEAR);
            let near = parent.children.iter().skip(first).take(2 * NEAR);
            match near.copied().position(|id| id == child.id) {
                Some(offset) => child.place.set((first + offset) as u32),
                None => {
                    for (place, &id) in parent.children.iter().enumerate() {
                        if let Some(node) = self.node(id) {
                            node.place.set(place as u32);
                        }
                    }
                }
            }
        }
        child.place.get()
    }
}

#[cfg(test)]
mod tests {
    use style::context::QuirksMode;
    use style::stylesheets::UrlExtraData;
    use vellium_journal::{BatchDecoder, BatchWriter, Operand};
    use vellium_types::engine::{QueryValue, SelectMode};
    use vellium_types::journal::Opcode;

    use super::*;

    const ROOT: u32 = 1;
    const WIDE: u32 = 2;
    const DIV: u32 = 1;
    const HTML: u32 = 2;
    const CLASS: u32 = 3;
    const DATA: u32 = 4;
    const UPPER: u32 = 5;

    struct Random(u64);

    impl Random {
        fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % end as u64) as usize
        }

        fn pick(&mut self, from: &[NodeId]) -> Option<NodeId> {
            (!from.is_empty()).then(|| from[self.below(from.len())])
        }
    }

    struct Run {
        doc: Document,
        decoder: BatchDecoder,
        random: Random,
        /// The elements and shadow roots made so far and not released.
        nodes: Vec<NodeId>,
        /// Ids to reuse once the flush that released them is over.
        free: Vec<NodeId>,
        slots: u32,
    }

    impl Run {
        fn flush(&mut self, records: &[(Opcode, NodeId, Operand<'_>, Operand<'_>)]) {
            let mut writer = BatchWriter::new();
            for &(op, a, b, c) in records {
                writer.record(op, 0, a.raw(), b, c).unwrap();
            }
            for batch in writer.finish() {
                self.doc.apply_journal(&mut self.decoder, &batch).unwrap();
            }
        }

        fn new(seed: u64) -> Self {
            let root = NodeId::from_raw(ROOT);
            let mut run = Self {
                doc: Document::new(root, QuirksMode::NoQuirks).unwrap(),
                decoder: BatchDecoder::new(root).unwrap(),
                random: Random(seed + 1),
                nodes: vec![root, NodeId::from_raw(WIDE)],
                free: Vec::new(),
                slots: WIDE,
            };
            let atom = |id, name: &'static str, kind: u32| {
                (
                    Opcode::DefineAtom,
                    NodeId::from_raw(id),
                    name.into(),
                    kind.into(),
                )
            };
            let mut records = vec![
                atom(DIV, "div", 1),
                atom(HTML, "http://www.w3.org/1999/xhtml", 4),
                atom(CLASS, "class", 2),
                atom(DATA, "data-x", 2),
                atom(UPPER, "DATA-X", 2),
            ];
            // Enough elements for a query to go past the walk it starts with.
            for id in WIDE..WIDE + 400 {
                let parent = if id == WIDE { ROOT } else { WIDE };
                let id = NodeId::from_raw(id);
                records.push((Opcode::CreateElement, id, DIV.into(), HTML.into()));
                records.push((
                    Opcode::Insert,
                    NodeId::from_raw(parent),
                    id.raw().into(),
                    0.into(),
                ));
                run.slots = id.raw();
            }
            run.flush(&records);
            run
        }

        fn edit(&mut self) {
            let id = self.random.pick(&self.nodes).unwrap();
            let node = self.doc.node(id).unwrap();
            let is_element = node.element().is_some();
            let class = format!("c{} c{}\tb", self.random.below(4), self.random.below(40));
            match self.random.below(9) {
                0 | 1 => {
                    let new = self.free.pop().unwrap_or_else(|| {
                        self.slots += 1;
                        NodeId::from_raw(self.slots)
                    });
                    self.nodes.push(new);
                    let mut records = vec![(Opcode::CreateElement, new, DIV.into(), HTML.into())];
                    if self.random.below(2) == 0 {
                        records.push((Opcode::SetAttr, new, CLASS.into(), class.as_str().into()));
                    }
                    self.flush(&records);
                }
                2 if is_element => {
                    self.flush(&[(Opcode::SetAttr, id, CLASS.into(), class.as_str().into())]);
                }
                3 if is_element => {
                    let name = [CLASS, DATA, UPPER][self.random.below(3)];
                    self.flush(&[(Opcode::SetAttr, id, name.into(), "a".into())]);
                }
                4 if is_element => {
                    let name = [CLASS, DATA, UPPER][self.random.below(3)];
                    let held = node.element().unwrap();
                    if held.attrs.iter().any(|attr| attr.atom == name) {
                        self.flush(&[(Opcode::RemoveAttr, id, name.into(), 0.into())]);
                    }
                }
                5 if is_element && node.links.shadow_root.is_none() => {
                    self.slots += 1;
                    let root = NodeId::from_raw(self.slots);
                    self.nodes.push(root);
                    self.flush(&[(Opcode::AttachShadow, root, id.raw().into(), 0.into())]);
                }
                6 if is_element && node.parent.is_none() && self.random.below(3) == 0 => {
                    self.nodes.retain(|&other| other != id);
                    self.flush(&[(Opcode::Release, id, 0.into(), 0.into())]);
                    self.free
                        .push(NodeId::new(id.slot(), id.generation() + 1).unwrap());
                }
                // Removes the element, moves it or puts it back.
                _ if is_element => {
                    let mut records = Vec::new();
                    if let Some(parent) = node.parent {
                        records.push((Opcode::Remove, parent, id.raw().into(), 0.into()));
                    }
                    let parent = self.random.pick(&self.nodes).unwrap();
                    let inside =
                        std::iter::successors(Some(parent), |&up| self.doc.composed_parent(up))
                            .any(|up| up == id);
                    if !inside && (records.is_empty() || self.random.below(3) > 0) {
                        let siblings = self.doc.children(parent).unwrap();
                        let before = self.random.pick(siblings).filter(|&other| other != id);
                        let before = before.map_or(0, NodeId::raw);
                        records.push((Opcode::Insert, parent, id.raw().into(), before.into()));
                    }
                    self.flush(&records);
                }
                _ => {}
            }
        }

        fn check(&mut self) {
            // A place may be far out of date.
            if self.random.below(8) == 0 {
                for &id in &self.nodes {
                    self.doc.node(id).unwrap().place.set(0);
                }
            }
            self.doc.refresh_selectors();
            let url = UrlExtraData::from("https://app.test/".parse::<url::Url>().unwrap());
            let rare = format!(".c{}", self.random.below(40));
            let scope = self.random.pick(&self.nodes).unwrap();
            for selector in [".b", ".c1, [data-x]", "[data-x=a], .c2.b, .c3", &rare] {
                // A type selector leaves nothing to look up, so the query walks.
                let walked = format!("{selector}, none");
                for scope in [self.doc.root(), scope] {
                    for mode in [SelectMode::First, SelectMode::All] {
                        let select = |selector| self.doc.select(scope, selector, mode, &url);
                        assert_eq!(
                            select(selector).unwrap(),
                            select(&walked).unwrap(),
                            "{selector} below {scope:?}"
                        );
                    }
                }
            }
            for (key, selector) in [
                (Key::Class("b".into()), ".b"),
                (Key::Attribute("data-x".into()), "[data-x]"),
            ] {
                let keys = [key];
                self.doc.count_holders(&keys).unwrap();
                let select = |scope, selector, mode| self.doc.select(scope, selector, mode, &url);
                // The attribute is also looked up for elements that have it in
                // another case, which do not match.
                let looked_up = (self.doc.holders_below(scope, &keys).iter())
                    .map(|node| node.id)
                    .filter(|&id| {
                        select(id, selector, SelectMode::Match) == Ok(QueryValue::Bool(true))
                    })
                    .collect();
                let walked = select(scope, &format!("{selector}, none"), SelectMode::All);
                assert_eq!(walked, Ok(QueryValue::Nodes(looked_up)), "{selector}");
            }
            // Every key holds what it would hold if it were filled now.
            let kept = self.doc.holders.take();
            assert!(kept.0.len() <= KEYS);
            for entry in &kept.0 {
                self.doc.count_holders(std::slice::from_ref(&entry.0));
                assert_eq!(self.doc.holders.borrow().0.last(), Some(entry));
            }
            self.doc.holders.replace(kept);
        }
    }

    /// Filling a key goes through the whole document, which takes longer than
    /// a walk through a small part of it.
    #[test]
    fn a_query_in_a_small_part_of_the_document_fills_no_key() {
        let mut run = Run::new(0);
        let small = NodeId::from_raw(run.slots + 1);
        let mut records = vec![
            (Opcode::CreateElement, small, DIV.into(), HTML.into()),
            (Opcode::Insert, run.doc.root(), small.raw().into(), 0.into()),
        ];
        for id in small.raw() + 1..small.raw() + 80 {
            let node = NodeId::from_raw(id);
            records.push((Opcode::CreateElement, node, DIV.into(), HTML.into()));
            records.push((Opcode::Insert, small, id.into(), 0.into()));
        }
        run.flush(&records);
        let url = UrlExtraData::from("https://app.test/".parse::<url::Url>().unwrap());
        for (scope, filled) in [(small, false), (run.doc.root(), true)] {
            let found = run.doc.select(scope, ".b", SelectMode::All, &url);
            assert_eq!(found, Ok(QueryValue::Nodes(Vec::new())));
            assert_eq!(!run.doc.holders.borrow().is_empty(), filled);
        }
    }

    #[test]
    fn looked_up_queries_find_what_a_walk_finds() {
        for seed in 0..6 {
            let mut run = Run::new(seed);
            for _ in 0..150 {
                for _ in 0..=run.random.below(4) {
                    run.edit();
                }
                run.check();
            }
        }
    }
}
