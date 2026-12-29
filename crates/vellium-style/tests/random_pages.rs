// SPDX-License-Identifier: MIT
//! Pages with shadow trees, slots, parts and rules that script edits.
//! After each restyle a page looks as one does that was made in its last state.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use style::properties::{ComputedValues, LonghandId, PropertyDeclarationId};
use style::selector_parser::PseudoElement;
use url::Url;
use vellium_assets::Pack;
use vellium_journal::{BatchDecoder, BatchWriter, Operand};
use vellium_mirror::Document;
use vellium_style::{Cascade, screen};
use vellium_types::NodeId;
use vellium_types::journal::{ElementState, NO_STRING, Opcode, STYLE_IMPORTANT};

const DOCUMENT: u32 = 1;
const HTML: u32 = 2;
const BODY: u32 = 3;
/// A `<style>` of the document and the Text in it.
const STYLE: u32 = 4;
const CSS: u32 = 5;
const TEXTS: u32 = 300;
/// The shadow root of an element has its id and this.
const ROOTS: u32 = 400;
/// Constructed sheets. The first is for the document, the others for shadow
/// roots.
const SHEETS: [u32; 3] = [900, 901, 902];

const ATOMS: [(&str, u32); 25] = [
    ("http://www.w3.org/1999/xhtml", 4),
    ("html", 1),
    ("body", 1),
    ("style", 1),
    ("div", 1),
    ("span", 1),
    ("slot", 1),
    ("input", 1),
    ("fieldset", 1),
    ("a", 1),
    ("class", 2),
    ("id", 2),
    ("data-x", 2),
    ("type", 2),
    ("dir", 2),
    ("lang", 2),
    ("part", 2),
    ("exportparts", 2),
    ("slot", 2),
    ("name", 2),
    ("disabled", 2),
    ("href", 2),
    ("style", 2),
    ("width", 3),
    ("--a", 3),
];

fn atom(name: &str, kind: u32) -> u32 {
    let index = ATOMS.iter().position(|&atom| atom == (name, kind));
    index.unwrap_or_else(|| panic!("no atom {name}")) as u32 + 1
}

const LENGTHS: [(&str, LonghandId); 8] = [
    ("width", LonghandId::Width),
    ("height", LonghandId::Height),
    ("min-width", LonghandId::MinWidth),
    ("min-height", LonghandId::MinHeight),
    ("max-width", LonghandId::MaxWidth),
    ("top", LonghandId::Top),
    ("left", LonghandId::Left),
    ("margin-left", LonghandId::MarginLeft),
];

const COMPARED: [LonghandId; 6] = [
    LonghandId::FontSize,
    LonghandId::Color,
    LonghandId::Direction,
    LonghandId::Display,
    LonghandId::Visibility,
    LonghandId::MarginRight,
];

#[derive(Clone, Debug)]
enum Edit {
    /// Puts a node before another one, or last. One that is new gets made, and
    /// one that is elsewhere leaves its place.
    Insert(u32, u32, Option<u32>),
    Remove(u32),
    Attr(u32, &'static str, Option<String>),
    State(u32, u32, bool),
    Inline(u32, &'static str, String, bool),
    Text(u32, String),
    AttachShadow(u32),
    AddRule(u32, usize, String),
    DeleteRule(u32, usize),
    Adopt(u32, Vec<u32>),
    Resize(f32),
    /// The page restyles.
    Update,
}

/// The page as script has it, which turns edits into a journal.
#[derive(Default)]
struct Page {
    made: BTreeSet<u32>,
    parents: BTreeMap<u32, u32>,
    children: BTreeMap<u32, Vec<u32>>,
    attrs: BTreeMap<(u32, &'static str), String>,
    assigned: BTreeMap<u32, Vec<u32>>,
    rules: BTreeMap<u32, usize>,
}

fn tag(node: u32) -> &'static str {
    match node {
        HTML => "html",
        BODY => "body",
        STYLE => "style",
        _ => [
            "div", "div", "span", "slot", "div", "input", "span", "slot", "a", "fieldset",
        ][(node % 10) as usize],
    }
}

/// Writes the records of one flush.
struct Journal(BatchWriter);

impl Journal {
    fn add<'a>(
        &mut self,
        op: Opcode,
        node: u32,
        b: impl Into<Operand<'a>>,
        c: impl Into<Operand<'a>>,
    ) {
        self.0.record(op, 0, node, b, c).unwrap();
    }
}

impl Page {
    fn new(journal: &mut Journal) -> Self {
        let mut page = Self::default();
        for (index, (name, kind)) in ATOMS.into_iter().enumerate() {
            journal.add(Opcode::DefineAtom, index as u32 + 1, name, kind);
        }
        for sheet in SHEETS {
            journal.add(Opcode::CreateSheet, sheet, NO_STRING, 0);
        }
        for (parent, node) in [(DOCUMENT, HTML), (HTML, STYLE), (STYLE, CSS), (HTML, BODY)] {
            page.apply(&Edit::Insert(parent, node, None), journal);
        }
        page
    }

    fn make(&mut self, node: u32, journal: &mut Journal) {
        if !self.made.insert(node) {
            return;
        }
        if node == CSS || node >= TEXTS {
            journal.add(Opcode::CreateText, node, "", 0);
        } else {
            journal.add(Opcode::CreateElement, node, atom(tag(node), 1), 1);
        }
    }

    /// The parent of a node, or the host of a shadow root.
    fn around(&self, node: u32) -> Option<u32> {
        let host = (node > ROOTS).then(|| node - ROOTS);
        self.parents.get(&node).copied().or(host)
    }

    fn remove(&mut self, node: u32, journal: &mut Journal) {
        if let Some(parent) = self.parents.remove(&node) {
            journal.add(Opcode::Remove, parent, node, 0);
            let siblings = self.children.get_mut(&parent).unwrap();
            siblings.retain(|&id| id != node);
        }
    }

    /// An edit that makes no sense for the page as it is does nothing.
    fn apply(&mut self, edit: &Edit, journal: &mut Journal) {
        match edit {
            &Edit::Insert(parent, node, before) => {
                let is_root = parent > ROOTS;
                if is_root && !self.made.contains(&parent)
                    || !is_root && matches!(tag(parent), "input")
                    || std::iter::successors(Some(parent), |&id| self.around(id))
                        .any(|id| id == node)
                {
                    return;
                }
                if parent != DOCUMENT && !is_root {
                    self.make(parent, journal);
                }
                self.make(node, journal);
                self.remove(node, journal);
                let siblings = self.children.entry(parent).or_default();
                let place = siblings.iter().position(|&id| Some(id) == before);
                let before = place.map_or(0, |place| siblings[place]);
                siblings.insert(place.unwrap_or(siblings.len()), node);
                self.parents.insert(node, parent);
                journal.add(Opcode::Insert, parent, node, before);
            }
            &Edit::Remove(node) => self.remove(node, journal),
            Edit::Attr(node, name, value) => {
                self.make(*node, journal);
                let atom = atom(name, 2);
                if let Some(value) = value {
                    journal.add(Opcode::SetAttr, *node, atom, value.as_str());
                    self.attrs.insert((*node, name), value.clone());
                } else if self.attrs.remove(&(*node, *name)).is_some() {
                    journal.add(Opcode::RemoveAttr, *node, atom, 0);
                }
            }
            &Edit::State(node, state, on) => {
                self.make(node, journal);
                journal.add(Opcode::SetState, node, state * u32::from(on), state);
            }
            Edit::Inline(node, name, value, important) => {
                self.make(*node, journal);
                let flags = STYLE_IMPORTANT * u8::from(*important);
                let writer = &mut journal.0;
                writer
                    .record(
                        Opcode::SetStyle,
                        flags,
                        *node,
                        atom(name, 3),
                        value.as_str(),
                    )
                    .unwrap();
            }
            Edit::Text(node, text) => {
                self.make(*node, journal);
                journal.add(Opcode::SetText, *node, text.as_str(), 0);
            }
            &Edit::AttachShadow(host) => {
                self.make(host, journal);
                if self.made.insert(ROOTS + host) {
                    journal.add(Opcode::AttachShadow, ROOTS + host, host, 0);
                }
            }
            Edit::AddRule(sheet, index, rule) => {
                let count = self.rules.entry(*sheet).or_default();
                let index = (*index).min(*count) as u32;
                *count += 1;
                journal.add(Opcode::SheetInsert, *sheet, index, rule.as_str());
            }
            &Edit::DeleteRule(sheet, index) => {
                let count = self.rules.entry(sheet).or_default();
                if index < *count {
                    *count -= 1;
                    journal.add(Opcode::SheetDelete, sheet, index as u32, 0);
                }
            }
            Edit::Adopt(scope, sheets) => {
                if *scope == DOCUMENT || self.made.contains(scope) {
                    journal.add(Opcode::AdoptSheet, *scope, 0, 0);
                    for &sheet in sheets {
                        journal.add(Opcode::AdoptSheet, *scope, sheet, 0);
                    }
                }
            }
            Edit::Resize(_) | Edit::Update => {}
        }
        self.assign_slots(journal);
    }

    fn attr(&self, node: u32, name: &'static str) -> &str {
        self.attrs.get(&(node, name)).map_or("", String::as_str)
    }

    fn slots_in(&self, node: u32, slots: &mut Vec<u32>) {
        for &child in self.children.get(&node).into_iter().flatten() {
            if child < TEXTS && tag(child) == "slot" {
                slots.push(child);
            }
            self.slots_in(child, slots);
        }
    }

    fn assign_slots(&mut self, journal: &mut Journal) {
        let mut wanted = BTreeMap::<u32, Vec<u32>>::new();
        for root in self.made.range(ROOTS..SHEETS[0]) {
            let mut slots = Vec::new();
            self.slots_in(*root, &mut slots);
            for &node in self.children.get(&(root - ROOTS)).into_iter().flatten() {
                let name = self.attr(node, "slot");
                if let Some(&slot) = slots.iter().find(|&&slot| self.attr(slot, "name") == name) {
                    wanted.entry(slot).or_default().push(node);
                }
            }
        }
        for slot in self.assigned.keys().chain(wanted.keys()) {
            let nodes = wanted.get(slot);
            if self.assigned.get(slot) != nodes {
                journal.add(Opcode::AssignSlot, *slot, 0, 0);
                for &node in nodes.into_iter().flatten() {
                    journal.add(Opcode::AssignSlot, *slot, node, 0);
                }
            }
        }
        self.assigned = wanted;
    }
}

fn empty_pack() -> Pack {
    let mut bytes = b"OXPK\x00\x01\x00\x00".to_vec();
    bytes.extend(
        [0u32, 32, 32, 0, 64, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    bytes.resize(64, 0);
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    Pack::open(&file).unwrap()
}

struct View<'a> {
    document: Document,
    decoder: BatchDecoder,
    cascade: Cascade<'a>,
}

impl<'a> View<'a> {
    fn new(pack: &'a Pack) -> Self {
        let url = Url::parse("https://pack.test/index.html").unwrap();
        let media = screen(800.0, 600.0, 1.0);
        let root = NodeId::from_raw(DOCUMENT);
        let quirks = vellium_assets::QuirksMode::Standards;
        let (document, cascade) = Cascade::empty(pack, url, media, root, quirks).unwrap();
        Self {
            document,
            decoder: BatchDecoder::new(root).unwrap(),
            cascade,
        }
    }

    fn apply(&mut self, batches: &[Vec<u8>]) {
        for batch in batches {
            self.document
                .apply_journal(&mut self.decoder, batch)
                .unwrap();
        }
    }

    fn update(&mut self, width: f32) {
        self.cascade
            .update(&mut self.document, screen(width, 600.0, 1.0))
            .unwrap();
    }

    /// The styles that a restyle gave an element, and the one a script reads.
    fn styles(&self, node: u32) -> [Option<String>; 4] {
        let id = NodeId::from_raw(node);
        let pseudo = |pseudo| self.document.pseudo_style(id, pseudo);
        let read = || self.cascade.computed_style(&self.document, id, None);
        let own = self.document.computed_style(id);
        let hidden = own.is_none().then(read).flatten();
        [
            own,
            pseudo(PseudoElement::Before),
            pseudo(PseudoElement::After),
            hidden,
        ]
        .map(|css| css.map(|css| describe(&css)))
    }
}

fn describe(css: &ComputedValues) -> String {
    let mut text = String::new();
    for id in LENGTHS.iter().map(|&(_, id)| id).chain(COMPARED) {
        text += &css.computed_value_to_string(PropertyDeclarationId::Longhand(id));
        text += " | ";
    }
    for name in ["a", "b", "r"] {
        let name = style::Atom::from(name);
        text += &css.computed_value_to_string(PropertyDeclarationId::Custom(&name));
        text += " | ";
    }
    text
}

/// Runs the edits, and tells the first difference to a new page.
fn difference(pack: &Pack, edits: &[Edit]) -> Option<String> {
    let mut journal = Journal(BatchWriter::new());
    let mut page = Page::new(&mut journal);
    let mut edited = View::new(pack);
    let mut batches = Vec::new();
    let mut width = 800.0;
    for (index, edit) in edits.iter().enumerate() {
        page.apply(edit, &mut journal);
        match edit {
            Edit::Resize(new) => width = *new,
            Edit::Update => {}
            _ => continue,
        }
        let flushed = std::mem::replace(&mut journal, Journal(BatchWriter::new()));
        let flushed = flushed.0.finish();
        edited.apply(&flushed);
        batches.extend(flushed);
        if matches!(edit, Edit::Resize(_)) {
            continue;
        }
        edited.update(width);
        let mut fresh = View::new(pack);
        fresh.apply(&batches);
        fresh.update(width);
        for &node in page
            .made
            .iter()
            .filter(|&&node| node < TEXTS && node != CSS)
        {
            let (edited, fresh) = (edited.styles(node), fresh.styles(node));
            if edited != fresh {
                return Some(format!(
                    "edit {index}, node {node}\nedited {edited:#?}\nfresh  {fresh:#?}\nchildren {:?}",
                    page.children
                ));
            }
        }
    }
    None
}

/// Checks an edit of a page with a host, whose shadow tree has a span, a slot
/// and another host with a slot. The first rule is for the document and the
/// other for both shadow trees.
#[track_caller]
fn assert_restyled(rules: [&str; 2], edits: &[Edit]) {
    let add = |sheet, rule: &str| Edit::AddRule(sheet, 0, rule.to_owned());
    let mut page = vec![
        add(SHEETS[0], rules[0]),
        add(SHEETS[1], rules[1]),
        Edit::Adopt(DOCUMENT, vec![SHEETS[0]]),
        Edit::Insert(BODY, 100, None),
        Edit::Insert(100, 101, None),
        Edit::AttachShadow(101),
        Edit::Adopt(501, vec![SHEETS[1]]),
        Edit::AttachShadow(110),
        Edit::Adopt(510, vec![SHEETS[1]]),
    ];
    let nodes = [(501, 102), (501, 103), (501, 110), (510, 112), (510, 113)];
    let nodes = nodes
        .into_iter()
        .chain([(110, 107), (101, 111), (101, 116)]);
    page.extend(nodes.map(|(parent, node)| Edit::Insert(parent, node, None)));
    page.push(Edit::Update);
    page.extend_from_slice(edits);
    page.push(Edit::Update);
    let difference = difference(&empty_pack(), &page);
    assert!(difference.is_none(), "{rules:?}\n{}", difference.unwrap());
}

fn set(node: u32, name: &'static str, value: &str) -> Edit {
    Edit::Attr(node, name, Some(value.to_owned()))
}

/// Each kind of edit takes a rule from an element or gives it one.
#[test]
fn a_page_after_edits_of_each_kind_is_like_a_new_page() {
    let text = |node, text: &str| Edit::Text(node, text.to_owned());
    let edits = [
        Edit::State(100, ElementState::HOVER.bits(), true),
        Edit::Insert(102, 300, None),
        text(300, "x"),
        Edit::Update,
        Edit::Inline(100, "--a", "8px".to_owned(), true),
        text(300, ""),
        Edit::AddRule(SHEETS[1], 0, ":host { top: 3px }".to_owned()),
        Edit::Update,
        Edit::DeleteRule(SHEETS[1], 0),
        text(CSS, "span { left: 4px }"),
        Edit::Resize(400.0),
        Edit::Update,
        Edit::Adopt(501, vec![]),
        Edit::Remove(111),
        Edit::Insert(110, 111, Some(107)),
        set(101, "class", "a"),
        Edit::Attr(101, "class", None),
    ];
    let document = "@media (width > 500px) { div:hover * { width: var(--a, 2px) } }";
    assert_restyled([document, "span:empty { height: 5px }"], &edits);
}

/// What a slot takes is not in the tree of the rule that styles it.
#[test]
fn slotted_elements_follow_changes_around_their_slot() {
    for (rule, node) in [
        (":host(.a) slot::slotted(*) { width: 7px }", 101),
        (".a ~ slot::slotted(*) { width: 7px }", 102),
        (".a::slotted(span) { width: 7px }", 103),
        (":host(.a) ::slotted(span) { --a: 7px }", 110),
        ("span:has(+ .a) ~ ::slotted(*) { width: 7px }", 103),
    ] {
        let edits = [
            set(node, "class", "a"),
            Edit::Update,
            set(node, "class", ""),
        ];
        assert_restyled(["", rule], &edits);
    }
}

/// An element that no slot takes has no style, but the rules for the elements
/// beside it can name it.
#[test]
fn an_element_without_a_slot_restyles_those_after_it() {
    let hide = [set(111, "slot", "none"), Edit::Update];
    for rule in [
        ".a + span { width: 7px }",
        "div:not(.a) ~ * { width: 7px }",
        "div:has(+ .b) + span { width: 7px }",
    ] {
        assert_restyled([rule, ""], &[&hide[..], &[set(111, "class", "a")]].concat());
        assert_restyled([rule, ""], &[&hide[..], &[set(116, "class", "b")]].concat());
    }
}

#[test]
fn parts_follow_the_attributes_that_name_them() {
    let rule = "div::part(p) { width: 7px }";
    let part = [set(102, "part", "p"), Edit::Update];
    assert_restyled([rule, ""], &part);
    assert_restyled([rule, ""], &[&part[..], &[set(102, "part", "q")]].concat());
    // The document names a part of the tree in a shadow tree.
    let inner = [set(112, "part", "q"), Edit::Update];
    let export = [set(110, "exportparts", "q: p"), Edit::Update];
    assert_restyled([rule, ""], &[&inner[..], &export].concat());
    let edits = [&inner[..], &export, &[set(110, "exportparts", "")]].concat();
    assert_restyled([rule, ""], &edits);
}

#[test]
fn a_language_reaches_what_is_in_the_element() {
    for rules in [
        [":lang(en) { width: 7px }", ""],
        ["div:has(span:lang(en)) { width: 7px }", ""],
        ["", "span:lang(en) { width: 7px }"],
        ["", "::slotted(:lang(en)) { width: 7px }"],
    ] {
        let edits = [set(101, "lang", "en"), Edit::Update, set(101, "lang", "de")];
        assert_restyled(rules, &edits);
        // A class changes in an element that inherits its language.
        let rules = rules.map(|rule| rule.replace(":lang", ".a:lang"));
        let class = |class| [102, 116].map(|node| set(node, "class", class));
        let language = [set(101, "lang", "en")];
        let edits = [&language[..], &class("a"), &[Edit::Update], &class("b")].concat();
        assert_restyled(rules.each_ref().map(String::as_str), &edits);
    }
}

#[test]
fn a_changed_sibling_counts_for_nth_child_of() {
    for rule in [
        "span:nth-child(2 of .a) { width: 7px }",
        "div:nth-last-child(2 of .a, #i) { width: 7px }",
        ":nth-child(2 of :empty) { width: 7px }",
        ":nth-child(1 of .a + span) { width: 7px }",
        "div:has(:nth-child(2 of .a)) { width: 7px }",
    ] {
        let edits = [set(116, "class", "a"), Edit::Update, set(111, "class", "a")];
        let more = [Edit::Update, set(116, "id", "i"), set(111, "class", "")];
        let fill = [Edit::Update, Edit::Insert(111, 122, None)];
        let edits = [&edits[..], &more, &fill].concat();
        assert_restyled([rule, ""], &edits);
        assert_restyled(["", rule], &edits);
    }
}

/// Between the changed element and the one beside the anchor is one that no
/// anchor is beside.
#[test]
fn a_has_selector_sees_changes_deep_in_a_sibling() {
    let insert = |parent, node| Edit::Insert(parent, node, None);
    let edits = [
        set(101, "class", "b"),
        insert(100, 122),
        insert(122, 124),
        insert(122, 130),
        insert(130, 126),
        Edit::Update,
        set(126, "class", "a"),
    ];
    assert_restyled([".b:has(~ span .a) { width: 7px }", ""], &edits);
}
