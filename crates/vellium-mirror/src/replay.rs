// SPDX-License-Identifier: MIT

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use markup5ever::{LocalName, Namespace, ns};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use vellium_journal::{BatchDecoder, DecodedBatch, JournalError};
use vellium_types::journal::{
    DocumentSelection, ElementState, FOCUS_BLUR, FOCUS_PREVENT_SCROLL, NO_STRING, Opcode, Record,
    SELECTION_BACKWARD, SELECTION_FLAGS, SELECTION_UPSTREAM, STYLE_IMPORTANT,
};
use vellium_types::{NodeId, Point};

use super::{
    ALL_DIRTY, Atom, Attribute, ChildChanges, Document, DomNode, Element, ElementSnapshot,
    ImageSource, InlineDeclaration, Node, NodeKind, ScrollCommand, Slot, StructuralEdit,
};

pub use vellium_types::engine::FlushReport;

/// How many nodes are freed as soon as they are released.
const FEW: usize = 64;

/// How many can wait for the caller to free them.
const MOST: usize = 16_384;

/// The states that nothing but styles reads.
const INTERACTION: u32 = ElementState::HOVER.bits()
    | ElementState::ACTIVE.bits()
    | ElementState::FOCUS.bits()
    | ElementState::FOCUS_VISIBLE.bits()
    | ElementState::FOCUS_WITHIN.bits()
    | ElementState::PLACEHOLDER_SHOWN.bits();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayError {
    Journal(JournalError),
    InvalidNode(NodeId),
    SlotGeneration(NodeId),
    MissingAtom(u32),
    InvalidAtom(u32),
    MissingString(u32),
    InvalidInsert,
    InvalidRemove,
    InvalidRelease(NodeId),
    InvalidRecord(Opcode),
    Unsupported(Opcode),
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ReplayError {}

#[derive(Default)]
struct ChildListChanges {
    membership_changed: bool,
    following: BTreeSet<NodeId>,
}

/// The text in UTF-8. Names and most attributes are ASCII, which needs no decoding.
pub(super) fn utf8(units: &[u16]) -> String {
    if units.iter().fold(0, |all, unit| all | unit) < 0x80 {
        let bytes = units.iter().map(|&unit| unit as u8).collect();
        String::from_utf8(bytes).expect("ASCII")
    } else {
        String::from_utf16_lossy(units)
    }
}

/// The nodes that a batch changed, by slot. Every record looks some up, and a
/// tree of them would move the nodes around as it grows.
#[derive(Default)]
struct Staged {
    entries: Vec<(u32, Slot<DomNode>)>,
    /// Where each slot is in `entries`.
    places: FxHashMap<u32, usize>,
}

impl Staged {
    fn get(&self, slot: &u32) -> Option<&Slot<DomNode>> {
        self.places.get(slot).map(|&place| &self.entries[place].1)
    }

    fn get_or_insert(
        &mut self,
        slot: u32,
        entry: impl FnOnce() -> Result<Slot<DomNode>, ReplayError>,
    ) -> Result<&mut Slot<DomNode>, ReplayError> {
        let place = match self.places.get(&slot) {
            Some(&place) => place,
            None => {
                let entry = entry()?;
                self.insert(slot, entry);
                self.entries.len() - 1
            }
        };
        Ok(&mut self.entries[place].1)
    }

    fn insert(&mut self, slot: u32, entry: Slot<DomNode>) {
        if let Some(&place) = self.places.get(&slot) {
            self.entries[place].1 = entry;
        } else {
            self.places.insert(slot, self.entries.len());
            self.entries.push((slot, entry));
        }
    }
}

/// Only changed DOM payloads are copied. Existing Stylo data is preserved
/// across success and never touched by a batch that fails validation.
struct Changes<'a> {
    document: &'a Document,
    slots: Staged,
    atoms: BTreeMap<u32, Atom>,
    /// The names of the elements made so far, by their atoms.
    elements: FxHashMap<(u32, u32), (LocalName, Namespace)>,
    sheets: BTreeMap<u32, Vec<Box<[u16]>>>,
    listeners: u8,
    focused: Option<NodeId>,
    top_layer_clock: u32,
    leaving_top_layer: Vec<NodeId>,
    taken_out: Vec<NodeId>,
    selection: Option<DocumentSelection>,
    scroll_commands: Vec<ScrollCommand>,
    image_sources: Vec<ImageSource>,
    released: Vec<NodeId>,
    /// The children of released nodes. Those that are not released as well lose their
    /// links at the end, and until then nothing is at the other end of these.
    orphans: Vec<NodeId>,
    child_lists: BTreeMap<NodeId, ChildListChanges>,
    children: BTreeMap<NodeId, ChildChanges>,
    relocated: BTreeSet<NodeId>,
    /// Where the last search for a child ended. The next is often for one
    /// beside it, and going through a long list each time is slow.
    last_index: usize,
    /// Nodes that are marked for what is below them, with all that are around
    /// them. A node that goes elsewhere has those around its new place marked.
    marked: FxHashSet<NodeId>,
}

impl Document {
    pub fn apply_journal(
        &mut self,
        decoder: &mut BatchDecoder,
        bytes: &[u8],
    ) -> Result<FlushReport, ReplayError> {
        self.apply_batch(decoder.validate(bytes).map_err(ReplayError::Journal)?)
    }

    pub fn apply_batch(&mut self, batch: DecodedBatch<'_, '_>) -> Result<FlushReport, ReplayError> {
        let strings = batch.strings();
        let report = self.apply_records(batch.records(), |index| {
            strings.get(index).map(|text| text.units().collect())
        })?;
        batch.commit();
        Ok(report)
    }

    /// Apply the shared engine view. Its caller commits the journal decoder on success.
    pub fn apply_decoded(
        &mut self,
        batch: vellium_types::engine::DecodedBatch<'_>,
    ) -> Result<FlushReport, ReplayError> {
        self.apply_records(batch.records.iter().copied(), |index| {
            batch.strings.get(index as usize).map(|&text| text.into())
        })
    }

    fn apply_records(
        &mut self,
        records: impl ExactSizeIterator<Item = Record>,
        string: impl Fn(u32) -> Option<Box<[u16]>>,
    ) -> Result<FlushReport, ReplayError> {
        let mut accessibility = self
            .accessibility
            .as_ref()
            .map(|_| super::AccessibilityChanges::default());
        let mut changes = Changes {
            document: self,
            slots: Staged::default(),
            atoms: BTreeMap::new(),
            elements: FxHashMap::default(),
            sheets: BTreeMap::new(),
            listeners: self.window_listeners,
            focused: self.focused,
            top_layer_clock: self.top_layer_clock,
            leaving_top_layer: Vec::new(),
            taken_out: Vec::new(),
            selection: self.document_selection,
            scroll_commands: Vec::new(),
            image_sources: Vec::new(),
            released: Vec::new(),
            orphans: Vec::new(),
            child_lists: BTreeMap::new(),
            children: BTreeMap::new(),
            last_index: 0,
            marked: FxHashSet::default(),
            relocated: BTreeSet::new(),
        };
        let applied = records.len() as u32;
        let mut recheck_selection = false;
        for record in records {
            changes.apply(record, &string)?;
            if let Some(ax) = &mut accessibility {
                match record.op {
                    Opcode::Listeners
                    | Opcode::CanvasSubmit
                    | Opcode::DefineAtom
                    | Opcode::CreateElement
                    | Opcode::CreateText
                    | Opcode::CreateNode
                    | Opcode::CreateSheet
                    | Opcode::Release => {}
                    Opcode::Insert | Opcode::Remove => ax.pending = true,
                    Opcode::AttachShadow => {
                        ax.links.insert(NodeId::from_raw(record.b));
                        ax.pending = true;
                    }
                    Opcode::AssignSlot => {
                        ax.links.insert(NodeId::from_raw(record.a));
                        ax.pending = true;
                    }
                    // Only styles read these.
                    Opcode::SetState if record.c & !INTERACTION == 0 => ax.pending = true,
                    Opcode::SetValue
                    | Opcode::SetText
                    | Opcode::SetState
                    | Opcode::SetSelection
                    | Opcode::SetPreedit => {
                        let id = NodeId::from_raw(record.a);
                        ax.nodes.insert(id);
                        if record.op == Opcode::SetState {
                            ax.properties.insert(id);
                        }
                        ax.pending = true;
                    }
                    Opcode::SetAttr | Opcode::RemoveAttr => {
                        let atom = changes
                            .atoms
                            .get(&record.b)
                            .or_else(|| self.atoms.get(&record.b));
                        let name =
                            atom.map_or_else(String::new, |a| String::from_utf16_lossy(&a.value));
                        ax.attribute(NodeId::from_raw(record.a), &name);
                    }
                    Opcode::ScrollTo
                    | Opcode::SetStyle
                    | Opcode::SheetInsert
                    | Opcode::SheetDelete
                    | Opcode::AdoptSheet
                    | Opcode::DocumentSelection
                    | Opcode::SetInvoker
                    | Opcode::FontFace
                    | Opcode::CanvasSize => ax.pending = true,
                    Opcode::Focus => {
                        ax.rebuild_scope = true;
                        ax.pending = true;
                    }
                }
            }
            match record.op {
                Opcode::DocumentSelection => recheck_selection = false,
                Opcode::Remove | Opcode::Insert | Opcode::SetText | Opcode::Release => {
                    recheck_selection = changes.selection.is_some();
                }
                _ => {}
            }
        }
        changes.cut_off_orphans()?;
        // A compound DOM edit can cross a batch boundary before its repaired
        // projection arrives. Drop offsets and generations that ceased to exist.
        if recheck_selection
            && changes
                .selection
                .is_some_and(|s| changes.validate_selection(s).is_err())
        {
            changes.selection = None;
        }

        let Changes {
            slots,
            atoms,
            sheets,
            listeners,
            focused,
            top_layer_clock,
            leaving_top_layer,
            taken_out,
            selection,
            scroll_commands,
            image_sources,
            released,
            child_lists,
            mut children,
            relocated,
            ..
        } = changes;
        if let (Some(accumulated), Some(mut batch)) = (&mut self.accessibility, accessibility) {
            batch.children.clone_from(&children);
            batch.released.extend(&released);
            // Releasing the focused element takes the focus from it.
            if focused != self.focused {
                batch.rebuild_scope = true;
                batch.pending = true;
            }
            accumulated.changes.extend(batch);
        }
        self.queried.get_mut().clear();
        self.batch_rendered = !sheets.is_empty()
            || selection != self.document_selection
            || focused != self.focused
            || !image_sources.is_empty()
            // An animation starts again even if the element is back in its place.
            || !taken_out.is_empty()
            || self.renders(&slots);
        self.style_sources.sheets |= !sheets.is_empty();
        self.track_sheets(&slots);
        self.atoms.extend(atoms);
        self.sheets.extend(sheets);
        self.window_listeners = listeners;
        if focused != self.focused {
            // A field paints its caret and selection only while focused.
            self.layout_changes
                .content
                .extend(focused.into_iter().chain(self.focused));
        }
        self.focused = focused;
        self.top_layer_clock = top_layer_clock;
        self.leaving_top_layer.extend(leaving_top_layer);
        self.taken_out.extend(taken_out);
        self.document_selection = selection;
        self.scroll_commands.extend(scroll_commands);
        self.image_sources.extend(image_sources);
        for (parent, change) in child_lists {
            // Capture the old edge elements and emptiness once, even when several
            // batches change the child list before the next style read.
            let initial = if !self.structural_edits.contains_key(&parent) {
                let siblings = self.children(parent).unwrap_or_default();
                let mut elements = siblings.iter().copied().filter(|&child| {
                    self.node(child)
                        .is_some_and(|node| node.element().is_some())
                });
                let first = elements.next();
                let old_edges = [first, elements.next_back().or(first)];
                let has_text = |&child: &NodeId| {
                    matches!(self.node(child).map(|node| &node.kind),
                        Some(NodeKind::Text(text)) if !text.is_empty())
                };
                Some(StructuralEdit {
                    membership_changed: false,
                    following: BTreeSet::new(),
                    old_edges,
                    was_empty: first.is_none() && !siblings.iter().any(has_text),
                })
            } else {
                None
            };
            let edit = self
                .structural_edits
                .entry(parent)
                .or_insert_with(|| initial.expect("new structural edit"));
            edit.membership_changed |= change.membership_changed;
            edit.following.extend(change.following);
        }
        for change in children.values_mut() {
            let hidden = change.removed.iter().copied().filter(|&child| {
                // A style that layout has not seen says nothing of the box.
                !self.layout_changes.styles.contains(&child)
                    && self
                        .computed_style(child)
                        .is_some_and(|css| css.get_display().is_none())
            });
            change.hidden = hidden.collect();
        }
        self.snapshot_changes(&slots);
        let holders = self.holders.get_mut();
        for (slot, entry) in slots.entries {
            if !holders.is_empty() {
                let old = match self.slots.get(&slot) {
                    Some(Slot::Live(node)) => Some(&node.dom),
                    _ => None,
                };
                let new = match &entry {
                    Slot::Live(dom) => Some(dom),
                    _ => None,
                };
                holders.update(old, new);
            }
            let entry = match entry {
                Slot::Live(dom) => {
                    if let Some(tracking) = &mut self.accessibility {
                        if dom
                            .element()
                            .is_some_and(super::Element::accessibility_name_candidate)
                        {
                            tracking.names.insert(dom.id);
                        } else {
                            tracking.names.remove(&dom.id);
                        }
                    }
                    if let Some(Slot::Live(node)) = self.slots.get_mut(&slot)
                        && node.id == dom.id
                    {
                        if let (Some(old), Some(new)) = (node.element(), dom.element())
                            && (old.attrs != new.attrs || old.inline != new.inline)
                        {
                            self.selector_dirty.add(node);
                            self.selector_pending.add(node);
                            self.layout_changes.attributes.insert(node.id);
                            // No restyle tells of one that is not displayed, but
                            // a drawing elsewhere can show it.
                            if new.namespace == ns!(svg) && !node.has_data.get() {
                                self.layout_changes.content.insert(node.id);
                            }
                        }
                        if dom.children != node.dom.children {
                            self.layout_changes
                                .children
                                .entry(node.id)
                                .or_default()
                                .extend(children.remove(&node.id).unwrap_or_default());
                        }
                        if dom.affects_boxes(&node.dom) {
                            self.layout_changes.content.insert(node.id);
                        }
                        if (dom.parent, dom.links.assigned_slot)
                            != (node.dom.parent, node.dom.links.assigned_slot)
                            && dom.element().is_some()
                        {
                            self.layout_changes.moved.insert(node.id);
                        }
                        node.dom = dom;
                        continue;
                    }
                    self.has_shadow_roots |= matches!(dom.kind, NodeKind::ShadowRoot { .. });
                    let node = Node::new(dom);
                    if node.dom.element().is_some() {
                        self.selector_dirty.add(&node);
                        self.selector_pending.add(&node);
                    }
                    Slot::Live(node)
                }
                Slot::Vacant(generation) => Slot::Vacant(generation),
                Slot::Retired => Slot::Retired,
            };
            if let Some(Slot::Live(old)) = self.slots.insert(slot, entry)
                && self.gone.len() < MOST
            {
                self.gone.push(old);
            }
        }
        // The caller frees them when it has time, if there are many.
        if self.gone.len() < FEW {
            self.gone = Vec::new();
        }
        self.forget_released();
        for id in &released {
            if let Some(tracking) = &mut self.accessibility {
                tracking.names.remove(id);
            }
            self.snapshots.remove(id);
            self.containers.forget(*id);
            self.sheets.remove(&id.raw());
        }
        // Moving an ancestor moves the sheets below it too.
        self.style_sources.sheets |= !relocated.is_empty()
            && self.sheet_owners.iter().any(|&owner| {
                std::iter::successors(Some(owner), |&id| {
                    let node = self.node(id)?;
                    node.parent.or_else(|| shadow_host(node))
                })
                .any(|id| relocated.contains(&id))
            });
        self.relocated.extend(relocated);
        Ok(FlushReport { applied, released })
    }

    /// Whether staged nodes differ from their current state where the
    /// document renders them: on a node connected before or after the batch.
    fn renders(&self, slots: &Staged) -> bool {
        let staged = |id: NodeId| match slots.get(&id.slot()) {
            Some(Slot::Live(dom)) if dom.id == id => Some(dom),
            None => self.node(id).map(|node| &node.dom),
            _ => None,
        };
        let connected_after = |id: NodeId| {
            std::iter::successors(Some(id), |&id| {
                let node = staged(id)?;
                node.parent.or_else(|| shadow_host(node))
            })
            .any(|id| id == self.root)
        };
        slots.entries.iter().any(|(slot, entry)| {
            let prior = match self.slots.get(slot) {
                Some(Slot::Live(node)) => Some(&node.dom),
                _ => None,
            };
            match (entry, prior) {
                (Slot::Live(dom), Some(prior)) if prior.id == dom.id => {
                    !prior.same_content(dom)
                        && (self.is_connected(dom.id) || connected_after(dom.id))
                }
                (Slot::Live(dom), prior) => {
                    connected_after(dom.id)
                        || prior.is_some_and(|prior| self.is_connected(prior.id))
                }
                (_, prior) => prior.is_some_and(|prior| self.is_connected(prior.id)),
            }
        })
    }

    /// Notes which staged nodes hold style sheets, and whether the batch
    /// changes any of them.
    fn track_sheets(&mut self, slots: &Staged) {
        let owns = |id: Option<NodeId>| {
            id.and_then(|id| match slots.get(&id.slot()) {
                Some(Slot::Live(node)) => Some(node),
                Some(_) => None,
                None => self.node(id).map(|node| &node.dom),
            })
            .is_some_and(|node| node.element().is_some() && node.owns_sheets())
        };
        let mut sources = self.style_sources;
        let mut owners = Vec::new();
        for (slot, entry) in &slots.entries {
            let prior = match self.slots.get(slot) {
                Some(Slot::Live(node)) => Some(&node.dom),
                _ => None,
            };
            let staged = match entry {
                Slot::Live(node) => Some(node),
                _ => None,
            };
            // The sheets among the children of a shadow root tell by themselves.
            let same = |prior: &DomNode, staged: &DomNode| match staged.kind {
                NodeKind::ShadowRoot { .. } => {
                    prior.kind == staged.kind && *prior.links == *staged.links
                }
                _ => prior.same_content(staged),
            };
            for node in [prior, staged].into_iter().flatten() {
                let holds = node.owns_sheets();
                if holds {
                    owners.push((node.id, staged.is_some_and(|staged| staged.id == node.id)));
                }
                if holds || matches!(node.kind, NodeKind::Text(_)) && owns(node.parent) {
                    sources.sheets |= !matches!((prior, staged), (Some(prior), Some(staged))
                        if same(prior, staged));
                }
            }
            if let (Some(prior), Some(staged)) = (prior, staged) {
                sources.sheets |= prior.links.shadow_root != staged.links.shadow_root
                    || matches!(staged.kind, NodeKind::Document)
                        && prior.links.list != staged.links.list;
                sources.attributes |= prior.element().map(|element| &element.attrs)
                    != staged.element().map(|element| &element.attrs);
            } else {
                sources.attributes |= staged
                    .and_then(DomNode::element)
                    .is_some_and(|element| !element.attrs.is_empty());
            }
        }
        self.style_sources = sources;
        for (id, live) in owners {
            if live {
                self.sheet_owners.insert(id);
            } else {
                self.sheet_owners.remove(&id);
            }
        }
    }

    fn snapshot_changes(&mut self, slots: &Staged) {
        let staged = |id: NodeId| match slots.get(&id.slot()) {
            Some(Slot::Live(dom)) if dom.id == id => Some(dom),
            None => self.node(id).map(|node| &node.dom),
            _ => None,
        };
        let mut snapshots = BTreeSet::new();
        // The controls that an element around them can have disabled.
        let mut disabled_in = Vec::new();
        for (_, entry) in &slots.entries {
            let Slot::Live(dom) = entry else { continue };
            let id = dom.id;
            let Some(prior) = self.node(id) else { continue };
            let (Some(old), Some(new)) = (prior.element(), dom.element()) else {
                continue;
            };
            if old.form_state() != new.form_state()
                || old.attrs != new.attrs
                || old.inline != new.inline
            {
                snapshots.insert(id);
            }
            let disabled = ElementState::DISABLED.bits();
            let disabled_toggled = (old.form_state() ^ new.form_state()) & disabled != 0;
            let name = self.html_element(id);
            let legend_changed = name == Some("fieldset")
                && new.form_state() & disabled != 0
                && prior.children != dom.children
                && self.first_legend(id)
                    != dom.children.iter().copied().find(|&child| {
                        staged(child)
                            .and_then(DomNode::element)
                            .is_some_and(|element| {
                                element.namespace == ns!(html) && &*element.name == "legend"
                            })
                    });
            if (disabled_toggled && matches!(name, Some("fieldset" | "optgroup"))) || legend_changed
            {
                let mut pending = prior.children.clone();
                while let Some(child) = pending.pop() {
                    let Some(node) = self.node(child) else {
                        continue;
                    };
                    snapshots.insert(child);
                    if node.element().is_some_and(Element::can_be_disabled) {
                        disabled_in.push(child);
                    }
                    pending.extend(node.children.iter().copied());
                }
            }
        }
        if let Some(tracking) = &mut self.accessibility
            && !disabled_in.is_empty()
        {
            let changes = &mut tracking.changes;
            changes.nodes.extend(&disabled_in);
            changes.properties.extend(disabled_in);
            changes.pending = true;
        }
        for id in snapshots {
            if self.snapshots.contains_key(&id) {
                continue;
            }
            // An element that is not displayed has no style, but a `:has()`
            // above it can match it.
            if let Some(node) = self.node(id)
                && (node.has_data.get() || self.is_connected(id))
                && let Some(element) = node.element()
            {
                let snapshot = ElementSnapshot {
                    element: element.clone(),
                    inherited_disabled: self.inherited_disabled(id),
                };
                self.snapshots.insert(id, snapshot);
            }
        }
    }
}

impl Changes<'_> {
    fn apply(
        &mut self,
        record: Record,
        lookup_string: impl Fn(u32) -> Option<Box<[u16]>>,
    ) -> Result<(), ReplayError> {
        let Record { op, flags, a, b, c } = record;
        let id = NodeId::from_raw(a);
        let invalid = ReplayError::InvalidRecord(op);
        let string = |i| lookup_string(i).ok_or(ReplayError::MissingString(i));
        let valid_flags = match op {
            Opcode::DocumentSelection => {
                flags & !(DocumentSelection::CARET | DocumentSelection::UPSTREAM) == 0
            }
            Opcode::SetStyle => flags & !STYLE_IMPORTANT == 0,
            Opcode::SetSelection => flags & !SELECTION_FLAGS == 0,
            Opcode::FontFace => flags <= 2,
            _ => flags == 0,
        };
        if !valid_flags {
            return Err(invalid);
        }
        match op {
            Opcode::DefineAtom => self.define_atom(a, c, string(b)?),
            Opcode::CreateElement => {
                let (name, namespace) = match self.elements.get(&(b, c)) {
                    Some(names) => names.clone(),
                    None => {
                        let name = LocalName::from(utf8(&self.atom(b, &[1])?.value));
                        let namespace = if c == 0 {
                            ns!()
                        } else {
                            Namespace::from(utf8(&self.atom(c, &[4])?.value))
                        };
                        let names = (name, namespace);
                        self.elements.insert((b, c), names.clone());
                        names
                    }
                };
                self.create(
                    id,
                    NodeKind::Element(Rc::new(Element::new(name, namespace, b, c))),
                )
            }
            Opcode::CreateText if c == 0 => self.create(id, NodeKind::Text(string(b)?)),
            Opcode::CreateNode => {
                let kind = match (b, c) {
                    (8, _) => NodeKind::Comment(string(c)?),
                    (9, u32::MAX) => NodeKind::Document,
                    (10, _) => NodeKind::Doctype(string(c)?),
                    (11, owner) => {
                        let template = if owner == u32::MAX {
                            None
                        } else {
                            let owner = NodeId::from_raw(owner);
                            let node = self.node_mut(owner)?;
                            let is_template = node.element().is_some_and(|element| {
                                element.namespace == ns!(html) && &*element.name == "template"
                            });
                            if !is_template || node.links.template_content.is_some() {
                                return Err(invalid);
                            }
                            node.links.template_content = Some(id);
                            Some(owner)
                        };
                        NodeKind::Fragment { template }
                    }
                    _ => return Err(invalid),
                };
                self.create(id, kind)
            }
            Opcode::Insert => self.insert(id, NodeId::from_raw(b), NodeId::from_raw(c)),
            Opcode::Remove if c == 0 => self.remove(id, NodeId::from_raw(b)),
            Opcode::SetAttr => self.set_attr(id, b, Some(&string(c)?)),
            Opcode::RemoveAttr if c == 0 => self.set_attr(id, b, None),
            Opcode::SetText if c == 0 => {
                let text = string(b)?;
                let node = self.node_mut(id)?;
                match &mut node.kind {
                    NodeKind::Text(value) => {
                        let changed_empty = value.is_empty() != text.is_empty();
                        *value = text;
                        if changed_empty && let Some(parent) = node.parent {
                            self.child_lists.entry(parent).or_default();
                        }
                    }
                    NodeKind::Comment(value) => *value = text,
                    _ => return Err(invalid),
                }
                self.mark_dirty(id)
            }
            Opcode::SetStyle => {
                let name = LocalName::from(String::from_utf16_lossy(&self.atom(b, &[3])?.value));
                let value = string(c)?;
                let element = self.element_mut(id)?;
                if let Some(index) = element
                    .inline
                    .iter()
                    .position(|declaration| declaration.name == name)
                {
                    element.inline.remove(index);
                }
                // Keep an empty override so clearing a property also removes it
                // from a style attribute that supplied the original declaration.
                element.inline.push(InlineDeclaration {
                    name,
                    value,
                    important: flags & STYLE_IMPORTANT != 0,
                });
                self.mark_dirty(id)
            }
            Opcode::SetState
                if vellium_types::journal::ElementState::from_bits(b | c).is_some() =>
            {
                // A showing popover and a modal dialog are both top layer
                // elements; the one clock orders them against each other.
                let open = vellium_types::journal::ElementState::POPOVER_OPEN.bits()
                    | vellium_types::journal::ElementState::MODAL.bits();
                let clock = self.top_layer_clock;
                let element = self.element_mut(id)?;
                let was_open = element.state & open != 0;
                element.state = (element.state & !c) | (b & c);
                element.state_mask |= c;
                let is_open = element.state & open != 0;
                // The top layer is ordered by when each element joined it.
                if is_open && !was_open {
                    element.top_layer = Some(clock);
                    element.leaves_top_layer = false;
                    self.top_layer_clock += 1;
                } else if was_open && !is_open {
                    // Its style can keep it there until a transition ends.
                    element.leaves_top_layer = true;
                    self.leaving_top_layer.push(id);
                }
                self.mark_dirty(id)
            }
            Opcode::SetValue if c == 0 => {
                let value = string(b)?;
                let node = self.node(id)?;
                let element = node.element().ok_or(ReplayError::InvalidNode(id))?;
                let unchanged = if let Some(previous) = element.value.as_deref() {
                    previous == value.as_ref()
                } else if element.input_kind().is_some() {
                    element
                        .attr(&ns!(), &markup5ever::local_name!("value"))
                        .map_or(value.is_empty(), |attr| attr.value == value)
                } else if element.is_text_control() {
                    node.children
                        .iter()
                        .filter_map(|&child| match &self.node(child).ok()?.kind {
                            NodeKind::Text(text) => Some(text.iter()),
                            _ => None,
                        })
                        .flatten()
                        .copied()
                        .eq(value.iter().copied())
                } else {
                    false
                };
                let element = self.element_mut(id)?;
                if !unchanged && element.is_text_control() {
                    let end = value.len() as u32;
                    let edit = element.text_edit.get_or_insert_with(Box::default);
                    **edit = super::TextEdit {
                        start: end,
                        end,
                        ..Default::default()
                    };
                }
                element.value = Some(value);
                self.mark_dirty(id)
            }
            Opcode::DocumentSelection => {
                let payload = (c != NO_STRING).then(|| string(c)).transpose()?;
                let selection = DocumentSelection::decode(
                    record,
                    payload.as_deref().map(|s| s.iter().copied()),
                )
                .map_err(|_| invalid)?;
                if let Some(value) = selection {
                    self.validate_selection(value)?;
                }
                self.selection = selection;
                Ok(())
            }
            Opcode::SetSelection if b <= c => {
                let element = self.element_mut(id)?;
                if !element.is_text_control() {
                    return Err(invalid);
                }
                let edit = element.text_edit.get_or_insert_with(Box::default);
                edit.start = b;
                edit.end = c;
                edit.backward = flags & SELECTION_BACKWARD != 0;
                edit.upstream = flags & SELECTION_UPSTREAM != 0;
                Ok(())
            }
            Opcode::SetPreedit => {
                let text = string(b)?;
                let element = self.element_mut(id)?;
                if !element.is_text_control() || c as usize > text.len() {
                    return Err(invalid);
                }
                let edit = element.text_edit.get_or_insert_with(Box::default);
                edit.preedit = text;
                edit.cursor = c;
                Ok(())
            }
            Opcode::SheetInsert => {
                self.sheet_owner(id)?;
                let sheets = self.sheet(a);
                if b as usize > sheets.len() {
                    return Err(invalid);
                }
                sheets.insert(b as usize, string(c)?);
                Ok(())
            }
            Opcode::SheetDelete if c == 0 => {
                self.sheet_owner(id)?;
                let sheets = self.sheet(a);
                if b as usize >= sheets.len() {
                    return Err(invalid);
                }
                sheets.remove(b as usize);
                Ok(())
            }
            Opcode::ScrollTo => {
                let point = Point {
                    x: f32::from_bits(b),
                    y: f32::from_bits(c),
                };
                if !point.x.is_finite() || !point.y.is_finite() {
                    return Err(invalid);
                }
                self.node(id)?;
                self.scroll_commands.push(ScrollCommand::To(id, point));
                Ok(())
            }
            Opcode::Focus if c == 0 && b & !(FOCUS_BLUR | FOCUS_PREVENT_SCROLL) == 0 => {
                self.element_mut(id)?;
                if b & FOCUS_BLUR == 0 {
                    self.focused = Some(id);
                    if b & FOCUS_PREVENT_SCROLL == 0 {
                        self.scroll_commands.push(ScrollCommand::Focus(id));
                    }
                } else if self.focused == Some(id) {
                    self.focused = None;
                }
                Ok(())
            }
            Opcode::Release if b == 0 && c == 0 => self.release(id),
            Opcode::Listeners if b & !3 == 0 && c == 0 => {
                if id.is_none() {
                    self.listeners = b as u8;
                } else {
                    self.node_mut(id)?.listeners = b as u8;
                    self.mark_dirty(id)?;
                }
                Ok(())
            }
            Opcode::CanvasSubmit | Opcode::CanvasSize => {
                let element = self
                    .node(id)?
                    .element()
                    .ok_or(ReplayError::InvalidNode(id))?;
                if element.namespace != ns!(html)
                    || element.name != markup5ever::local_name!("canvas")
                {
                    return Err(invalid);
                }
                if op == Opcode::CanvasSize {
                    self.element_mut(id)?.canvas_size = Some([b, c]);
                }
                Ok(())
            }
            Opcode::FontFace if a != 0 => Ok(()),
            Opcode::AttachShadow if c == 0 => {
                let host = NodeId::from_raw(b);
                let node = self.node(host)?;
                if node.element().is_none() || node.links.shadow_root.is_some() {
                    return Err(invalid);
                }
                self.create(id, NodeKind::ShadowRoot { host })?;
                let children = self.node(host)?.children.clone();
                self.relocated.extend(children);
                self.node_mut(host)?.links.shadow_root = Some(id);
                // The host now renders its shadow tree in place of its children.
                self.relocated.insert(host);
                self.mark_dirty(host)
            }
            Opcode::AssignSlot if c == 0 => {
                if self.node(id)?.element().is_none() {
                    return Err(invalid);
                }
                if b == 0 {
                    // Without assigned nodes the slot renders its children.
                    let children = self.node(id)?.children.clone();
                    self.relocated.extend(children);
                    for slotted in std::mem::take(&mut self.node_mut(id)?.links.list) {
                        self.relocated.insert(slotted);
                        let node = self.node_mut(slotted)?;
                        if node.links.assigned_slot == Some(id) {
                            node.links.assigned_slot = None;
                        }
                    }
                } else {
                    let slotted = NodeId::from_raw(b);
                    let node = self.node(slotted)?;
                    if !matches!(node.kind, NodeKind::Element(_) | NodeKind::Text(_)) {
                        return Err(invalid);
                    }
                    let previous = node.links.assigned_slot;
                    if let Some(previous) = previous.filter(|&slot| slot != id)
                        && let Ok(previous) = self.node_mut(previous)
                    {
                        previous.links.list.retain(|&node| node != slotted);
                    }
                    if previous != Some(id) {
                        self.node_mut(slotted)?.links.assigned_slot = Some(id);
                        self.node_mut(id)?.links.list.push(slotted);
                    }
                    self.relocated.insert(slotted);
                    self.mark_dirty(slotted)?;
                }
                // Assigned nodes inherit from the slot, so restyle what it renders.
                self.relocated.insert(id);
                self.mark_dirty(id)
            }
            Opcode::CreateSheet if c == 0 => {
                let media = if b == NO_STRING {
                    None
                } else {
                    Some(string(b)?)
                };
                self.create(id, NodeKind::Sheet { media })
            }
            Opcode::AdoptSheet if c == 0 => {
                if !matches!(
                    self.node(id)?.kind,
                    NodeKind::Document | NodeKind::ShadowRoot { .. }
                ) {
                    return Err(invalid);
                }
                if b == 0 {
                    self.node_mut(id)?.links.list.clear();
                } else {
                    let sheet = NodeId::from_raw(b);
                    if !matches!(self.node(sheet)?.kind, NodeKind::Sheet { .. }) {
                        return Err(invalid);
                    }
                    self.node_mut(id)?.links.list.push(sheet);
                }
                Ok(())
            }
            Opcode::SetInvoker if c == 0 => {
                let invoker = (b != 0).then(|| NodeId::from_raw(b));
                self.element_mut(id)?.invoker = invoker;
                Ok(())
            }
            _ => Err(invalid),
        }
    }

    fn define_atom(&mut self, id: u32, kind: u32, value: Box<[u16]>) -> Result<(), ReplayError> {
        if id == 0 || !(1..=5).contains(&kind) || (kind == 5 && qualified(&value).is_none()) {
            return Err(ReplayError::InvalidAtom(id));
        }
        if let Some(old) = self.atoms.get(&id).or_else(|| self.document.atoms.get(&id)) {
            if old.kind != kind || old.value != value {
                return Err(ReplayError::InvalidAtom(id));
            }
        } else {
            let attribute = match kind {
                2 => Some((ns!(), LocalName::from(utf8(&value)))),
                5 => qualified(&value).map(|(namespace, name)| (namespace.into(), name.into())),
                _ => None,
            };
            let atom = Atom {
                kind,
                value,
                attribute,
            };
            self.atoms.insert(id, atom);
        }
        Ok(())
    }

    fn atom(&self, id: u32, kinds: &[u32]) -> Result<&Atom, ReplayError> {
        let atom = self
            .atoms
            .get(&id)
            .or_else(|| self.document.atoms.get(&id))
            .ok_or(ReplayError::MissingAtom(id))?;
        if !kinds.contains(&atom.kind) {
            return Err(ReplayError::InvalidAtom(id));
        }
        Ok(atom)
    }

    fn set_attr(
        &mut self,
        id: NodeId,
        atom_id: u32,
        value: Option<&[u16]>,
    ) -> Result<(), ReplayError> {
        let atom = self.atom(atom_id, &[2, 5])?;
        let name = atom.attribute.clone();
        let (namespace, name) = name.ok_or(ReplayError::InvalidAtom(atom_id))?;
        let style_attr = namespace == ns!() && name == markup5ever::local_name!("style");
        let image_attr = namespace == ns!() && matches!(&*name, "src" | "poster");
        let bitmap_dimension = namespace == ns!() && matches!(&*name, "width" | "height");
        let element = self.element_mut(id)?;
        let image_attr = image_attr && element.image_attribute().as_ref() == Some(&name);
        if bitmap_dimension && element.namespace == ns!(html) && &*element.name == "canvas" {
            element.canvas_size = None;
        }
        let old = element
            .attrs
            .iter()
            .position(|attr| attr.namespace == namespace && attr.name == name);
        if let Some(value) = value {
            let attr = Attribute {
                atom: atom_id,
                namespace,
                name,
                value: value.into(),
                scalar: utf8(value),
            };
            if let Some(index) = old {
                element.attrs[index] = attr;
            } else {
                // Most elements have one or two.
                if element.attrs.len() < 4 {
                    element.attrs.reserve_exact(1);
                }
                element.attrs.push(attr);
            }
        } else if let Some(index) = old {
            element.attrs.remove(index);
        }
        if style_attr {
            element.inline.clear();
        }
        if image_attr {
            element.image_generation = element
                .image_generation
                .checked_add(1)
                .ok_or(ReplayError::InvalidRecord(Opcode::SetAttr))?;
            element.blob_image_unavailable = false;
            let change = ImageSource {
                target: id,
                generation: element.image_generation,
                src: value.map(String::from_utf16_lossy),
            };
            self.image_sources.push(change);
        }
        self.mark_dirty(id)
    }

    fn validate_selection(&self, selection: DocumentSelection) -> Result<(), ReplayError> {
        let invalid = ReplayError::InvalidRecord(Opcode::DocumentSelection);
        if let Some(host) = selection.host
            && self.node(host)?.element().is_none()
        {
            return Err(invalid);
        }
        for ((id, offset), host) in [(selection.anchor, None), (selection.focus, selection.host)] {
            let node = self.node(id)?;
            let length = match &node.kind {
                NodeKind::Text(text) | NodeKind::Comment(text) => text.len(),
                NodeKind::Document | NodeKind::Element(_) | NodeKind::ShadowRoot { .. } => {
                    node.children.len()
                }
                _ => return Err(invalid),
            };
            if offset as usize > length {
                return Err(invalid);
            }
            let mut ancestor = node;
            let mut inside_host = host.is_none();
            loop {
                inside_host |= Some(ancestor.id) == host;
                if ancestor.id == self.document.root {
                    break;
                }
                let parent = ancestor.parent.or_else(|| shadow_host(ancestor));
                ancestor = self.node(parent.ok_or(invalid)?)?;
            }
            if !inside_host {
                return Err(invalid);
            }
        }
        if let Some([_, end]) = selection.composition {
            match &self.node(selection.focus.0)?.kind {
                NodeKind::Text(text) if end as usize <= text.len() => {}
                _ => return Err(invalid),
            }
        }
        Ok(())
    }

    fn node(&self, id: NodeId) -> Result<&DomNode, ReplayError> {
        match self.slots.get(&id.slot()) {
            Some(Slot::Live(node)) if node.id == id => Ok(node),
            None => self
                .document
                .node(id)
                .map(|node| &node.dom)
                .ok_or(ReplayError::InvalidNode(id)),
            _ => Err(ReplayError::InvalidNode(id)),
        }
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut DomNode, ReplayError> {
        let document = self.document;
        let slot = self.slots.get_or_insert(id.slot(), || {
            let node = document.node(id).ok_or(ReplayError::InvalidNode(id))?;
            Ok(Slot::Live(node.dom.clone()))
        })?;
        match slot {
            Slot::Live(node) if node.id == id => Ok(node),
            _ => Err(ReplayError::InvalidNode(id)),
        }
    }

    fn element_mut(&mut self, id: NodeId) -> Result<&mut Element, ReplayError> {
        match &mut self.node_mut(id)?.kind {
            NodeKind::Element(element) => Ok(Rc::make_mut(element)),
            _ => Err(ReplayError::InvalidNode(id)),
        }
    }

    fn sheet_owner(&self, id: NodeId) -> Result<(), ReplayError> {
        let node = self.node(id)?;
        let valid = matches!(node.kind, NodeKind::Sheet { .. })
            || node.element().is_some_and(|element| {
                (element.namespace == ns!(html) && matches!(&*element.name, "style" | "link"))
                    || (element.namespace == ns!(svg) && &*element.name == "style")
            });
        if valid {
            Ok(())
        } else {
            Err(ReplayError::InvalidNode(id))
        }
    }

    fn sheet(&mut self, id: u32) -> &mut Vec<Box<[u16]>> {
        self.sheets
            .entry(id)
            .or_insert_with(|| self.document.sheets.get(&id).cloned().unwrap_or_default())
    }

    fn create(&mut self, id: NodeId, kind: NodeKind) -> Result<(), ReplayError> {
        if id.slot() == 0 {
            return Err(ReplayError::InvalidNode(id));
        }
        let available = match self.slots.get(&id.slot()) {
            None => match self.document.slots.get(&id.slot()) {
                None => true,
                Some(Slot::Vacant(generation)) => *generation == id.generation(),
                _ => false,
            },
            _ => false,
        };
        if !available {
            return Err(ReplayError::SlotGeneration(id));
        }
        self.slots
            .insert(id.slot(), Slot::Live(DomNode::new(id, kind)));
        Ok(())
    }

    fn insert(&mut self, parent: NodeId, child: NodeId, before: NodeId) -> Result<(), ReplayError> {
        let parent_node = self.node(parent)?;
        let child_node = self.node(child)?;
        if !matches!(
            parent_node.kind,
            NodeKind::Document
                | NodeKind::Element(_)
                | NodeKind::Fragment { .. }
                | NodeKind::ShadowRoot { .. }
        ) || matches!(
            child_node.kind,
            NodeKind::Document
                | NodeKind::Fragment { .. }
                | NodeKind::ShadowRoot { .. }
                | NodeKind::Sheet { .. }
        ) || (matches!(child_node.kind, NodeKind::Doctype(_))
            && !matches!(parent_node.kind, NodeKind::Document))
            || self.parent(child_node).is_some()
        {
            return Err(ReplayError::InvalidInsert);
        }
        let mut ancestor = Some(parent);
        while let Some(id) = ancestor {
            if id == child {
                return Err(ReplayError::InvalidInsert);
            }
            // Nothing is in a node without children.
            if child_node.children.is_empty() {
                break;
            }
            ancestor = self.parent(self.node(id)?);
        }
        let index = if before.is_none() {
            parent_node.children.len()
        } else {
            self.node(before)?;
            self.child_index(&parent_node.children, before)
                .ok_or(ReplayError::InvalidInsert)?
        };
        let prev = index
            .checked_sub(1)
            .map(|index| parent_node.children[index]);
        let next = parent_node.children.get(index).copied();
        // Appending needs no search, so what is put in the new children
        // between two inserts does not lose the place.
        if !before.is_none() {
            self.last_index = index;
        }
        self.node_mut(parent)?.children.insert(index, child);
        let child_node = self.node_mut(child)?;
        child_node.parent = Some(parent);
        child_node.place.set(index as u32);
        child_node.prev = prev;
        child_node.next = next;
        if let Some(prev) = prev {
            self.node_mut(prev)?.next = Some(child);
        }
        if let Some(next) = next {
            self.node_mut(next)?.prev = Some(child);
        }
        self.record_child_list_change(parent, child, next)?;
        // Layout reads the whole list of a new parent, and only accessibility its changes.
        let is_read = !self.is_new(parent) || self.document.accessibility.is_some();
        if is_read && self.takes_part_in_layout(child)? {
            self.children.entry(parent).or_default().insert(child);
        }
        self.mark_dirty(child)
    }

    /// Whether this batch made the node.
    fn is_new(&self, id: NodeId) -> bool {
        self.document.node(id).is_none()
    }

    fn child_index(&self, children: &[NodeId], child: NodeId) -> Option<usize> {
        let mut near = self.last_index.saturating_sub(1)..self.last_index + 2;
        near.find(|&index| children.get(index) == Some(&child))
            .or_else(|| children.iter().position(|&id| id == child))
    }

    fn takes_part_in_layout(&self, child: NodeId) -> Result<bool, ReplayError> {
        let kind = &self.node(child)?.kind;
        Ok(matches!(kind, NodeKind::Element(_) | NodeKind::Text(_)))
    }

    fn record_child_list_change(
        &mut self,
        parent: NodeId,
        child: NodeId,
        next: Option<NodeId>,
    ) -> Result<(), ReplayError> {
        // A tree made in this batch has no styles that its edits could change.
        // It gets them all when its topmost node goes into an older one.
        if self.is_new(parent) && self.is_new(child) {
            return Ok(());
        }
        match &self.node(child)?.kind {
            NodeKind::Element(_) => {
                let mut following = next;
                while let Some(id) = following {
                    let node = self.node(id)?;
                    if node.element().is_some() {
                        break;
                    }
                    following = node.next;
                }
                let change = self.child_lists.entry(parent).or_default();
                change.membership_changed = true;
                change.following.extend(following);
                self.relocated.insert(child);
            }
            NodeKind::Text(text) if !text.is_empty() => {
                self.child_lists.entry(parent).or_default();
            }
            _ => {}
        }
        Ok(())
    }

    fn remove(&mut self, parent: NodeId, child: NodeId) -> Result<(), ReplayError> {
        let child_node = self.node(child)?;
        if child_node.parent != Some(parent) {
            return Err(ReplayError::InvalidRemove);
        }
        let (prev, next) = (child_node.prev, child_node.next);
        let styled = self
            .document
            .node(child)
            .is_some_and(|node| node.has_data.get());
        if styled {
            self.taken_out.push(child);
        }
        let index = self
            .child_index(&self.node(parent)?.children, child)
            .ok_or(ReplayError::InvalidRemove)?;
        self.node_mut(parent)?.children.remove(index);
        self.last_index = index;
        let node = self.node_mut(child)?;
        node.parent = None;
        node.prev = None;
        node.next = None;
        if let Some(prev) = prev {
            self.node_mut(prev)?.next = next;
        }
        if let Some(next) = next {
            self.node_mut(next)?.prev = prev;
        }
        self.record_child_list_change(parent, child, next)?;
        if self.takes_part_in_layout(child)? {
            self.children.entry(parent).or_default().remove(child);
        }
        self.mark_dirty(child)?;
        self.mark_dirty(parent)
    }

    fn release(&mut self, id: NodeId) -> Result<(), ReplayError> {
        let node = self.node(id)?;
        if id == self.document.root || self.parent(node).is_some() {
            return Err(ReplayError::InvalidRelease(id));
        }
        // A detached parent can be finalized before its children. Break the
        // mirror's links without acknowledging ids JS did not release.
        let children = SmallVec::<[NodeId; 8]>::from_slice(&node.children);
        let shadow_root = node.links.shadow_root;
        let template_content = node.links.template_content;
        let template = match node.kind {
            NodeKind::Fragment { template } => template,
            _ => None,
        };
        let host = match node.kind {
            NodeKind::ShadowRoot { host } => Some(host),
            _ => None,
        };
        let (slot, list) = (node.links.assigned_slot, node.links.list.clone());
        if let Some(content) = template_content {
            self.node_mut(content)?.kind = NodeKind::Fragment { template: None };
        }
        if let Some(template) = template {
            self.node_mut(template)?.links.template_content = None;
        }
        // A host and its shadow root are released in either order. The links
        // that remain refer to the released id, which no lookup matches.
        if let Some(host) = host
            && let Ok(host) = self.node_mut(host)
            && host.links.shadow_root == Some(id)
        {
            host.links.shadow_root = None;
        }
        if let Some(slot) = slot
            && let Ok(slot) = self.node_mut(slot)
        {
            slot.links.list.retain(|&node| node != id);
        }
        for slotted in list {
            if let Ok(node) = self.node_mut(slotted)
                && node.links.assigned_slot == Some(id)
            {
                node.links.assigned_slot = None;
            }
        }
        // Layout has no use for what was in a node that is gone.
        let reports = self.document.accessibility.is_some();
        for child in children {
            self.node(child)?;
            self.orphans.push(child);
            if reports {
                self.children.entry(id).or_default().remove(child);
            }
        }
        // Nothing leads from a released host to its shadow tree.
        if let Some(root) = shadow_root.filter(|_| reports) {
            self.children.entry(id).or_default().remove(root);
        }
        let slot = id
            .generation()
            .checked_add(1)
            .map_or(Slot::Retired, Slot::Vacant);
        self.slots.insert(id.slot(), slot);
        self.focused = self.focused.filter(|&value| value != id);
        self.released.push(id);
        Ok(())
    }

    /// The parent of a node, if that is still there.
    fn parent(&self, node: &DomNode) -> Option<NodeId> {
        node.parent.filter(|&parent| self.node(parent).is_ok())
    }

    fn cut_off_orphans(&mut self) -> Result<(), ReplayError> {
        for id in std::mem::take(&mut self.orphans) {
            if let Ok(node) = self.node(id)
                && node.parent.is_some()
                && self.parent(node).is_none()
            {
                let node = self.node_mut(id)?;
                node.parent = None;
                node.prev = None;
                node.next = None;
            }
        }
        Ok(())
    }

    fn mark_dirty(&mut self, id: NodeId) -> Result<(), ReplayError> {
        let node = self.node_mut(id)?;
        node.dirty |= ALL_DIRTY;
        let mut ancestor = node.parent.or_else(|| shadow_host(node));
        while let Some(id) = ancestor
            && self.marked.insert(id)
        {
            let Ok(node) = self.node_mut(id) else {
                // The host of a shadow root can be released first.
                break;
            };
            node.descendants |= ALL_DIRTY;
            ancestor = node.parent.or_else(|| shadow_host(node));
        }
        Ok(())
    }
}

fn shadow_host(node: &DomNode) -> Option<NodeId> {
    match node.kind {
        NodeKind::ShadowRoot { host } => Some(host),
        _ => None,
    }
}

fn qualified(value: &[u16]) -> Option<(String, String)> {
    let cut = value.iter().position(|&unit| unit == 0)?;
    let namespace = &value[..cut];
    let name = &value[cut + 1..];
    if namespace.is_empty() || name.is_empty() || name.contains(&0) {
        return None;
    }
    let name = String::from_utf16_lossy(name);
    let local = name.rsplit(':').next()?.to_owned();
    (!local.is_empty()).then(|| (String::from_utf16_lossy(namespace), local))
}

#[cfg(test)]
mod tests {
    use style::context::QuirksMode;
    use vellium_journal::{BatchWriter, Operand};

    use super::*;

    const ROOT: u32 = 1;
    const CHILD: u32 = 2;
    const TEXT: u32 = 3;
    const SURROGATE: &[u16] = &[0xd800];

    fn setup() -> (Document, BatchDecoder) {
        let id = NodeId::from_raw(ROOT);
        (
            Document::new(id, QuirksMode::NoQuirks).unwrap(),
            BatchDecoder::new(id).unwrap(),
        )
    }

    fn flush(
        doc: &mut Document,
        decoder: &mut BatchDecoder,
        records: &[(Opcode, u32, Operand<'_>, u32)],
    ) -> Result<FlushReport, ReplayError> {
        let mut writer = BatchWriter::new();
        for &(op, a, b, c) in records {
            writer.record(op, 0, a, b, c).unwrap();
        }
        doc.apply_journal(decoder, &writer.finish()[0])
    }

    #[test]
    fn utf8_text_is_what_decoding_gives() {
        for text in ["", "class", "\0\u{7f}", "caf\u{e9}", "\u{80}", "a\u{1f600}"] {
            let units: Vec<_> = text.encode_utf16().collect();
            assert_eq!(utf8(&units), text);
        }
        assert_eq!(utf8(&[0x61, 0xd800]), "a\u{fffd}");
    }

    #[test]
    fn accessibility_invalidation_only_tracks_successful_active_transactions() {
        let (mut doc, mut decoder) = setup();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateText, TEXT, "a".into(), 0),
                (Opcode::Insert, ROOT, TEXT.into(), 0),
            ],
        )
        .unwrap();
        assert!(doc.accessibility_changes().is_none());
        doc.set_accessibility_tracking(true);
        let record = Record {
            op: Opcode::SetText,
            flags: 0,
            a: TEXT,
            b: 0,
            c: 0,
        };
        let bad = Record { a: CHILD, ..record };
        let apply = |doc: &mut Document, records: &[Record]| {
            doc.apply_decoded(vellium_types::engine::DecodedBatch {
                records,
                strings: &[&[98u16]],
                staged_bytes: &[],
            })
        };
        assert!(apply(&mut doc, &[record, bad]).is_err());
        assert!(!doc.accessibility_changes().unwrap().pending);
        apply(&mut doc, &[record]).unwrap();
        let dirt = doc.take_accessibility_changes().unwrap();
        assert_eq!(dirt.nodes, BTreeSet::from([NodeId::from_raw(TEXT)]));
        assert!(!dirt.rebuild_scope);
        assert!(!doc.accessibility_changes().unwrap().pending);
        let hover = ElementState::HOVER.bits();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::DefineAtom, 1, "div".into(), 1),
                (Opcode::DefineAtom, 2, "class".into(), 2),
                (Opcode::CreateElement, CHILD, 1.into(), 0),
                (Opcode::Insert, ROOT, CHILD.into(), 0),
            ],
        )
        .unwrap();
        let dirt = doc.take_accessibility_changes().unwrap();
        assert!(dirt.pending && !dirt.rebuild_scope);
        let inserted = &dirt.children[&NodeId::from_raw(ROOT)].inserted;
        assert_eq!(*inserted, BTreeSet::from([NodeId::from_raw(CHILD)]));
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetAttr, 0, CHILD, 2, "active")
            .unwrap();
        writer
            .record(Opcode::SetState, 0, CHILD, hover, hover)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let dirt = doc.take_accessibility_changes().unwrap();
        assert!(dirt.pending && !dirt.rebuild_scope && dirt.nodes.is_empty());
        doc.set_accessibility_tracking(false);
        assert!(doc.accessibility_changes().is_none());
    }

    #[test]
    fn layout_changes_name_the_children_put_in_and_taken_out() {
        let (mut doc, mut decoder) = setup();
        let mut create = vec![
            (Opcode::DefineAtom, 1, "div".into(), 1),
            (Opcode::CreateElement, CHILD, 1.into(), 0),
            (Opcode::Insert, ROOT, CHILD.into(), 0),
        ];
        for node in 3..8 {
            create.push((Opcode::CreateText, node, "a".into(), 0));
        }
        for node in 3..6 {
            create.push((Opcode::Insert, CHILD, node.into(), 0));
        }
        flush(&mut doc, &mut decoder, &create).unwrap();
        doc.take_layout_changes();
        // Taken out, moved to the end, put in, and put in and taken out again,
        // over two batches.
        let first = [
            (Opcode::Remove, CHILD, 3.into(), 0),
            (Opcode::Remove, CHILD, 4.into(), 0),
            (Opcode::Insert, CHILD, 7.into(), 0),
        ];
        let second = [
            (Opcode::Insert, CHILD, 4.into(), 0),
            (Opcode::Remove, CHILD, 7.into(), 0),
            (Opcode::Insert, CHILD, 6.into(), 5),
        ];
        flush(&mut doc, &mut decoder, &first).unwrap();
        flush(&mut doc, &mut decoder, &second).unwrap();
        let changes = doc.take_layout_changes();
        let ids = |ids: &[u32]| ids.iter().copied().map(NodeId::from_raw).collect();
        let children = &changes.children[&NodeId::from_raw(CHILD)];
        assert_eq!(children.inserted, ids(&[4, 6]));
        assert_eq!(children.removed, ids(&[3, 4]));
        assert_eq!(changes.children.len(), 1);
        assert!(!changes.content.contains(&NodeId::from_raw(CHILD)));
    }

    /// The place of each edit is near the last one, far from it, or in another
    /// list of another length.
    #[test]
    fn children_keep_their_order_wherever_the_edits_are() {
        let (mut doc, mut decoder) = setup();
        let mut records = vec![(Opcode::DefineAtom, 1, "div".into(), 1)];
        let mut lists = [(CHILD, Vec::new()), (3, Vec::new())];
        for (parent, _) in &lists {
            records.push((Opcode::CreateElement, *parent, 1.into(), 0));
            records.push((Opcode::Insert, ROOT, (*parent).into(), 0));
        }
        let mut place = 0;
        for step in 0..600_usize {
            let (parent, list) = &mut lists[usize::from(step % 7 == 0)];
            place = match step % 5 {
                0 => step * 31,
                1 | 2 => place + 1,
                3 => place,
                _ => place.saturating_sub(1),
            } % (list.len() + 1);
            if step % 3 == 2 && place < list.len() {
                let child: u32 = list.remove(place);
                records.push((Opcode::Remove, *parent, child.into(), 0));
            } else {
                let child = 10 + step as u32;
                let before = list.get(place).copied().unwrap_or(0);
                records.push((Opcode::CreateText, child, "a".into(), 0));
                records.push((Opcode::Insert, *parent, child.into(), before));
                list.insert(place, child);
            }
        }
        for part in records.chunks(100) {
            flush(&mut doc, &mut decoder, part).unwrap();
        }
        for (parent, list) in lists {
            let children = &doc.node(NodeId::from_raw(parent)).unwrap().children;
            assert_eq!(children.iter().map(|id| id.raw()).collect::<Vec<_>>(), list);
        }
    }

    #[test]
    fn indexed_name_sources_follow_committed_attributes_and_releases() {
        let (mut doc, mut decoder) = setup();
        let id = NodeId::from_raw(CHILD);
        let create = [
            (Opcode::DefineAtom, 1, "div".into(), 1),
            (Opcode::DefineAtom, 2, "id".into(), 2),
            (Opcode::CreateElement, CHILD, 1.into(), 0),
        ];
        flush(&mut doc, &mut decoder, &create).unwrap();
        assert!(doc.accessibility_name_candidates().is_none());
        doc.set_accessibility_tracking(true);
        let remove = (Opcode::RemoveAttr, CHILD, 2.into(), 0);
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetAttr, 0, CHILD, 2, "source")
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        assert!(doc.accessibility_name_candidates().unwrap().contains(&id));
        assert!(
            flush(
                &mut doc,
                &mut decoder,
                &[remove, (Opcode::Remove, ROOT, CHILD.into(), 0)]
            )
            .is_err()
        );
        assert!(doc.accessibility_name_candidates().unwrap().contains(&id));
        flush(&mut doc, &mut decoder, &[remove]).unwrap();
        assert!(doc.accessibility_name_candidates().unwrap().is_empty());
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Release, CHILD, 0.into(), 0)],
        )
        .unwrap();
        assert!(
            doc.take_accessibility_changes()
                .unwrap()
                .released
                .contains(&id)
        );
        doc.set_accessibility_tracking(false);
        assert!(doc.accessibility_name_candidates().is_none());
    }

    #[test]
    fn release_acknowledges_ids_and_only_allows_reuse_in_the_following_flush() {
        let (mut doc, mut decoder) = setup();
        let text = NodeId::from_raw(TEXT);
        let create = (Opcode::CreateText, TEXT, SURROGATE.into(), 0);
        flush(&mut doc, &mut decoder, &[create]).unwrap();
        assert_eq!(doc.text(text), Some(SURROGATE));
        let next = NodeId::new(TEXT, 1).unwrap();
        let release = (Opcode::Release, TEXT, 0.into(), 0);
        let reuse = (Opcode::CreateText, next.raw(), SURROGATE.into(), 0);
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[release, reuse]),
            Err(ReplayError::Journal(_))
        ));
        assert!(doc.text(text).is_some());
        assert_eq!(
            flush(&mut doc, &mut decoder, &[release]).unwrap().released,
            vec![text]
        );
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[create]),
            Err(ReplayError::Journal(_))
        ));
        flush(&mut doc, &mut decoder, &[reuse]).unwrap();
        let stale = (Opcode::SetText, TEXT, SURROGATE.into(), 0);
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[stale]),
            Err(ReplayError::Journal(_))
        ));
        assert_eq!(doc.text(next), Some(SURROGATE));
    }

    #[test]
    fn document_selection_replays_in_order_and_rolls_back_on_invalid_boundaries() {
        let (mut doc, mut decoder) = setup();
        let mut writer = BatchWriter::new();
        let tag = writer
            .intern(vellium_types::journal::AtomKind::Tag, &[100])
            .unwrap();
        writer
            .record(Opcode::CreateElement, 0, CHILD, tag, 0)
            .unwrap();
        writer.record(Opcode::Insert, 0, ROOT, CHILD, 0).unwrap();
        writer.record(Opcode::CreateText, 0, TEXT, "💡", 0).unwrap();
        writer.record(Opcode::Insert, 0, CHILD, TEXT, 0).unwrap();
        let payload: &[u16] = &[2, 0, 0, 0, CHILD as u16, 0];
        writer
            .record(Opcode::DocumentSelection, 2, TEXT, CHILD, payload)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let saved = doc.document_selection().unwrap();
        assert_eq!(saved.anchor, (NodeId::from_raw(TEXT), 2));
        assert_eq!(saved.focus, (NodeId::from_raw(CHILD), 0));
        assert_eq!(saved.host, Some(NodeId::from_raw(CHILD)));
        assert!(saved.upstream && !saved.caret);

        let direct = |doc: &mut Document, records: &[Record], units: &[u16]| {
            doc.apply_decoded(vellium_types::engine::DecodedBatch {
                records,
                strings: &[units],
                staged_bytes: &[],
            })
        };
        let clear = Record {
            op: Opcode::DocumentSelection,
            flags: 0,
            a: 0,
            b: 0,
            c: NO_STRING,
        };
        let set = Record {
            flags: 0,
            a: TEXT,
            b: CHILD,
            c: 0,
            ..clear
        };
        for (bad, units) in [
            (set, &[3, 0, 0, 0, 0, 0][..]),       // UTF-16 offset
            (set, &[0, 0, 2, 0, 0, 0]),           // child index
            (set, &[0, 0, 0, 0, TEXT as u16, 0]), // host kind
            (Record { b: ROOT, ..set }, payload), // focus outside host
            (Record { flags: 1, ..set }, payload),
            (Record { flags: 4, ..set }, payload),
            (Record { c: 1, ..set }, payload),
            (set, &[]),
        ] {
            assert!(direct(&mut doc, &[clear, bad], units).is_err());
            assert_eq!(doc.document_selection(), Some(saved));
        }
        let (mut other, _) = setup();
        assert!(direct(&mut other, &[set], payload).is_err());
        direct(
            &mut other,
            &[Record {
                a: ROOT,
                b: ROOT,
                ..set
            }],
            &[0; 6],
        )
        .unwrap();
        assert_eq!(doc.document_selection(), Some(saved));

        direct(&mut doc, &[set], payload).unwrap();
        assert!(doc.batch_rendered(), "focus affinity changed");
        direct(&mut doc, &[set], payload).unwrap();
        assert!(!doc.batch_rendered(), "identical projection");
        direct(&mut doc, &[clear], &[]).unwrap();
        assert!(doc.batch_rendered());
        assert_eq!(doc.document_selection(), None);
        let caret = Record {
            a: CHILD,
            b: CHILD,
            flags: 3,
            ..set
        };
        direct(&mut doc, &[caret], &[0, 0, 0, 0, CHILD as u16, 0]).unwrap();
        assert!(doc.document_selection().unwrap().caret);

        direct(&mut doc, &[set], payload).unwrap();
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::SetText, TEXT, "".into(), 0)],
        )
        .unwrap();
        assert_eq!(doc.document_selection(), None);
        let collapsed = &[0, 0, 0, 0, 0, 0];
        direct(&mut doc, &[set], collapsed).unwrap();
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Remove, ROOT, CHILD.into(), 0)],
        )
        .unwrap();
        assert_eq!(doc.document_selection(), None);
        assert!(direct(&mut doc, &[set], collapsed).is_err());
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::Remove, CHILD, TEXT.into(), 0),
                (Opcode::Release, TEXT, 0.into(), 0),
            ],
        )
        .unwrap();
        let next = NodeId::new(TEXT, 1).unwrap().raw();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateText, next, "".into(), 0),
                (Opcode::Insert, ROOT, next.into(), 0),
            ],
        )
        .unwrap();
        assert!(direct(&mut doc, &[Record { b: ROOT, ..set }], collapsed).is_err());
    }

    #[test]
    fn elements_that_come_and_go_without_a_restyle_do_not_pile_up() {
        let mut document = Document::new(NodeId::from_raw(1), QuirksMode::NoQuirks).unwrap();
        let name: Vec<u16> = "p".encode_utf16().collect();
        let mut apply = |records: &[(Opcode, u32, u32, u32)]| {
            let records: Vec<_> = (records.iter())
                .map(|&(op, a, b, c)| Record {
                    op,
                    flags: 0,
                    a,
                    b,
                    c,
                })
                .collect();
            let batch = vellium_types::engine::DecodedBatch {
                records: &records,
                strings: &[&name],
                staged_bytes: &[],
            };
            document.apply_decoded(batch).unwrap();
            document
                .selector_dirty
                .0
                .len()
                .max(document.selector_pending.0.len())
        };
        apply(&[
            (Opcode::DefineAtom, 1, 0, 1),
            (Opcode::CreateElement, 9, 1, 0),
        ]);
        let mut most = 0;
        for round in 0..100 {
            for slot in 10..30 {
                let id = NodeId::new(slot, round).unwrap().raw();
                apply(&[(Opcode::CreateElement, id, 1, 0)]);
                most = most.max(apply(&[(Opcode::Release, id, 0, 0)]));
            }
        }
        assert!(most <= 2 * document.slots.capacity(), "{most} are waiting");
        // The one that stayed is among them once.
        let waits = document.selector_dirty.0.iter();
        assert_eq!(waits.filter(|id| id.raw() == 9).count(), 1);
    }

    #[test]
    fn retires_wrapped_slots() {
        let (mut doc, mut decoder) = setup();
        for generation in 0..=u8::MAX {
            let id = NodeId::new(TEXT, generation).unwrap();
            flush(
                &mut doc,
                &mut decoder,
                &[
                    (Opcode::CreateText, id.raw(), SURROGATE.into(), 0),
                    (Opcode::Release, id.raw(), 0.into(), 0),
                ],
            )
            .unwrap();
        }
        let create = (Opcode::CreateText, TEXT, SURROGATE.into(), 0);
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[create]),
            Err(ReplayError::Journal(_))
        ));
        assert!(doc.text(NodeId::from_raw(TEXT)).is_none());
    }

    #[test]
    fn reports_batches_that_change_the_rendered_document() {
        const DIV: u32 = 8;
        const TITLE: u32 = 9;
        const CURSOR: u32 = 10;
        const DETACHED: u32 = 4;
        let (mut doc, mut decoder) = setup();
        let mut apply = |records: &[(Opcode, u32, Operand<'_>, Operand<'_>)]| {
            let mut writer = BatchWriter::new();
            for &(op, a, b, c) in records {
                writer.record(op, 0, a, b, c).unwrap();
            }
            doc.apply_journal(&mut decoder, &writer.finish()[0])
                .unwrap();
            doc.batch_rendered()
        };
        let style = |id, value| (Opcode::SetStyle, id, CURSOR.into(), value);
        let attr = |id, value| (Opcode::SetAttr, id, TITLE.into(), value);

        assert!(apply(&[
            (Opcode::DefineAtom, DIV, "div".into(), 1.into()),
            (Opcode::DefineAtom, TITLE, "title".into(), 2.into()),
            (Opcode::DefineAtom, CURSOR, "cursor".into(), 3.into()),
            (Opcode::CreateElement, CHILD, DIV.into(), 0.into()),
            (Opcode::Insert, ROOT, CHILD.into(), 0.into()),
            style(CHILD, "move".into()),
        ]));
        assert!(
            !apply(&[style(CHILD, "".into()), style(CHILD, "move".into())]),
            "a property cleared and set back in one batch"
        );
        assert!(
            !apply(&[
                attr(CHILD, "a".into()),
                (Opcode::RemoveAttr, CHILD, TITLE.into(), 0.into())
            ]),
            "an attribute added and removed in one batch"
        );
        assert!(apply(&[style(CHILD, "grab".into())]));

        assert!(
            !apply(&[
                (Opcode::CreateElement, DETACHED, DIV.into(), 0.into()),
                attr(DETACHED, "a".into()),
                style(DETACHED, "move".into()),
            ]),
            "a detached element"
        );
        assert!(apply(&[(Opcode::Insert, CHILD, DETACHED.into(), 0.into())]));
        assert!(apply(&[attr(DETACHED, "b".into())]));
        assert!(apply(&[(Opcode::Remove, CHILD, DETACHED.into(), 0.into())]));
        assert!(!apply(&[attr(DETACHED, "c".into())]));
        assert!(!apply(&[(Opcode::Release, DETACHED, 0.into(), 0.into())]));
    }

    #[test]
    fn reports_which_batches_change_the_text_styles_come_from() {
        use crate::StyleSources;
        // Atoms, then nodes.
        const DIV: u32 = 8;
        const STYLE: u32 = 9;
        const NAME: u32 = 10;
        const HTML: u32 = 11;
        const BOX: u32 = 4;
        const SHEET: u32 = 5;
        const CSS: u32 = 6;
        const TEXT: u32 = 7;
        let (mut doc, mut decoder) = setup();
        let mut apply = |records: &[(Opcode, u32, Operand<'_>, Operand<'_>)]| {
            let mut writer = BatchWriter::new();
            for &(op, a, b, c) in records {
                writer.record(op, 0, a, b, c).unwrap();
            }
            doc.apply_journal(&mut decoder, &writer.finish()[0])
                .unwrap();
            doc.take_style_sources()
        };
        let none = StyleSources::default();
        let sheets = StyleSources {
            sheets: true,
            ..none
        };
        let insert = |parent, child: u32| (Opcode::Insert, parent, child.into(), 0.into());
        let remove = |parent, child: u32| (Opcode::Remove, parent, child.into(), 0.into());
        let text = |id, value| (Opcode::SetText, id, value, 0.into());

        // A cascade has to read a new document, and one with its first sheet.
        assert!(
            apply(&[
                (Opcode::DefineAtom, DIV, "div".into(), 1.into()),
                (Opcode::DefineAtom, STYLE, "style".into(), 1.into()),
                (Opcode::DefineAtom, NAME, "style".into(), 2.into()),
                (
                    Opcode::DefineAtom,
                    HTML,
                    "http://www.w3.org/1999/xhtml".into(),
                    4.into(),
                ),
                (Opcode::CreateElement, CHILD, DIV.into(), HTML.into()),
                (Opcode::CreateElement, BOX, DIV.into(), HTML.into()),
                (Opcode::CreateElement, SHEET, STYLE.into(), HTML.into()),
                (Opcode::CreateText, CSS, "a {}".into(), 0.into()),
                (Opcode::CreateText, TEXT, "words".into(), 0.into()),
                insert(SHEET, CSS),
                insert(BOX, SHEET),
                insert(CHILD, TEXT),
                insert(ROOT, CHILD),
            ])
            .sheets
        );
        assert_eq!(apply(&[text(TEXT, "other words".into())]), none);
        assert_eq!(
            apply(&[(Opcode::SetAttr, CHILD, NAME.into(), "color: red".into())]),
            StyleSources {
                attributes: true,
                ..none
            }
        );
        assert_eq!(apply(&[insert(CHILD, BOX)]), sheets, "an ancestor attached");
        assert_eq!(apply(&[text(CSS, "b {}".into())]), sheets);
        assert_eq!(apply(&[text(TEXT, "words".into())]), none);
        assert_eq!(apply(&[remove(CHILD, BOX)]), sheets, "an ancestor removed");
        assert_eq!(apply(&[remove(CHILD, TEXT)]), none);

        // A shadow root has sheets of its own, but not in every child.
        const SHADOW: u32 = 12;
        let attach = (Opcode::AttachShadow, SHADOW, CHILD.into(), 0.into());
        assert_eq!(apply(&[attach]), sheets, "a shadow root");
        assert_eq!(apply(&[insert(SHADOW, TEXT)]), none);
        assert_eq!(apply(&[remove(SHADOW, TEXT)]), none);
        assert_eq!(apply(&[insert(SHADOW, BOX)]), sheets, "a sheet in one");
        assert_eq!(apply(&[remove(SHADOW, BOX)]), sheets, "a sheet out of one");
    }

    #[test]
    fn malformed_topology_rolls_back_decoder_and_mirror() {
        let (mut doc, mut decoder) = setup();
        let text = NodeId::from_raw(TEXT);
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateText, TEXT, SURROGATE.into(), 0),
                (Opcode::Insert, ROOT, TEXT.into(), 0),
            ],
        )
        .unwrap();
        let malformed = [
            (Opcode::DefineAtom, 8, "div".into(), 1),
            (Opcode::CreateElement, CHILD, 8.into(), 0),
            (Opcode::Remove, ROOT, TEXT.into(), 0),
            (Opcode::Insert, TEXT, CHILD.into(), 0),
        ];
        assert_eq!(
            flush(&mut doc, &mut decoder, &malformed),
            Err(ReplayError::InvalidInsert)
        );
        assert_eq!(
            doc.children(NodeId::from_raw(ROOT)),
            Some([text].as_slice())
        );
        assert_eq!(doc.text(text), Some(SURROGATE));
        // Same slot and atom ID can be used since the failed batch committed neither one.
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::DefineAtom, 8, "span".into(), 1),
                (Opcode::CreateElement, CHILD, 8.into(), 0),
            ],
        )
        .unwrap();
    }

    /// Edits in one batch leave the document as they do one by one, also where nodes
    /// are released before what was in them.
    #[test]
    fn one_batch_does_what_many_do() {
        // VELLIUM_BATCH_SEEDS=1000..2000 runs others.
        let seeds = std::env::var("VELLIUM_BATCH_SEEDS").unwrap_or_else(|_| "0..300".into());
        let (from, to) = seeds.split_once("..").expect("a range of seeds");
        for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
            let mut state = seed + 1;
            let mut below = |limit: usize| {
                state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(11);
                (state >> 33) as usize % limit
            };
            let count = 12;
            let mut parents = vec![0; count + 2];
            let mut gone = vec![false; count + 2];
            let mut setup = vec![(Opcode::DefineAtom, 8, Operand::from("div"), 1)];
            let create = |id| (Opcode::CreateElement, id, Operand::from(8), 0);
            setup.extend((2..count as u32 + 2).map(create));
            let mut edits = Vec::new();
            for _ in 0..40 {
                let (a, b) = (2 + below(count), 2 + below(count));
                let around = |id: usize| std::iter::successors(Some(id), |&id| Some(parents[id]));
                let holds = around(a).take_while(|&id| id != 0).any(|id| id == b);
                match below(4) {
                    _ if gone[b] => {}
                    0 if parents[b] == 0 => {
                        gone[b] = true;
                        edits.push((Opcode::Release, b as u32, 0.into(), 0));
                        parents
                            .iter_mut()
                            .filter(|id| **id == b)
                            .for_each(|id| *id = 0);
                    }
                    1 if parents[b] != 0 => {
                        edits.push((Opcode::Remove, parents[b] as u32, (b as u32).into(), 0));
                        parents[b] = 0;
                    }
                    _ if gone[a] || holds || parents[b] != 0 => {}
                    _ => {
                        edits.push((Opcode::Insert, a as u32, (b as u32).into(), 0));
                        parents[b] = a;
                    }
                }
            }
            let run = |size: usize| {
                let mut document = Document::new(NodeId::from_raw(ROOT), QuirksMode::NoQuirks);
                let document = document.as_mut().unwrap();
                let mut decoder = BatchDecoder::new(NodeId::from_raw(ROOT)).unwrap();
                flush(document, &mut decoder, &setup).unwrap();
                for part in edits.chunks(size) {
                    flush(document, &mut decoder, part).unwrap();
                }
                let nodes = (2..count as u32 + 2).map(|id| document.node(NodeId::from_raw(id)));
                let links =
                    |node: &Node| (node.parent, node.prev, node.next, node.children.clone());
                nodes.map(|node| node.map(links)).collect::<Vec<_>>()
            };
            assert_eq!(run(edits.len().max(1)), run(1), "seed {seed}");
        }
    }

    #[test]
    fn detaches_only_the_released_parent_references() {
        let (mut doc, mut decoder) = setup();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateNode, CHILD, 11.into(), u32::MAX),
                (Opcode::CreateText, TEXT, SURROGATE.into(), 0),
                (Opcode::Insert, CHILD, TEXT.into(), 0),
            ],
        )
        .unwrap();
        let report = flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Release, CHILD, 0.into(), 0)],
        )
        .unwrap();
        assert_eq!(report.released, vec![NodeId::from_raw(CHILD)]);
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Release, TEXT, 0.into(), 0)],
        )
        .unwrap();
    }
    #[test]
    fn read_view_exposes_tree_links_raw_names_and_effective_listener_flags() {
        use vellium_types::fragment::MirrorRead;
        let (mut doc, mut decoder) = setup();
        let tag = 8;
        let attr = 9;
        let xmlns = "http://www.w3.org/1999/xlink\0xlink:href";
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::DefineAtom, tag, "svg".into(), 1),
                (Opcode::DefineAtom, attr, xmlns.into(), 5),
                (Opcode::CreateElement, CHILD, tag.into(), 0),
                (Opcode::CreateText, TEXT, SURROGATE.into(), 0),
                (Opcode::Insert, ROOT, TEXT.into(), 0),
                (Opcode::Insert, ROOT, CHILD.into(), TEXT),
                (Opcode::Listeners, 0, 1.into(), 0),
                (Opcode::Listeners, ROOT, 2.into(), 0),
            ],
        )
        .unwrap();
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetAttr, 0, CHILD, attr, SURROGATE)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let mirror: &dyn MirrorRead = &doc;
        let child = NodeId::from_raw(CHILD);
        let text = NodeId::from_raw(TEXT);
        let node = mirror.node(child).unwrap();
        assert_eq!(node.links.next, Some(text));
        assert_eq!(mirror.node(text).unwrap().links.prev, Some(child));
        assert_eq!(mirror.effective_listeners(child).bits(), 3);
        assert_eq!(node.attrs[0].value, SURROGATE);
        assert_eq!(
            mirror.atom(node.attrs[0].name).unwrap(),
            xmlns.encode_utf16().collect::<Vec<_>>()
        );

        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Remove, ROOT, CHILD.into(), 0)],
        )
        .unwrap();
        let mirror: &dyn MirrorRead = &doc;
        assert_eq!(mirror.node(text).unwrap().links.prev, None);
        assert_eq!(mirror.node(child).unwrap().links.next, None);
    }
    #[test]
    fn retains_template_content_as_an_inert_tree() {
        let (mut doc, mut decoder) = setup();
        let template = NodeId::from_raw(CHILD);
        let content = NodeId::from_raw(4);
        let text = NodeId::from_raw(TEXT);
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::DefineAtom, 0, 1, "template", 1)
            .unwrap();
        writer
            .record(Opcode::DefineAtom, 0, 2, "http://www.w3.org/1999/xhtml", 4)
            .unwrap();
        writer
            .record(Opcode::CreateElement, 0, template.raw(), 1, 2)
            .unwrap();
        writer
            .record(Opcode::CreateNode, 0, content.raw(), 11, template.raw())
            .unwrap();
        writer
            .record(Opcode::CreateText, 0, text.raw(), "inert", 0)
            .unwrap();
        writer
            .record(Opcode::Insert, 0, content.raw(), text.raw(), 0)
            .unwrap();
        writer
            .record(Opcode::Insert, 0, ROOT, template.raw(), 0)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();

        assert_eq!(
            doc.children(NodeId::from_raw(ROOT)),
            Some([template].as_slice())
        );
        assert_eq!(doc.children(template), Some([].as_slice()));
        assert_eq!(doc.template_content(template), Some(content));
        assert_eq!(doc.children(content), Some([text].as_slice()));
        assert_eq!(doc.node(content).unwrap().parent, None);
    }

    /// A host with a shadow root holding a slot, and two light children.
    fn shadow_fixture() -> (Document, BatchDecoder, [NodeId; 6]) {
        let (mut doc, mut decoder) = setup();
        let [host, root, slot, light, text, fallback] = [2, 3, 4, 5, 6, 7];
        let mut writer = BatchWriter::new();
        writer.record(Opcode::DefineAtom, 0, 1, "div", 1).unwrap();
        writer.record(Opcode::DefineAtom, 0, 2, "slot", 1).unwrap();
        writer
            .record(Opcode::DefineAtom, 0, 3, "http://www.w3.org/1999/xhtml", 4)
            .unwrap();
        writer.record(Opcode::CreateElement, 0, host, 1, 3).unwrap();
        writer.record(Opcode::Insert, 0, ROOT, host, 0).unwrap();
        writer
            .record(Opcode::CreateElement, 0, light, 1, 3)
            .unwrap();
        writer.record(Opcode::CreateText, 0, text, "x", 0).unwrap();
        writer.record(Opcode::Insert, 0, host, light, 0).unwrap();
        writer.record(Opcode::Insert, 0, host, text, 0).unwrap();
        writer
            .record(Opcode::AttachShadow, 0, root, host, 0)
            .unwrap();
        writer.record(Opcode::CreateElement, 0, slot, 2, 3).unwrap();
        writer
            .record(Opcode::CreateElement, 0, fallback, 1, 3)
            .unwrap();
        writer.record(Opcode::Insert, 0, root, slot, 0).unwrap();
        writer.record(Opcode::Insert, 0, slot, fallback, 0).unwrap();
        writer.record(Opcode::AssignSlot, 0, slot, 0, 0).unwrap();
        writer
            .record(Opcode::AssignSlot, 0, slot, light, 0)
            .unwrap();
        writer.record(Opcode::AssignSlot, 0, slot, text, 0).unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let ids = [host, root, slot, light, text, fallback].map(NodeId::from_raw);
        (doc, decoder, ids)
    }

    #[test]
    fn layout_changes_name_an_element_that_leaves_its_slot() {
        let (mut doc, mut decoder, [_, _, slot, light, text, _]) = shadow_fixture();
        doc.take_layout_changes();
        // An emptied slot that gets the same nodes again changes nothing.
        for (nodes, moved) in [(vec![light, text], vec![]), (vec![text], vec![light])] {
            let mut records = vec![(Opcode::AssignSlot, slot.raw(), 0.into(), 0)];
            for node in nodes {
                records.push((Opcode::AssignSlot, slot.raw(), node.raw().into(), 0));
            }
            flush(&mut doc, &mut decoder, &records).unwrap();
            let changes = doc.take_layout_changes();
            assert_eq!(changes.moved, moved.into_iter().collect());
        }
    }

    #[test]
    fn shadow_roots_and_slots_form_the_flat_tree() {
        use vellium_types::fragment::MirrorRead;
        let (mut doc, mut decoder, [host, root, slot, light, text, fallback]) = shadow_fixture();
        assert_eq!(doc.shadow_root(host), Some(root));
        assert_eq!(doc.shadow_host(root), Some(host));
        assert_eq!(doc.parent(root), None);
        assert_eq!(doc.containing_shadow_root(fallback), Some(root));
        assert!(doc.is_connected(fallback));
        assert_eq!(&*doc.flat_children(host), [slot]);
        assert_eq!(&*doc.flat_children(slot), [light, text]);
        assert_eq!(doc.flat_parent(light), Some(slot));
        assert_eq!(doc.flat_parent(slot), Some(host));
        assert_eq!(doc.assigned_slot(text), Some(slot));
        let mirror: &dyn MirrorRead = &doc;
        assert_eq!(mirror.node(root).unwrap().links.parent, Some(host));
        assert_eq!(mirror.node(light).unwrap().links.parent, Some(slot));

        // A node that leaves its host is no longer slotted, even before the
        // slot's list is resent.
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Remove, host.raw(), light.raw().into(), 0)],
        )
        .unwrap();
        assert_eq!(doc.assigned_slot(light), None);
        assert_eq!(&*doc.flat_children(slot), [text]);
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::AssignSlot, slot.raw(), 0.into(), 0)],
        )
        .unwrap();
        assert_eq!(
            &*doc.flat_children(slot),
            [fallback],
            "an empty slot renders its fallback"
        );
        assert_eq!(doc.assigned_slot(text), None);
    }

    #[test]
    fn wide_slot_projects_assignments_in_order_after_reassignment() {
        let (mut doc, mut decoder, [host, shadow, slot, ..]) = shadow_fixture();
        let mut w = BatchWriter::new();
        w.record(Opcode::AssignSlot, 0, slot.raw(), 0, 0).unwrap();
        for id in 10..10_010 {
            w.record(Opcode::CreateText, 0, id, "x", 0).unwrap();
            w.record(Opcode::Insert, 0, host.raw(), id, 0).unwrap();
            w.record(Opcode::AssignSlot, 0, slot.raw(), id, 0).unwrap();
        }
        for batch in w.finish() {
            doc.apply_journal(&mut decoder, &batch).unwrap();
        }
        let start = std::time::Instant::now();
        let assigned = doc.assigned_nodes(slot);
        assert_eq!(assigned.len(), 10_000);
        for (i, &child) in assigned.iter().enumerate() {
            assert_eq!(child.raw() as usize, i + 10);
            assert_eq!(doc.assigned_slot(child), Some(slot));
        }
        eprintln!("10k slot children and their parents: {:?}", start.elapsed());
        let other = 10_010;
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateElement, other, 2.into(), 3),
                (Opcode::Insert, shadow.raw(), other.into(), 0),
                (Opcode::AssignSlot, other, 10.into(), 0),
                (Opcode::AssignSlot, other, 10.into(), 0),
            ],
        )
        .unwrap();
        assert_eq!(doc.assigned_nodes(slot).len(), 9_999);
        assert_eq!(doc.assigned_nodes(slot)[0].raw(), 11);
        assert_eq!(
            &*doc.assigned_nodes(NodeId::from_raw(other)),
            &[NodeId::from_raw(10)]
        );
    }

    #[test]
    fn shadow_records_reject_invalid_targets() {
        let (mut doc, mut decoder, [host, root, slot, light, text, _]) = shadow_fixture();
        let sheet = 9;
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::CreateSheet, sheet, u32::MAX.into(), 0)],
        )
        .unwrap();
        for record in [
            (Opcode::AttachShadow, 8, host.raw().into(), 0),
            (Opcode::AttachShadow, 8, text.raw().into(), 0),
            (Opcode::AssignSlot, text.raw(), light.raw().into(), 0),
            (Opcode::AssignSlot, slot.raw(), root.raw().into(), 0),
            (Opcode::AdoptSheet, light.raw(), sheet.into(), 0),
            (Opcode::AdoptSheet, root.raw(), light.raw().into(), 0),
            (Opcode::Insert, light.raw(), root.raw().into(), 0),
            (Opcode::Insert, light.raw(), sheet.into(), 0),
        ] {
            assert!(
                flush(&mut doc, &mut decoder, &[record]).is_err(),
                "{record:?}"
            );
        }
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SheetInsert, 0, sheet, 0, "p { color: red }")
            .unwrap();
        writer
            .record(Opcode::AdoptSheet, 0, root.raw(), sheet, 0)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        assert_eq!(doc.adopted_sheets(root), [NodeId::from_raw(sheet)]);
        assert_eq!(doc.sheet_media(NodeId::from_raw(sheet)), Some(&[][..]));
        assert_eq!(doc.sheet_rules(sheet).unwrap().len(), 1);
    }

    #[test]
    fn hosts_and_shadow_roots_release_in_either_order() {
        for root_first in [false, true] {
            let (mut doc, mut decoder, [host, root, slot, light, text, fallback]) =
                shadow_fixture();
            flush(
                &mut doc,
                &mut decoder,
                &[(Opcode::Remove, ROOT, host.raw().into(), 0)],
            )
            .unwrap();
            let order = if root_first {
                [root, host]
            } else {
                [host, root]
            };
            for id in order.into_iter().chain([slot, light, text, fallback]) {
                flush(
                    &mut doc,
                    &mut decoder,
                    &[(Opcode::Release, id.raw(), 0.into(), 0)],
                )
                .unwrap();
            }
            assert!(!doc.contains(host) && !doc.contains(root));
        }
    }
}
