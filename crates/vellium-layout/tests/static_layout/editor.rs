// SPDX-License-Identifier: MIT
//! An editor-like document and the journal edits that change it, shared by
//! the incremental layout tests.
use std::collections::HashMap;

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DecodedBatch, DocumentEngine},
    journal::{AtomKind, Opcode, Record},
};

pub(super) const CSS: &str = "
    * { box-sizing: border-box }
    body { margin: 0; font: 15px/1.55 sans-serif; color: #223 }
    #app { display: flex; height: 480px }
    #side { width: 140px; flex: none; overflow: auto; border-right: 1px solid #ccd }
    #scroll { flex: 1; min-width: 0; overflow: auto; position: relative }
    #editor { max-width: 420px; margin: 0 auto; padding: 24px 16px; white-space: pre-wrap }
    #editor > * { position: relative }
    p { margin: 0 0 8px } h2 { font-size: 22px; line-height: 1.3; margin: 20px 0 6px }
    ul, ol { margin: 0 0 8px; padding-left: 24px } li > p { margin: 2px 0 }
    blockquote { margin: 8px 0; padding: 2px 12px; border-left: 3px solid #99b }
    pre { margin: 8px 0; padding: 10px; background: #f3f3f8; border-radius: 6px; overflow: auto }
    code { font-family: monospace; font-size: 13px }
    p code { padding: 1px 4px; border-radius: 4px; background: #eef }
    .active { background: #eef6ff } .wide { padding: 4px 10px }
    .task { display: flex; gap: 8px }
    .box { width: 14px; height: 14px; border: 1px solid #778 }
    table { border-collapse: collapse; width: 100% } td { border: 1px solid #ccd; padding: 4px }
";

const WORDS: [&str; 12] = [
    "layout",
    "of",
    "a",
    "note",
    "keeps",
    "every",
    "block",
    "in",
    "order",
    "while",
    "typing",
    "continues",
];

pub(super) fn sentence(seed: usize, words: usize) -> String {
    (0..words)
        .map(|i| WORDS[(seed * 7 + i * 5 + i * i) % WORDS.len()])
        .collect::<Vec<_>>()
        .join(" ")
}

/// Records for the engine, without the byte encoding of a journal.
pub(super) struct Edits {
    records: Vec<Record>,
    strings: Vec<Vec<u16>>,
    atoms: HashMap<(u32, String), u32>,
    next: u32,
    /// Ids released in this batch, and those free for new nodes since then.
    released: Vec<u32>,
    free: Vec<u32>,
    /// Everything created so far, for tests that go on to edit it.
    pub tags: HashMap<u32, String>,
    pub texts: HashMap<u32, String>,
    pub inserted: Vec<(u32, u32)>,
}

impl Edits {
    /// Ids and atoms start far above those of the pack's own journal.
    pub fn new() -> Self {
        Self {
            records: Vec::new(),
            strings: Vec::new(),
            atoms: HashMap::new(),
            next: 1000,
            released: Vec::new(),
            free: Vec::new(),
            tags: HashMap::new(),
            texts: HashMap::new(),
            inserted: Vec::new(),
        }
    }

    pub fn flush(&mut self, engines: &mut [&mut StaticDocument<'_>]) {
        let strings: Vec<_> = self.strings.iter().map(Vec::as_slice).collect();
        for engine in engines {
            engine
                .flush(DecodedBatch {
                    records: &self.records,
                    strings: &strings,
                    staged_bytes: &[],
                })
                .unwrap();
        }
        self.records.clear();
        self.strings.clear();
        self.free.append(&mut self.released);
    }

    /// Releases a node that is out of the document, with all that was put in
    /// it. Later batches use the slots again, as the DOM does.
    pub fn release(&mut self, node: u32) {
        let inside: Vec<_> = self
            .inserted
            .iter()
            .filter(|&&(parent, _)| parent == node)
            .map(|&(_, child)| child)
            .collect();
        self.inserted.retain(|&(parent, _)| parent != node);
        self.record(Opcode::Release, node, 0, 0);
        self.released.push(node);
        for child in inside {
            self.release(child);
        }
    }

    fn next_id(&mut self) -> u32 {
        let recycled = self.free.pop().map(NodeId::from_raw).and_then(|id| {
            let generation = id.generation().checked_add(1)?;
            NodeId::new(id.slot(), generation)
        });
        recycled.map_or_else(
            || {
                self.next += 1;
                self.next
            },
            NodeId::raw,
        )
    }

    /// Creates a constructed sheet with one rule.
    pub fn create_sheet(&mut self, rule: &str) -> u32 {
        let sheet = self.next_id();
        self.record(Opcode::CreateSheet, sheet, u32::MAX, 0);
        let rule = self.string(rule);
        self.record(Opcode::SheetInsert, sheet, 0, rule);
        sheet
    }

    pub fn attach_shadow(&mut self, host: u32) -> u32 {
        let root = self.next_id();
        self.record(Opcode::AttachShadow, root, host, 0);
        root
    }

    pub fn record(&mut self, op: Opcode, a: u32, b: u32, c: u32) {
        self.records.push(Record {
            op,
            flags: 0,
            a,
            b,
            c,
        });
    }

    pub fn string(&mut self, text: &str) -> u32 {
        self.strings.push(text.encode_utf16().collect());
        self.strings.len() as u32 - 1
    }

    fn atom(&mut self, kind: AtomKind, text: &str) -> u32 {
        let key = (kind as u32, text.to_owned());
        if let Some(&id) = self.atoms.get(&key) {
            return id;
        }
        let id = 1000 + self.atoms.len() as u32;
        let string = self.string(text);
        self.record(Opcode::DefineAtom, id, string, kind as u32);
        self.atoms.insert(key, id);
        id
    }

    pub fn create(&mut self, tag: &str) -> u32 {
        self.create_in("http://www.w3.org/1999/xhtml", tag)
    }

    pub fn create_in(&mut self, namespace: &str, tag: &str) -> u32 {
        let ns = self.atom(AtomKind::Namespace, namespace);
        let name = self.atom(AtomKind::Tag, tag);
        let id = self.next_id();
        self.record(Opcode::CreateElement, id, name, ns);
        self.tags.insert(id, tag.to_owned());
        id
    }

    pub fn create_text(&mut self, value: &str) -> u32 {
        let string = self.string(value);
        let id = self.next_id();
        self.record(Opcode::CreateText, id, string, 0);
        self.texts.insert(id, value.to_owned());
        id
    }

    pub fn attribute(&mut self, node: u32, name: &str, value: &str) {
        let name = self.atom(AtomKind::Attribute, name);
        let value = self.string(value);
        self.record(Opcode::SetAttr, node, name, value);
    }

    pub fn remove_attribute(&mut self, node: u32, name: &str) {
        let name = self.atom(AtomKind::Attribute, name);
        self.record(Opcode::RemoveAttr, node, name, 0);
    }

    /// Sets one property as `style.setProperty` does. An empty value removes it.
    pub fn inline_style(&mut self, node: u32, property: &str, value: &str) {
        let property = self.atom(AtomKind::CssProperty, property);
        let value = self.string(value);
        self.record(Opcode::SetStyle, node, property, value);
    }

    pub fn set_text(&mut self, node: u32, value: &str) {
        let value = self.string(value);
        self.record(Opcode::SetText, node, value, 0);
    }

    /// Selects from one offset in a Text node to another.
    pub fn select(&mut self, anchor: (u32, u32), focus: (u32, u32)) {
        let words = [anchor.1, focus.1, 0];
        self.strings.push(
            words
                .iter()
                .flat_map(|word| [*word as u16, (word >> 16) as u16])
                .collect(),
        );
        let payload = self.strings.len() as u32 - 1;
        self.record(Opcode::DocumentSelection, anchor.0, focus.0, payload);
    }

    /// Selects in an editing host, as a caret or a range, with the UTF-16
    /// range of an IME composition in the focus node.
    pub fn select_in(
        &mut self,
        host: u32,
        anchor: (u32, u32),
        focus: (u32, u32),
        caret: bool,
        composition: Option<[u32; 2]>,
    ) {
        let words = [anchor.1, focus.1, host]
            .into_iter()
            .chain(composition.into_iter().flatten());
        self.strings.push(
            words
                .flat_map(|word| [word as u16, (word >> 16) as u16])
                .collect(),
        );
        let payload = self.strings.len() as u32 - 1;
        self.records.push(Record {
            op: Opcode::DocumentSelection,
            flags: if caret {
                vellium_types::journal::DocumentSelection::CARET
            } else {
                0
            },
            a: anchor.0,
            b: focus.0,
            c: payload,
        });
    }

    pub fn insert(&mut self, parent: u32, node: u32, before: u32) {
        self.record(Opcode::Insert, parent, node, before);
        self.inserted.push((parent, node));
    }

    pub fn remove(&mut self, parent: u32, node: u32) {
        self.record(Opcode::Remove, parent, node, 0);
    }

    pub fn element(&mut self, parent: u32, tag: &str, attributes: &[(&str, &str)]) -> u32 {
        self.element_in("http://www.w3.org/1999/xhtml", parent, tag, attributes)
    }

    pub fn element_in(
        &mut self,
        namespace: &str,
        parent: u32,
        tag: &str,
        attributes: &[(&str, &str)],
    ) -> u32 {
        let node = self.create_in(namespace, tag);
        for (name, value) in attributes {
            self.attribute(node, name, value);
        }
        self.insert(parent, node, 0);
        node
    }

    pub fn text(&mut self, parent: u32, value: &str) -> u32 {
        let node = self.create_text(value);
        self.insert(parent, node, 0);
        node
    }

    /// One top-level block of the kind `seed` selects, with the last Text
    /// node inside it.
    pub fn block(&mut self, parent: u32, seed: usize) -> (u32, u32) {
        match seed % 20 {
            0 => {
                let block = self.element(parent, "h2", &[]);
                (block, self.text(block, &sentence(seed, 4)))
            }
            3 => {
                let tag = if seed % 40 == 3 { "ul" } else { "ol" };
                let block = self.element(parent, tag, &[]);
                let mut text = 0;
                for item in 0..3 {
                    let li = self.element(block, "li", &[]);
                    let p = self.element(li, "p", &[]);
                    text = self.text(p, &sentence(seed + item, 6));
                }
                (block, text)
            }
            7 => {
                let block = self.element(parent, "blockquote", &[]);
                let p = self.element(block, "p", &[]);
                (block, self.text(p, &sentence(seed, 16)))
            }
            11 => {
                let block = self.element(parent, "pre", &[]);
                let code = self.element(block, "code", &[]);
                (
                    block,
                    self.text(code, "let x = 1;\nlet y = x + 2;\nreturn y;"),
                )
            }
            14 => {
                let block = self.element(parent, "div", &[("class", "task")]);
                self.element(block, "span", &[("class", "box")]);
                let p = self.element(block, "p", &[]);
                (block, self.text(p, &sentence(seed, 5)))
            }
            17 => {
                let block = self.element(parent, "table", &[]);
                let body = self.element(block, "tbody", &[]);
                let mut text = 0;
                for row in 0..2 {
                    let tr = self.element(body, "tr", &[]);
                    for cell in 0..3 {
                        let td = self.element(tr, "td", &[]);
                        text = self.text(td, &sentence(seed + row + cell, 2));
                    }
                }
                (block, text)
            }
            _ => {
                let block = self.element(parent, "p", &[]);
                self.text(block, &sentence(seed, 5));
                let strong = self.element(block, "strong", &[]);
                self.text(strong, " and more");
                let code = self.element(block, "code", &[]);
                self.text(code, "code");
                (block, self.text(block, &sentence(seed + 3, 6 + seed % 9)))
            }
        }
    }
}

/// The nodes an edit in the generated document can name.
pub(super) struct Editor {
    pub scroll: u32,
    pub root: u32,
    /// Each block with the last Text node inside it.
    pub blocks: Vec<(u32, u32)>,
}

pub(super) fn build(edits: &mut Edits, blocks: usize) -> Editor {
    let app = edits.element(super::BODY, "div", &[("id", "app")]);
    let side = edits.element(app, "div", &[("id", "side")]);
    for i in 0..20 {
        let row = edits.element(side, "div", &[]);
        edits.text(row, &sentence(i, 3));
    }
    let scroll = edits.element(app, "div", &[("id", "scroll")]);
    let root = edits.element(scroll, "div", &[("id", "editor")]);
    let blocks = (0..blocks).map(|i| edits.block(root, i)).collect();
    Editor {
        scroll,
        root,
        blocks,
    }
}
