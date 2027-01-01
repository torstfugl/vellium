// SPDX-License-Identifier: MIT
//! Nodes that the HTML parser made and that no record created.

use std::{collections::BTreeMap, rc::Rc};

use markup5ever::{LocalName, Namespace, ns};
use rustc_hash::FxHashMap;
use vellium_types::{
    NodeId,
    engine::{ParsedAtom, ParsedName, PlainKind, PlainNode, SharedName},
    journal::{AtomKind, Opcode},
};

use super::{
    ALL_DIRTY, AccessibilityChanges, Attribute, ChildChanges, Document, DomNode, Element, Node,
    NodeKind, ReplayError, Slot, replay::utf8,
};

/// What an element or attribute of a name is made with.
type Named = (LocalName, Namespace, u32, u32);

struct Names<'a> {
    atoms: &'a [ParsedAtom],
    elements: FxHashMap<(SharedName, SharedName), Named>,
    attributes: FxHashMap<SharedName, (LocalName, u32)>,
}

impl Names<'_> {
    fn atom(&self, kind: AtomKind, name: &SharedName) -> Result<u32, ReplayError> {
        self.atoms
            .iter()
            .find(|atom| atom.kind == kind && atom.name == *name)
            .map(|atom| atom.id)
            .ok_or(ReplayError::MissingAtom(0))
    }

    fn element(&mut self, name: ParsedName) -> Result<Named, ReplayError> {
        let key = (name.namespace, name.local);
        if let Some(named) = self.elements.get(&key) {
            return Ok(named.clone());
        }
        let (namespace, local) = &key;
        // A style sheet, an image and a template do more than exist.
        let html = &**namespace == "http://www.w3.org/1999/xhtml";
        if name.prefix.is_some()
            || html && matches!(&**local, "style" | "link" | "template" | "img" | "video")
        {
            return Err(ReplayError::Unsupported(Opcode::CreateElement));
        }
        let namespace_atom = if namespace.is_empty() {
            0
        } else {
            self.atom(AtomKind::Namespace, namespace)?
        };
        let named = (
            LocalName::from(&**local),
            Namespace::from(&**namespace),
            self.atom(AtomKind::Tag, local)?,
            namespace_atom,
        );
        self.elements.insert(key, named.clone());
        Ok(named)
    }

    fn attribute(&mut self, name: ParsedName) -> Result<(LocalName, u32), ReplayError> {
        if !name.namespace.is_empty() || name.prefix.is_some() {
            return Err(ReplayError::Unsupported(Opcode::SetAttr));
        }
        if let Some(named) = self.attributes.get(&name.local) {
            return Ok(named.clone());
        }
        let atom = self.atom(AtomKind::Attribute, &name.local)?;
        let named = (LocalName::from(&*name.local), atom);
        self.attributes.insert(name.local, named.clone());
        Ok(named)
    }
}

/// An element that gets children.
struct Open {
    /// Where it is among the nodes made.
    at: usize,
    missing: usize,
    last: Option<usize>,
}

impl Names<'_> {
    fn kind(&mut self, kind: PlainKind) -> Result<NodeKind, ReplayError> {
        let (name, attrs) = match kind {
            PlainKind::Text(text) => return Ok(NodeKind::Text(text.into())),
            PlainKind::Comment(text) => return Ok(NodeKind::Comment(text.into())),
            PlainKind::Element { name, attrs } => (name, attrs),
        };
        let (name, namespace, tag_atom, namespace_atom) = self.element(name)?;
        let mut element = Element::new(name, namespace, tag_atom, namespace_atom);
        element.attrs.reserve_exact(attrs.len());
        for (name, value) in attrs {
            let (name, atom) = self.attribute(name)?;
            element.attrs.push(Attribute {
                atom,
                namespace: ns!(),
                name,
                scalar: utf8(&value),
                value: value.into(),
            });
        }
        Ok(NodeKind::Element(Rc::new(element)))
    }

    /// Makes trees with ids in document order.
    #[expect(clippy::vec_box, reason = "the slots keep nodes in these boxes")]
    fn trees(
        &mut self,
        nodes: impl Iterator<Item = PlainNode>,
        ids: &[NodeId],
    ) -> Result<Vec<Box<Node>>, ReplayError> {
        let mut made: Vec<Box<Node>> = Vec::with_capacity(ids.len());
        let mut open: Vec<Open> = Vec::new();
        for PlainNode { kind, children } in nodes {
            let at = made.len();
            let id = *ids.get(at).ok_or(ReplayError::InvalidNode(NodeId::NONE))?;
            let mut dom = DomNode::new(id, self.kind(kind)?);
            while open.last().is_some_and(|parent| parent.missing == 0) {
                open.pop();
            }
            if let Some(parent) = open.last_mut() {
                parent.missing -= 1;
                let previous = parent.last.replace(at);
                if let Some(previous) = previous {
                    made[previous].dom.next = Some(id);
                }
                let siblings = &mut made[parent.at].dom.children;
                dom.prev = siblings.last().copied();
                dom.place.set(siblings.len() as u32);
                siblings.push(id);
                dom.parent = Some(made[parent.at].id);
            }
            if children > 0 {
                dom.descendants = ALL_DIRTY;
                dom.children.reserve_exact(children);
                open.push(Open {
                    at,
                    missing: children,
                    last: None,
                });
            }
            made.push(Node::new(dom));
        }
        match ids.get(made.len()) {
            Some(&id) => Err(ReplayError::InvalidNode(id)),
            None => Ok(made),
        }
    }
}

impl Document {
    /// Makes plain nodes of parsed trees, in no document yet. It leaves what a
    /// batch with a record for each step would, without going through the
    /// steps. The nodes and their ids are in document order.
    ///
    /// Nodes that do more than exist are refused. On an error nothing changed.
    pub fn create_plain(
        &mut self,
        nodes: impl Iterator<Item = PlainNode>,
        ids: &[NodeId],
        atoms: &[ParsedAtom],
    ) -> Result<(), ReplayError> {
        for &id in ids {
            let free = match self.slots.get(&id.slot()) {
                None => true,
                Some(Slot::Vacant(generation)) => *generation == id.generation(),
                Some(_) => false,
            };
            if id.slot() == 0 || !free {
                return Err(ReplayError::SlotGeneration(id));
            }
        }
        for atom in atoms {
            let known = self.atoms.get(&atom.id);
            if !known.is_some_and(|known| known.kind == atom.kind as u32) {
                return Err(ReplayError::MissingAtom(atom.id));
            }
        }
        let mut names = Names {
            atoms,
            elements: FxHashMap::default(),
            attributes: FxHashMap::default(),
        };
        let made = names.trees(nodes, ids)?;

        self.queried.get_mut().clear();
        self.batch_rendered = false;
        let elements = || made.iter().filter(|node| node.dom.element().is_some());
        self.style_sources.attributes |=
            elements().any(|node| node.dom.element().is_some_and(|e| !e.attrs.is_empty()));
        for node in elements() {
            self.selector_dirty.add(node);
            self.selector_pending.add(node);
        }
        self.track_plain(&made);
        let holders = self.holders.get_mut();
        for node in made {
            if !holders.is_empty() {
                holders.update(None, Some(&node.dom));
            }
            self.slots.insert(node.id.slot(), Slot::Live(node));
        }
        Ok(())
    }

    fn track_plain(&mut self, made: &[Box<Node>]) {
        let Some(tracking) = &mut self.accessibility else {
            return;
        };
        let mut changes = AccessibilityChanges::default();
        let mut children: BTreeMap<NodeId, ChildChanges> = BTreeMap::new();
        for node in made {
            if let Some(parent) = node.parent {
                changes.pending = true;
                if !matches!(node.kind, NodeKind::Comment(_)) {
                    children.entry(parent).or_default().insert(node.id);
                }
            }
            let Some(element) = node.dom.element() else {
                continue;
            };
            if element.accessibility_name_candidate() {
                tracking.names.insert(node.id);
            }
            for attr in &element.attrs {
                changes.attribute(node.id, &attr.name);
            }
        }
        changes.children = children;
        tracking.changes.extend(changes);
    }
}

#[cfg(test)]
mod tests {
    use style::context::QuirksMode;
    use vellium_types::{
        engine::{DecodedBatch, ParsedNode},
        journal::Record,
    };

    use super::*;

    const HTML: &str = "http://www.w3.org/1999/xhtml";
    const ROOT: NodeId = NodeId::from_raw(1);

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(11);
            (self.0 >> 33) % limit
        }
    }

    fn name(namespace: &str, local: &str) -> ParsedName {
        ParsedName {
            namespace: namespace.into(),
            local: local.into(),
            prefix: None,
        }
    }

    fn trees(random: &mut Random, depth: u32) -> Vec<ParsedNode> {
        let units = |text: String| text.encode_utf16().collect::<Vec<_>>();
        (0..random.below(5))
            .map(|_| match random.below(8) {
                0 | 1 => ParsedNode::Text(units(format!("text ø {}", random.below(9)))),
                2 => ParsedNode::Comment(units("note".into())),
                kind => ParsedNode::Element {
                    name: match kind {
                        3 => name("http://www.w3.org/2000/svg", "path"),
                        _ => name(HTML, ["p", "span", "title"][random.below(3) as usize]),
                    },
                    attrs: [
                        "class",
                        "id",
                        "aria-label",
                        "aria-hidden",
                        "data-x",
                        "style",
                    ]
                    .into_iter()
                    .filter_map(|local| {
                        let value = units(format!("a{}", random.below(9)));
                        (random.below(4) == 0).then(|| (name("", local), value))
                    })
                    .collect(),
                    children: match depth {
                        0 => Vec::new(),
                        _ => trees(random, depth - 1),
                    },
                },
            })
            .collect()
    }

    /// The records that script writes for the same nodes.
    #[derive(Default)]
    struct Records {
        records: Vec<Record>,
        strings: Vec<Vec<u16>>,
        atoms: Vec<ParsedAtom>,
        next: usize,
    }

    impl Records {
        /// Forgets all but the atoms.
        fn start(&mut self) {
            self.records.clear();
            self.strings.clear();
            self.next = 0;
        }

        fn string(&mut self, text: Vec<u16>) -> u32 {
            self.strings.push(text);
            self.strings.len() as u32 - 1
        }

        fn record(&mut self, op: Opcode, a: u32, b: u32, c: u32) {
            let flags = 0;
            self.records.push(Record { op, flags, a, b, c });
        }

        fn atom(&mut self, kind: AtomKind, name: &SharedName) -> u32 {
            let known = |atom: &&ParsedAtom| atom.kind == kind && atom.name == *name;
            if let Some(atom) = self.atoms.iter().find(known) {
                return atom.id;
            }
            let id = self.atoms.len() as u32 + 1;
            self.atoms.push(ParsedAtom {
                kind,
                name: name.clone(),
                id,
            });
            id
        }

        fn node(&mut self, node: &ParsedNode, ids: &[NodeId]) -> u32 {
            let id = ids[self.next].raw();
            self.next += 1;
            match node {
                ParsedNode::Text(text) => {
                    let text = self.string(text.clone());
                    self.record(Opcode::CreateText, id, text, 0);
                }
                ParsedNode::Comment(text) => {
                    let text = self.string(text.clone());
                    self.record(Opcode::CreateNode, id, 8, text);
                }
                ParsedNode::Doctype { .. } | ParsedNode::Kept(_) => unreachable!(),
                ParsedNode::Element {
                    name,
                    attrs,
                    children,
                } => {
                    let tag = self.atom(AtomKind::Tag, &name.local);
                    let namespace = self.atom(AtomKind::Namespace, &name.namespace);
                    self.record(Opcode::CreateElement, id, tag, namespace);
                    for (name, value) in attrs {
                        let atom = self.atom(AtomKind::Attribute, &name.local);
                        let value = self.string(value.clone());
                        self.record(Opcode::SetAttr, id, atom, value);
                    }
                    for child in children {
                        let child = self.node(child, ids);
                        self.record(Opcode::Insert, id, child, 0);
                    }
                }
            }
            id
        }

        /// Defines the atoms, and then does the rest.
        fn apply(&self, document: &mut Document, only_atoms: bool) {
            let names: Vec<Vec<u16>> = (self.atoms.iter())
                .map(|atom| atom.name.encode_utf16().collect())
                .collect();
            let define: Vec<_> = (self.atoms.iter().zip(0..))
                .map(|(atom, index)| Record {
                    op: Opcode::DefineAtom,
                    flags: 0,
                    a: atom.id,
                    b: index,
                    c: atom.kind as u32,
                })
                .collect();
            flush(document, &define, &names);
            if !only_atoms {
                flush(document, &self.records, &self.strings);
            }
        }
    }

    fn flush(document: &mut Document, records: &[Record], strings: &[Vec<u16>]) {
        let strings: Vec<_> = strings.iter().map(Vec::as_slice).collect();
        let batch = DecodedBatch {
            records,
            strings: &strings,
            staged_bytes: &[],
        };
        document.apply_decoded(batch).unwrap();
    }

    /// The same nodes one after the other.
    fn plain(nodes: Vec<ParsedNode>) -> Vec<PlainNode> {
        let mut list = Vec::new();
        for node in nodes {
            let (kind, children) = match node {
                ParsedNode::Text(text) => (PlainKind::Text(text), Vec::new()),
                ParsedNode::Comment(text) => (PlainKind::Comment(text), Vec::new()),
                ParsedNode::Element {
                    name,
                    attrs,
                    children,
                } => (PlainKind::Element { name, attrs }, children),
                ParsedNode::Doctype { .. } | ParsedNode::Kept(_) => unreachable!(),
            };
            list.push(PlainNode {
                kind,
                children: children.len(),
            });
            list.extend(plain(children));
        }
        list
    }

    /// A document that gets several fragments, some of them put in and taken
    /// out, by records and at once.
    #[test]
    fn leaves_what_a_record_for_each_step_would() {
        for seed in 0..500 {
            let random = &mut Random(seed);
            let mut documents = [(); 2].map(|()| {
                let mut document = Document::new(ROOT, QuirksMode::NoQuirks).unwrap();
                document.set_accessibility_tracking(seed % 2 == 0);
                document
            });
            let mut records = Records::default();
            let mut parents = vec![ROOT.raw()];
            let mut slot = 2;
            for _ in 0..4 {
                let nodes = trees(random, 3);
                let plain = plain(nodes.clone());
                let ids: Vec<_> = (0..plain.len() as u32)
                    .map(|index| NodeId::from_raw(slot + index * 2))
                    .collect();
                slot += 2 * ids.len() as u32 + 1;
                records.start();
                let tops: Vec<_> = nodes.iter().map(|node| records.node(node, &ids)).collect();
                let link = |op, a, b| Record {
                    op,
                    flags: 0,
                    a,
                    b,
                    c: 0,
                };
                let mut edits = Vec::new();
                for &top in &tops {
                    let parent = parents[random.below(parents.len() as u64) as usize];
                    if random.below(3) > 0 {
                        edits.push(link(Opcode::Insert, parent, top));
                        if random.below(4) == 0 {
                            edits.push(link(Opcode::Remove, parent, top));
                        }
                    }
                }
                let [step_by_step, at_once] = &mut documents;
                records.apply(step_by_step, false);
                records.apply(at_once, true);
                at_once
                    .create_plain(plain.iter().cloned(), &ids, &records.atoms)
                    .unwrap();
                assert!(
                    format!("{step_by_step:?}") == format!("{at_once:?}"),
                    "seed {seed}"
                );
                for document in [step_by_step, at_once] {
                    flush(document, &edits, &[]);
                }
                let [step_by_step, at_once] = &documents;
                assert!(
                    format!("{step_by_step:?}") == format!("{at_once:?}"),
                    "seed {seed}, put in"
                );
                let elements = plain.iter().zip(&ids);
                parents.extend(
                    elements
                        .filter(|(node, _)| matches!(node.kind, PlainKind::Element { .. }))
                        .map(|(_, id)| id.raw()),
                );
            }
        }
    }

    #[test]
    fn refuses_what_it_cannot_make_and_keeps_the_document() {
        let mut document = Document::new(ROOT, QuirksMode::NoQuirks).unwrap();
        let before = format!("{document:?}");
        let element = |local| {
            plain(vec![ParsedNode::Element {
                name: name(HTML, local),
                attrs: Vec::new(),
                children: Vec::new(),
            }])
        };
        let text = || plain(vec![ParsedNode::Text(vec![97])]);
        let two = NodeId::from_raw(2);
        for (nodes, ids) in [
            (text(), vec![ROOT]),
            (text(), vec![NodeId::NONE]),
            (text(), vec![two, NodeId::from_raw(3)]),
            (text(), vec![]),
            // Without an atom for its name.
            (element("p"), vec![two]),
            (element("style"), vec![two]),
        ] {
            assert!(document.create_plain(nodes.into_iter(), &ids, &[]).is_err());
            assert_eq!(format!("{document:?}"), before);
        }
        document
            .create_plain(text().into_iter(), &[two], &[])
            .unwrap();
        assert_eq!(document.text(two), Some([97].as_slice()));
    }
}
