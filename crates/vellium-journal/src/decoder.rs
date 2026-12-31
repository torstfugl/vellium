// SPDX-License-Identifier: MIT

use std::fmt;

use rustc_hash::FxHashMap;
use vellium_types::NodeId;
use vellium_types::journal::DocumentSelection as Selection;
use vellium_types::journal::{
    AtomKind, DecodeError, ElementState, FOCUS_BLUR, FOCUS_PREVENT_SCROLL, FontFaceAction,
    ListenerFlags, NO_STRING, NodeType, Opcode, RECORD_SIZE, Record, SELECTION_FLAGS,
    STYLE_IMPORTANT,
};

use crate::batch::{Batch, BatchError, StringTable};

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    Decode(DecodeError),
    Flags(u8),
    Operand(&'static str),
    StringIndex(u32),
    Atom(u32),
    Node(NodeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalError {
    DocumentId(NodeId),
    Batch(BatchError),
    Record { index: usize, error: RecordError },
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DocumentId(id) => write!(f, "invalid document id {}", id.raw()),
            Self::Batch(error) => write!(f, "invalid journal batch: {error:?}"),
            Self::Record { index, error } => write!(f, "invalid journal record {index}: {error:?}"),
        }
    }
}

impl std::error::Error for JournalError {}

#[derive(Debug)]
pub struct Atom {
    pub kind: AtomKind,
    pub text: Box<[u16]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Free,
    Live {
        generation: u8,
        template: bool,
    },
    /// Released in the batch at hand, which nothing has acknowledged yet.
    Releasing(u8),
    Released(u8),
}

#[derive(Debug, Default)]
struct Atoms {
    by_id: FxHashMap<u32, Atom>,
    highest: u32,
}

const PAGE: usize = 256;

/// Slots by number, as every record looks some up. Batches write to them
/// directly and take back what they wrote when they are not committed. Pages
/// keep a document that uses a few high slots small.
#[derive(Debug, Default)]
struct Slots {
    pages: Vec<Option<Box<[Slot; PAGE]>>>,
    /// What each slot that the batch at hand wrote to had before.
    undo: Vec<(u32, Slot)>,
}

impl Slots {
    fn get(&self, slot: u32) -> Slot {
        let index = slot as usize;
        match self.pages.get(index / PAGE) {
            Some(Some(page)) => page[index % PAGE],
            _ => Slot::Free,
        }
    }

    fn entry(&mut self, slot: u32) -> &mut Slot {
        let index = slot as usize;
        if index / PAGE >= self.pages.len() {
            self.pages.resize_with(index / PAGE + 1, || None);
        }
        let page = self.pages[index / PAGE].get_or_insert_with(|| Box::new([Slot::Free; PAGE]));
        &mut page[index % PAGE]
    }

    fn set(&mut self, slot: u32, entry: Slot) {
        self.undo.push((slot, self.get(slot)));
        *self.entry(slot) = entry;
    }

    fn create(&mut self, id: NodeId, template: bool) -> Result<(), RecordError> {
        // A release in this batch has not been acknowledged yet.
        let expected = match self.get(id.slot()) {
            Slot::Free => Some(0),
            Slot::Released(generation) => generation.checked_add(1),
            Slot::Live { .. } | Slot::Releasing(_) => None,
        };
        if id.slot() == 0 || expected != Some(id.generation()) {
            return Err(RecordError::Node(id));
        }
        self.set(
            id.slot(),
            Slot::Live {
                generation: id.generation(),
                template,
            },
        );
        Ok(())
    }

    fn commit(&mut self) {
        for (slot, _) in std::mem::take(&mut self.undo) {
            let entry = self.entry(slot);
            if let Slot::Releasing(generation) = *entry {
                *entry = Slot::Released(generation);
            }
        }
    }

    fn roll_back(&mut self) {
        for (slot, entry) in std::mem::take(&mut self.undo).into_iter().rev() {
            *self.entry(slot) = entry;
        }
    }
}

/// One decoder per document. Atom definitions and generations survive flushes.
#[derive(Debug)]
pub struct BatchDecoder {
    document: NodeId,
    atoms: Atoms,
    slots: Slots,
}

impl BatchDecoder {
    /// Seeds the document node from document.bin's header. Pass NONE for a
    /// stream with no preexisting document node.
    pub fn new(document: NodeId) -> Result<Self, JournalError> {
        let mut slots = Slots::default();
        if !document.is_none() {
            if document.slot() == 0 {
                return Err(JournalError::DocumentId(document));
            }
            slots.set(
                document.slot(),
                Slot::Live {
                    generation: document.generation(),
                    template: false,
                },
            );
            slots.commit();
        }
        Ok(Self {
            document,
            atoms: Atoms::default(),
            slots,
        })
    }

    /// Checks the complete wire batch before exposing any records. The mirror
    /// can then validate topology and resource dependencies and apply it.
    pub fn validate<'state, 'bytes>(
        &'state mut self,
        bytes: &'bytes [u8],
    ) -> Result<DecodedBatch<'state, 'bytes>, JournalError> {
        let batch = Batch::new(bytes).map_err(JournalError::Batch)?;
        let mut atoms = Atoms {
            highest: self.atoms.highest,
            ..Atoms::default()
        };
        for (index, bytes) in batch.records.iter().enumerate() {
            let result = Record::decode(bytes, index * RECORD_SIZE)
                .map_err(RecordError::Decode)
                .and_then(|record| self.validate_record(record, batch.strings, &mut atoms));
            if let Err(error) = result {
                self.slots.roll_back();
                return Err(JournalError::Record { index, error });
            }
        }
        Ok(DecodedBatch {
            batch,
            decoder: self,
            atoms,
        })
    }

    fn validate_record(
        &mut self,
        record: Record,
        strings: StringTable<'_>,
        staged: &mut Atoms,
    ) -> Result<(), RecordError> {
        use Opcode::*;
        use RecordError::{Node, Operand};

        let Record { op, flags, a, b, c } = record;
        let flags_valid = match op {
            FontFace => FontFaceAction::from_raw(flags).is_some(),
            SetStyle => flags & !STYLE_IMPORTANT == 0,
            DocumentSelection => flags & !(Selection::CARET | Selection::UPSTREAM) == 0,
            SetSelection => flags & !SELECTION_FLAGS == 0,
            _ => flags == 0,
        };
        if !flags_valid {
            return Err(RecordError::Flags(flags));
        }
        if matches!(
            op,
            CreateText
                | Remove
                | RemoveAttr
                | SetText
                | SetValue
                | SheetDelete
                | Focus
                | Release
                | Listeners
                | AttachShadow
                | AssignSlot
                | CreateSheet
                | AdoptSheet
                | SetInvoker
        ) && c != 0
        {
            return Err(Operand("unused c"));
        }

        let string = |index| strings.get(index).ok_or(RecordError::StringIndex(index));
        let atom = |id, kinds: &[AtomKind]| {
            find_atom(staged, &self.atoms, id)
                .filter(|atom| kinds.contains(&atom.kind))
                .ok_or(RecordError::Atom(id))
        };
        let node = |raw| {
            let id = NodeId::from_raw(raw);
            match self.slots.get(id.slot()) {
                Slot::Live {
                    generation,
                    template,
                } if generation == id.generation() => Ok((id, template)),
                _ => Err(Node(id)),
            }
        };

        let mut template = false;
        match op {
            CreateElement => {
                let tag = atom(b, &[AtomKind::Tag])?;
                if c != 0 {
                    let namespace = atom(c, &[AtomKind::Namespace])?;
                    template = tag.text.iter().copied().eq("template".encode_utf16())
                        && namespace
                            .text
                            .iter()
                            .copied()
                            .eq(HTML_NAMESPACE.encode_utf16());
                }
            }
            CreateText => {
                string(b)?;
            }
            CreateNode => {
                let kind = NodeType::from_raw(b).ok_or(Operand("nodeType"))?;
                if kind.has_string() {
                    string(c)?;
                } else if kind == NodeType::DocumentFragment && c != NO_STRING {
                    let (_, is_template) = node(c)?;
                    if !is_template {
                        return Err(Operand(
                            "template fragment owner is not an HTML template element",
                        ));
                    }
                } else if c != NO_STRING {
                    return Err(Operand("missing NO_STRING sentinel"));
                }
            }
            DefineAtom => {
                let kind = AtomKind::from_raw(c).ok_or(Operand("atom kind"))?;
                let text = string(b)?;
                if a == 0 {
                    return Err(RecordError::Atom(a));
                }
                if let Some(defined) = find_atom(staged, &self.atoms, a) {
                    if kind != defined.kind || !text.units().eq(defined.text.iter().copied()) {
                        return Err(RecordError::Atom(a));
                    }
                } else {
                    if a <= staged.highest {
                        return Err(RecordError::Atom(a));
                    }
                    if kind == AtomKind::QualifiedAttribute {
                        let mut units = text.units();
                        if !matches!(units.next(), Some(first) if first != 0)
                            || !units.any(|unit| unit == 0)
                            || !matches!(units.next(), Some(first) if first != 0)
                            || units.any(|unit| unit == 0)
                        {
                            return Err(Operand("qualified attribute name"));
                        }
                    }
                    staged.by_id.insert(
                        a,
                        Atom {
                            kind,
                            text: text.units().collect(),
                        },
                    );
                    staged.highest = a;
                }
            }
            Insert | Remove => {
                node(a)?;
                node(b)?;
                if c != 0 {
                    node(c)?;
                }
            }
            SetAttr | RemoveAttr => {
                node(a)?;
                atom(b, &[AtomKind::Attribute, AtomKind::QualifiedAttribute])?;
                if op == SetAttr {
                    string(c)?;
                }
            }
            SetText | SetValue => {
                node(a)?;
                string(b)?;
            }
            SetSelection => {
                node(a)?;
                if b > c {
                    return Err(Operand("selection start exceeds end"));
                }
            }
            DocumentSelection => {
                let units = (c != NO_STRING)
                    .then(|| string(c))
                    .transpose()?
                    .map(|s| s.units());
                if let Some(selection) = Selection::decode(record, units).map_err(Operand)? {
                    node(a)?;
                    node(b)?;
                    if let Some(host) = selection.host {
                        node(host.raw())?;
                    }
                }
            }
            SetPreedit => {
                node(a)?;
                if c as usize > string(b)?.units().len() {
                    return Err(Operand("cursor exceeds preedit length"));
                }
            }
            SetStyle => {
                node(a)?;
                atom(b, &[AtomKind::CssProperty])?;
                string(c)?;
            }
            SetState => {
                node(a)?;
                ElementState::from_bits(b).ok_or(Operand("element state"))?;
                ElementState::from_bits(c).ok_or(Operand("element state mask"))?;
            }
            SheetInsert => {
                node(a)?;
                string(c)?;
            }
            SheetDelete => {
                node(a)?;
            }
            ScrollTo | CanvasSize => {
                node(a)?;
            }
            Focus => {
                node(a)?;
                if b & !(FOCUS_BLUR | FOCUS_PREVENT_SCROLL) != 0 {
                    return Err(Operand("focus flags"));
                }
            }
            Release => {
                let (id, _) = node(a)?;
                if b != 0 || id == self.document {
                    return Err(Operand("release"));
                }
                self.slots.set(id.slot(), Slot::Releasing(id.generation()));
            }
            CanvasSubmit => {
                node(a)?;
                // The engine checks the id and length against its staging store.
            }
            FontFace => {
                string(b)?;
                string(c)?;
            }
            Listeners => {
                if a != 0 {
                    node(a)?;
                }
                ListenerFlags::from_bits(b).ok_or(Operand("listener flags"))?;
            }
            AttachShadow => {
                node(b)?;
            }
            AssignSlot | AdoptSheet | SetInvoker => {
                node(a)?;
                if b != 0 {
                    node(b)?;
                }
            }
            CreateSheet => {
                if b != NO_STRING {
                    string(b)?;
                }
            }
        }

        if matches!(
            op,
            CreateElement | CreateText | CreateNode | AttachShadow | CreateSheet
        ) {
            self.slots.create(NodeId::from_raw(a), template)?;
        }
        Ok(())
    }

    /// Takes the ids of nodes that the engine makes without records, as
    /// records that create them would. Commit it once the engine has them.
    pub fn create_nodes(&mut self, ids: &[NodeId]) -> Result<CreatedNodes<'_>, RecordError> {
        let created = CreatedNodes(&mut self.slots);
        for &id in ids {
            created.0.create(id, false)?;
        }
        Ok(created)
    }
}

/// The ids of nodes made without records. Dropping it gives them back.
#[derive(Debug)]
#[must_use = "make the nodes, then commit their ids"]
pub struct CreatedNodes<'a>(&'a mut Slots);

impl CreatedNodes<'_> {
    pub fn commit(self) {
        self.0.commit();
    }
}

impl Drop for CreatedNodes<'_> {
    fn drop(&mut self) {
        // A commit leaves nothing to take back.
        self.0.roll_back();
    }
}

fn find_atom<'a>(staged: &'a Atoms, known: &'a Atoms, id: u32) -> Option<&'a Atom> {
    staged.by_id.get(&id).or_else(|| known.by_id.get(&id))
}

/// A validated view of the borrowed batch and its atom table. Dropping the
/// view leaves the decoder unchanged so a failed mirror application can retry.
#[derive(Debug)]
#[must_use = "apply the batch, then commit it to acknowledge the writes"]
pub struct DecodedBatch<'state, 'bytes> {
    batch: Batch<'bytes>,
    decoder: &'state mut BatchDecoder,
    atoms: Atoms,
}

impl Drop for DecodedBatch<'_, '_> {
    fn drop(&mut self) {
        // A commit leaves nothing to take back.
        self.decoder.slots.roll_back();
    }
}

impl<'bytes> DecodedBatch<'_, 'bytes> {
    /// The original validated record region, in wire order.
    pub fn record_bytes(&self) -> &'bytes [u8] {
        self.batch.records.as_flattened()
    }

    pub fn records(&self) -> impl ExactSizeIterator<Item = Record> + '_ {
        self.batch.records.iter().enumerate().map(|(index, bytes)| {
            Record::decode(bytes, index * RECORD_SIZE).expect("record was validated")
        })
    }

    pub fn strings(&self) -> StringTable<'bytes> {
        self.batch.strings
    }

    pub fn atom(&self, id: u32) -> Option<&Atom> {
        find_atom(&self.atoms, &self.decoder.atoms, id)
    }

    /// Acknowledges the batch after a successful mirror application.
    pub fn commit(mut self) {
        let atoms = std::mem::take(&mut self.atoms);
        self.decoder.atoms.highest = atoms.highest;
        self.decoder.atoms.by_id.extend(atoms.by_id);
        self.decoder.slots.commit();
    }
}
