// SPDX-License-Identifier: MIT
//! Nodes that come, go and move give a client of the accessibility tree what
//! a new projection gives it, whatever reads something of them.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use std::collections::HashMap;

use vellium_types::{
    engine::DocumentEngine,
    journal::{ElementState, Opcode},
};

use super::{
    Fixture,
    accessibility::{Client, engine, walk},
    editor::{Edits, sentence},
    incremental::Random,
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 15px/20px sans-serif }
    .none { display: none } .contents { display: contents }
    .hidden { visibility: hidden } .shown { visibility: visible }
    .scroller { height: 60px; overflow: auto } .turned { transform: rotate(3deg) }
    .fixed { position: fixed; top: 10px; left: 30px } .floating { float: left }
    .absolute { position: absolute; top: 20px } .sticky { position: sticky; top: 0 }
    .item { display: list-item } .quoted::before { content: 'q ' }
    li:last-child::after { content: '.' } p:empty { display: none }
    div:nth-child(5)::before { content: 'fifth' } span + span { display: inline-block }
    h2:first-child { visibility: hidden }
";

const TAGS: [&str; 41] = [
    "dialog",
    "div",
    "div",
    "div",
    "div",
    "p",
    "p",
    "span",
    "span",
    "h2",
    "ul",
    "ol",
    "ol",
    "li",
    "li",
    "li",
    "table",
    "tbody",
    "tr",
    "tr",
    "td",
    "td",
    "th",
    "caption",
    "label",
    "label",
    "input",
    "button",
    "button",
    "textarea",
    "details",
    "summary",
    "summary",
    "fieldset",
    "legend",
    "figure",
    "figcaption",
    "section",
    "header",
    "a",
    "img",
];

const ROLES: [&str; 20] = [
    "list", "listitem", "listitem", "listbox", "option", "option", "tree", "treeitem", "group",
    "none", "button", "heading", "row", "cell", "table", "grid", "alert", "tablist", "tab",
    "rowgroup",
];

const CLASSES: [&str; 14] = [
    "", "none", "contents", "hidden", "shown", "scroller", "turned", "fixed", "floating",
    "absolute", "sticky", "item", "quoted", "quoted",
];

/// Few enough that some name several elements, and some none.
const IDS: [&str; 9] = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];

/// A document of any elements in any place, as script can put them there.
struct Page {
    edits: Edits,
    root: u32,
    parents: HashMap<u32, u32>,
    children: HashMap<u32, Vec<u32>>,
    /// Trees that are out of the document, to be put in again.
    detached: Vec<u32>,
    focus: Option<u32>,
    /// The dialog that hides the rest.
    modal: Option<u32>,
    shadow: Option<Shadow>,
    /// Shadow roots whose hosts were released.
    hostless: Vec<u32>,
    /// Whether elements own others.
    owns: bool,
    /// Whether script puts nodes in an `input`, which shows none of them.
    fills_inputs: bool,
}

/// A shadow tree with an element and maybe a slot.
struct Shadow {
    host: u32,
    root: u32,
    inside: u32,
    slot: Option<u32>,
    assigned: Vec<u32>,
}

impl Page {
    fn new(random: &mut Random, root: &str, blocks: usize, owns: bool) -> Self {
        let mut edits = Edits::new();
        let root = edits.element(super::BODY, root, &[]);
        let mut page = Self {
            edits,
            root,
            parents: HashMap::new(),
            children: HashMap::from([(root, Vec::new())]),
            detached: Vec::new(),
            focus: None,
            modal: None,
            shadow: None,
            hostless: Vec::new(),
            owns,
            fills_inputs: false,
        };
        for index in 0..blocks {
            let block = page.grow(random, 0);
            page.put(root, block, index);
        }
        page
    }

    fn add_shadow(&mut self, slotted: bool) {
        let [host, inside] = [(); 2].map(|()| self.edits.create("div"));
        self.children.insert(host, Vec::new());
        self.children.insert(inside, Vec::new());
        self.put(self.root, host, 0);
        let root = self.edits.attach_shadow(host);
        self.children.insert(root, Vec::new());
        self.put(root, inside, 0);
        let slot = slotted.then(|| {
            let slot = self.edits.create("slot");
            self.put(root, slot, 1);
            slot
        });
        self.shadow = Some(Shadow {
            host,
            root,
            inside,
            slot,
            assigned: Vec::new(),
        });
    }

    /// Gives the slot the children of its host, as the DOM does.
    fn assign(&mut self) {
        let Some(shadow) = &mut self.shadow else {
            return;
        };
        let Some(slot) = shadow.slot else {
            return;
        };
        let children = &self.children[&shadow.host];
        if shadow.assigned != *children {
            shadow.assigned.clone_from(children);
            for &node in [0].iter().chain(children) {
                self.edits.record(Opcode::AssignSlot, slot, node, 0);
            }
        }
    }

    fn attribute(&mut self, random: &mut Random, node: u32) -> String {
        let id = random.pick(&IDS);
        let two = format!("{id} {}", random.pick(&IDS));
        let number = (1 + random.below(4)).to_string();
        let (name, value) = match random.below(30) {
            0..=4 => ("id", id),
            5 => ("aria-labelledby", two.as_str()),
            6 => ("aria-describedby", two.as_str()),
            7 => ("aria-controls", id),
            8 => ("aria-details", id),
            9 => ("aria-activedescendant", id),
            10 | 11 => ("for", id),
            12..=15 => ("role", random.pick(&ROLES)),
            16 => ("aria-label", "labelled"),
            17 => ("title", "titled"),
            18 => ("aria-hidden", "true"),
            19 => ("inert", ""),
            20 => ("aria-posinset", number.as_str()),
            21 => ("aria-setsize", number.as_str()),
            22 => ("rowspan", number.as_str()),
            23 => ("aria-colspan", number.as_str()),
            24 => ("aria-disabled", random.pick(&["true", "false"])),
            25 => ("aria-live", random.pick(&["polite", "off"])),
            26 => ("value", number.as_str()),
            27 => ("popover", "manual"),
            28 => ("popovertarget", id),
            _ if self.owns => ("aria-owns", two.as_str()),
            _ => ("tabindex", "0"),
        };
        self.edits.attribute(node, name, value);
        format!("{name}={value}")
    }

    /// Creates a tree of its own.
    fn grow(&mut self, random: &mut Random, depth: usize) -> u32 {
        if random.below(4) == 0 || depth > 4 {
            let text = [sentence(random.below(50), 1 + random.below(12)), " ".into()];
            return self
                .edits
                .create_text(&text[usize::from(random.below(8) == 0)]);
        }
        let tag = random.pick(&TAGS);
        let (tag, inside) = match random.below(24) {
            0 => ("select", random.below(4)),
            1 => ("svg", 1),
            _ => (tag, random.below(4)),
        };
        let node = if tag == "svg" {
            self.edits.create_in("http://www.w3.org/2000/svg", tag)
        } else {
            self.edits.create(tag)
        };
        self.children.insert(node, Vec::new());
        if random.below(3) == 0 {
            self.edits.attribute(node, "class", random.pick(&CLASSES));
        }
        if tag == "dialog" {
            self.edits.attribute(node, "open", "");
        }
        for _ in 0..random.below(3) {
            self.attribute(random, node);
        }
        for index in 0..inside {
            let child = match tag {
                "select" => {
                    let option = self.edits.create("option");
                    self.children.insert(option, Vec::new());
                    let text = self.edits.create_text(&sentence(random.below(50), 2));
                    self.put(option, text, 0);
                    option
                }
                "svg" => {
                    let title = self.edits.create_in("http://www.w3.org/2000/svg", "title");
                    self.children.insert(title, Vec::new());
                    let text = self.edits.create_text("drawn");
                    self.put(title, text, 0);
                    title
                }
                "input" | "img" => break,
                "textarea" => self.edits.create_text("written"),
                _ => self.grow(random, depth + 1),
            };
            self.put(node, child, index);
        }
        node
    }

    fn put(&mut self, parent: u32, node: u32, index: usize) {
        let children = self.children.get_mut(&parent).unwrap();
        let before = children.get(index).copied().unwrap_or(0);
        children.insert(index, node);
        self.parents.insert(node, parent);
        self.edits.insert(parent, node, before);
    }

    fn take(&mut self, node: u32) {
        let parent = self.parents.remove(&node).unwrap();
        self.children
            .get_mut(&parent)
            .unwrap()
            .retain(|&child| child != node);
        self.edits.remove(parent, node);
    }

    fn inside(&self, top: u32) -> Vec<u32> {
        let mut nodes = vec![top];
        let mut next = 0;
        while let Some(&node) = nodes.get(next) {
            nodes.extend(self.children.get(&node).into_iter().flatten());
            next += 1;
        }
        nodes
    }

    /// Releases a detached node with all that is in it, or `alone`, which
    /// leaves its children detached.
    fn release(&mut self, node: u32, alone: bool) {
        let host = self.shadow.as_ref().map(|shadow| shadow.host);
        if host.is_some_and(|host| host == node || !alone && self.inside(node).contains(&host)) {
            self.hostless
                .extend(self.shadow.take().map(|shadow| shadow.root));
        }
        let parents = &self.parents;
        self.edits.inserted.sort_unstable();
        self.edits.inserted.dedup();
        self.edits.inserted.retain(|(parent, child)| {
            parents.get(child) == Some(parent) && !(alone && *parent == node)
        });
        self.edits.release(node);
        if alone {
            let children = self.children.remove(&node);
            for child in children.into_iter().flatten() {
                self.parents.remove(&child);
                self.detached.push(child);
            }
            return;
        }
        for node in self.inside(node) {
            self.parents.remove(&node);
            self.children.remove(&node);
        }
    }

    /// A place outside of `node` that can have children.
    fn place(&self, random: &mut Random, node: u32) -> (u32, usize) {
        let taken = self.inside(node);
        let mut open: Vec<_> = self
            .inside(self.root)
            .into_iter()
            .filter(|id| self.children.contains_key(id) && !taken.contains(id))
            .filter(|id| match &*self.edits.tags[id] {
                "input" => self.fills_inputs,
                tag => tag != "img",
            })
            .collect();
        // A host cannot go into its own shadow tree.
        let shadow = self.shadow.iter();
        let shadow = shadow.filter(|shadow| !taken.contains(&shadow.host));
        for shadow in shadow {
            open.push(shadow.inside);
            // Few changes would reach its light children otherwise.
            let light = self.inside(shadow.host);
            let light: Vec<_> = light.into_iter().filter(|id| open.contains(id)).collect();
            open.extend(light.repeat(3));
        }
        // Most changes are in the longest list, as in an app.
        open.extend(std::iter::repeat_n(self.root, open.len() / 2));
        let parent = random.pick(&open);
        (parent, random.below(self.children[&parent].len() + 1))
    }

    /// Puts a host in, takes it out or releases it, or a shadow root whose
    /// host is gone.
    fn step_shadow(&mut self, random: &mut Random) -> String {
        if random.below(2) == 0
            && let Some(root) = self.hostless.pop()
        {
            self.release(root, false);
            return format!("release the shadow root {root}");
        }
        let Some(host) = self.shadow.as_ref().map(|shadow| shadow.host) else {
            let slotted = random.below(2) == 0;
            self.add_shadow(slotted);
            return format!("add a shadow tree, slotted: {slotted}");
        };
        if self.parents.contains_key(&host) {
            self.take(host);
            self.detached.push(host);
            if random.below(2) == 0 {
                return format!("take the host {host} out");
            }
        }
        self.detached.retain(|&node| node != host);
        self.release(host, random.below(2) == 0);
        format!("release the host {host}")
    }

    fn step(&mut self, random: &mut Random) -> String {
        let all = self.inside(self.root);
        let node = all[random.below(all.len())];
        let element = self.children.contains_key(&node);
        match random.below(24) {
            0..=6 => {
                let node = self.grow(random, 1);
                let (parent, index) = self.place(random, node);
                self.put(parent, node, index);
                format!("put {node} in {parent} at {index}")
            }
            7..=11 if node != self.root => {
                let focused = self.focus.is_some_and(|id| self.inside(node).contains(&id));
                if focused && random.below(2) == 0 {
                    let focus = self.focus.take().unwrap();
                    self.edits.record(Opcode::Focus, focus, 1, 0);
                }
                self.take(node);
                self.detached.push(node);
                format!("take {node} out")
            }
            12..=15 if node != self.root => {
                self.take(node);
                let (parent, index) = self.place(random, node);
                self.put(parent, node, index);
                format!("move {node} into {parent} at {index}")
            }
            16 if node != self.root => {
                let parent = self.parents[&node];
                let index = self.children[&parent].iter().position(|&id| id == node);
                self.take(node);
                let wrapper = self.edits.create("div");
                self.children.insert(wrapper, Vec::new());
                self.put(wrapper, node, 0);
                self.put(parent, wrapper, index.unwrap());
                format!("wrap {node} in {wrapper}")
            }
            17 if !self.detached.is_empty() => {
                let node = self.detached.remove(random.below(self.detached.len()));
                let (parent, index) = self.place(random, node);
                self.put(parent, node, index);
                format!("put {node} back in {parent} at {index}")
            }
            18 if !self.detached.is_empty() => {
                let index = random.below(self.detached.len());
                let node = self.detached.remove(index);
                let alone = random.below(2) == 0;
                self.release(node, alone);
                format!("release {node}, alone: {alone}")
            }
            _ if element && self.edits.tags[&node] == "dialog" || random.below(150) == 0 => {
                let topmost = ElementState::TOPMOST_MODAL.bits();
                if let Some(modal) = self
                    .modal
                    .take()
                    .filter(|id| self.children.contains_key(id))
                {
                    self.edits.record(Opcode::SetState, modal, 0, topmost);
                }
                let dialog = element && self.edits.tags[&node] == "dialog";
                if dialog && random.below(3) > 0 {
                    self.modal = Some(node);
                    self.edits.record(Opcode::SetState, node, topmost, topmost);
                }
                format!("topmost dialog {:?}", self.modal)
            }
            19 if element && node != self.root => {
                let class = random.pick(&CLASSES);
                self.edits.attribute(node, "class", class);
                format!("class of {node} = {class}")
            }
            20 if element && node != self.root => {
                format!("{node} {}", self.attribute(random, node))
            }
            21 if element => {
                self.focus = Some(node);
                self.edits.record(Opcode::Focus, node, 0, 0);
                format!("focus {node}")
            }
            22 if element && node != self.root => {
                let state = random.pick(&[ElementState::POPOVER_OPEN, ElementState::DISABLED]);
                let on = [0, state.bits()][random.below(2)];
                self.edits.record(Opcode::SetState, node, on, state.bits());
                format!("state of {node} = {on} of {}", state.bits())
            }
            _ if !element => {
                let text = sentence(random.below(50), random.below(9));
                self.edits.set_text(node, &text);
                format!("text of {node} = {text}")
            }
            _ => {
                let y = random.below(300) as f32;
                self.edits.record(Opcode::ScrollTo, 1, 0, y.to_bits());
                format!("scroll to {y}")
            }
        }
    }
}

fn run(seed: u64, root: &str, blocks: usize) -> (usize, usize) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let pack = Fixture::new(CSS).pack();
    let mut engine = engine(&pack);
    let mut page = Page::new(&mut random, root, blocks, seed % 5 == 4);
    let shadows = seed % 5 == 3;
    if shadows {
        page.add_shadow(seed.is_multiple_of(2));
    }
    page.fills_inputs = seed % 5 == 1;
    let mut client = Client::new();
    let steps = 120;
    for step in 0..steps {
        let mut done = Vec::new();
        if step > 0 {
            for _ in 0..=random.below(3) {
                done.push(page.step(&mut random));
            }
            if shadows && random.below(8) == 0 {
                done.push(page.step_shadow(&mut random));
            }
        }
        eprintln!("seed {seed}, step {step}: {}", done.join(", "));
        page.assign();
        page.edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        // Some changes add up before a client gets them.
        if random.below(6) == 0 {
            continue;
        }
        client.update(&mut engine);
        client.check(&mut engine, &page.edits);
    }
    (client.patches, steps)
}

#[test]
fn nodes_that_come_go_and_move_match_a_new_projection() {
    let seeds: Vec<u64> = match std::env::var("VELLIUM_LAYOUT_SEEDS") {
        Ok(seeds) => {
            let (from, to) = seeds.split_once("..").expect("a range of seeds");
            (from.parse().unwrap()..to.parse().unwrap()).collect()
        }
        // The others have a node put into a light child without a slot, a
        // hidden modal dialog, a text that is no longer exposed in a paragraph
        // that stays, a name from a hidden element, an inline box around a
        // block that moves with what is around it, and a field in a `fieldset`
        // that gets disabled.
        Err(_) => (0..20)
            .chain([23, 112, 320, 464, 910_029, 920_035])
            .collect(),
    };
    let (mut patches, mut steps) = (0, 0);
    for seed in seeds {
        let (patched, of) = run(seed, "div", [6, 25][seed as usize % 2]);
        (patches, steps) = (patches + patched, steps + of);
    }
    eprintln!("{patches} patches in {steps} steps");
    assert!(patches * 3 > steps, "{patches} patches in {steps} steps");
}

/// The bounds of an inline box span the blocks in it, and those of a long one
/// are kept from change to change.
#[test]
fn nodes_in_a_long_inline_box_match_a_new_projection() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS");
    // The last one has anonymous boxes that the inline box owns.
    let seeds = seeds.unwrap_or_else(|_| "0..4,2127..2128".into());
    let ranges = seeds.split(',').map(|range| {
        let (from, to) = range.split_once("..").expect("a range of seeds");
        from.parse().unwrap()..to.parse().unwrap()
    });
    for seed in ranges.flatten() {
        run(seed, "span", 60);
    }
}

/// A document with a client, for changes that a patch has to follow.
struct Scene<'a> {
    edits: Edits,
    engine: vellium_layout::StaticDocument<'a>,
    client: Client,
}

impl<'a> Scene<'a> {
    fn new(pack: &'a vellium_assets::Pack, build: impl FnOnce(&mut Edits)) -> Self {
        let mut scene = Self {
            edits: Edits::new(),
            engine: engine(pack),
            client: Client::new(),
        };
        build(&mut scene.edits);
        scene.update();
        scene
    }

    fn update(&mut self) {
        self.edits.flush(&mut [&mut self.engine]);
        self.engine.update_layout(&input()).unwrap();
        self.client.update(&mut self.engine);
        self.client.check(&mut self.engine, &self.edits);
    }

    /// Puts a node in, moves it to the end and takes it out. Returns how many
    /// of the three updates were patches.
    fn pass_through(&mut self, parent: u32, node: u32, before: u32) -> usize {
        let patches = self.client.patches;
        self.edits.insert(parent, node, before);
        self.update();
        self.edits.remove(parent, node);
        self.edits.insert(parent, node, 0);
        self.update();
        self.edits.remove(parent, node);
        self.update();
        self.client.patches - patches
    }
}

/// What nodes say of others that are beside or around them.
#[test]
fn nodes_follow_what_comes_and_goes_beside_them() {
    let pack = Fixture::new(CSS).pack();
    let body = super::BODY;

    let mut summary = 0;
    let mut details = 0;
    let mut scene = Scene::new(&pack, |edits| {
        details = edits.element(body, "details", &[("open", "")]);
        summary = edits.element(details, "summary", &[]);
        edits.text(summary, "first");
    });
    let other = scene.edits.create("summary");
    assert_eq!(scene.pass_through(details, other, summary), 3, "a summary");

    let mut popover = 0;
    let mut scene = Scene::new(&pack, |edits| {
        edits.element(
            body,
            "button",
            &[("type", "button"), ("popovertarget", "p")],
        );
        popover = edits.element(body, "div", &[("id", "p"), ("popover", "manual")]);
        edits.text(popover, "shown");
        let open = ElementState::POPOVER_OPEN.bits();
        edits.record(Opcode::SetState, popover, open, open);
    });
    let between = scene.edits.create("p");
    assert_eq!(
        scene.pass_through(body, between, popover),
        3,
        "an element before a popover"
    );

    let [mut list, mut first, mut control, mut named] = [0; 4];
    let mut scene = Scene::new(&pack, |edits| {
        list = edits.element(body, "ol", &[]);
        first = edits.element(list, "li", &[]);
        edits.text(first, "one");
        let second = edits.element(list, "li", &[]);
        edits.text(second, "two");
        let label = edits.element(body, "label", &[]);
        edits.text(label, "wrapped");
        control = edits.element(label, "input", &[]);
        edits.element(body, "button", &[("aria-labelledby", "name")]);
        named = edits.element(body, "p", &[("id", "name")]);
        edits.text(named, "old name");
    });
    let item = scene.edits.create("li");
    assert_eq!(scene.pass_through(list, item, first), 3, "a numbered item");
    let input = scene.edits.create("input");
    let label = scene.edits.inserted.iter().find(|pair| pair.1 == control);
    let label = label.unwrap().0;
    assert_eq!(
        scene.pass_through(label, input, control),
        3,
        "a control in a label"
    );
    let twin = scene.edits.create("p");
    scene.edits.attribute(twin, "id", "name");
    let text = scene.edits.create_text("new name");
    scene.edits.insert(twin, text, 0);
    assert_eq!(
        scene.pass_through(body, twin, named),
        3,
        "an element with the same ID"
    );
}

/// A disabled `fieldset` disables the fields in it, but for those in its first
/// legend, and an `optgroup` its options.
#[test]
fn fields_follow_the_fieldset_around_them() {
    let pack = Fixture::new(CSS).pack();
    let [mut fieldset, mut legend, mut group] = [0; 3];
    let mut scene = Scene::new(&pack, |edits| {
        fieldset = edits.element(super::BODY, "fieldset", &[]);
        legend = edits.element(fieldset, "legend", &[]);
        edits.element(legend, "input", &[]);
        let inside = edits.element(fieldset, "div", &[]);
        for tag in ["input", "button", "textarea"] {
            edits.element(inside, tag, &[]);
        }
        let select = edits.element(inside, "select", &[("size", "3")]);
        group = edits.element(select, "optgroup", &[]);
        let option = edits.element(group, "option", &[]);
        edits.text(option, "one");
    });
    let disabled = ElementState::DISABLED.bits();
    for state in [disabled, 0] {
        for element in [group, fieldset] {
            scene
                .edits
                .record(Opcode::SetState, element, state, disabled);
            scene.update();
        }
    }
    scene
        .edits
        .record(Opcode::SetState, fieldset, disabled, disabled);
    scene.update();
    let first = scene.edits.create("legend");
    scene.pass_through(fieldset, first, legend);
}

/// The role of a node can depend on one that lost its own.
#[test]
fn roles_that_need_a_context_match_in_any_order_of_ids() {
    let pack = Fixture::new(CSS).pack();
    for item_first in [true, false] {
        let mut list = 0;
        let mut scene = Scene::new(&pack, |edits| {
            list = edits.element(super::BODY, "div", &[("role", "listbox")]);
        });
        let [a, b] = [(); 2].map(|()| scene.edits.create("div"));
        let (item, option) = if item_first { (a, b) } else { (b, a) };
        scene.edits.attribute(item, "role", "listitem");
        scene.edits.attribute(option, "role", "option");
        scene.edits.insert(item, option, 0);
        assert_eq!(scene.pass_through(list, item, 0), 3, "an item in a listbox");
        // Now the item is in the tree before its option.
        scene.edits.remove(item, option);
        scene.edits.insert(list, item, 0);
        scene.update();
        assert_eq!(scene.pass_through(item, option, 0), 3, "an option");
    }
}

/// Changes that a patch leaves to a new projection.
#[test]
fn what_reaches_the_whole_document_is_projected_again() {
    let pack = Fixture::new(CSS).pack();
    let body = super::BODY;
    let mut owned = 0;
    let mut scene = Scene::new(&pack, |edits| {
        owned = edits.element(body, "p", &[("id", "owned")]);
        edits.text(owned, "a text");
        let link = edits.element(body, "a", &[("href", "page")]);
        edits.text(link, "a link");
    });
    let owner = scene.edits.create("button");
    scene.edits.attribute(owner, "aria-owns", "owned");
    assert_eq!(scene.pass_through(body, owner, owned), 0, "aria-owns");
    let dialog = scene.edits.create("dialog");
    scene.edits.attribute(dialog, "open", "");
    let topmost = ElementState::TOPMOST_MODAL.bits();
    scene
        .edits
        .record(Opcode::SetState, dialog, topmost, topmost);
    assert_eq!(scene.pass_through(body, dialog, owned), 0, "a modal dialog");
    // Where the dialog cannot show, nothing in the document does.
    let hidden = scene
        .edits
        .element(body, "div", &[("style", "display: none")]);
    scene.edits.insert(hidden, dialog, 0);
    scene.update();
    let inside = scene.edits.create("p");
    let text = scene.edits.create_text("in the dialog");
    scene.edits.insert(inside, text, 0);
    scene.pass_through(dialog, inside, 0);
    scene.edits.remove(hidden, dialog);
    scene.update();
    let title = scene.edits.create("title");
    let text = scene.edits.create_text("a title");
    scene.edits.insert(title, text, 0);
    assert!(scene.pass_through(body, title, owned) < 3, "a title");
    let base = scene.edits.create("base");
    scene.edits.attribute(base, "href", "https://other.test/");
    assert!(scene.pass_through(body, base, owned) < 3, "a base address");
}

/// Releasing a parent breaks its link to the children, which can be released
/// later.
#[test]
fn what_was_in_a_released_element_goes_with_it() {
    let pack = Fixture::new(CSS).pack();
    let mut block = 0;
    let mut scene = Scene::new(&pack, |edits| {
        block = edits.element(super::BODY, "div", &[]);
        let named = edits.element(block, "p", &[("id", "name")]);
        edits.text(named, "a name");
        edits.element(super::BODY, "button", &[("aria-labelledby", "name")]);
    });
    scene.edits.remove(super::BODY, block);
    scene.edits.record(Opcode::Release, block, 0, 0);
    scene.update();
    assert_eq!(scene.client.patches, 1);
}

/// A name can come from a hidden element, but in Chromium not from what is
/// generated for it, which is not there.
#[test]
fn a_hidden_label_gives_a_name_without_generated_content() {
    let pack = Fixture::new("#name::before { content: 'new' } .gone { display: none }").pack();
    let mut label = 0;
    let mut scene = Scene::new(&pack, |edits| {
        label = edits.element(super::BODY, "p", &[("id", "name"), ("class", "gone")]);
        edits.text(label, "note");
        edits.element(super::BODY, "button", &[("aria-labelledby", "name")]);
    });
    for (class, expected) in [("gone", "note"), ("", "newnote"), ("gone", "note")] {
        scene.edits.attribute(label, "class", class);
        scene.update();
        let mut names = Vec::new();
        walk(scene.client.tree().unwrap(), &mut |node| {
            if node.role() == vellium_types::a11y::accesskit::Role::Button {
                names.extend(node.label());
            }
        });
        assert_eq!(names, [expected], "'{class}'");
    }
}

/// Items with a position of their own stay as they are when one comes before
/// them, apart from their markers.
#[test]
fn markers_count_items_that_keep_their_position() {
    let pack = Fixture::new(CSS).pack();
    let [mut list, mut first] = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        list = edits.element(super::BODY, "ol", &[]);
        first = edits.element(list, "li", &[("aria-posinset", "7")]);
        edits.text(first, "one");
        let second = edits.element(list, "li", &[("aria-posinset", "8")]);
        edits.text(second, "two");
    });
    let item = scene.edits.create("li");
    assert_eq!(scene.pass_through(list, item, first), 3);
}

/// A box can come to scroll with another container and stay in its place.
#[test]
fn a_long_box_follows_its_containing_block() {
    let pack = Fixture::new(
        "body { margin: 0; font: 15px/20px sans-serif }
         #scroll { height: 200px; overflow: auto } #tall { height: 9000px }
         #out { position: absolute } .around { position: relative }",
    )
    .pack();
    let [mut scroll, mut wrapper] = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
        wrapper = edits.element(scroll, "div", &[]);
        let out = edits.element(wrapper, "div", &[("id", "out")]);
        for seed in 0..600 {
            let block = edits.element(out, "p", &[]);
            edits.text(block, &sentence(seed, 3));
        }
        edits.element(wrapper, "div", &[("id", "tall")]);
    });
    for y in [0.0_f32, 90.0] {
        scene.edits.record(Opcode::ScrollTo, scroll, 0, y.to_bits());
        scene.update();
        for class in ["around", ""] {
            scene.edits.attribute(wrapper, "class", class);
            scene.update();
        }
    }
}

/// An `input` shows none of its children, wherever script puts them.
#[test]
fn what_goes_into_an_input_is_not_exposed() {
    let pack = Fixture::new(CSS).pack();
    let mut field = 0;
    let mut scene = Scene::new(&pack, |edits| {
        field = edits.element(super::BODY, "input", &[]);
    });
    let inside = scene.edits.create("p");
    let text = scene.edits.create_text("inside");
    scene.edits.insert(inside, text, 0);
    assert_eq!(scene.pass_through(field, inside, 0), 3);
}

/// A light child without a slot is not in the flat tree, and neither is what
/// goes into it.
#[test]
fn what_goes_below_a_light_child_without_a_slot_is_not_exposed() {
    let pack = Fixture::new(CSS).pack();
    let mut light = 0;
    let mut scene = Scene::new(&pack, |edits| {
        let host = edits.element(super::BODY, "div", &[]);
        light = edits.element(host, "div", &[]);
        let shadow = edits.attach_shadow(host);
        let shown = edits.element(shadow, "b", &[]);
        edits.text(shown, "in the shadow tree");
    });
    let inside = scene.edits.create("p");
    let text = scene.edits.create_text("inside");
    scene.edits.insert(inside, text, 0);
    assert_eq!(scene.pass_through(light, inside, 0), 3);
}

/// A host and its shadow root are released in either order.
#[test]
fn a_released_host_takes_its_shadow_tree_with_it() {
    let pack = Fixture::new(CSS).pack();
    let [mut host, mut shadow] = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        host = edits.element(super::BODY, "div", &[]);
        shadow = edits.attach_shadow(host);
        let inside = edits.element(shadow, "p", &[]);
        edits.text(inside, "in the shadow tree");
    });
    scene.edits.remove(super::BODY, host);
    scene.edits.record(Opcode::Release, host, 0, 0);
    scene.update();
    scene.edits.record(Opcode::Release, shadow, 0, 0);
    scene.update();
    assert_eq!(scene.client.patches, 2);
}

/// Only an `input` or a `textarea` has a value of its own.
#[test]
fn an_editor_that_comes_with_a_label_shows_its_text() {
    let pack = Fixture::new(CSS).pack();
    let mut button = 0;
    let mut scene = Scene::new(&pack, |edits| {
        button = edits.element(super::BODY, "button", &[]);
    });
    let editor = scene.edits.element(
        super::BODY,
        "div",
        &[
            ("role", "textbox"),
            ("contenteditable", "true"),
            ("aria-label", "Note"),
        ],
    );
    let block = scene.edits.element(editor, "p", &[]);
    scene.edits.text(block, "my text");
    scene.update();
    assert_eq!(scene.client.patches, 1);
    scene.edits.attribute(button, "aria-label", "Save");
    scene.update();
}

/// The text of an element can change while its name comes from another that
/// owns a third.
#[test]
fn owned_content_stays_in_the_names_that_an_edit_reaches() {
    let pack = Fixture::new(CSS).pack();
    for reads in ["aria-describedby", "aria-labelledby"] {
        let mut text = 0;
        let mut scene = Scene::new(&pack, |edits| {
            let owned = edits.element(super::BODY, "p", &[("id", "owned")]);
            edits.text(owned, "owned");
            let owner = edits.element(
                super::BODY,
                "div",
                &[("id", "owner"), ("aria-owns", "owned")],
            );
            edits.text(owner, "read");
            let reader = edits.element(super::BODY, "div", &[(reads, "owner")]);
            text = edits.text(reader, "one");
        });
        scene.edits.set_text(text, "two");
        scene.update();
        assert_eq!(scene.client.patches, 1, "{reads}");
    }
}

/// AccessKit hides a node out of view right in the document, and not one in a
/// group, so a move between them shows or hides it.
#[test]
fn a_move_tells_of_a_node_that_it_shows_or_hides() {
    let pack = Fixture::new("h2 { position: absolute; top: 1200px }").pack();
    let [mut group, mut block] = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        group = edits.element(super::BODY, "div", &[("role", "group")]);
        edits.text(group, "in view");
        for _ in 0..3 {
            block = edits.element(super::BODY, "div", &[]);
            let heading = edits.element(block, "h2", &[]);
            edits.text(heading, "out of view");
        }
    });
    for (from, to) in [(super::BODY, group), (group, super::BODY)] {
        scene.edits.remove(from, block);
        scene.edits.insert(to, block, 0);
        scene.update();
    }
    assert_eq!(scene.client.patches, 2);
}

/// A scroll container that is built again in its place still moves with the
/// document.
#[test]
fn a_scroll_container_that_is_built_again_scrolls_with_the_document() {
    let pack = Fixture::new(CSS).pack();
    let [mut scroller, mut next] = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        let [_, _, third, fourth] = ["", "", "scroller", ""].map(|class| {
            let attributes = [("role", "group"), ("class", class)];
            let block = edits.element(super::BODY, "div", &attributes);
            edits.text(block, &sentence(3, 90));
            block
        });
        [scroller, next] = [third, fourth];
        edits.element(super::BODY, "div", &[("style", "height: 2000px")]);
    });
    scene.edits.remove(super::BODY, scroller);
    scene.edits.insert(super::BODY, scroller, next);
    scene.update();
    for y in 0..40_u8 {
        let y = f32::from(y) * 10.0;
        scene.edits.record(Opcode::ScrollTo, 1, 0, y.to_bits());
        scene.update();
    }
    assert_eq!(scene.client.patches, 41);
}

/// Slots decide where these are.
#[test]
fn a_slotted_child_that_comes_into_view_is_projected_again() {
    let pack = Fixture::new(CSS).pack();
    let mut light = 0;
    let mut scene = Scene::new(&pack, |edits| {
        let host = edits.element(super::BODY, "div", &[]);
        light = edits.element(host, "p", &[]);
        edits.text(light, "slotted");
        let shadow = edits.attach_shadow(host);
        let slot = edits.element(shadow, "slot", &[]);
        edits.record(Opcode::AssignSlot, slot, light, 0);
    });
    for class in ["none", "", "none"] {
        scene.edits.attribute(light, "class", class);
        scene.update();
    }
    assert_eq!(scene.client.patches, 0);
}

/// The value of a field without a text of its own is in its node.
#[test]
fn a_value_without_a_text_is_projected_again() {
    let pack = Fixture::new(CSS).pack();
    for (tag, kind) in [("div", "range"), ("canvas", "text")] {
        let mut field = 0;
        let mut scene = Scene::new(&pack, |edits| {
            let around = edits.element(super::BODY, tag, &[]);
            field = edits.element(around, "input", &[("type", kind)]);
        });
        for (step, value) in ["20", "70"].into_iter().enumerate() {
            let value = scene.edits.string(value);
            scene.edits.record(Opcode::SetValue, field, value, 0);
            if step == 1 {
                scene.edits.element(super::BODY, "p", &[]);
            }
            scene.update();
        }
        assert_eq!(scene.client.patches, 0, "{kind} in {tag}");
    }
}

/// Most of the scroll containers leave one by one, and one projection forgets
/// their places.
#[test]
fn places_of_scroll_containers_that_went_are_projected_again() {
    let pack = Fixture::new(CSS).pack();
    let mut scrollers = Vec::new();
    let mut scene = Scene::new(&pack, |edits| {
        for seed in 0..500 {
            let block = edits.element(super::BODY, "p", &[]);
            edits.text(block, &sentence(seed, 3));
        }
        for seed in 0..100 {
            let scroller = edits.element(super::BODY, "div", &[("class", "scroller")]);
            edits.text(scroller, &sentence(seed, 90));
            scrollers.push(scroller);
        }
    });
    for &scroller in &scrollers[..90] {
        scene.edits.remove(super::BODY, scroller);
        scene.update();
    }
    assert_eq!(scene.client.patches, 89);
}

/// Enter after a word in bold can leave a text with only the space after it.
#[test]
fn a_text_that_turns_blank_and_back_is_patched() {
    for (tag, attributes) in [
        ("p", &[][..]),
        ("h2", &[]),
        ("li", &[]),
        ("div", &[("aria-hidden", "true")]),
    ] {
        let pack = Fixture::new(CSS).pack();
        let mut text = 0;
        let mut scene = Scene::new(&pack, |edits| {
            let block = edits.element(super::BODY, tag, attributes);
            let bold = edits.element(block, "b", &[]);
            edits.text(bold, "word");
            text = edits.text(block, " after");
            edits.element(super::BODY, "p", &[]);
        });
        for (step, value) in [" ", "  ", " again", "", "and more"].iter().enumerate() {
            scene.edits.set_text(text, value);
            scene.update();
            assert_eq!(scene.client.patches, step + 1, "{value:?} in {tag}");
        }
    }
}

/// A change in one of many blocks in an inline box looks at that block and
/// those that move, whatever scrolls around them.
#[test]
fn a_change_in_a_long_inline_box_looks_at_few_blocks() {
    let pack = Fixture::new(
        "body { margin: 0; font: 15px/20px sans-serif } p { margin: 4px 0 }
         #scroll { height: 200px; overflow: auto }",
    )
    .pack();
    let [mut scroll, mut wrapper] = [0; 2];
    let mut texts = Vec::new();
    let mut scene = Scene::new(&pack, |edits| {
        scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
        wrapper = edits.element(scroll, "span", &[]);
        for seed in 0..1000 {
            let block = edits.element(wrapper, "p", &[]);
            texts.push(edits.text(block, &sentence(seed, 5)));
        }
    });
    let looked = |scene: &mut Scene<'_>, what: &str| {
        scene.edits.flush(&mut [&mut scene.engine]);
        scene.engine.update_layout(&input()).unwrap();
        let (before, patches) = (scene.engine.blocks_looked_at(), scene.client.patches);
        scene.client.update(&mut scene.engine);
        assert_eq!(scene.client.patches, patches + 1, "{what}");
        let looked = scene.engine.blocks_looked_at() - before;
        assert!(looked < 100, "{what} looks at {looked} blocks");
        scene.client.check(&mut scene.engine, &scene.edits);
    };
    scene.edits.set_text(texts[500], &sentence(1, 6));
    looked(&mut scene, "a new text");
    scene.edits.set_text(texts[995], &sentence(1, 60));
    looked(&mut scene, "a longer text near the end");
    let y = 90.0_f32.to_bits();
    scene.edits.record(Opcode::ScrollTo, scroll, 0, y);
    looked(&mut scene, "a scroll");
    let block = scene.edits.element(wrapper, "p", &[]);
    scene.edits.text(block, "the last one");
    looked(&mut scene, "a new block");
    scene.edits.remove(wrapper, block);
    looked(&mut scene, "a block that goes");
}

/// The blocks can stay as they are when the box around them gets wider, but
/// the inline box covers its whole width.
#[test]
fn an_inline_box_is_as_wide_as_the_box_around_its_blocks() {
    let pack = Fixture::new("p { width: 50px; height: 9px }").pack();
    for blocks in [3, 60] {
        let mut around = 0;
        let mut scene = Scene::new(&pack, |edits| {
            around = edits.element(super::BODY, "div", &[("style", "width: 200px")]);
            let wrapper = edits.element(around, "span", &[]);
            for _ in 0..blocks {
                edits.element(wrapper, "p", &[]);
            }
        });
        for style in [
            "width: 300px",
            "width: 300px; padding: 0 9px 0 0",
            "width: 80px",
        ] {
            scene.edits.attribute(around, "style", style);
            scene.update();
        }
    }
}

/// One in a `select` is not laid out, so its value does not come from there.
#[test]
fn a_textarea_without_a_box_follows_the_text_in_it() {
    let pack = Fixture::new(CSS).pack();
    let mut texts = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        let select = edits.element(super::BODY, "select", &[]);
        let area = edits.element(select, "textarea", &[]);
        edits.text(area, "one");
        // Script can put elements in there.
        let inside = edits.element(area, "b", &[]);
        texts = [area, inside].map(|parent| edits.text(parent, "two"));
    });
    for text in texts {
        for value in ["", "three", " "] {
            scene.edits.set_text(text, value);
            scene.update();
        }
    }
}

/// A modal dialog hides who reads the text, and the name is kept from before.
#[test]
fn a_name_follows_the_text_that_changed_behind_a_dialog() {
    let pack = Fixture::new(CSS).pack();
    let [mut text, mut dialog] = [0; 2];
    let mut scene = Scene::new(&pack, |edits| {
        let label = edits.element(super::BODY, "p", &[("id", "a")]);
        text = edits.text(label, "one");
        edits.element(super::BODY, "button", &[("aria-labelledby", "a")]);
        dialog = edits.element(super::BODY, "dialog", &[("open", "")]);
        edits.text(dialog, "block");
    });
    let topmost = ElementState::TOPMOST_MODAL.bits();
    scene
        .edits
        .record(Opcode::SetState, dialog, topmost, topmost);
    scene.update();
    scene.edits.set_text(text, "two");
    scene.update();
    scene.edits.record(Opcode::SetState, dialog, 0, topmost);
    scene.update();
}

/// An owner that a modal dialog hides owns nothing.
#[test]
fn a_name_loses_what_is_owned_behind_a_dialog() {
    let pack = Fixture::new(CSS).pack();
    let mut dialog = 0;
    let mut scene = Scene::new(&pack, |edits| {
        let owned = edits.element(super::BODY, "p", &[("id", "a")]);
        edits.text(owned, "one");
        let label = edits.element(super::BODY, "div", &[("id", "b")]);
        let owner = edits.element(label, "div", &[("aria-owns", "a"), ("role", "group")]);
        edits.text(owner, "of");
        dialog = edits.element(super::BODY, "dialog", &[("open", "")]);
        edits.element(dialog, "button", &[("aria-labelledby", "b")]);
    });
    let topmost = ElementState::TOPMOST_MODAL.bits();
    for state in [topmost, 0] {
        scene.edits.record(Opcode::SetState, dialog, state, topmost);
        scene.update();
    }
}
