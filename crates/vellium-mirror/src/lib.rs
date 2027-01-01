// SPDX-License-Identifier: MIT
//! Journal-fed document arena. The document thread is its only writer.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use arena::Arena;
use markup5ever::{LocalName, Namespace, ns};
use rustc_hash::FxHashSet;
use style::context::QuirksMode;
use style::data::ElementDataWrapper;
use style::properties::{ComputedValues, PropertyDeclarationBlock};
use style::selector_parser::PseudoElement;
use style::servo_arc::Arc;
use style::shared_lock::{Locked, SharedRwLock};
use style::stylesheets::{PositionTryRule, scope_rule::ImplicitScopeRoot};
use style::stylist::CascadeData;
use vellium_types::NodeId;
use vellium_types::journal::DocumentSelection;

mod arena;
mod containers;
mod counter_styles;
mod forms;
mod hints;
mod holders;
mod replay;
pub use forms::{InputKind, TextEdit};
mod motion;
mod parsed;
pub use motion::iteration;
mod script_motion;
mod timelines;
pub use script_motion::{CssEffect, Steer};
pub use timelines::{Timeline, TimelineAnimation};
#[allow(unsafe_code)]
mod stylo;

pub use containers::{ContainerSize, container_size};
pub use replay::{FlushReport, ReplayError};
pub use stylo::makes_same_boxes;

#[derive(Debug)]
pub struct Document {
    root: NodeId,
    quirks: QuirksMode,
    is_html: bool,
    slots: Arena<Slot<Box<Node>>>,
    /// Released nodes that are not freed yet.
    #[expect(clippy::vec_box, reason = "the nodes are boxed already")]
    gone: Vec<Box<Node>>,
    atoms: BTreeMap<u32, Atom>,
    sheets: BTreeMap<u32, Vec<Box<[u16]>>>,
    window_listeners: u8,
    /// The language that a `<meta>` gives the page, and the hint that the root has of it.
    content_language: Option<(style::values::AtomString, hints::Block)>,
    focused: Option<NodeId>,
    /// The next top-layer position to hand out.
    top_layer_clock: u32,
    /// The elements that leave the top layer when their style lets them.
    leaving_top_layer: Vec<NodeId>,
    /// Styled elements that a batch took out of their parent. Those that are
    /// back somewhere start their animations and transitions anew.
    taken_out: FxHashSet<NodeId>,
    document_selection: Option<DocumentSelection>,
    /// The ranges of the CSS Custom Highlight API, the topmost last.
    pub highlights: Vec<HighlightRange>,
    scroll_commands: Vec<ScrollCommand>,
    image_sources: Vec<ImageSource>,
    style_lock: SharedRwLock,
    snapshots: BTreeMap<NodeId, ElementSnapshot>,
    structural_edits: BTreeMap<NodeId, StructuralEdit>,
    relocated: BTreeSet<NodeId>,
    /// Elements whose attributes changed since the last restyle, which
    /// refreshes their selector and inline style data.
    selector_dirty: Awaiting,
    /// The elements of `selector_dirty` whose `id` and `class` atoms a
    /// selector query has not refreshed yet. A query between restyles reads
    /// them, and the restyle still refreshes the rest of their data.
    selector_pending: Awaiting,
    /// Whether there ever was a shadow root.
    has_shadow_roots: bool,
    restyled_elements: usize,
    /// The values with `var()` that the last restyle had to parse.
    parsed_values: usize,
    /// Elements the last restyle looked at to find those it had to visit.
    examined_elements: Cell<usize>,
    /// For elements first marked dirty in this restyle: their dirty children,
    /// while all are known.
    dirty_children: RefCell<HashMap<NodeId, Vec<NodeId>>>,
    /// Shadow hosts with children that this restyle can have marked dirty
    /// without what is around their slots.
    dirty_hosts: RefCell<BTreeSet<NodeId>>,
    /// The element whose children the traversal is about to go through, with
    /// those it has to visit.
    narrowed: RefCell<Option<(NodeId, Vec<NodeId>)>>,
    /// Whether the last applied batch changed what the document renders.
    batch_rendered: bool,
    accessibility: Option<Box<AccessibilityTracking>>,
    layout_changes: LayoutChanges,
    style_sources: StyleSources,
    /// Elements and shadow roots that can hold style sheets.
    sheet_owners: BTreeSet<NodeId>,
    motion: motion::Motion,
    /// The cascade data of each shadow root's stylesheets, which vellium-style
    /// builds and Stylo reads for the elements of that shadow tree.
    shadow_styles: BTreeMap<NodeId, Arc<CascadeData>>,
    /// The shadow roots with `::slotted()` in `@scope`, which Stylo does not
    /// invalidate when the scope changes.
    scoped_slots: Vec<NodeId>,
    /// The `@counter-style` rules of the document and those of shadow trees.
    counter_styles: counter_styles::Rules,
    shadow_counter_styles: counter_styles::Rules,
    /// The `@position-try` rules of both.
    position_tries: Vec<Arc<Locked<PositionTryRule>>>,
    holders: RefCell<holders::Holders>,
    containers: containers::Containers,
    /// The styles that scripts read since the last change and no restyle gives.
    queried: RefCell<QueriedStyles>,
    /// The styles of list markers by those they are made from.
    marker_styles: RefCell<stylo::MarkerStyles>,
}

type QueriedStyles = HashMap<(NodeId, Option<PseudoElement>), Option<Arc<ComputedValues>>>;

/// A range that `::highlight(name)` styles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighlightRange {
    pub name: style::selector_parser::HighlightName,
    pub start: (NodeId, u32),
    pub end: (NodeId, u32),
}

#[derive(Debug, Default)]
struct AccessibilityTracking {
    names: BTreeSet<NodeId>,
    changes: AccessibilityChanges,
}

/// What changed since layout last read the document. Ids may name nodes
/// that are detached or released by then.
#[derive(Debug, Default)]
pub struct LayoutChanges {
    /// Nodes whose content or layout-relevant attributes changed.
    pub content: BTreeSet<NodeId>,
    /// Nodes whose child list changed.
    pub children: BTreeMap<NodeId, ChildChanges>,
    /// Elements whose computed or generated-content styles changed.
    pub styles: BTreeSet<NodeId>,
    /// Those of them that had `display: none` when layout last read them.
    pub hidden: BTreeSet<NodeId>,
    /// Those of them whose boxes keep their size and place, and are only painted
    /// in another way.
    pub repainted: BTreeSet<NodeId>,
    /// Those of the others that would be in it or in `unseen`, but for the rules
    /// of their scrollbar parts and the like, which only layout can compare.
    pub alike_but_parts: BTreeSet<NodeId>,
    /// Elements with a new style, not in `styles`, that changes nothing about
    /// their boxes.
    pub unseen: BTreeSet<NodeId>,
    /// Those of `styles` with lines on their text, from themselves or an element
    /// around them, before or after the change.
    pub decorated: BTreeSet<NodeId>,
    /// Those of them with another size or place set, which keeps the boxes
    /// around them from scrolling along with a layout.
    pub placed: BTreeSet<NodeId>,
    /// Those of them that left the flow or came back to it.
    pub lifted: BTreeSet<NodeId>,
    /// Whether the style of a selection can have changed, or the color of a
    /// caret did, in others.
    pub overlays: bool,
    /// Elements taken from one parent or slot and put in another.
    pub moved: BTreeSet<NodeId>,
    /// Elements with other attributes, such as an `id` by which others draw with
    /// them.
    pub attributes: BTreeSet<NodeId>,
}

impl LayoutChanges {
    /// Adds the changes that a later layout of the same update went by, for
    /// what looks at both layouts as one.
    pub fn extend(&mut self, later: Self) {
        self.content.extend(later.content);
        for (parent, change) in later.children {
            self.children.entry(parent).or_default().extend(change);
        }
        for (all, new) in [
            (&mut self.repainted, later.repainted),
            (&mut self.alike_but_parts, later.alike_but_parts),
        ] {
            for id in later.styles.difference(&new) {
                all.remove(id);
            }
            all.extend(new.difference(&self.styles));
        }
        self.styles.extend(later.styles);
        self.hidden.extend(later.hidden);
        self.unseen.extend(later.unseen);
        self.decorated.extend(later.decorated);
        self.placed.extend(later.placed);
        self.lifted.extend(later.lifted);
        self.overlays |= later.overlays;
        self.moved.extend(later.moved);
        self.attributes.extend(later.attributes);
    }
}

/// The elements and Text nodes put into and taken out of a child list. One
/// that moved within the list is in both sets, and one put in and taken out
/// again since layout last read the document is in neither.
#[derive(Clone, Debug, Default)]
pub struct ChildChanges {
    pub inserted: BTreeSet<NodeId>,
    pub removed: BTreeSet<NodeId>,
    /// Removed elements that had `display: none` when layout last read them.
    pub hidden: BTreeSet<NodeId>,
}

impl ChildChanges {
    fn insert(&mut self, child: NodeId) {
        self.inserted.insert(child);
    }

    fn remove(&mut self, child: NodeId) {
        if !self.inserted.remove(&child) {
            self.removed.insert(child);
        }
    }

    /// Adds what a later batch changed.
    pub fn extend(&mut self, later: Self) {
        for child in later.removed {
            self.remove(child);
        }
        self.inserted.extend(later.inserted);
        self.hidden.extend(later.hidden);
    }
}

/// Whether the text that styles come from changed since the last cascade.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StyleSources {
    /// The document's style sheets, their order or where they apply.
    pub sheets: bool,
    /// The `style` attribute of an element.
    pub attributes: bool,
}

/// Dirty state accumulated across successful transactions until the window
/// consumes the finalized document. Absent while the tree is inactive.
#[derive(Debug, Default)]
pub struct AccessibilityChanges {
    pub nodes: BTreeSet<NodeId>,
    /// Those of `nodes` with a new state or an attribute that only its node
    /// reads.
    pub properties: BTreeSet<NodeId>,
    /// Elements with a new attribute, shadow root or slotted node that other
    /// nodes can read.
    pub links: BTreeSet<NodeId>,
    /// Nodes whose child list changed.
    pub children: BTreeMap<NodeId, ChildChanges>,
    pub restyled: BTreeSet<NodeId>,
    /// List items whose markers can read differently, as a rule for counter
    /// styles changed.
    pub markers: BTreeSet<NodeId>,
    pub released: BTreeSet<NodeId>,
    pub rebuild_scope: bool,
    pub pending: bool,
}

impl AccessibilityChanges {
    /// Notes an attribute that an element got or lost.
    fn attribute(&mut self, id: NodeId, name: &str) {
        self.pending = true;
        let name = name.strip_prefix("-vellium-").unwrap_or(name);
        if matches!(name, "class" | "style" | "states") || name.starts_with("data-") {
            // Only styles read these.
            return;
        }
        let local = matches!(
            name,
            "aria-label"
                | "aria-description"
                | "aria-checked"
                | "aria-pressed"
                | "aria-valuenow"
                | "aria-valuetext"
                | "aria-valuemin"
                | "aria-valuemax"
                | "aria-invalid"
                | "aria-required"
                | "aria-level"
                | "aria-expanded"
                | "alt"
                | "title"
                | "placeholder"
        );
        if local {
            self.nodes.insert(id);
            self.properties.insert(id);
        } else {
            self.links.insert(id);
        }
    }

    /// Adds what a later batch changed.
    pub fn extend(&mut self, later: Self) {
        self.nodes.extend(later.nodes);
        self.properties.extend(later.properties);
        self.links.extend(later.links);
        for (parent, change) in later.children {
            self.children.entry(parent).or_default().extend(change);
        }
        self.restyled.extend(later.restyled);
        self.markers.extend(later.markers);
        self.released.extend(later.released);
        self.rebuild_scope |= later.rebuild_scope;
        self.pending |= later.pending;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollCommand {
    To(NodeId, vellium_types::Point),
    Focus(NodeId),
}

#[derive(Debug, PartialEq, Eq)]
pub struct ImageSource {
    pub target: NodeId,
    pub generation: u32,
    pub src: Option<String>,
}

#[derive(Debug)]
struct ElementSnapshot {
    element: Element,
    inherited_disabled: bool,
}

#[derive(Debug)]
struct StructuralEdit {
    membership_changed: bool,
    following: BTreeSet<NodeId>,
    old_edges: [Option<NodeId>; 2],
    was_empty: bool,
}

#[derive(Debug)]
enum Slot<T> {
    Live(T),
    Vacant(u8),
    Retired,
}

/// Elements that wait for something, each once. A mark in the node says so.
/// Released ones can be among them.
#[derive(Debug)]
struct Awaiting(Vec<NodeId>, u8);

const DIRTY: u8 = 1;
const PENDING: u8 = 2;

impl Awaiting {
    fn add(&mut self, node: &Node) {
        if node.awaits.get() & self.1 == 0 {
            node.awaits.set(node.awaits.get() | self.1);
            self.0.push(node.id);
        }
    }

    /// Hands the elements to `refresh` and forgets them.
    fn take(&mut self, slots: &mut Arena<Slot<Box<Node>>>, mut refresh: impl FnMut(&mut Node)) {
        for id in std::mem::take(&mut self.0) {
            if let Some(Slot::Live(node)) = slots.get_mut(&id.slot())
                && node.id == id
            {
                node.awaits.set(node.awaits.get() & !self.1);
                refresh(node);
            }
        }
    }
}

#[derive(Debug)]
struct Node {
    dom: DomNode,
    style: ElementDataWrapper,
    selectors: Rare<SelectorData>,
    has_data: Cell<bool>,
    dirty_descendants: Cell<bool>,
    handled_snapshot: Cell<bool>,
    selector_flags: Cell<usize>,
    /// The lists of `Awaiting` that it is in.
    awaits: Cell<u8>,
}

/// What the attributes of an element give its style. Texts and many elements
/// have none of it.
#[derive(Debug)]
struct SelectorData {
    id: Option<style::Atom>,
    classes: Vec<style::Atom>,
    inline_style: Option<Arc<Locked<PropertyDeclarationBlock>>>,
    hints: Option<Box<hints::Hints>>,
}

impl Empty for SelectorData {
    const EMPTY: &Self = &Self {
        id: None,
        classes: Vec::new(),
        inline_style: None,
        hints: None,
    };
    fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.classes.is_empty()
            && self.inline_style.is_none()
            && self.hints.is_none()
    }
}

/// Parts that few nodes have, which take no room in one until it gets some.
/// Writing any of them makes room for all.
#[derive(Clone, Debug)]
struct Rare<T>(Option<Box<T>>);

trait Empty: Sized + 'static {
    const EMPTY: &Self;
    fn is_empty(&self) -> bool;
}

impl<T> Default for Rare<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Empty> From<T> for Rare<T> {
    fn from(parts: T) -> Self {
        Self((!parts.is_empty()).then(|| Box::new(parts)))
    }
}

impl<T: Empty> std::ops::Deref for Rare<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0.as_deref().unwrap_or(T::EMPTY)
    }
}

impl std::ops::Deref for Node {
    type Target = DomNode;
    fn deref(&self) -> &DomNode {
        &self.dom
    }
}

#[derive(Clone, Debug)]
struct DomNode {
    id: NodeId,
    kind: NodeKind,
    parent: Option<NodeId>,
    prev: Option<NodeId>,
    next: Option<NodeId>,
    children: Vec<NodeId>,
    /// Where the node was in its parent's `children` when it was last put
    /// there or looked up. Edits to the list may have moved it since.
    place: Cell<u32>,
    links: Rare<Links>,
    listeners: u8,
    dirty: u8,
    descendants: u8,
}

/// The links that few nodes have.
#[derive(Clone, Debug, PartialEq)]
struct Links {
    template_content: Option<NodeId>,
    /// The shadow root this element hosts.
    shadow_root: Option<NodeId>,
    /// Reverse edge of the slot's ordered list. Replay updates both edges
    /// together. Moving a light child can still invalidate its host.
    assigned_slot: Option<NodeId>,
    /// A slot's assigned nodes, or a document's or shadow root's adopted
    /// stylesheets, in order.
    list: Vec<NodeId>,
}

impl Empty for Links {
    const EMPTY: &Self = &Self {
        template_content: None,
        shadow_root: None,
        assigned_slot: None,
        list: Vec::new(),
    };
    fn is_empty(&self) -> bool {
        self == Self::EMPTY
    }
}

impl std::ops::DerefMut for Rare<Links> {
    fn deref_mut(&mut self) -> &mut Links {
        self.0.get_or_insert_with(|| Box::new(Links::EMPTY.clone()))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum NodeKind {
    Document,
    Doctype(Box<[u16]>),
    Fragment {
        template: Option<NodeId>,
    },
    ShadowRoot {
        host: NodeId,
    },
    /// A constructed stylesheet and its media list, if it has one.
    Sheet {
        media: Option<Box<[u16]>>,
    },
    Comment(Box<[u16]>),
    /// A batch has a copy of the nodes that it changes, which mostly has the same.
    Element(Rc<Element>),
    Text(Box<[u16]>),
}

impl NodeKind {
    fn read(&self) -> vellium_types::fragment::NodeKind {
        use vellium_types::fragment::NodeKind as ReadKind;
        match self {
            NodeKind::Document => ReadKind::Document,
            NodeKind::Doctype(_) => ReadKind::Doctype,
            NodeKind::Fragment { .. } | NodeKind::ShadowRoot { .. } | NodeKind::Sheet { .. } => {
                ReadKind::Fragment
            }
            NodeKind::Comment(_) => ReadKind::Comment,
            NodeKind::Element(_) => ReadKind::Element,
            NodeKind::Text(_) => ReadKind::Text,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Element {
    name: LocalName,
    namespace: Namespace,
    tag_atom: u32,
    namespace_atom: u32,
    attrs: Vec<Attribute>,
    inline: Vec<InlineDeclaration>,
    state: u32,
    state_mask: u32,
    /// Where the element sits in the top layer: the popover-open states
    /// numbered in the order they were turned on.
    top_layer: Option<u32>,
    /// The popover or dialog is closed, and stays in the top layer for as long
    /// as its computed `overlay` is `auto`.
    leaves_top_layer: bool,
    /// What opened the popover, which is its anchor without a name.
    invoker: Option<NodeId>,
    value: Option<Box<[u16]>>,
    text_edit: Option<Box<TextEdit>>,
    image_generation: u32,
    blob_image_unavailable: bool,
    canvas_size: Option<[u32; 2]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct InlineDeclaration {
    name: LocalName,
    value: Box<[u16]>,
    important: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Attribute {
    atom: u32,
    namespace: Namespace,
    name: LocalName,
    value: Box<[u16]>,
    scalar: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Atom {
    kind: u32,
    value: Box<[u16]>,
    /// The namespace and the name of an attribute.
    attribute: Option<(Namespace, LocalName)>,
}

const ALL_DIRTY: u8 = 0xf;

impl DomNode {
    fn new(id: NodeId, kind: NodeKind) -> Self {
        Self {
            id,
            kind,
            parent: None,
            prev: None,
            next: None,
            children: Vec::new(),
            place: Cell::default(),
            links: Rare::default(),
            listeners: 0,
            dirty: ALL_DIRTY,
            descendants: 0,
        }
    }

    /// Whether style sheets can come from this node, or from the Text in it.
    fn owns_sheets(&self) -> bool {
        match &self.kind {
            NodeKind::Element(element) => {
                element.namespace == ns!(html) && &*element.name == "link"
                    || matches!(element.namespace, ns!(html) | ns!(svg))
                        && &*element.name == "style"
            }
            NodeKind::ShadowRoot { .. } | NodeKind::Sheet { .. } => true,
            _ => false,
        }
    }

    fn element(&self) -> Option<&Element> {
        match &self.kind {
            NodeKind::Element(element) => Some(element),
            _ => None,
        }
    }

    /// Whether two states of a node hold the same content and links. The
    /// dirty bits only record that a change was applied, not what it was, and
    /// the place can be out of date.
    fn same_content(&self, other: &Self) -> bool {
        let Self {
            id,
            kind,
            parent,
            prev,
            next,
            children,
            place: _,
            links,
            listeners,
            dirty: _,
            descendants: _,
        } = self;
        *id == other.id
            && *kind == other.kind
            && *parent == other.parent
            && *prev == other.prev
            && *next == other.next
            && *children == other.children
            && **links == *other.links
            && *listeners == other.listeners
    }
}

impl DomNode {
    /// Whether the change from `old` can alter the boxes built for this
    /// node other than through its computed style.
    fn affects_boxes(&self, old: &Self) -> bool {
        if self.parent != old.parent || *self.links != *old.links {
            return true;
        }
        let (NodeKind::Element(new), NodeKind::Element(old)) = (&self.kind, &old.kind) else {
            return self.kind != old.kind;
        };
        const OPEN: u32 = vellium_types::journal::ElementState::OPEN.bits();
        new.top_layer != old.top_layer
            || new.invoker != old.invoker
            || new.value != old.value
            || new.text_edit != old.text_edit
            || new.image_generation != old.image_generation
            || new.blob_image_unavailable != old.blob_image_unavailable
            || new.canvas_size != old.canvas_size
            // The mark on an option in an open list is not for the closed select.
            || ((new.state ^ old.state) & !(OPEN * u32::from(&*new.name == "option")) != 0
                && matches!(
                    &*new.name,
                    "input" | "select" | "textarea" | "button" | "option" | "optgroup"
                ))
            || new.layout_attributes().ne(old.layout_attributes())
    }
}

impl Node {
    fn new(dom: DomNode) -> Box<Self> {
        Box::new(Self {
            dom,
            style: Default::default(),
            selectors: Rare::default(),
            has_data: Cell::default(),
            dirty_descendants: Cell::default(),
            handled_snapshot: Cell::default(),
            selector_flags: Cell::default(),
            awaits: Cell::default(),
        })
    }

    fn clear_style(&self) {
        if self.has_data.replace(false) {
            *self.style.borrow_mut() = Default::default();
        }
    }
}

impl Element {
    /// The attribute that names the image that it shows, for one that shows one.
    fn image_attribute(&self) -> Option<LocalName> {
        match &*self.name {
            "img" if self.namespace == ns!(html) => Some(markup5ever::local_name!("src")),
            "video" if self.namespace == ns!(html) => Some(LocalName::from("poster")),
            _ => None,
        }
    }

    fn new(name: LocalName, namespace: Namespace, tag_atom: u32, namespace_atom: u32) -> Self {
        Self {
            name,
            namespace,
            tag_atom,
            namespace_atom,
            attrs: Vec::new(),
            inline: Vec::new(),
            state: 0,
            state_mask: 0,
            top_layer: None,
            leaves_top_layer: false,
            invoker: None,
            value: None,
            text_edit: None,
            image_generation: 0,
            blob_image_unavailable: false,
            canvas_size: None,
        }
    }

    fn accessibility_name_candidate(&self) -> bool {
        self.namespace == ns!(html) && matches!(&*self.name, "label" | "title" | "dialog" | "base")
            || self.attr(&ns!(), &markup5ever::local_name!("id")).is_some()
    }

    /// Attributes other than those that only select or declare styles.
    fn layout_attributes(&self) -> impl Iterator<Item = &Attribute> {
        self.attrs.iter().filter(|attr| {
            let name = &*attr.name;
            !matches!(
                name,
                "class" | "style" | "id" | "role" | "tabindex" | "inert"
            ) && !attr.name.starts_with("data-")
                && !attr.name.starts_with("aria-")
        })
    }

    fn attr(&self, namespace: &Namespace, name: &LocalName) -> Option<&Attribute> {
        self.attrs
            .iter()
            .find(|attr| attr.namespace == *namespace && attr.name == *name)
    }

    fn class_names(&self) -> impl Iterator<Item = &str> {
        self.attr(&ns!(), &markup5ever::local_name!("class"))
            .into_iter()
            .flat_map(|attr| attr.scalar.split_ascii_whitespace())
    }
}

impl Document {
    /// Whether there are released nodes to free.
    pub fn has_gone(&self) -> bool {
        !self.gone.is_empty()
    }

    /// Frees some released nodes, which takes a while for those of a long list.
    pub fn free_gone(&mut self, count: usize) {
        self.gone.truncate(self.gone.len().saturating_sub(count));
        if self.gone.is_empty() {
            self.gone = Vec::new();
        }
    }

    /// Keeps the lists of `Awaiting` short while nodes that nothing restyles
    /// come and go.
    fn forget_released(&mut self) {
        for awaiting in [&mut self.selector_dirty, &mut self.selector_pending] {
            if awaiting.0.len() > 2 * self.slots.capacity() {
                awaiting.0.retain(|id| {
                    let slot = self.slots.get(&id.slot());
                    matches!(slot, Some(Slot::Live(node)) if node.id == *id)
                });
            }
        }
    }

    pub fn new(root: NodeId, quirks: QuirksMode) -> Result<Self, ReplayError> {
        Self::new_with_mode(root, quirks, true)
    }

    pub fn new_with_mode(
        root: NodeId,
        quirks: QuirksMode,
        is_html: bool,
    ) -> Result<Self, ReplayError> {
        if root.slot() == 0 {
            return Err(ReplayError::InvalidNode(root));
        }
        let mut slots = Arena::default();
        slots.insert(
            root.slot(),
            Slot::Live(Node::new(DomNode::new(root, NodeKind::Document))),
        );
        Ok(Self {
            root,
            quirks,
            is_html,
            slots,
            atoms: BTreeMap::new(),
            sheets: BTreeMap::new(),
            window_listeners: 0,
            content_language: None,
            focused: None,
            top_layer_clock: 0,
            leaving_top_layer: Vec::new(),
            taken_out: FxHashSet::default(),
            document_selection: None,
            highlights: Vec::new(),
            scroll_commands: Vec::new(),
            image_sources: Vec::new(),
            style_lock: SharedRwLock::new(),
            snapshots: BTreeMap::new(),
            structural_edits: BTreeMap::new(),
            relocated: BTreeSet::new(),
            selector_dirty: Awaiting(Vec::new(), DIRTY),
            selector_pending: Awaiting(Vec::new(), PENDING),
            has_shadow_roots: false,
            restyled_elements: 0,
            parsed_values: 0,
            examined_elements: Cell::default(),
            dirty_children: RefCell::default(),
            dirty_hosts: RefCell::default(),
            narrowed: RefCell::default(),
            batch_rendered: false,
            accessibility: None,
            layout_changes: LayoutChanges::default(),
            style_sources: StyleSources {
                sheets: true,
                attributes: true,
            },
            sheet_owners: BTreeSet::new(),
            motion: Default::default(),
            shadow_styles: BTreeMap::new(),
            scoped_slots: Vec::new(),
            gone: Vec::new(),
            counter_styles: Vec::new(),
            shadow_counter_styles: Vec::new(),
            position_tries: Vec::new(),
            holders: RefCell::default(),
            containers: Default::default(),
            queried: RefCell::default(),
            marker_styles: RefCell::default(),
        })
    }

    fn live_nodes_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        self.slots.values_mut().filter_map(|slot| match slot {
            Slot::Live(node) => Some(node.as_mut()),
            _ => None,
        })
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        match self.slots.get(&id.slot())? {
            Slot::Live(node) if node.id == id => Some(node),
            _ => None,
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn quirks(&self) -> QuirksMode {
        self.quirks
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.parent
    }

    pub fn previous_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.prev
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.next
    }

    pub fn next_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.node(id)?.next, |&n| self.node(n)?.next)
            .find(|&n| self.node(n).is_some_and(|node| node.element().is_some()))
    }

    pub fn children(&self, id: NodeId) -> Option<&[NodeId]> {
        Some(&self.node(id)?.children)
    }

    pub fn text(&self, id: NodeId) -> Option<&[u16]> {
        match &self.node(id)?.kind {
            NodeKind::Text(text) | NodeKind::Comment(text) | NodeKind::Doctype(text) => Some(text),
            _ => None,
        }
    }

    pub fn template_content(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.links.template_content
    }

    /// The shadow root an element hosts.
    pub fn shadow_root(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?
            .links
            .shadow_root
            .filter(|&root| self.contains(root))
    }

    /// The host of a shadow root.
    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        match self.node(root)?.kind {
            NodeKind::ShadowRoot { host } => Some(host).filter(|&host| self.contains(host)),
            _ => None,
        }
    }

    /// The shadow root at the root of the tree that contains this node.
    pub fn containing_shadow_root(&self, id: NodeId) -> Option<NodeId> {
        // Style matching asks this of every element.
        if !self.has_shadow_roots {
            return None;
        }
        let root = std::iter::successors(Some(id), |&id| self.parent(id)).last()?;
        matches!(self.node(root)?.kind, NodeKind::ShadowRoot { .. }).then_some(root)
    }

    /// The parent, or the host of a shadow root: the shadow-including parent.
    pub fn composed_parent(&self, id: NodeId) -> Option<NodeId> {
        self.parent(id).or_else(|| self.shadow_host(id))
    }

    /// Whether the node's shadow-including root is this document.
    pub fn is_connected(&self, id: NodeId) -> bool {
        std::iter::successors(Some(id), |&id| self.composed_parent(id)).any(|id| id == self.root)
    }

    /// Whether the node is an HTML `slot` element.
    pub fn is_slot(&self, id: NodeId) -> bool {
        self.html_element(id) == Some("slot")
    }

    /// The slot a slottable is assigned to: a slot in its parent's shadow
    /// tree whose assigned nodes list it.
    pub fn assigned_slot(&self, id: NodeId) -> Option<NodeId> {
        if !self.has_shadow_roots {
            return None;
        }
        let node = self.node(id)?;
        let slot = node.links.assigned_slot?;
        let host = self.shadow_host(self.containing_shadow_root(slot)?)?;
        (node.parent == Some(host)).then_some(slot)
    }

    /// A slot's assigned nodes that are still its host's children.
    pub fn assigned_nodes(&self, slot: NodeId) -> Cow<'_, [NodeId]> {
        let Some(node) = self.node(slot).filter(|_| self.is_slot(slot)) else {
            return Cow::Borrowed(&[]);
        };
        let Some(host) = self
            .containing_shadow_root(slot)
            .and_then(|r| self.shadow_host(r))
        else {
            return Cow::Borrowed(&[]);
        };
        let belongs = |&id: &NodeId| self.parent(id) == Some(host);
        if node.links.list.iter().all(belongs) {
            Cow::Borrowed(&node.links.list)
        } else {
            Cow::Owned(node.links.list.iter().copied().filter(belongs).collect())
        }
    }

    /// Children in the flat tree: a host's shadow root's children, a slot's
    /// assigned nodes or else its own children, and otherwise the children.
    pub fn flat_children(&self, id: NodeId) -> Cow<'_, [NodeId]> {
        if !self.has_shadow_roots {
            return Cow::Borrowed(self.children(id).unwrap_or_default());
        }
        if let Some(root) = self.shadow_root(id) {
            return Cow::Borrowed(self.children(root).unwrap_or_default());
        }
        if self.is_slot(id) {
            let assigned = self.assigned_nodes(id);
            if !assigned.is_empty() {
                return assigned;
            }
        }
        Cow::Borrowed(self.children(id).unwrap_or_default())
    }

    /// The parent in the flat tree: a slotted node's slot, a shadow root
    /// child's host, and otherwise the parent.
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        if !self.has_shadow_roots {
            return self.parent(id);
        }
        if let Some(slot) = self.assigned_slot(id) {
            return Some(slot);
        }
        let parent = self.parent(id)?;
        self.shadow_host(parent).or(Some(parent))
    }

    /// The parent in an event path: a slotted node's slot, a shadow root's
    /// host, and otherwise the parent.
    pub fn event_parent(&self, id: NodeId) -> Option<NodeId> {
        self.assigned_slot(id)
            .or_else(|| self.parent(id))
            .or_else(|| self.shadow_host(id))
    }

    /// A document's or shadow root's adopted constructed stylesheets.
    pub fn adopted_sheets(&self, scope: NodeId) -> &[NodeId] {
        match self.node(scope) {
            Some(node) if matches!(node.kind, NodeKind::Document | NodeKind::ShadowRoot { .. }) => {
                &node.links.list
            }
            _ => &[],
        }
    }

    /// A constructed stylesheet's media list, or `None` for another node.
    pub fn sheet_media(&self, sheet: NodeId) -> Option<&[u16]> {
        match &self.node(sheet)?.kind {
            NodeKind::Sheet { media } => Some(media.as_deref().unwrap_or_default()),
            _ => None,
        }
    }

    /// The cascade data built from a shadow root's stylesheets.
    pub fn shadow_styles(&self, root: NodeId) -> Option<&Arc<CascadeData>> {
        self.shadow_styles.get(&root)
    }

    /// Replaces every shadow root's cascade data. vellium-style restyles the
    /// document afterwards.
    pub fn set_shadow_styles(
        &mut self,
        styles: BTreeMap<NodeId, Arc<CascadeData>>,
        scoped_slots: Vec<NodeId>,
    ) {
        self.shadow_styles = styles;
        self.motion.has_other_shadow_rules.set(true);
        self.scoped_slots = scoped_slots;
        self.queried.get_mut().clear();
    }

    pub fn is_text(&self, id: NodeId) -> bool {
        self.node(id)
            .is_some_and(|node| matches!(node.kind, NodeKind::Text(_)))
    }

    pub fn html_element(&self, id: NodeId) -> Option<&str> {
        let element = self.node(id)?.element()?;
        (element.namespace == ns!(html)).then_some(&element.name)
    }

    pub fn svg_element(&self, id: NodeId) -> Option<&str> {
        let element = self.node(id)?.element()?;
        (element.namespace == ns!(svg)).then_some(&element.name)
    }

    /// The name of an element of HTML, or of a `style` element in an SVG, which
    /// is for all of the document as well.
    pub fn sheet_element(&self, id: NodeId) -> Option<&str> {
        self.html_element(id)
            .or_else(|| self.svg_element(id).filter(|name| *name == "style"))
    }

    pub fn is_svg_root(&self, id: NodeId) -> bool {
        self.svg_element(id) == Some("svg")
    }

    /// Canvas bitmap dimensions from the resize record or initial HTML.
    pub fn canvas_bitmap_size(&self, id: NodeId) -> Option<[u32; 2]> {
        if self.html_element(id) != Some("canvas") {
            return None;
        }
        let element = self.node(id)?.element()?;
        Some(element.canvas_size.unwrap_or_else(|| {
            let dimension = |name, fallback| {
                let digits = element
                    .attr(&ns!(), &name)
                    .map(|attr| {
                        attr.scalar
                            .trim_start_matches([' ', '\t', '\n', '\r', '\x0c'])
                    })
                    .unwrap_or_default();
                let digits = digits.strip_prefix('+').unwrap_or(digits);
                let end = digits.bytes().take_while(u8::is_ascii_digit).count();
                digits[..end].parse::<i32>().map_or(fallback, |n| n as u32)
            };
            [
                dimension(markup5ever::local_name!("width"), 300),
                dimension(markup5ever::local_name!("height"), 150),
            ]
        }))
    }

    pub fn attribute(&self, id: NodeId, name: &str) -> Option<&[u16]> {
        let attr = self
            .node(id)?
            .element()?
            .attr(&ns!(), &LocalName::from(name))?;
        Some(&attr.value)
    }

    /// Scalar form for consumers that use UTF-8, including accessible names.
    pub fn attribute_str(&self, id: NodeId, name: &str) -> Option<&str> {
        let attr = self
            .node(id)?
            .element()?
            .attrs
            .iter()
            .find(|attr| attr.namespace == ns!() && &*attr.name == name);
        if attr.is_none() && (name == "role" || name.starts_with("aria-")) {
            // What a custom element says of itself through ElementInternals.
            return self
                .node(id)?
                .element()?
                .attrs
                .iter()
                .find(|attr| attr.name.strip_prefix("-vellium-") == Some(name))
                .map(|attr| attr.scalar.as_str());
        }
        Some(&attr?.scalar)
    }

    /// The attributes of an element in no namespace, or in that of XLink and the
    /// like, by their local names.
    pub fn attributes(&self, id: NodeId) -> impl Iterator<Item = (&str, &str)> {
        let element = self.node(id).and_then(|node| node.element());
        let attributes = element.map_or(&[][..], |element| &element.attrs);
        attributes
            .iter()
            .map(|attribute| (&*attribute.name, attribute.scalar.as_str()))
    }

    /// What an SVG element refers to by its `href`, or by the older `xlink:href`.
    pub fn href(&self, id: NodeId) -> Option<&str> {
        let element = self.node(id)?.element()?;
        let name = markup5ever::local_name!("href");
        let href = element.attr(&ns!(), &name);
        let href = href.or_else(|| element.attr(&ns!(xlink), &name));
        href.map(|href| href.scalar.as_str())
    }

    pub fn sheet_rules(&self, id: u32) -> Option<&[Box<[u16]>]> {
        self.sheets.get(&id).map(Vec::as_slice)
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.node(id).is_some()
    }

    pub fn restyled_elements(&self) -> usize {
        self.restyled_elements
    }

    /// How many values with `var()` or `env()` the last restyle parsed after it
    /// had put the values of the variables in.
    pub fn parsed_values(&self) -> usize {
        self.parsed_values
    }

    /// How many children and preceding siblings the last restyle looked at to
    /// find the elements it had to visit.
    pub fn examined_elements(&self) -> usize {
        self.examined_elements.get()
    }

    fn count_examined(&self, count: usize) {
        self.examined_elements
            .set(self.examined_elements.get() + count);
    }

    pub fn set_accessibility_tracking(&mut self, active: bool) {
        if !active {
            self.accessibility = None;
        } else if self.accessibility.is_none() {
            let names = self
                .slots
                .values()
                .filter_map(|slot| match slot {
                    Slot::Live(node)
                        if node
                            .element()
                            .is_some_and(Element::accessibility_name_candidate) =>
                    {
                        Some(node.id)
                    }
                    _ => None,
                })
                .collect();
            self.accessibility = Some(Box::new(AccessibilityTracking {
                names,
                ..Default::default()
            }));
        }
    }

    /// Live potential ID targets, labels, titles and dialogs. Connectivity
    /// and tree order are resolved at projection, including after reparenting.
    pub fn accessibility_name_candidates(&self) -> Option<&BTreeSet<NodeId>> {
        self.accessibility.as_ref().map(|state| &state.names)
    }

    pub fn accessibility_changes(&self) -> Option<&AccessibilityChanges> {
        self.accessibility.as_ref().map(|state| &state.changes)
    }

    pub fn take_accessibility_changes(&mut self) -> Option<AccessibilityChanges> {
        self.accessibility
            .as_mut()
            .map(|state| std::mem::take(&mut state.changes))
    }

    /// What `@scope` rules without a start are about in the sheet of an element:
    /// the parent of the element, or the host at the top of a shadow tree.
    pub fn scope_root(&self, owner: NodeId) -> Option<ImplicitScopeRoot> {
        let parent = self.parent(owner)?;
        let host = self.shadow_host(parent);
        let element = self
            .node(host.unwrap_or(parent))
            .filter(|node| node.element().is_some())?;
        let element = selectors::OpaqueElement::new(element);
        Some(match host {
            Some(_) => ImplicitScopeRoot::ShadowHost(element),
            None => ImplicitScopeRoot::InLightTree(element),
        })
    }

    /// Has the next restyle read every style sheet again.
    pub fn read_sheets_again(&mut self) {
        self.style_sources.sheets = true;
    }

    pub fn take_style_sources(&mut self) -> StyleSources {
        std::mem::take(&mut self.style_sources)
    }

    pub fn take_layout_changes(&mut self) -> LayoutChanges {
        std::mem::take(&mut self.layout_changes)
    }

    /// Whether the last applied batch changed what the document renders: a
    /// node connected before or after it, a style sheet, focus or an image
    /// source. Writes to detached nodes, and writes the same batch reverts,
    /// such as a style property cleared and set back, change nothing.
    pub fn batch_rendered(&self) -> bool {
        self.batch_rendered
    }

    pub fn document_selection(&self) -> Option<DocumentSelection> {
        self.document_selection
    }

    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    pub fn take_scroll_commands(&mut self) -> Vec<ScrollCommand> {
        std::mem::take(&mut self.scroll_commands)
    }

    pub fn take_image_sources(&mut self) -> Vec<ImageSource> {
        std::mem::take(&mut self.image_sources)
    }

    pub fn image_generation(&self, target: NodeId) -> Option<u32> {
        self.node(target)?
            .element()
            .map(|element| element.image_generation)
    }

    pub fn image_src(&self, target: NodeId) -> Option<&str> {
        let element = self.node(target)?.element()?;
        let name = element.image_attribute()?;
        if element.blob_image_unavailable {
            return None;
        }
        Some(&element.attr(&ns!(), &name)?.scalar)
    }

    pub fn reject_blob_image(&mut self, target: NodeId, generation: u32) {
        if let Some(Slot::Live(node)) = self.slots.get_mut(&target.slot())
            && node.id == target
            && let NodeKind::Element(element) = &mut node.dom.kind
            && element.image_generation == generation
        {
            let element = Rc::make_mut(element);
            element.blob_image_unavailable = true;
        }
    }

    /// The lock shared by Stylo's document and its stylesheets.
    pub fn style_lock(&self) -> &SharedRwLock {
        &self.style_lock
    }
}

impl vellium_types::fragment::MirrorRead for Document {
    fn document(&self) -> NodeId {
        self.root()
    }

    fn node(&self, id: NodeId) -> Option<vellium_types::fragment::NodeRead<'_>> {
        use vellium_types::fragment::{AtomId, AttrRef, Dirty, Links, Name, NodeRead};
        use vellium_types::journal::{ElementState, ListenerFlags};

        let node = self.node(id)?;
        let kind = node.kind.read();
        let links = Links {
            parent: self.event_parent(id),
            first: node.children.first().copied(),
            last: node.children.last().copied(),
            prev: node.prev,
            next: node.next,
        };
        let (name, attrs, state) = if let Some(element) = node.element() {
            let name = Name {
                namespace: (element.namespace_atom != 0).then_some(AtomId(element.namespace_atom)),
                local: AtomId(element.tag_atom),
                prefix: None,
            };
            let attrs = element
                .attrs
                .iter()
                .map(|attr| AttrRef {
                    name: AtomId(attr.atom),
                    value: &attr.value,
                })
                .collect();
            (
                Some(name),
                attrs,
                ElementState::from_bits(element.state).expect("validated state"),
            )
        } else {
            (None, Vec::new(), ElementState::default())
        };
        Some(NodeRead {
            kind,
            links,
            name,
            attrs,
            state,
            text: self.text(id),
            own: Dirty(node.dirty),
            descendants: Dirty(node.descendants),
            listeners: ListenerFlags::from_bits(u32::from(node.listeners))
                .expect("validated listeners"),
        })
    }

    fn kind(&self, id: NodeId) -> Option<vellium_types::fragment::NodeKind> {
        Some(self.node(id)?.kind.read())
    }

    fn event_parent(&self, id: NodeId) -> Option<NodeId> {
        self.event_parent(id)
    }

    fn node_listeners(&self, id: NodeId) -> vellium_types::journal::ListenerFlags {
        self.node(id)
            .and_then(|node| {
                vellium_types::journal::ListenerFlags::from_bits(u32::from(node.listeners))
            })
            .unwrap_or_default()
    }

    fn atom(&self, id: vellium_types::fragment::AtomId) -> Option<&[u16]> {
        Some(&self.atoms.get(&id.0)?.value)
    }

    fn window_listeners(&self) -> vellium_types::journal::ListenerFlags {
        vellium_types::journal::ListenerFlags::from_bits(u32::from(self.window_listeners))
            .expect("validated window listeners")
    }
}

/// A page has one for each text and element. A part that few of them have goes
/// into a [`Rare`].
#[cfg(all(test, target_pointer_width = "64"))]
#[test]
fn a_node_stays_within_its_size_budget() {
    use std::mem::size_of;

    let size = size_of::<Node>();
    // Stylo checks the borrows of its data, but only in debug builds.
    let check = if cfg!(debug_assertions) {
        size_of::<ElementDataWrapper>() - size_of::<style::data::ElementData>()
    } else {
        0
    };
    let budget = 144 + check;
    assert!(
        size <= budget,
        "Node is {size} bytes; the budget is {budget}"
    );
}
