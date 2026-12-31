// SPDX-License-Identifier: MIT
//! Random pages with shadow trees, slots, parts and rules that script edits.
//! After each restyle a page looks as one does that was made in its last state.
//! `VELLIUM_STYLE_SEEDS=100..200` runs other seeds than the usual few.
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
const ELEMENTS: u32 = 100;
const TEXTS: u32 = 300;
/// The shadow root of an element has its id and this.
const ROOTS: u32 = 400;
/// Constructed sheets. The first is for the document, the others for shadow
/// roots.
const SHEETS: [u32; 3] = [900, 901, 902];

const ATOMS: [(&str, u32); 26] = [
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
    (STATES, 2),
];

/// The attribute that has the names that `:state()` matches.
const STATES: &str = "-vellium-states";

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

struct Random(u32);

impl Random {
    fn below(&mut self, end: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % end
    }

    fn one_in(&mut self, count: u32) -> bool {
        self.below(count) == 0
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u32) as usize]
    }

    /// A part of a selector for one element. `inside` is how deep it is in
    /// others, and `shadow` whether it is in the sheet of a shadow tree.
    fn compound(&mut self, inside: u32, shadow: bool) -> String {
        let mut compound = self
            .pick(&[
                "*", "*", "*", "div", "div", "span", ".a", ".a", ".a", ".b", ".b", ".c",
            ])
            .to_owned();
        if self.one_in(16) {
            compound = self
                .pick(&["input", "a", "slot", "fieldset", "#i"])
                .to_owned();
        }
        match self.below(18) {
            0 | 1 => {
                compound += self.pick(&[
                    ":first-child",
                    ":last-child",
                    ":only-child",
                    ":nth-child(2)",
                    ":nth-child(2n+1)",
                    ":nth-last-child(2)",
                    ":first-of-type",
                    ":nth-of-type(2)",
                    ":nth-child(2 of .a)",
                    ":nth-child(odd of :hover)",
                    ":nth-child(2 of .a, .b)",
                    ":nth-last-child(1 of .a)",
                    ":nth-child(2 of :state(on))",
                    ":nth-last-child(1 of :empty)",
                    ":nth-child(1 of .a > .b, .a + .b)",
                    ":empty",
                    ":empty",
                ]);
            }
            2 => {
                compound += self.pick(&[
                    ":hover",
                    ":hover",
                    ":focus",
                    ":focus-within",
                    ":placeholder-shown",
                    ":checked",
                    ":disabled",
                    ":enabled",
                    ":any-link",
                    ":state(on)",
                    ":state(off)",
                ]);
            }
            3 => {
                compound += self.pick(&[
                    "[data-x]",
                    "[data-x=v]",
                    "[data-x=v i]",
                    "[data-x=V s]",
                    "[data-x~=w]",
                    "[type=TEXT]",
                    "[type=text s]",
                    "[dir=rtl]",
                    "[dir=RTL]",
                    "[style]",
                    "[style*=width]",
                    "[style='--a: 7px;']",
                    "[lang|=en]",
                    ":lang(en)",
                    ":lang(de)",
                ]);
            }
            4..=6 if inside < 2 => {
                compound += self.pick(&[":not(", ":is(", ":where("]);
                compound += &self.selector(inside + 1, 2, shadow);
                if self.one_in(3) {
                    compound += ", ";
                    compound += &self.selector(inside + 1, 1, shadow);
                }
                compound.push(')');
            }
            7 | 8 if inside == 0 => {
                compound += ":has(";
                compound += self.pick(&["", "> ", "+ ", "~ "]);
                compound += &self.selector(2, 2, shadow);
                compound.push(')');
            }
            _ => {}
        }
        compound
    }

    fn selector(&mut self, inside: u32, most: u32, shadow: bool) -> String {
        let mut selector = self.compound(inside, shadow);
        for _ in 0..self.below(most + 1).min(self.below(most + 1)) {
            selector += self.pick(&[" + ", " + ", " ~ ", " > ", " "]);
            selector += &self.compound(inside, shadow);
        }
        selector
    }

    /// What a rule is for, also outside the tree of its sheet.
    fn target(&mut self, shadow: bool) -> String {
        let mut target = match self.below(8) {
            0 if shadow => ":host".to_owned(),
            1 if shadow => format!(":host({})", self.compound(1, true)),
            2 | 3 if shadow => {
                let host = match self.below(3) {
                    0 => ":host".to_owned(),
                    _ => format!(":host({})", self.compound(1, true)),
                };
                let combinator = self.pick(&[" ", " > "]);
                format!("{host}{combinator}{}", self.selector(0, 2, true))
            }
            4 | 5 if shadow => {
                let mut slot = self
                    .pick(&["", "slot", ".a", "* > slot", ".a ~ slot", ".a slot"])
                    .to_owned();
                if self.one_in(3) {
                    let host = self.pick(&[":host(.a) ", ":host(:hover) ", ":host(.a) > "]);
                    slot = format!("{host}{}", if slot.is_empty() { "slot" } else { &slot });
                }
                format!("{slot}::slotted({})", self.compound(1, true))
            }
            0 => {
                let host = self.selector(0, 1, false);
                let part = self.pick(&["p", "p", "p", "q", "p q", "r"]);
                let state = self.pick(&["", "", "", ":hover", ":focus"]);
                format!("{host}::part({part}){state}")
            }
            _ => self.selector(0, 3, shadow),
        };
        if self.one_in(8) {
            target += self.pick(&["::before", "::after"]);
        }
        target
    }

    fn unit(&mut self) -> &'static str {
        self.pick(&["px", "px", "px", "vw", "vmax", "cqw", "rem"])
    }

    fn declarations(&mut self) -> String {
        let number = 1 + self.below(90);
        let length = self.pick(&LENGTHS).0;
        let mut text = match self.below(20) {
            0 => format!("--a: {number}px"),
            1 => "--a: var(--b)".into(),
            2 => "--b: var(--a, 5px)".into(),
            3 => format!("--b: {number}{}", self.unit()),
            4 => format!("--r: {number}px"),
            5 => "--r: var(--a, 2px)".into(),
            6 => format!("{length}: var(--a, {number}px)"),
            7 => format!("{length}: calc(var(--r, 1px) + {number}px)"),
            8 => {
                let display = self.pick(&["none", "none", "none", "contents", "inline"]);
                format!("display: {display}")
            }
            9 => format!("font-size: {number}{}", self.unit()),
            10 => format!("{length}: 2em"),
            11 => self
                .pick(&["direction: rtl", "color: red", "visibility: hidden"])
                .into(),
            12 => {
                let keyword = self.pick(&["inherit", "unset", "revert", "revert-layer"]);
                format!("{length}: {keyword}")
            }
            13 => format!("margin-inline-start: {number}px"),
            _ => format!("{length}: {number}{}", self.unit()),
        };
        if self.one_in(8) {
            text += " !important";
        }
        if self.one_in(4) {
            text += "; content: 'x'";
        }
        text
    }

    fn rule(&mut self, shadow: bool) -> String {
        let target = self.target(shadow);
        let declarations = self.declarations();
        let rule = match self.below(10) {
            0 => {
                let nested = match self.below(3) {
                    0 => format!("&{}", self.pick(&[":hover", ".b", ":first-child"])),
                    1 => format!("{} &", self.compound(1, shadow)),
                    _ => format!("& > {}", self.compound(1, shadow)),
                };
                format!("{target} {{ {nested} {{ {declarations} }} }}")
            }
            1 => {
                let other = self.target(shadow);
                format!("{target}, {other} {{ {declarations} }}")
            }
            _ => format!("{target} {{ {declarations} }}"),
        };
        match self.below(24) {
            0 => format!("@media (width < 500px) {{ {rule} }}"),
            1 => format!("@media (width >= 500px) {{ {rule} }}"),
            2 => format!("@layer x {{ {rule} }}"),
            3 => format!("@layer y {{ {rule} }}"),
            4 => "@layer y, x;".into(),
            5 => format!("@supports (width: 1px) {{ {rule} }}"),
            6 => format!("@supports not (width: 1px) {{ {rule} }}"),
            7 => {
                let inherits = self.pick(&["true", "false"]);
                format!(
                    "@property --r {{ syntax: '<length>'; inherits: {inherits}; initial-value: 4px }}"
                )
            }
            8 => {
                let (start, end) = (self.selector(0, 2, shadow), self.selector(0, 2, shadow));
                let end = match self.one_in(2) {
                    true => format!(" to ({end})"),
                    false => String::new(),
                };
                format!("@scope ({start}){end} {{ {rule} }}")
            }
            _ => rule,
        }
    }

    fn attr(&mut self, node: u32) -> Edit {
        let (name, values): (_, &[_]) = match self.below(20) {
            0 => ("id", &["", "i", "j"]),
            1 | 2 => ("data-x", &["", "v", "V", "w v"]),
            3 => ("type", &["text", "TEXT", "checkbox"]),
            4 => ("dir", &["ltr", "rtl"]),
            5 => ("lang", &["en", "en-US", "de"]),
            6 | 7 => ("part", &["p", "q", "p q"]),
            8 => ("exportparts", &["p", "p: r", "q: p, p"]),
            9 | 10 => ("slot", &["", "s"]),
            11 => ("name", &["", "s"]),
            12 => ("disabled", &[""]),
            13 => ("href", &["/"]),
            14 => ("style", &["width: 3px", "--a: 7px", "display: none", ""]),
            15 | 16 => (STATES, &["on", "off", "on off"]),
            _ => ("part", &["p", "q"]),
        };
        let value = (!self.one_in(4)).then(|| self.pick(values).to_owned());
        Edit::Attr(node, name, value)
    }

    fn class(&mut self, node: u32) -> Edit {
        let class = self.pick(&["", "a", "b", "c", "a b", "a c", "b c"]);
        Edit::Attr(node, "class", Some(class.to_owned()))
    }
}

/// What a random page has.
struct Cast {
    elements: Vec<u32>,
    texts: Vec<u32>,
    hosts: Vec<u32>,
    /// Whether the rules change too. That restyles more than other edits do,
    /// which hides what they miss.
    edits_rules: bool,
}

impl Cast {
    fn new(random: &mut Random) -> Self {
        let elements: Vec<u32> = (ELEMENTS..ELEMENTS + 10 + random.below(20)).collect();
        // The others cannot have a shadow root.
        let boxes = elements.iter().copied();
        let boxes: Vec<u32> = boxes
            .filter(|&node| matches!(tag(node), "div" | "span"))
            .collect();
        let hosts = match random.below(3) {
            0 => vec![],
            count => (0..count + 1).map(|_| random.pick(&boxes)).collect(),
        };
        Self {
            elements,
            texts: (TEXTS..TEXTS + 4).collect(),
            hosts,
            edits_rules: random.one_in(2),
        }
    }

    /// The first nodes hold most of the others.
    fn parent(&self, random: &mut Random) -> u32 {
        if !self.hosts.is_empty() && random.one_in(3) {
            return ROOTS + random.pick(&self.hosts);
        }
        match random.below(7) {
            0 => BODY,
            1 => random.pick(&self.elements),
            _ => random.pick(&self.elements[..6]),
        }
    }

    fn sheet(&self, random: &mut Random) -> u32 {
        match self.hosts.is_empty() {
            true => SHEETS[0],
            false => random.pick(&SHEETS),
        }
    }

    fn adoption(&self, random: &mut Random) -> Edit {
        let scope = match self.hosts.is_empty() || random.one_in(4) {
            true => DOCUMENT,
            false => ROOTS + random.pick(&self.hosts),
        };
        let count = 1 + random.below(2);
        let mut sheets: Vec<u32> = (0..count).map(|_| random.pick(&SHEETS)).collect();
        sheets.dedup();
        Edit::Adopt(scope, sheets)
    }

    fn setup(&self, random: &mut Random) -> Vec<Edit> {
        let mut edits = vec![Edit::Adopt(DOCUMENT, vec![SHEETS[0]])];
        for (sheet, few) in SHEETS.into_iter().zip([1, 1, 0]) {
            if sheet == SHEETS[0] || !self.hosts.is_empty() {
                for _ in 0..few + random.below(5) {
                    let rule = random.rule(sheet != SHEETS[0]);
                    edits.push(Edit::AddRule(sheet, usize::MAX, rule));
                }
            }
        }
        for &node in &self.elements {
            edits.push(random.class(node));
            if random.one_in(3) {
                edits.push(random.attr(node));
            }
            let parent = match node {
                ELEMENTS => BODY,
                _ => random.pick(&self.elements[..(node - ELEMENTS).min(6) as usize]),
            };
            edits.push(Edit::Insert(parent, node, None));
        }
        for &host in &self.hosts {
            let count = 1 + random.below(2) as usize;
            let sheets = SHEETS[1..][..count].to_vec();
            edits.push(Edit::AttachShadow(host));
            edits.push(Edit::Adopt(ROOTS + host, sheets));
            for _ in 0..2 + random.below(4) {
                let node = random.pick(&self.elements[1..]);
                edits.push(Edit::Insert(ROOTS + host, node, None));
            }
            let slots = self.elements.iter().copied();
            let slots: Vec<u32> = slots.filter(|&node| tag(node) == "slot").collect();
            let parent = match random.one_in(3) {
                true => random.pick(&self.elements[1..]),
                false => ROOTS + host,
            };
            edits.push(Edit::Insert(parent, random.pick(&slots), None));
            for _ in 0..1 + random.below(3) {
                let node = random.pick(&self.elements[1..]);
                edits.push(Edit::Insert(host, node, None));
            }
        }
        for &text in &self.texts {
            edits.push(Edit::Insert(self.parent(random), text, None));
        }
        edits.push(Edit::Update);
        edits
    }

    fn step(&self, random: &mut Random) -> Vec<Edit> {
        let mut edits = Vec::new();
        for _ in 0..=random.below(4) {
            let node = random.pick(&self.elements);
            edits.push(match random.below(26) {
                0..=4 => random.class(node),
                5 | 6 => random.attr(node),
                7..=9 => {
                    let state = random.pick(&[
                        ElementState::HOVER,
                        ElementState::HOVER,
                        ElementState::FOCUS,
                        ElementState::FOCUS_WITHIN,
                        ElementState::PLACEHOLDER_SHOWN,
                        ElementState::CHECKED,
                        ElementState::DISABLED,
                    ]);
                    Edit::State(node, state.bits(), !random.one_in(3))
                }
                10 => {
                    let (name, value) = random.pick(&[
                        ("width", "3px"),
                        ("width", ""),
                        ("--a", "8px"),
                        ("--a", ""),
                    ]);
                    Edit::Inline(node, name, value.to_owned(), random.one_in(2))
                }
                11 => {
                    let text = random.pick(&["", "", "x"]);
                    Edit::Text(random.pick(&self.texts), text.to_owned())
                }
                12 | 13 => Edit::Remove(node),
                14 => {
                    let text = random.pick(&self.texts);
                    Edit::Insert(self.parent(random), text, None)
                }
                15 | 16 if self.edits_rules => {
                    let sheet = self.sheet(random);
                    let index = random.below(5) as usize;
                    Edit::AddRule(sheet, index, random.rule(sheet != SHEETS[0]))
                }
                17 if self.edits_rules => {
                    Edit::DeleteRule(self.sheet(random), random.below(5) as usize)
                }
                18 if self.edits_rules && random.one_in(2) => self.adoption(random),
                18 if self.edits_rules => Edit::Resize(random.pick(&[400.0, 450.0, 800.0, 900.0])),
                19 if self.edits_rules && random.one_in(4) => Edit::Text(CSS, random.rule(false)),
                20.. => random.class(node),
                _ => {
                    let before = random.one_in(2).then(|| random.pick(&self.elements));
                    Edit::Insert(self.parent(random), node, before)
                }
            });
        }
        if !random.one_in(4) {
            edits.push(Edit::Update);
        }
        edits
    }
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

/// Leaves out edits as long as there still is a difference.
fn shrink(pack: &Pack, mut edits: Vec<Edit>) -> Vec<Edit> {
    let mut size = edits.len() / 2;
    while size > 0 {
        let mut start = 0;
        let before = edits.len();
        while start < edits.len() {
            let mut fewer = edits.clone();
            fewer.drain(start..(start + size).min(edits.len()));
            if difference(pack, &fewer).is_some() {
                edits = fewer;
            } else {
                start += size;
            }
        }
        if size > 1 || edits.len() == before {
            size /= 2;
        }
    }
    edits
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

/// Script sets declarations without writing the attribute, and a selector sees
/// them all the same.
#[test]
fn rules_for_the_style_attribute_see_what_script_declares() {
    let build = [
        Edit::Insert(BODY, 100, None),
        Edit::Insert(100, 101, None),
        Edit::Insert(BODY, 104, None),
        set(100, "class", "a"),
        Edit::Update,
    ];
    let inline = |name, value: &str| Edit::Inline(100, name, value.to_owned(), false);
    let edits = [
        inline("width", "3px"),
        inline("width", ""),
        set(100, "style", "width: 9px"),
        inline("width", "3px"),
        Edit::Attr(100, "style", None),
    ];
    for rule in [
        "[style] div { height: 5px }",
        "[style] + div { height: 5px }",
        "[style='width: 3px;'] > div { height: 5px }",
        "[style=''] ~ div { height: 5px }",
        "body:has([style*=width]) { height: 5px }",
        "div:nth-child(1 of :not([style])) { height: 5px }",
        ".a:not([style]) div { height: 5px }",
    ] {
        for count in 1..=edits.len() {
            let mut steps = build.to_vec();
            for edit in &edits[..count] {
                steps.extend([edit.clone(), Edit::Update]);
            }
            assert_restyled([rule, ""], &steps);
        }
    }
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
fn a_change_reaches_what_is_in_siblings_in_another_slot() {
    let setup = [
        Edit::Insert(116, 126, None),
        Edit::Insert(102, 123, None),
        set(123, "name", "deep"),
        set(111, "slot", "deep"),
        Edit::Update,
    ];
    for rule in [
        ".a + span > * { width: 7px }",
        "div:not(.a) ~ span * { width: 7px }",
        "div:has(.a) ~ span > span { width: 7px }",
    ] {
        let hidden = [set(111, "slot", "none"), Edit::Update];
        for setup in [setup.to_vec(), [&setup[..], &hidden].concat()] {
            assert_restyled(
                [rule, ""],
                &[&setup[..], &[set(111, "class", "a")]].concat(),
            );
        }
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

/// A media query changes too, so that every style is computed again.
#[test]
fn the_font_size_of_the_root_outlives_a_resize() {
    let rules = [
        "html { font-size: 10px }",
        "span { width: 2rem }",
        "@media (width < 500px) { span { height: 1px } }",
    ];
    let edits = rules.map(|rule| Edit::AddRule(SHEETS[0], 0, rule.to_owned()));
    let resize = [Edit::Update, Edit::Resize(400.0), Edit::Update];
    assert_restyled(["", ""], &[&edits[..], &resize].concat());
}

#[test]
fn units_of_the_viewport_follow_its_size() {
    let edits = [
        set(116, "class", "a"),
        set(100, "class", "b"),
        Edit::Adopt(501, vec![]),
        Edit::Adopt(510, vec![]),
        Edit::Update,
        Edit::Resize(900.0),
    ];
    for rule in [
        ".a { width: 7vw }",
        ".a::before { content: 'x'; width: 7vw }",
        "html { font-size: 7vw } .a { width: 1rem }",
        ".b { --a: 7vw } .a { width: var(--a) }",
        "@property --r { syntax: '<length>'; inherits: true; initial-value: 4px }
         .b { --r: 7vw } .a { width: var(--r) }",
        ".b { width: calc(3px + 7vw) } .a { width: 5px; height: inherit }",
        ".a { width: 7cqw }",
        ".b { container-type: inline-size } @container (width < 7vw) { .a { width: 5px } }",
    ] {
        assert_restyled([rule, ""], &edits);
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
        "@scope (div) { span:nth-child(2 of .a) { width: 7px } }",
        "@scope (:nth-child(1 of .a)) { :scope, :scope + span { width: 7px } }",
    ] {
        let edits = [set(116, "class", "a"), Edit::Update, set(111, "class", "a")];
        let more = [Edit::Update, set(116, "id", "i"), set(111, "class", "")];
        let fill = [Edit::Update, Edit::Insert(111, 122, None)];
        let edits = [&edits[..], &more, &fill].concat();
        assert_restyled([rule, ""], &edits);
        assert_restyled(["", rule], &edits);
    }
    let rule = "span:nth-child(2 of :state(on)) { width: 7px }";
    let state = [set(116, STATES, "on"), Edit::Update];
    let edits = [&state[..], &[set(111, STATES, "off on"), Edit::Update]].concat();
    assert_restyled([rule, ""], &edits);
    let edits = [&edits[..], &[set(111, STATES, "off")]].concat();
    assert_restyled([rule, ""], &edits);
}

/// Two siblings with the same classes are both in the scope of their own, and
/// only the first one in that of the element around them.
#[test]
fn the_end_of_a_scope_keeps_a_sibling_from_sharing_a_style() {
    let rule = "@scope (*) to (.a ~ span) { span { width: 7px } }";
    let edits = [
        set(116, "class", "a b"),
        set(126, "class", "a b"),
        Edit::Insert(101, 126, None),
        Edit::Update,
        set(126, "class", "a"),
    ];
    assert_restyled([rule, ""], &edits);
}

#[test]
fn a_changed_sibling_moves_the_bounds_of_a_scope() {
    for rule in [
        "@scope (.b) to (.a ~ span) { span { width: 7px } }",
        "@scope (.b:has(> .a)) { span { width: 7px } }",
        "@scope (:has(> .b)) to (.a + span) { :scope span { width: 7px } }",
    ] {
        let edits = [set(101, "class", "b"), Edit::Update];
        let edits = [&edits[..], &[set(111, "class", "a"), Edit::Update]].concat();
        assert_restyled([rule, ""], &edits);
        assert_restyled([rule, ""], &[&edits[..], &[set(111, "class", "")]].concat());
    }
}

#[test]
fn a_new_child_moves_the_bounds_of_a_scope() {
    for rule in [
        "@scope (div:has(.a)) { * { width: 7px } }",
        "@scope (:is(.b, div:has(.a))) { * { width: 7px } }",
        "@scope (div) to (:has(> .a)) { * { width: 7px } }",
    ] {
        let edits = [
            set(120, "class", "a"),
            Edit::Insert(107, 120, None),
            Edit::Update,
            Edit::Remove(120),
        ];
        assert_restyled([rule, ""], &edits);
        assert_restyled([rule, ""], &edits[..2]);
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

/// Compares pages after the edits that `make` gives for each seed.
fn compare_seeds(usual: &str, make: impl Fn(&mut Random) -> Vec<Edit>) {
    let seeds = std::env::var("VELLIUM_STYLE_SEEDS").unwrap_or_else(|_| usual.into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let (from, to): (u32, u32) = (from.parse().unwrap(), to.parse().unwrap());
    let pack = empty_pack();
    let mut failed = Vec::new();
    for seed in from..to {
        let edits = make(&mut Random((seed + 1).wrapping_mul(0x9e37_79b9) | 1));
        if difference(&pack, &edits).is_some() {
            failed.push(seed);
            if failed.len() <= 3 {
                let edits = shrink(&pack, edits);
                let lines: Vec<_> = edits.iter().map(|edit| format!("  {edit:?}\n")).collect();
                let difference = difference(&pack, &edits).unwrap();
                eprintln!("seed {seed}\n{}{difference}\n", lines.concat());
            }
        }
    }
    assert!(failed.is_empty(), "{} failed: {failed:?}", failed.len());
}

#[test]
fn random_edits_of_a_page_match_a_new_page() {
    compare_seeds("0..150", |random| {
        let cast = Cast::new(random);
        let mut edits = cast.setup(random);
        for _ in 0..10 {
            edits.extend(cast.step(random));
        }
        edits
    });
}

/// Another size flips media queries, which restyles only what their rules match.
#[test]
fn random_sizes_of_a_page_with_media_queries_match_a_new_page() {
    compare_seeds("0..150", |random| {
        let cast = Cast {
            hosts: Vec::new(),
            ..Cast::new(random)
        };
        let mut edits = cast.setup(random);
        edits.pop();
        for _ in 0..1 + random.below(6) {
            let query = random.pick(&[
                "width < 420px",
                "width < 500px",
                "width >= 500px",
                "width > 850px",
                "min-aspect-ratio: 1",
            ]);
            let rule = match random.below(5) {
                0 => {
                    let (target, own) = (random.target(false), random.declarations());
                    format!(
                        "{target} {{ {own}; @media ({query}) {{ {} }} }}",
                        random.declarations()
                    )
                }
                1 => format!(
                    "@media (width > 430px) {{ @media ({query}) {{ {} }} }}",
                    random.rule(false)
                ),
                _ => format!("@media ({query}) {{ {} }}", random.rule(false)),
            };
            let index = random.below(5) as usize;
            edits.push(Edit::AddRule(SHEETS[0], index, rule));
        }
        edits.push(Edit::Update);
        for _ in 0..12 {
            if random.one_in(4) {
                edits.extend(cast.step(random));
            }
            edits.push(Edit::Resize(random.pick(&[400.0, 450.0, 800.0, 900.0])));
            if !random.one_in(4) {
                edits.push(Edit::Update);
            }
        }
        edits.push(Edit::Update);
        edits
    });
}
