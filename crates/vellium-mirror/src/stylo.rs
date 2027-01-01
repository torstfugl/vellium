// SPDX-License-Identifier: MIT
//! Adapted from Blitz blitz-dom's stylo/dom.rs and stylo/traversal.rs. See NOTICE.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use markup5ever::{LocalName, Namespace, ns};
use rustc_hash::{FxHashMap, FxHashSet};
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::matching::{ElementSelectorFlags, MatchingContext, VisitedHandlingMode};
use selectors::sink::Push;
use selectors::{Element as SelectorElement, OpaqueElement};
use style::CaseSensitivityExt as _;
use style::attr::{AttrIdentifier, AttrValue as SnapshotAttr};
use style::computed_value_flags::ComputedValueFlags;
use style::context::{
    QuirksMode, RegisteredSpeculativePainter, RegisteredSpeculativePainters, SharedStyleContext,
    StyleContext,
};
use style::data::{
    ElementData, ElementDataFlags, ElementDataMut, ElementDataRef, ElementStyles, RestyleKind,
    ViewportUnitUsage,
};
use style::dom::{LayoutIterator, NodeInfo, OpaqueNode, TDocument, TElement, TNode, TShadowRoot};
use style::global_style_data::GLOBAL_STYLE_DATA;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::invalidation::element::sibling_reach::SiblingReach;
use style::properties::{
    ComputedValues, PropertyDeclarationBlock, PropertyId, parse_style_attribute,
    style_structs::{Background, Border, InheritedText, InheritedUI, Outline, SVG, Text},
};
use style::rule_tree::{CascadeLevel, CascadeOrigin, StyleSourceBorrow};
use style::selector_parser::{
    AttrValue, CUSTOM_STATES, Lang, NonTSPseudoClass, PseudoElement, SelectorImpl,
};
use style::selector_parser::{ServoElementSnapshot, SnapshotMap};
use style::servo_arc::{Arc, ArcBorrow};
use style::shared_lock::{Locked, SharedRwLock, StylesheetGuards};
use style::style_resolver::{PseudoElementResolution, StyleResolverForElement};
use style::stylesheets::{CssRuleType, UrlExtraData, layer_rule::LayerOrder};
use style::stylist::{CascadeData, Stylist};
use style::thread_state::{self, ThreadState};
use style::traversal::{DomTraversal, recalc_style_at};
use style::values::{
    AtomIdent, AtomString, GenericAtomIdent, computed::Image,
    specified::position::PositionTryFallbacksItem,
};
use style::{animation::AnimationSetKey, applicable_declarations::ApplicableDeclarationBlock};
use stylo_dom::ElementState;
use vellium_types::NodeId;
use vellium_types::journal::ElementState as JournalState;

use super::containers::{ANIMATED, ContainerSize, QUERIES, UNITS, is_container};
use super::holders::Key;
use super::{Document, Element, ElementSnapshot, Node, NodeKind, SelectorData, StructuralEdit};

/// Stylo's sharing cache requires pointer-sized element handles.
#[derive(Clone, Copy, Debug)]
struct NodeRef<'a>(&'a Node);

/// What the rules in effect see of the siblings before an element.
#[derive(Default)]
struct SiblingRules<'a> {
    /// The most `+` and `:first-child` in one selector.
    adjacent: usize,
    /// Those of the rules that can look at all of them.
    counting: Vec<&'a SiblingReach>,
    /// Those that match what is in a first or last child by its place.
    edges: Vec<&'a SiblingReach>,
    /// The elements that changed.
    changed: Changed,
    /// Those with another change than of their state or inline style.
    attributes_changed: Changed,
}

#[derive(Default)]
struct Changed {
    elements: FxHashSet<NodeId>,
    parents: FxHashSet<NodeId>,
}

impl Changed {
    /// Whether `element`, one around it or one beside those is among them.
    fn is_around(&self, element: NodeRef<'_>) -> bool {
        !self.elements.is_empty()
            && std::iter::successors(Some(element), TNode::parent_element).any(|element| {
                self.elements.contains(&element.0.id)
                    || element
                        .0
                        .parent
                        .is_some_and(|parent| self.parents.contains(&parent))
            })
    }
}

thread_local! {
    static TRAVERSAL_DOCUMENT: Cell<Option<NonNull<Document>>> = const { Cell::new(None) };
}

/// Pins the document borrow to this thread for pointer-sized Stylo handles.
struct TraversalTree<'a>(&'a Document);

/// Past this many dirty children, the traversal looks at every child.
const MAX_DIRTY_CHILDREN: usize = 1024;

const ANCHORS: ElementSelectorFlags = ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
    .union(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT);

/// Set beside the selector flags of a node that has or had a child with one
/// of `ANCHORS`.
const HOLDS_ANCHOR: usize = 1 << 31;

impl<'a> TraversalTree<'a> {
    fn new(document: &'a Document) -> Self {
        TRAVERSAL_DOCUMENT.with(|owner| {
            assert!(owner.get().is_none(), "nested Stylo document traversal");
            owner.set(Some(NonNull::from(document)));
        });
        Self(document)
    }

    fn document(&self) -> NodeRef<'_> {
        NodeRef(self.0.node(self.0.root).expect("document node"))
    }
}

impl Drop for TraversalTree<'_> {
    fn drop(&mut self) {
        TRAVERSAL_DOCUMENT.with(|owner| owner.set(None));
    }
}

impl<'a> NodeRef<'a> {
    fn with(self, id: NodeId) -> Self {
        Self(self.doc().node(id).expect("live tree link"))
    }

    fn doc(self) -> &'a Document {
        let owner = TRAVERSAL_DOCUMENT
            .with(Cell::get)
            .expect("active style traversal");
        // SAFETY: private NodeRef handles only exist under TraversalTree's borrow.
        // Traversal is serial and the guard rejects overlapping document borrows.
        unsafe { owner.as_ref() }
    }

    fn element(self) -> &'a Element {
        let NodeKind::Element(element) = &self.0.kind else {
            unreachable!("Stylo element handle");
        };
        element
    }
}

impl<'a> NodeRef<'a> {
    /// The hints that the table around a cell has for it.
    fn table_cell_hints(self) -> Option<&'a Arc<Locked<PropertyDeclarationBlock>>> {
        use markup5ever::local_name;
        let is_html = |node: NodeRef<'_>, names: &[LocalName]| {
            let element = node.0.element();
            element.is_some_and(|element| {
                element.namespace == ns!(html) && names.contains(&element.name)
            })
        };
        if !is_html(self, &[local_name!("td"), local_name!("th")]) {
            return None;
        }
        let table = std::iter::successors(self.parent_node(), |node| node.parent_node())
            .find(|&node| is_html(node, &[local_name!("table")]))?;
        table.0.selectors.hints.as_ref()?.cells.as_ref()
    }
}

impl NodeRef<'_> {
    /// The style traversal walks the flat tree, so its ancestors are the
    /// flat tree's.
    fn mark_ancestors_dirty(self) {
        let mut lists = self.doc().dirty_children.borrow_mut();
        let mut child = self;
        while let Some(parent) = TNode::traversal_parent(&child) {
            if !parent.0.dirty_descendants.replace(true) {
                lists.insert(parent.0.id, vec![child.0.id]);
            } else if let Some(list) = lists.get_mut(&parent.0.id) {
                // The mark that began this list went up to the root.
                if list.last() == Some(&child.0.id) {
                    return;
                }
                if list.len() < MAX_DIRTY_CHILDREN {
                    list.push(child.0.id);
                    return;
                }
                lists.remove(&parent.0.id);
            }
            child = parent;
        }
    }

    /// Marks the ancestors of an element with which as many siblings after it
    /// as `reach` can turn dirty, or all of its siblings.
    fn mark_ancestors_and_siblings_dirty(self, reach: Option<usize>) {
        self.mark_ancestors_dirty();
        if let Some(reach) = reach {
            let after = std::iter::successors(self.next_sibling_element(), |sibling| {
                sibling.next_sibling_element()
            });
            for sibling in after.take(reach) {
                sibling.mark_ancestors_dirty();
            }
        } else if self.host_around().is_some() {
            self.note_host();
        } else if let Some(parent) = TNode::traversal_parent(&self) {
            self.doc().dirty_children.borrow_mut().remove(&parent.0.id);
        }
    }

    /// The parent, if it is a shadow host.
    fn host_around(self) -> Option<Self> {
        self.parent_node()
            .filter(|parent| parent.0.links.shadow_root.is_some())
    }

    /// Notes that the siblings after a child of a host can be dirty, without what
    /// is around their slots.
    fn note_host(self) {
        let host = self.host_around().map(|host| host.0.id);
        self.doc().dirty_hosts.borrow_mut().extend(host);
    }

    /// Whether the style of the element or of what it generates has one of these
    /// attributes in `attr()`.
    fn reads_any(self, names: &[style::LocalName]) -> bool {
        let data = self.borrow_data();
        let reads = |css: &Arc<ComputedValues>| {
            let read = css.attribute_references.as_ref();
            read.is_some_and(|read| names.iter().any(|name| read.contains_key(name)))
        };
        data.is_some_and(|data| {
            data.styles.primary.as_ref().is_some_and(reads)
                || data.styles.pseudos.as_array().iter().flatten().any(reads)
        })
    }

    fn add_hint(self, hint: RestyleHint) {
        if self.0.has_data.get() {
            self.0.style.borrow_mut().hint.insert(hint);
        }
        self.mark_ancestors_dirty();
    }

    /// Restyles the parts in the shadow tree of an element, and those that the
    /// shadow trees in it export.
    fn restyle_parts(self) {
        let mut pending = vec![self];
        while let Some(host) = pending.pop() {
            let Some(root) = TElement::shadow_root(&host) else {
                continue;
            };
            for element in root.dom_descendants().filter_map(|node| node.as_element()) {
                if element.has_part_attr() {
                    element.add_hint(RestyleHint::RESTYLE_SELF);
                }
                if element.exports_any_part() {
                    pending.push(element);
                }
            }
        }
    }

    /// Restyles the siblings that an `:nth-child(... of ...)` can match in
    /// another way once it counts this element or no longer does.
    fn restyle_counted(self) {
        let Some(parent) = self.parent_node() else {
            return;
        };
        let flags = parent.flags();
        if !flags.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF) {
            return;
        }
        let first = match flags.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR) {
            true => parent.first_element_child(),
            false => Some(self),
        };
        for sibling in std::iter::successors(first, SelectorElement::next_sibling_element) {
            sibling.add_hint(RestyleHint::restyle_subtree());
        }
    }

    fn flags(self) -> ElementSelectorFlags {
        ElementSelectorFlags::from_bits_retain(self.0.selector_flags.get())
    }

    /// Notes on the parent that one of its children anchors a relative
    /// selector.
    fn note_anchor(self) {
        if let Some(parent) = self.parent_node() {
            let flags = &parent.0.selector_flags;
            flags.set(flags.get() | HOLDS_ANCHOR);
        }
    }

    /// Whether the size of an element around this one can decide its style.
    fn is_in_container(self) -> bool {
        TElement::traversal_parent(&self)
            .and_then(|parent| Some(parent.borrow_data()?.styles.primary().flags))
            .is_some_and(|flags| {
                flags.contains(ComputedValueFlags::SELF_OR_ANCESTOR_HAS_SIZE_CONTAINER_TYPE)
            })
    }

    fn is_shadow_root(self) -> bool {
        matches!(self.0.kind, NodeKind::ShadowRoot { .. })
    }

    fn has_attr(self, name: &str) -> bool {
        self.element()
            .attr(&ns!(), &LocalName::from(name))
            .is_some()
    }

    /// The `exportparts` mappings, inner part name to outer part name.
    fn exported_parts(self) -> Vec<(style::Atom, style::Atom)> {
        let Some(attr) = self.element().attr(&ns!(), &LocalName::from("exportparts")) else {
            return Vec::new();
        };
        attr.scalar
            .split(',')
            .filter_map(|mapping| {
                let mut names = mapping.split(':').map(str::trim);
                let inner = names.next().filter(|name| !name.is_empty())?;
                let outer = names.next().unwrap_or(inner);
                (names.next().is_none()
                    && !outer.is_empty()
                    && !outer.contains(char::is_whitespace))
                .then(|| (style::Atom::from(inner), style::Atom::from(outer)))
            })
            .collect()
    }
}

/// Element children in the flat tree: a host's shadow tree and a slot's
/// assigned nodes, or else the DOM children.
enum FlatChildren<'a> {
    Dom(style::dom::DomChildren<NodeRef<'a>>),
    Listed(std::vec::IntoIter<NodeRef<'a>>),
}

impl<'a> Iterator for FlatChildren<'a> {
    type Item = NodeRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Dom(children) => children.next(),
            Self::Listed(children) => children.next(),
        }
    }
}

/// The names that `:state()` matches, which the DOM keeps in an attribute that
/// no script sees.
fn custom_states(element: &Element) -> impl Iterator<Item = &str> {
    element
        .attr(&ns!(), &LocalName::from(CUSTOM_STATES))
        .into_iter()
        .flat_map(|attr| attr.scalar.split(' '))
        .filter(|state| !state.is_empty())
}

fn part_names(element: &Element) -> impl Iterator<Item = style::Atom> {
    element
        .attr(&ns!(), &LocalName::from("part"))
        .into_iter()
        .flat_map(|attr| attr.scalar.split([' ', '\t', '\n', '\r', '\x0c']))
        .filter(|part| !part.is_empty())
        .map(style::Atom::from)
}

fn classes(element: &Element) -> impl Iterator<Item = style::Atom> {
    element.class_names().map(style::Atom::from)
}

fn is_link(element: &Element) -> bool {
    element.namespace == ns!(html)
        && matches!(&*element.name, "a" | "area")
        && element
            .attr(&ns!(), &markup5ever::local_name!("href"))
            .is_some()
}

fn element_state(element: &Element, inherited_disabled: bool) -> ElementState {
    let mut state = ElementState::empty();
    let bits = element.form_state();
    // Most elements have none, and matching asks for them again and again.
    if bits != 0 {
        for (bit, flag) in [
            ElementState::HOVER,
            ElementState::ACTIVE,
            ElementState::FOCUS,
            ElementState::FOCUSRING,
            ElementState::FOCUS_WITHIN,
            ElementState::CHECKED,
            ElementState::INDETERMINATE,
            ElementState::DISABLED,
            ElementState::CHECKED,
            ElementState::READONLY,
            ElementState::PLACEHOLDER_SHOWN,
        ]
        .into_iter()
        .enumerate()
        {
            if bits & (1 << bit) != 0 {
                state.insert(flag);
            }
        }
    }
    if bits & JournalState::POPOVER_OPEN.bits() != 0 {
        state.insert(ElementState::POPOVER_OPEN);
    }
    if element.namespace == ns!(html) {
        let name: &str = &element.name;
        state.set(ElementState::UNVISITED, is_link(element));
        if element.can_be_disabled() || element.is_form_associated() {
            if inherited_disabled {
                state.insert(ElementState::DISABLED);
            }
            state.set(
                ElementState::ENABLED,
                !state.contains(ElementState::DISABLED),
            );
        }
        state.set(ElementState::MODAL, bits & JournalState::MODAL.bits() != 0);
        state.insert(element.validation_state(bits, state.contains(ElementState::DISABLED)));
        if name == "progress"
            && element
                .attr(&ns!(), &markup5ever::local_name!("value"))
                .is_none()
        {
            state.insert(ElementState::INDETERMINATE);
        }
        state.set(
            ElementState::OPEN,
            match name {
                "details" | "dialog" => element
                    .attr(&ns!(), &markup5ever::local_name!("open"))
                    .is_some(),
                // As in Chromium, the suggestions for a text field do not count.
                "select" | "input" => {
                    bits & JournalState::OPEN.bits() != 0 && !element.is_text_control()
                }
                _ => false,
            },
        );
        // The style of a dialog in the top layer, which one that closes keeps
        // until it has left.
        state.set(
            ElementState::TOPMOST_MODAL,
            name == "dialog"
                && element.top_layer.is_some()
                && bits & JournalState::POPOVER_OPEN.bits() == 0,
        );
        let writable = if matches!(name, "textarea" | "input") {
            let date_input = name == "input"
                && element
                    .attr(&ns!(), &markup5ever::local_name!("type"))
                    .is_some_and(|attr| {
                        ["date", "datetime-local", "month", "week", "time"]
                            .iter()
                            .any(|kind| attr.scalar.eq_ignore_ascii_case(kind))
                    });
            (element.is_text_control() || date_input)
                && !state.intersects(ElementState::READONLY | ElementState::DISABLED)
        } else {
            bits & JournalState::EDITABLE.bits() != 0
        };
        state.set(ElementState::READWRITE, writable);
        state.set(ElementState::READONLY, !writable);
    }
    state
}

fn is_style(attr: &super::Attribute) -> bool {
    attr.namespace == ns!() && attr.name == markup5ever::local_name!("style")
}

fn identifier(namespace: &Namespace, name: &LocalName) -> AttrIdentifier {
    AttrIdentifier {
        local_name: GenericAtomIdent(name.clone()),
        name: GenericAtomIdent(name.clone()),
        namespace: GenericAtomIdent(namespace.clone()),
        prefix: None,
    }
}

/// `sees_style` says that a rule depends on the `style` attribute.
fn snapshot(
    previous: &ElementSnapshot,
    new: &Element,
    sees_style: bool,
    quirks: QuirksMode,
) -> ServoElementSnapshot {
    let old = &previous.element;
    let mut result = ServoElementSnapshot::new();
    result.state = Some(element_state(old, previous.inherited_disabled));
    let old_style = (sees_style && old.inline != new.inline).then(|| style_text(old, quirks));
    if old.attrs != new.attrs || old_style.is_some() {
        result.attrs = Some(
            old.attrs
                .iter()
                .filter(|attr| old_style.is_none() || !is_style(attr))
                .map(|attr| {
                    let value = match &*attr.name {
                        "id" => SnapshotAttr::from_atomic(attr.scalar.clone()),
                        "class" | "part" | CUSTOM_STATES => {
                            SnapshotAttr::from_serialized_tokenlist(attr.scalar.clone())
                        }
                        _ => SnapshotAttr::String(attr.scalar.clone()),
                    };
                    (identifier(&attr.namespace, &attr.name), value)
                })
                .chain(old_style.iter().flatten().map(|text| {
                    (
                        identifier(&ns!(), &markup5ever::local_name!("style")),
                        SnapshotAttr::String(text.clone().into_owned()),
                    )
                }))
                .collect(),
        );
        if old_style.is_some_and(|old| old != style_text(new, quirks)) {
            result
                .changed_attrs
                .push(GenericAtomIdent(markup5ever::local_name!("style")));
            result.other_attributes_changed = true;
        }
        for attr in old.attrs.iter().chain(&new.attrs) {
            if old.attr(&attr.namespace, &attr.name) != new.attr(&attr.namespace, &attr.name)
                && !result
                    .changed_attrs
                    .contains(GenericAtomIdent::cast(&attr.name))
            {
                result
                    .changed_attrs
                    .push(GenericAtomIdent(attr.name.clone()));
                match &*attr.name {
                    "class" if attr.namespace == ns!() => result.class_changed = true,
                    "id" if attr.namespace == ns!() => result.id_changed = true,
                    _ => result.other_attributes_changed = true,
                }
            }
        }
    }
    result
}

/// Whether a selector after the `of` in an `:nth-child()` names something that
/// changed about an element.
fn changes_what_counts(
    data: &CascadeData,
    element: NodeRef<'_>,
    old: &ElementSnapshot,
    snapshot: &ServoElementSnapshot,
) -> bool {
    let old = &old.element;
    let new = element.0;
    let id = |element: &Element| {
        let id = element.attr(&ns!(), &markup5ever::local_name!("id"));
        id.is_some_and(|id| data.might_have_nth_of_id_dependency(&id.scalar.as_str().into()))
    };
    let state = snapshot.state.expect("captured element state") ^ element.state();
    let mut classes = classes(old).chain(new.selectors.classes.iter().cloned());
    let states = |element| custom_states(element).map(|state| GenericAtomIdent(state.into()));
    let mut states = states(old).chain(states(element.element()));
    let mut attrs = snapshot.changed_attrs.iter();
    snapshot.id_changed && (id(old) || id(element.element()))
        || snapshot.class_changed
            && classes.any(|class| data.might_have_nth_of_class_dependency(&class))
        || attrs.any(|name| {
            data.might_have_nth_of_attribute_dependency(name)
                || &*name.0 == CUSTOM_STATES
                    && states.any(|state| data.has_nth_of_custom_state_dependency(&state))
        })
        || data.has_nth_of_state_dependency(state)
}

fn invalidate_relative_selectors(
    element: NodeRef<'_>,
    old: &Element,
    stylist: &Stylist,
    snapshots: &SnapshotMap,
) {
    use style::invalidation::element::element_wrapper::Snapshots;
    use style::invalidation::element::relative_selector::RelativeSelectorInvalidator;

    let old_id = old
        .attr(&ns!(), &markup5ever::local_name!("id"))
        .map(|attr| style::Atom::from(attr.scalar.as_str()));
    let old_classes: Vec<_> = classes(old).collect();
    let snapshot = snapshots
        .get(&element)
        .expect("relative invalidation has a snapshot");
    let changed_state = snapshot.state.expect("captured element state") ^ element.state();
    let snapshots = Snapshots::new(snapshots);
    RelativeSelectorInvalidator {
        element,
        quirks_mode: stylist.quirks_mode(),
        snapshots: Some(&snapshots),
        invalidated: |element, _| element.mark_ancestors_and_siblings_dirty(None),
        sibling_traversal_map: Default::default(),
    }
    .invalidate_relative_selectors_for_this(
        stylist,
        |element, scope, data, quirks, collector| {
            let map = data.relative_selector_invalidation_map();
            if snapshot.id_changed {
                for id in old_id.as_ref().into_iter().chain(element.id()) {
                    if let Some(dependencies) = map.id_to_selector.get(id, quirks) {
                        for dependency in dependencies {
                            collector.add_dependency(dependency, *element, scope);
                        }
                    }
                }
            }
            if snapshot.class_changed {
                for class in old_classes.iter().chain(&element.0.selectors.classes) {
                    if let Some(dependencies) = map.class_to_selector.get(class, quirks) {
                        for dependency in dependencies {
                            collector.add_dependency(dependency, *element, scope);
                        }
                    }
                }
            }
            for attr in &snapshot.changed_attrs {
                if &*attr.0 == CUSTOM_STATES {
                    for state in custom_states(old).chain(custom_states(element.element())) {
                        let state = GenericAtomIdent(state.into());
                        for dependency in map
                            .custom_state_affecting_selectors
                            .get(&state)
                            .into_iter()
                            .flatten()
                        {
                            collector.add_dependency(dependency, *element, scope);
                        }
                    }
                }
                if let Some(dependencies) = map.other_attribute_affecting_selectors.get(attr) {
                    for dependency in dependencies {
                        collector.add_dependency(dependency, *element, scope);
                    }
                }
            }
            if !changed_state.is_empty() {
                map.state_affecting_selectors.lookup_with_additional(
                    *element,
                    quirks,
                    old_id.as_ref(),
                    &old_classes,
                    changed_state,
                    |dependency| {
                        if dependency.state.intersects(changed_state) {
                            collector.add_dependency(&dependency.dep, *element, scope);
                        }
                        true
                    },
                );
            }
        },
    );
}

/// The children of a host can be in several slots, or in none. The traversal
/// would come to those after a changed one before it, or never to that one, so
/// this tells beforehand what the change means for them.
fn invalidate_child_of_host(element: NodeRef<'_>, context: &SharedStyleContext<'_>) {
    let mut no_style = ElementData::default();
    let mut data = element.mutate_data();
    let data = data.as_deref_mut().unwrap_or(&mut no_style);
    let mut caches = selectors::matching::SelectorCaches::default();
    let result = data.invalidate_style_if_needed(element, context, None, &mut caches);
    if result.has_invalidated_siblings() {
        element.note_host();
    }
}

fn inline_style(
    element: &Element,
    lock: &SharedRwLock,
    url: &UrlExtraData,
    quirks: QuirksMode,
) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
    let block = declared_inline(element, url, quirks);
    (!block.declarations().is_empty()).then(|| Arc::new(lock.wrap(block)))
}

/// The `style` attribute as a selector sees it. The declarations that script
/// sets one by one do not write the attribute, so its text is made here.
fn style_text(element: &Element, quirks: QuirksMode) -> Option<Cow<'_, str>> {
    let attr = element.attr(&ns!(), &markup5ever::local_name!("style"));
    if element.inline.is_empty() {
        return attr.map(|attr| Cow::Borrowed(attr.scalar.as_str()));
    }
    // A URL goes into the text as it was written.
    static BASE: std::sync::LazyLock<UrlExtraData> = std::sync::LazyLock::new(|| {
        UrlExtraData::from(url::Url::parse("about:blank").expect("a valid URL"))
    });
    let mut text = String::new();
    let block = declared_inline(element, &BASE, quirks);
    let _ = block.to_css(&mut text);
    Some(Cow::Owned(text))
}

fn declared_inline(
    element: &Element,
    url: &UrlExtraData,
    quirks: QuirksMode,
) -> PropertyDeclarationBlock {
    let parse = |input| parse_style_attribute(input, url, None, quirks, CssRuleType::Style);
    let mut block = element
        .attr(&ns!(), &markup5ever::local_name!("style"))
        .map(|attr| parse(&attr.scalar))
        .unwrap_or_default();
    for declaration in &element.inline {
        let Ok(id) = PropertyId::parse_enabled_for_all_content(&declaration.name) else {
            continue;
        };
        let mut declarations = style::properties::SourcePropertyDeclaration::default();
        if !declaration.value.is_empty()
            && style::properties::parse_one_declaration_into(
                &mut declarations,
                id.clone(),
                &String::from_utf16_lossy(&declaration.value),
                style::stylesheets::Origin::Author,
                url,
                None,
                style_traits::ParsingMode::DEFAULT,
                quirks,
                CssRuleType::Style,
            )
            .is_err()
        {
            continue;
        }
        // CSSOM replaces the old declaration, including when the new priority is lower.
        if let Some(index) = block.first_declaration_to_remove(&id) {
            block.remove_property(&id, index);
        }
        if !declaration.value.is_empty() {
            let importance = if declaration.important {
                style::properties::Importance::Important
            } else {
                style::properties::Importance::Normal
            };
            block.extend(declarations.drain(), importance);
        }
    }
    block
}

impl PartialEq for NodeRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl Eq for NodeRef<'_> {}

impl Hash for NodeRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::ptr::hash(self.0, state);
    }
}

impl<'a> TDocument for NodeRef<'a> {
    type ConcreteNode = Self;

    fn as_node(&self) -> Self {
        *self
    }
    fn is_html_document(&self) -> bool {
        self.doc().is_html
    }
    fn quirks_mode(&self) -> QuirksMode {
        self.doc().quirks
    }
    fn shared_lock(&self) -> &SharedRwLock {
        self.doc().style_lock()
    }
}

impl NodeInfo for NodeRef<'_> {
    fn is_element(&self) -> bool {
        matches!(self.0.kind, NodeKind::Element(_))
    }
    fn is_text_node(&self) -> bool {
        matches!(self.0.kind, NodeKind::Text(_))
    }
}

impl<'a> TShadowRoot for NodeRef<'a> {
    type ConcreteNode = Self;

    fn as_node(&self) -> Self {
        *self
    }
    fn host(&self) -> Self {
        let host = self
            .doc()
            .shadow_host(self.0.id)
            .expect("a live shadow host");
        self.with(host)
    }
    fn style_data<'b>(&self) -> Option<&'b CascadeData>
    where
        Self: 'b,
    {
        self.doc().shadow_styles(self.0.id).map(|data| &**data)
    }
}

impl<'a> TNode for NodeRef<'a> {
    type ConcreteElement = Self;
    type ConcreteDocument = Self;
    type ConcreteShadowRoot = Self;

    fn parent_node(&self) -> Option<Self> {
        self.0.parent.map(|id| self.with(id))
    }
    fn first_child(&self) -> Option<Self> {
        self.0.children.first().map(|&id| self.with(id))
    }
    fn last_child(&self) -> Option<Self> {
        self.0.children.last().map(|&id| self.with(id))
    }
    fn prev_sibling(&self) -> Option<Self> {
        self.0.prev.map(|id| self.with(id))
    }
    fn next_sibling(&self) -> Option<Self> {
        self.0.next.map(|id| self.with(id))
    }
    fn owner_doc(&self) -> Self {
        self.with(self.doc().root)
    }

    fn is_in_document(&self) -> bool {
        self.doc().is_connected(self.0.id)
    }

    fn traversal_parent(&self) -> Option<Self> {
        self.with(self.doc().flat_parent(self.0.id)?).as_element()
    }
    fn opaque(&self) -> OpaqueNode {
        OpaqueNode(std::ptr::from_ref(self.0).addr())
    }
    fn debug_id(self) -> usize {
        self.0.id.raw() as usize
    }
    fn as_element(&self) -> Option<Self> {
        self.is_element().then_some(*self)
    }
    fn as_document(&self) -> Option<Self> {
        matches!(self.0.kind, NodeKind::Document).then_some(*self)
    }
    fn as_shadow_root(&self) -> Option<Self> {
        self.is_shadow_root().then_some(*self)
    }
}

impl SelectorElement for NodeRef<'_> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::from_ptr(NonNull::from(self.0).cast())
    }
    fn parent_element(&self) -> Option<Self> {
        self.parent_node()?.as_element()
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        self.parent_node().is_some_and(NodeRef::is_shadow_root)
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        Some(TElement::containing_shadow(self)?.host())
    }
    fn assigned_slot(&self) -> Option<Self> {
        Some(self.with(self.doc().assigned_slot(self.0.id)?))
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        std::iter::successors(self.prev_sibling(), TNode::prev_sibling).find(NodeInfo::is_element)
    }

    fn next_sibling_element(&self) -> Option<Self> {
        std::iter::successors(self.next_sibling(), TNode::next_sibling).find(NodeInfo::is_element)
    }

    fn first_element_child(&self) -> Option<Self> {
        self.dom_children().find(NodeInfo::is_element)
    }
    fn is_html_element_in_html_document(&self) -> bool {
        self.doc().is_html && self.is_html_element()
    }
    fn has_local_name(&self, name: &LocalName) -> bool {
        self.local_name() == name
    }
    fn has_namespace(&self, namespace: &Namespace) -> bool {
        self.namespace() == namespace
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.local_name() == other.local_name() && self.namespace() == other.namespace()
    }

    fn attr_matches(
        &self,
        namespace: &NamespaceConstraint<&GenericAtomIdent<markup5ever::NamespaceStaticSet>>,
        name: &GenericAtomIdent<markup5ever::LocalNameStaticSet>,
        operation: &AttrSelectorOperation<&AtomString>,
    ) -> bool {
        let element = self.element();
        element.attrs.iter().any(|attr| {
            let namespace_matches = match namespace {
                NamespaceConstraint::Any => true,
                NamespaceConstraint::Specific(ns) => attr.namespace == ns.0,
            };
            namespace_matches
                && attr.name == name.0
                && (element.inline.is_empty() || !is_style(attr))
                && operation.eval_str(&attr.scalar)
        }) || !element.inline.is_empty()
            && name.0 == markup5ever::local_name!("style")
            && match namespace {
                NamespaceConstraint::Any => true,
                NamespaceConstraint::Specific(namespace) => namespace.0 == ns!(),
            }
            && (matches!(operation, AttrSelectorOperation::Exists)
                || style_text(element, self.doc().quirks)
                    .is_some_and(|text| operation.eval_str(&text)))
    }

    fn match_non_ts_pseudo_class(
        &self,
        pseudo: &NonTSPseudoClass,
        _: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        match pseudo {
            NonTSPseudoClass::Lang(lang) => self.match_element_lang(None, lang),
            NonTSPseudoClass::Visited => false,
            NonTSPseudoClass::CustomState(state) => self.has_custom_state(&state.0),
            _ => self.state().intersects(pseudo.state_flag()),
        }
    }

    fn match_pseudo_element(&self, _: &PseudoElement, _: &mut MatchingContext<Self::Impl>) -> bool {
        false
    }

    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        let own = &self.0.selector_flags;
        own.set(own.get() | flags.for_self().bits());
        if flags.intersects(ANCHORS) {
            self.note_anchor();
        }
        if let Some(parent) = self.parent_node() {
            let parent = &parent.0.selector_flags;
            parent.set(parent.get() | flags.for_parent().bits());
        }
    }

    fn is_link(&self) -> bool {
        is_link(self.element())
    }
    fn is_html_slot_element(&self) -> bool {
        self.is_html_element() && self.local_name() == &markup5ever::local_name!("slot")
    }

    fn has_id(&self, id: &AtomIdent, case_sensitivity: CaseSensitivity) -> bool {
        self.id()
            .is_some_and(|own| case_sensitivity.eq_atom(own, id))
    }

    fn has_class(&self, class: &AtomIdent, case_sensitivity: CaseSensitivity) -> bool {
        self.0
            .selectors
            .classes
            .iter()
            .any(|own| case_sensitivity.eq_atom(own, class))
    }

    fn imported_part(&self, name: &AtomIdent) -> Option<AtomIdent> {
        self.exported_parts()
            .into_iter()
            .find(|(_, outer)| outer == &name.0)
            .map(|(inner, _)| GenericAtomIdent(inner))
    }
    fn is_part(&self, name: &AtomIdent) -> bool {
        part_names(self.element()).any(|part| part == name.0)
    }
    fn is_empty(&self) -> bool {
        self.dom_children().all(|child| match &child.0.kind {
            NodeKind::Text(text) => text.is_empty(),
            NodeKind::Element(_) => false,
            _ => true,
        })
    }
    fn is_root(&self) -> bool {
        self.parent_node()
            .is_some_and(|parent| parent.0.id == self.doc().root)
    }
    fn has_custom_state(&self, state: &AtomIdent) -> bool {
        custom_states(self.element()).any(|other| *state.0 == *other)
    }
    fn add_element_unique_hashes(&self, filter: &mut selectors::bloom::BloomFilter) -> bool {
        style::bloom::each_relevant_element_hash(*self, |hash| {
            filter.insert_hash(hash & selectors::bloom::BLOOM_HASH_MASK);
        });
        true
    }
}

impl<'a> TElement for NodeRef<'a> {
    type ConcreteNode = Self;
    type TraversalChildrenIterator = FlatChildren<'a>;

    fn as_node(&self) -> Self {
        *self
    }
    fn traversal_children(&self) -> LayoutIterator<Self::TraversalChildrenIterator> {
        let document = self.doc();
        let id = self.0.id;
        let narrowed = document.narrowed.borrow_mut().take_if(|(of, _)| *of == id);
        document.count_examined(match &narrowed {
            Some((_, children)) => children.len(),
            None => self.0.children.len(),
        });
        if narrowed.is_none() && document.shadow_root(id).is_none() && !document.is_slot(id) {
            return LayoutIterator(FlatChildren::Dom(self.dom_children()));
        }
        let children = match narrowed {
            Some((_, children)) => children.into(),
            None => document.flat_children(id),
        };
        LayoutIterator(FlatChildren::Listed(
            children
                .iter()
                .map(|&child| self.with(child))
                .collect::<Vec<_>>()
                .into_iter(),
        ))
    }
    fn inheritance_parent(&self) -> Option<Self> {
        TElement::traversal_parent(self)
    }

    fn is_html_element(&self) -> bool {
        self.has_namespace(&ns!(html))
    }
    fn is_mathml_element(&self) -> bool {
        self.has_namespace(&ns!(mathml))
    }
    fn is_svg_element(&self) -> bool {
        self.has_namespace(&ns!(svg))
    }
    fn style_attribute(&self) -> Option<ArcBorrow<'_, Locked<PropertyDeclarationBlock>>> {
        self.0.selectors.inline_style.as_ref().map(Arc::borrow_arc)
    }
    fn state(&self) -> ElementState {
        element_state(self.element(), self.doc().inherited_disabled(self.0.id))
    }
    fn has_part_attr(&self) -> bool {
        self.has_attr("part")
    }
    fn exports_any_part(&self) -> bool {
        self.has_attr("exportparts")
    }
    fn id(&self) -> Option<&style::Atom> {
        self.0.selectors.id.as_ref()
    }

    fn each_class<F: FnMut(&AtomIdent)>(&self, mut callback: F) {
        for class in &self.0.selectors.classes {
            callback(AtomIdent::cast(class));
        }
    }

    fn each_attr_name<F: FnMut(&style::LocalName)>(&self, mut callback: F) {
        let element = self.element();
        for attr in &element.attrs {
            callback(GenericAtomIdent::cast(&attr.name));
        }
        if !element.inline.is_empty() && !element.attrs.iter().any(is_style) {
            callback(GenericAtomIdent::cast(&markup5ever::local_name!("style")));
        }
    }

    fn each_custom_state<F: FnMut(&AtomIdent)>(&self, mut each: F) {
        custom_states(self.element()).for_each(|state| each(&GenericAtomIdent(state.into())));
    }

    fn each_part<F: FnMut(&AtomIdent)>(&self, mut callback: F) {
        for part in part_names(self.element()) {
            callback(AtomIdent::cast(&part));
        }
    }

    fn each_exported_part<F: FnMut(&AtomIdent)>(&self, name: &AtomIdent, mut callback: F) {
        for (inner, outer) in self.exported_parts() {
            if inner == name.0 {
                callback(AtomIdent::cast(&outer));
            }
        }
    }
    fn has_dirty_descendants(&self) -> bool {
        self.0.dirty_descendants.get()
    }
    fn has_snapshot(&self) -> bool {
        self.doc().snapshots.contains_key(&self.0.id)
    }
    fn handled_snapshot(&self) -> bool {
        self.0.handled_snapshot.get()
    }

    // SAFETY: The serial traversal has exclusive access to the snapshot flag.
    unsafe fn set_handled_snapshot(&self) {
        self.0.handled_snapshot.set(true);
    }

    // SAFETY: Stylo supplies exclusive traversal access to the element. The flag is a Cell.
    // No borrow of `dirty_children` is held where Stylo runs.
    unsafe fn set_dirty_descendants(&self) {
        self.0.dirty_descendants.set(true);
        // Stylo does not say which child it was.
        self.doc().dirty_children.borrow_mut().remove(&self.0.id);
    }

    // SAFETY: Stylo supplies exclusive traversal access to the element. The flag is a Cell.
    unsafe fn unset_dirty_descendants(&self) {
        self.0.dirty_descendants.set(false);
    }

    fn store_children_to_process(&self, _: isize) {
        unreachable!("preorder-only traversal")
    }
    fn did_process_child(&self) -> isize {
        unreachable!("preorder-only traversal")
    }

    // SAFETY: The sole traversal owns the element's style data and has no outstanding data borrow.
    unsafe fn ensure_data(&self) -> ElementDataMut<'_> {
        self.0.has_data.set(true);
        self.0.style.borrow_mut()
    }

    // SAFETY: Stylo clears data only when the element has no outstanding data borrows.
    unsafe fn clear_data(&self) {
        self.doc().containers.forget(self.0.id);
        self.0.clear_style();
    }

    fn has_data(&self) -> bool {
        self.0.has_data.get()
    }
    fn borrow_data(&self) -> Option<ElementDataRef<'_>> {
        self.has_data()
            .then(|| self.0.style.borrow())
            .filter(|data| data.has_styles())
    }
    fn mutate_data(&self) -> Option<ElementDataMut<'_>> {
        self.has_data().then(|| self.0.style.borrow_mut())
    }

    fn skip_item_display_fixup(&self) -> bool {
        false
    }
    fn may_have_animations(&self) -> bool {
        self.doc()
            .motion
            .owners
            .borrow()
            .contains_key(&TNode::opaque(self).0)
    }
    fn was_taken_out(&self) -> bool {
        let doc = self.doc();
        doc.is_taken_out(self.0.id, &doc.taken_out)
            || doc
                .containers
                .taken_out()
                .is_some_and(|nodes| doc.is_taken_out(self.0.id, nodes))
    }
    fn set_may_have_animations(&self) {
        self.doc()
            .motion
            .owners
            .borrow_mut()
            .insert(TNode::opaque(self).0, self.0.id);
    }
    fn has_animations(&self, context: &SharedStyleContext<'_>) -> bool {
        // Another element must not share the style that those of its `::before`
        // give it either.
        context.animations.knows(TNode::opaque(self))
    }
    fn has_css_animations(
        &self,
        context: &SharedStyleContext<'_>,
        pseudo: Option<PseudoElement>,
    ) -> bool {
        context
            .animations
            .has_active_animations(&AnimationSetKey::new(TNode::opaque(self), pseudo))
    }
    fn has_css_transitions(
        &self,
        context: &SharedStyleContext<'_>,
        pseudo: Option<PseudoElement>,
    ) -> bool {
        context
            .animations
            .has_active_transitions(&AnimationSetKey::new(TNode::opaque(self), pseudo))
    }
    fn animation_rule(
        &self,
        context: &SharedStyleContext<'_>,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        context.animations.get_animation_declarations(
            &AnimationSetKey::new_for_non_pseudo(TNode::opaque(self)),
            context.current_time_for_animations,
            &self.doc().style_lock,
        )
    }
    fn transition_rule(
        &self,
        context: &SharedStyleContext<'_>,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        context.animations.get_transition_declarations(
            &AnimationSetKey::new_for_non_pseudo(TNode::opaque(self)),
            context.current_time_for_animations,
            &self.doc().style_lock,
        )
    }
    fn slotted_nodes(&self) -> Cow<'_, [Self]> {
        let nodes = self.doc().assigned_nodes(self.0.id);
        nodes.iter().map(|&node| self.with(node)).collect()
    }
    fn shadow_root(&self) -> Option<Self> {
        Some(self.with(self.doc().shadow_root(self.0.id)?))
    }
    fn containing_shadow(&self) -> Option<Self> {
        Some(self.with(self.doc().containing_shadow_root(self.0.id)?))
    }

    fn get_attr(&self, name: &style::LocalName, namespace: &style::Namespace) -> Option<String> {
        self.element()
            .attr(&namespace.0, &name.0)
            .map(|attr| attr.scalar.clone())
    }

    fn lang_attr(&self) -> Option<AttrValue> {
        let element = self.element();
        element
            .attr(&ns!(xml), &markup5ever::local_name!("lang"))
            .or_else(|| element.attr(&ns!(), &markup5ever::local_name!("lang")))
            .map(|attr| AttrValue::from(attr.scalar.as_str()))
    }
    fn match_element_lang(&self, override_lang: Option<Option<AttrValue>>, lang: &Lang) -> bool {
        let language = override_lang.unwrap_or_else(|| {
            std::iter::successors(Some(*self), TNode::parent_element_or_host)
                .find_map(|node| node.lang_attr())
                .or_else(|| Some(self.doc().content_language.as_ref()?.0.clone()))
        });
        language.is_some_and(|value| {
            style::selector_parser::extended_filtering(value.as_ref(), lang.as_ref())
        })
    }

    fn is_html_document_body_element(&self) -> bool {
        self.is_html_element()
            && self.local_name() == &markup5ever::local_name!("body")
            && SelectorElement::parent_element(self).is_some_and(|parent| parent.is_root())
    }

    fn synthesize_presentational_hints_for_legacy_attributes<'h, V>(
        &self,
        _: VisitedHandlingMode,
        hints: &mut V,
    ) where
        V: Push<ApplicableDeclarationBlock<'h>>,
        Self: 'h,
    {
        let own = self
            .0
            .selectors
            .hints
            .as_ref()
            .and_then(|hints| hints.own.as_ref());
        let page = self.doc().content_language.as_ref();
        let page = page.filter(|_| self.is_root()).map(|(_, block)| block);
        for block in page.into_iter().chain(self.table_cell_hints()).chain(own) {
            hints.push(ApplicableDeclarationBlock::from_declarations(
                StyleSourceBorrow::from_declarations(Arc::borrow_arc(block)),
                CascadeLevel::new(CascadeOrigin::PresHints),
                LayerOrder::root(),
            ));
        }
    }

    /// The cells of a table share the block that it has for them.
    fn has_unique_presentational_hints(&self) -> bool {
        self.0.selectors.hints.is_some()
    }

    fn local_name(&self) -> &LocalName {
        &self.element().name
    }
    fn namespace(&self) -> &Namespace {
        &self.element().namespace
    }
    fn query_container_size(&self, display: &style::values::specified::Display) -> ContainerSize {
        // One that was just hidden still has the size it had. Its own
        // pseudo-elements ask for that.
        if display.is_none() || display.is_contents() {
            return ContainerSize::default();
        }
        let sizes = self.doc().containers.sizes.borrow();
        sizes.get(&self.0.id).copied().unwrap_or_default()
    }

    /// Controls read the styles of what is in them, whatever their size.
    fn postpones_children(&self, css: &ComputedValues) -> bool {
        let containers = &self.doc().containers;
        let postpones = containers.measured
            && is_container(css)
            && !containers.sizes.borrow().contains_key(&self.0.id)
            && self.is_html_element()
            && !matches!(&**self.local_name(), "select" | "input" | "textarea");
        if postpones {
            containers.postponed.borrow_mut().insert(self.0.id);
        }
        postpones
    }

    fn keyframes_changed(&self) -> bool {
        self.doc()
            .containers
            .reanimated
            .borrow()
            .contains(&self.0.id)
    }

    fn note_missing_keyframes(&self) {
        self.doc().motion.missing.borrow_mut().insert(self.0.id);
    }

    fn drops_ended_transitions(&self) -> bool {
        self.doc().motion.dropping.contains(&self.0.id)
    }

    fn before_change_styles(&self) -> Option<ElementStyles> {
        self.doc().containers.before_change(self.0.id)
    }

    fn has_selector_flags(&self, flags: ElementSelectorFlags) -> bool {
        self.0.selector_flags.get() & flags.bits() == flags.bits()
    }

    /// `selectors` marks the elements a `:has()` search passes, but not where
    /// its filter rejects the search first. The flags of the anchors
    /// themselves are always set, so this goes by those.
    fn relative_selector_search_direction(&self) -> ElementSelectorFlags {
        if self
            .parent_node()
            .is_some_and(|parent| parent.0.selector_flags.get() & HOLDS_ANCHOR != 0)
        {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING
        } else {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR
        }
    }
}

struct NoPaintWorklets;

impl RegisteredSpeculativePainters for NoPaintWorklets {
    fn get(&self, _: &style::Atom) -> Option<&dyn RegisteredSpeculativePainter> {
        None
    }
}

struct RecalcStyle<'a>(
    SharedStyleContext<'a>,
    &'a AtomicUsize,
    Option<&'a std::sync::Mutex<Vec<NodeId>>>,
    &'a std::sync::Mutex<Vec<Restyled>>,
    Compared,
    /// Whether an element can have another style for the selection, or has one
    /// for the caret.
    &'a AtomicBool,
    /// Whether some text of the document is selected.
    bool,
    /// The elements with a new style that changes nothing about their boxes.
    &'a std::sync::Mutex<Vec<NodeId>>,
    /// The values with variables that were parsed so far.
    &'a AtomicUsize,
    /// The initial values of what most elements set nothing of.
    &'a style::properties::style_structs::UI,
);

/// An element that a traversal gave another style.
struct Restyled {
    id: NodeId,
    /// Whether it has or had lines on its text.
    decorated: bool,
    /// Whether it had `display: none`.
    hidden: bool,
    /// Whether another size or place is set.
    placed: bool,
    /// Whether it left the flow or came back to it.
    lifted: bool,
    /// Whether the new style only paints its boxes in another way.
    repainted: bool,
    /// Whether it does but for styles that layout asks for.
    alike_but_parts: bool,
}

/// The styles compared in one traversal, by their addresses. Elements that
/// share a style mostly share the new one too.
#[derive(Default)]
struct Compared {
    styles: std::sync::Mutex<FxHashMap<[usize; 2], ComparedPair>>,
    /// The new style in place of which each old one was kept, or `None` where
    /// elements that kept the same one had different new ones.
    kept: std::sync::Mutex<FxHashMap<usize, Option<usize>>>,
}

/// A comparison with its two styles, so that no others get their addresses.
type ComparedPair = (Comparison, [Arc<ComputedValues>; 2]);

/// How two styles differ.
#[derive(Clone, Copy)]
struct Comparison {
    difference: Difference,
    /// Whether the color of the caret is the same.
    same_caret: bool,
    /// As in `Restyled`.
    decorated: bool,
    placed: bool,
    lifted: bool,
}

/// What another style changes about the boxes made from it, the least first.
/// None of them counts the color of the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Difference {
    None,
    /// Only custom properties, or rules that come to the same. What takes a
    /// value from one differs itself.
    Unseen,
    /// The cursor, whether the pointer or a selection finds the element, a
    /// gradient, the place of a mask, or the color of the text, its lines, the
    /// background, the borders or the outline, which no size or place depends on.
    Paint,
    Boxes,
}

impl Difference {
    fn between(a: &ComputedValues, b: &ComputedValues) -> Self {
        if same_values(a, b, &[]) {
            return Self::None;
        }
        const APART: &[&str] = &[
            "rules",
            "flags",
            "custom_properties",
            "inherited_text",
            "inherited_ui",
            "visited_style",
            "background",
            "border",
            "outline",
            "svg",
            "text",
        ];
        // Inline boxes and parts of tables have a box only if they show something.
        let clear = |css: &ComputedValues| {
            let color = &css.get_background().background_color;
            color.resolve_to_absolute(css.get_color()).alpha == 0.0
        };
        use style::values::specified::box_::{DisplayInside, DisplayOutside};
        let display = a.get_box().display;
        let always_has_box = match display.outside() {
            DisplayOutside::Block => true,
            DisplayOutside::Inline => display.inside() != DisplayInside::Flow,
            _ => display.inside() == DisplayInside::TableCell,
        };
        // The other flags tell the cascade where values come from.
        let lines = |css: &ComputedValues| {
            let lines = ComputedValueFlags::HAS_TEXT_DECORATION_LINES;
            css.flags.contains(lines)
        };
        let visited = match (a.visited_style(), b.visited_style()) {
            (Some(a), Some(b)) => Self::between(a, b),
            (None, None) => Self::None,
            _ => Self::Boxes,
        };
        if !same_values(a, b, APART)
            || !always_has_box && clear(a) != clear(b)
            || lines(a) != lines(b)
            || visited == Self::Boxes
        {
            return Self::Boxes;
        }
        let Some(same_colors) = compare_colors(a, b) else {
            return Self::Boxes;
        };
        let (text, ui) = (a.get_inherited_text(), a.get_inherited_ui());
        let (new_text, new_ui) = (b.get_inherited_text(), b.get_inherited_ui());
        let ui = InheritedUI {
            // Only colors depend on it, which are resolved in the style.
            color_scheme: new_ui.color_scheme.clone(),
            ..ui.clone()
        };
        let same_mask = same(a.get_svg(), b.get_svg());
        if !same_mask && !masks_alike(a, b) {
            return Self::Boxes;
        }
        if same_colors && same_mask && same(text, new_text) && same_but_caret(&ui, new_ui) {
            return visited.max(Self::Unseen);
        }
        let text = InheritedText {
            color: new_text.color,
            ..text.clone()
        };
        let ui = InheritedUI {
            cursor: new_ui.cursor.clone(),
            pointer_events: new_ui.pointer_events,
            _moz_inert: new_ui._moz_inert,
            ..ui
        };
        if text == *new_text && same_but_caret(&ui, new_ui) {
            Self::Paint
        } else {
            Self::Boxes
        }
    }
}

/// Whether two styles have the same colors for the background, the gradients in
/// it, the borders, the outline and the lines on the text. There is none if more
/// than those differs.
fn compare_colors(a: &ComputedValues, b: &ComputedValues) -> Option<bool> {
    let new = (
        b.get_background(),
        b.get_border(),
        b.get_outline(),
        b.get_text(),
    );
    if same(a.get_background(), new.0)
        && same(a.get_border(), new.1)
        && same(a.get_outline(), new.2)
        && same(a.get_text(), new.3)
    {
        return Some(true);
    }
    // One gradient takes the place of another.
    let (images, new_images) = (
        &a.get_background().background_image.0,
        &new.0.background_image.0,
    );
    if images.len() != new_images.len()
        || !images.iter().zip(new_images.iter()).all(one_for_another)
    {
        return None;
    }
    let background = Background {
        background_color: new.0.background_color.clone(),
        background_image: new.0.background_image.clone(),
        ..a.get_background().clone()
    };
    let border = Border {
        border_top_color: new.1.border_top_color.clone(),
        border_right_color: new.1.border_right_color.clone(),
        border_bottom_color: new.1.border_bottom_color.clone(),
        border_left_color: new.1.border_left_color.clone(),
        ..a.get_border().clone()
    };
    let outline = Outline {
        outline_color: new.2.outline_color.clone(),
        ..a.get_outline().clone()
    };
    let text = Text {
        text_decoration_color: new.3.text_decoration_color.clone(),
        ..a.get_text().clone()
    };
    ((&background, &border, &outline, &text) == new).then_some(false)
}

/// Whether two styles that differ in the properties of SVG do so only in how
/// their masks draw the same images, or gradients in place of others.
fn masks_alike(a: &ComputedValues, b: &ComputedValues) -> bool {
    let (old, new) = (a.get_svg(), b.get_svg());
    let (images, new_images) = (&old.mask_image.0, &new.mask_image.0);
    let mask = SVG {
        mask_image: new.mask_image.clone(),
        mask_mode: new.mask_mode.clone(),
        mask_position_x: new.mask_position_x.clone(),
        mask_position_y: new.mask_position_y.clone(),
        mask_size: new.mask_size.clone(),
        mask_repeat: new.mask_repeat.clone(),
        mask_origin: new.mask_origin.clone(),
        mask_clip: new.mask_clip.clone(),
        mask_composite: new.mask_composite.clone(),
        ..old.clone()
    };
    images.len() == new_images.len()
        && images.iter().zip(new_images.iter()).all(one_for_another)
        && mask == *new
}

/// Whether two images are the same, or both gradients.
fn one_for_another((a, b): (&Image, &Image)) -> bool {
    matches!((a, b), (Image::Gradient(_), Image::Gradient(_))) || a == b
}

impl Comparison {
    fn between(a: &ComputedValues, b: &ComputedValues) -> Self {
        let difference = Difference::between(a, b);
        // No size or place is new without another box.
        let boxes = difference == Difference::Boxes;
        let lifted = |css: &ComputedValues| css.get_box().position.is_absolutely_positioned();
        Self {
            difference,
            same_caret: a.get_caret_color() == b.get_caret_color(),
            decorated: is_decorated(a) || is_decorated(b),
            placed: boxes && !has_same_place(a, b),
            lifted: boxes && lifted(a) != lifted(b),
        }
    }

    fn of_same(css: &ComputedValues) -> Self {
        Self {
            difference: Difference::None,
            same_caret: true,
            decorated: is_decorated(css),
            placed: false,
            lifted: false,
        }
    }
}

/// Whether there are lines on the text in an element with this style.
fn is_decorated(css: &ComputedValues) -> bool {
    let lines = ComputedValueFlags::HAS_TEXT_DECORATION_LINES;
    css.flags.contains(lines)
}

impl Compared {
    fn compare(&self, a: &Arc<ComputedValues>, b: &Arc<ComputedValues>) -> Comparison {
        if Arc::ptr_eq(a, b) {
            return Comparison::of_same(a);
        }
        self.styles
            .lock()
            .unwrap()
            .entry([a, b].map(|css| (&raw const **css).addr()))
            .or_insert_with(|| (Comparison::between(a, b), [a.clone(), b.clone()]))
            .0
    }

    /// Notes that an element keeps `old`, and returns whether the elements that
    /// keep it all had the same new style. Two with the same new style match
    /// the same selectors, as do the elements around them, or Stylo has noted
    /// that only their rules are the same.
    fn keep(&self, old: &Arc<ComputedValues>, new: &Arc<ComputedValues>) -> bool {
        let [old, new] = [old, new].map(|css| (&raw const **css).addr());
        let mut kept = self.kept.lock().unwrap();
        let first = kept.entry(old).or_insert(Some(new));
        // One that shares the style of an element that kept it has the old one.
        if *first != Some(new) && old != new {
            *first = None;
        }
        first.is_some()
    }
}

/// Makes `same_values` from a comparison for each part of a style, and lists
/// the names of the parts.
macro_rules! parts_of_a_style {
    ($($part:ident: |$a:ident, $b:ident| $same:expr,)*) => {
        /// Whether two styles hold the same values from the same rules, but for
        /// the color of the caret and the parts named in `apart`. A style that
        /// is only cascaded again shares most of them with the old one.
        fn same_values(a: &ComputedValues, b: &ComputedValues, apart: &[&str]) -> bool {
            true $(&& (apart.contains(&stringify!($part)) || {
                let ($a, $b) = (a, b);
                $same
            }))*
        }

        #[cfg(test)]
        const COMPARED: &[&str] = &[$(stringify!($part)),*];
    };
}

fn same<T: PartialEq>(a: &T, b: &T) -> bool {
    std::ptr::eq(a, b) || a == b
}

/// Whether the boxes made from one style can take the other in place of it.
/// They may have to be painted again.
pub fn makes_same_boxes(a: &Arc<ComputedValues>, b: &Arc<ComputedValues>) -> bool {
    Arc::ptr_eq(a, b) || Difference::between(a, b) <= Difference::Paint
}

/// Whether two styles set the same size and place, as far as scroll anchoring
/// goes by them.
fn has_same_place(a: &ComputedValues, b: &ComputedValues) -> bool {
    let place = |css: &ComputedValues| {
        let css = css.get_position();
        (
            [&css.top, &css.right, &css.bottom, &css.left].map(Clone::clone),
            [&css.width, &css.height, &css.min_width, &css.min_height].map(Clone::clone),
            [&css.max_width, &css.max_height].map(Clone::clone),
        )
    };
    let margins = |css: &ComputedValues| {
        let css = css.get_margin();
        let margins = [&css.margin_top, &css.margin_right, &css.margin_bottom];
        (margins.map(Clone::clone), css.margin_left.clone())
    };
    let [a_box, b_box] = [a.get_box(), b.get_box()];
    a_box.position == b_box.position
        && a_box.transform == b_box.transform
        && same(a.get_padding(), b.get_padding())
        && (std::ptr::eq(a.get_position(), b.get_position()) || place(a) == place(b))
        && (std::ptr::eq(a.get_margin(), b.get_margin()) || margins(a) == margins(b))
}

/// `compare_styles` compares the color of the caret on its own.
fn same_but_caret(a: &InheritedUI, b: &InheritedUI) -> bool {
    same(a, b)
        || InheritedUI {
            caret_color: b.caret_color.clone(),
            ..a.clone()
        } == *b
}

parts_of_a_style! {
    rules: |a, b| a.rules == b.rules,
    // What a change further up most often reaches comes first.
    inherited_text: |a, b| same(a.get_inherited_text(), b.get_inherited_text()),
    flags: |a, b| a.flags == b.flags,
    writing_mode: |a, b| a.writing_mode == b.writing_mode,
    effective_zoom: |a, b| a.effective_zoom == b.effective_zoom,
    attribute_references: |a, b| a.attribute_references == b.attribute_references,
    custom_properties: |a, b| same(a.custom_properties(), b.custom_properties()),
    visited_style: |a, b| match (a.visited_style(), b.visited_style()) {
        (Some(a), Some(b)) => same_values(a, b, &[]),
        (a, b) => a.is_none() && b.is_none(),
    },
    background: |a, b| same(a.get_background(), b.get_background()),
    border: |a, b| same(a.get_border(), b.get_border()),
    box_: |a, b| same(a.get_box(), b.get_box()),
    column: |a, b| same(a.get_column(), b.get_column()),
    counters: |a, b| same(a.get_counters(), b.get_counters()),
    effects: |a, b| same(a.get_effects(), b.get_effects()),
    font: |a, b| same(a.get_font(), b.get_font()),
    inherited_box: |a, b| same(a.get_inherited_box(), b.get_inherited_box()),
    inherited_svg: |a, b| same(a.get_inherited_svg(), b.get_inherited_svg()),
    inherited_table: |a, b| same(a.get_inherited_table(), b.get_inherited_table()),
    inherited_ui: |a, b| same_but_caret(a.get_inherited_ui(), b.get_inherited_ui()),
    list: |a, b| same(a.get_list(), b.get_list()),
    margin: |a, b| same(a.get_margin(), b.get_margin()),
    outline: |a, b| same(a.get_outline(), b.get_outline()),
    padding: |a, b| same(a.get_padding(), b.get_padding()),
    position: |a, b| same(a.get_position(), b.get_position()),
    svg: |a, b| same(a.get_svg(), b.get_svg()),
    table: |a, b| same(a.get_table(), b.get_table()),
    text: |a, b| same(a.get_text(), b.get_text()),
    ui: |a, b| same(a.get_ui(), b.get_ui()),
}

fn is_hidden(styles: &style::data::ElementStyles) -> bool {
    let primary = styles.get_primary();
    primary.is_some_and(|css| css.get_display().is_none())
}

/// How two style sets differ, so that a traversal that changed nothing leaves
/// an element's boxes alone.
fn compare_styles(
    compared: &Compared,
    a: &style::data::ElementStyles,
    b: &style::data::ElementStyles,
) -> Comparison {
    let mut all = match (&a.primary, &b.primary) {
        (Some(a), Some(b)) => compared.compare(a, b),
        (a, b) => Comparison {
            difference: Difference::Boxes,
            same_caret: true,
            decorated: a.iter().chain(b).any(|css| is_decorated(css)),
            placed: false,
            lifted: false,
        },
    };
    for (a, b) in a.pseudos.as_array().iter().zip(b.pseudos.as_array()) {
        match (a, b) {
            (Some(a), Some(b)) => {
                let pseudo = compared.compare(a, b);
                all.difference = all.difference.max(pseudo.difference);
                all.same_caret &= pseudo.same_caret;
            }
            (None, None) => {}
            _ => all.difference = Difference::Boxes,
        }
    }
    all
}

impl<'doc> DomTraversal<NodeRef<'doc>> for RecalcStyle<'_> {
    fn process_preorder<F: FnMut(NodeRef<'doc>)>(
        &self,
        context: &mut StyleContext<NodeRef<'doc>>,
        node: NodeRef<'doc>,
        note_child: F,
    ) {
        if let Some(element) = node.as_element() {
            // SAFETY: traverse_dom runs without a worker pool and this callback owns the
            // current element's style data for the duration of recalc_style_at.
            let mut data = unsafe { element.ensure_data() };
            self.1.fetch_add(1, Ordering::Relaxed);
            if let Some(ids) = self.2 {
                ids.lock().unwrap().push(element.0.id);
            }
            let before = data.styles.clone();
            let animated = data.flags.contains(ElementDataFlags::HAS_ANIMATION_RULES);
            let document = element.doc();
            let id = element.0.id;
            let mut lists = document.dirty_children.borrow_mut();
            // It mostly is empty where a whole subtree is styled again.
            let list = (!lists.is_empty()).then(|| lists.remove(&id)).flatten();
            drop(lists);
            // Without a hint of its own, the element passes none on, and only
            // the children marked dirty need a visit.
            *document.narrowed.borrow_mut() = list
                .filter(|_| data.has_styles() && data.hint.is_empty())
                .filter(|_| document.shadow_root(id).is_none() && !document.is_slot(id))
                .map(|mut children| {
                    children.sort_unstable();
                    children.dedup();
                    (id, document.with_siblings_in_order(&children))
                });
            let containers = &document.containers;
            if containers.update.is_some()
                && data.restyle_kind(&self.0).is_some()
                && element.is_in_container()
                && containers.start_again(id, TNode::opaque(&element).0, &before, &document.motion)
                && element.may_have_animations()
            {
                // The rules that matched can hold a transition that is undone.
                data.hint.insert(RestyleHint::RESTYLE_SELF);
            }
            let matched = matches!(
                data.restyle_kind(&self.0),
                Some(RestyleKind::MatchAndCascade)
            );
            recalc_style_at(self, context, element, &mut data, note_child);
            if containers.measured {
                let css = data.styles.primary();
                let lazy = || document.reads_lazy_pseudos(id, css);
                containers.note(id, &before, &data.styles, lazy);
                containers.end_again();
            }
            let old = before.get_primary().map_or(self.9, |css| css.get_ui());
            let new = data.styles.get_primary().map_or(self.9, |css| css.get_ui());
            if !std::ptr::eq(old, new) {
                document.motion.timelines.note_names(id, old, new);
            }
            let is_hidden = |styles: &ElementStyles| {
                let css = styles.get_primary();
                css.is_some_and(|css| css.get_display().is_none())
            };
            if is_hidden(&before) != is_hidden(&data.styles) {
                document.motion.timelines.note_shown(id);
            }
            let parsed = context.thread_local.rule_cache.substitutions.parsed();
            self.8.store(parsed, Ordering::Relaxed);
            // The changes noted below say what to lay out. Stylo would visit an
            // element with damage in every later traversal.
            data.damage = style::selector_parser::RestyleDamage::empty();
            document.narrowed.take();
            let reads_lazy_pseudos = data
                .styles
                .get_primary()
                .is_some_and(|css| document.reads_lazy_pseudos(id, css));
            let lazy_rules_changed = matched && reads_lazy_pseudos;
            let Comparison {
                difference,
                same_caret,
                decorated,
                placed,
                lifted,
            } = compare_styles(&self.4, &before, &data.styles);
            let same = difference == Difference::None;
            // Other rules can match `::selection` now, and nothing holds its
            // style to compare.
            let selection_changed = matched && self.6;
            if !lazy_rules_changed && same && same_caret {
                // Stylo cascades every child again when any value of the
                // parent changes. The old style shows that nothing came of it.
                // It also tells Stylo that the children of two elements can
                // share styles, which is not so where the new ones differed.
                if let (Some(old), Some(new)) = (before.get_primary(), data.styles.get_primary())
                    && !self.4.keep(old, new)
                {
                    data.set_traversed_without_styling();
                }
                data.styles = before;
                data.flags
                    .set(ElementDataFlags::HAS_ANIMATION_RULES, animated);
                self.5.fetch_or(selection_changed, Ordering::Relaxed);
            } else if !reads_lazy_pseudos && same {
                // No box is made from these. What is painted over the boxes
                // takes them from the document, other than in a field.
                self.5.store(true, Ordering::Relaxed);
            } else if !reads_lazy_pseudos && difference == Difference::Unseen {
                // Rules for what is painted over the boxes can use them.
                self.5.store(true, Ordering::Relaxed);
                self.7.lock().unwrap().push(id);
            } else {
                self.3.lock().unwrap().push(Restyled {
                    id,
                    decorated,
                    hidden: is_hidden(&before),
                    placed,
                    lifted,
                    repainted: !reads_lazy_pseudos && difference == Difference::Paint,
                    alike_but_parts: reads_lazy_pseudos && difference <= Difference::Paint,
                });
            }
            element.0.dirty_descendants.set(false);
        }
    }

    fn needs_postorder_traversal() -> bool {
        false
    }
    fn process_postorder(&self, _: &mut StyleContext<NodeRef<'doc>>, _: NodeRef<'doc>) {
        unreachable!("preorder-only traversal");
    }
    fn shared_context(&self) -> &SharedStyleContext<'_> {
        &self.0
    }
}

/// A cheap test every match must pass, taken from the rightmost compound of
/// each selector, so a query skips full matching for most elements.
/// It errs toward admitting: names are compared in both cases, and ids and
/// classes are left out in quirks mode, where they match case-insensitively.
struct QueryFilter(Option<Vec<Need>>);

/// The number of elements a query walks before it asks the index of holders.
const SMALL_SCOPE: usize = 64;

/// How many elements a query walks in the time it takes to look up one holder.
/// It measured 3 to 6 for holders 4 to 23 levels deep, and is set higher
/// because the size it is held against also counts text nodes.
const HOLDER_COST: usize = 8;

/// The part of the document a query walks before it fills the index, which
/// goes through all of it. A small scope is done before that.
const FILL_AFTER: usize = 4;

enum Need {
    Id(style::Atom),
    Attribute(LocalName, LocalName),
    Class(style::Atom),
    Name(LocalName, LocalName),
}

impl QueryFilter {
    fn new(selectors: &selectors::SelectorList<SelectorImpl>, quirks: QuirksMode) -> Self {
        use selectors::parser::Component;
        let exact = quirks == QuirksMode::NoQuirks;
        let need = |selector: &selectors::parser::Selector<SelectorImpl>| {
            let mut best = None;
            for component in selector.iter() {
                let need = match component {
                    Component::ID(id) if exact => Need::Id(id.0.clone()),
                    Component::AttributeInNoNamespaceExists {
                        local_name,
                        local_name_lower,
                    } => Need::Attribute(local_name.0.clone(), local_name_lower.0.clone()),
                    Component::AttributeInNoNamespace { local_name, .. } => {
                        Need::Attribute(local_name.0.clone(), local_name.0.to_ascii_lowercase())
                    }
                    Component::AttributeOther(attribute) => Need::Attribute(
                        attribute.local_name.0.clone(),
                        attribute.local_name_lower.0.clone(),
                    ),
                    Component::Class(class) if exact => Need::Class(class.0.clone()),
                    Component::LocalName(name) => {
                        Need::Name(name.name.0.clone(), name.lower_name.0.clone())
                    }
                    _ => continue,
                };
                // What script declares is no attribute of the node.
                if matches!(&need, Need::Attribute(_, name) if *name == markup5ever::local_name!("style"))
                {
                    continue;
                }
                if best
                    .as_ref()
                    .is_none_or(|best| need.rank() < Need::rank(best))
                {
                    best = Some(need);
                }
            }
            best
        };
        Self(selectors.slice().iter().map(need).collect())
    }

    /// What the index of holders can look up so that no match is missed, when
    /// every selector needs an attribute or a class.
    fn keys(&self) -> Option<Vec<Key>> {
        let mut keys = Vec::new();
        for need in self.0.as_ref()? {
            let key = match need {
                Need::Attribute(_, lower) => Key::Attribute(lower.clone()),
                Need::Class(class) => Key::Class(class.clone()),
                Need::Id(_) | Need::Name(..) => return None,
            };
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        Some(keys)
    }

    fn admits(&self, node: &Node) -> bool {
        let Some(needs) = &self.0 else {
            return true;
        };
        let Some(element) = node.element() else {
            return false;
        };
        needs.iter().any(|need| match need {
            Need::Id(id) => node.selectors.id.as_ref() == Some(id),
            Need::Attribute(name, lower) => element
                .attrs
                .iter()
                .any(|attr| attr.name == *name || attr.name == *lower),
            Need::Class(class) => node.selectors.classes.contains(class),
            Need::Name(name, lower) => element.name == *name || element.name == *lower,
        })
    }
}

impl Need {
    /// Rarer facts reject more elements.
    fn rank(&self) -> u8 {
        match self {
            Need::Id(_) => 0,
            Need::Attribute(..) => 1,
            Need::Class(_) => 2,
            Need::Name(..) => 3,
        }
    }
}

impl Document {
    pub fn keyframes(
        &self,
        stylist: &Stylist,
        id: NodeId,
        name: &style::Atom,
    ) -> Option<style::stylesheets::keyframes_rule::KeyframesAnimation> {
        let _tree = TraversalTree::new(self);
        let element = NodeRef(self.node(id)?).as_element()?;
        stylist.lookup_keyframes(name, element).cloned()
    }

    /// Recompute the entire document, for a new device or stylesheet set.
    pub fn cascade(&mut self, stylist: &mut Stylist, url: &UrlExtraData) {
        self.update_styles(stylist, url, true);
    }

    /// Has the next restyle look at the elements whose styles use units of the
    /// viewport, and at those with pseudo-elements that can use them without the
    /// styles of the element showing it.
    pub fn restyle_viewport_units(&mut self) {
        let _tree = TraversalTree::new(self);
        for slot in self.slots.values() {
            let super::Slot::Live(node) = slot else {
                continue;
            };
            let uses_them = node.has_data.get() && {
                let data = node.style.borrow();
                data.styles.get_primary().is_some_and(|css| {
                    data.styles.viewport_unit_usage() != ViewportUnitUsage::None
                        || self.reads_lazy_pseudos(node.id, css)
                })
            };
            if uses_them {
                node.style
                    .borrow_mut()
                    .hint
                    .insert(RestyleHint::RESTYLE_SELF);
                NodeRef(node).mark_ancestors_dirty();
            }
        }
    }

    pub fn restyle(&mut self, stylist: &mut Stylist, url: &UrlExtraData) {
        self.update_styles(stylist, url, false);
    }

    fn update_styles(&mut self, stylist: &mut Stylist, url: &UrlExtraData, reset: bool) {
        self.traverse_styles(stylist, url, reset);
        if self.leave_top_layer() | self.drop_ended_transitions() {
            self.traverse_styles(stylist, url, false);
            self.motion.dropping.clear();
        }
    }

    /// The last style of an element with a transition still has the value that this
    /// ended with. Marks those that have to be styled again without it.
    fn drop_ended_transitions(&mut self) -> bool {
        let ended = std::mem::take(&mut self.motion.ended);
        for &id in &ended {
            self.containers.go_on(id);
            if let Some(node) = self.node(id).filter(|node| node.has_data.get()) {
                let hint = RestyleHint::RESTYLE_SELF;
                node.style.borrow_mut().hint.insert(hint);
                let _tree = TraversalTree::new(self);
                NodeRef(node).mark_ancestors_dirty();
            }
        }
        self.motion.dropping.extend(&ended);
        !ended.is_empty()
    }

    /// Takes the closed elements whose computed `overlay` is `none` out of the
    /// top layer. Returns whether some have to be styled again without it, which
    /// has to be done at once, before a batch moves them.
    fn leave_top_layer(&mut self) -> bool {
        let leaving = std::mem::take(&mut self.leaving_top_layer);
        let mut styled = false;
        for id in leaving {
            let Some(node) = self.node(id) else {
                continue;
            };
            if !node
                .element()
                .is_some_and(|element| element.leaves_top_layer)
            {
                continue;
            }
            if node.has_data.get() {
                let stays = node.style.borrow().styles.get_primary().is_some_and(|css| {
                    !css.get_display().is_none()
                        && css.get_box().overlay == style::values::computed::TopLayer::Auto
                });
                if stays {
                    self.leaving_top_layer.push(id);
                    continue;
                }
                let hint = RestyleHint::RESTYLE_SELF;
                node.style.borrow_mut().hint.insert(hint);
                let _tree = TraversalTree::new(self);
                NodeRef(node).mark_ancestors_dirty();
                styled = true;
            }
            if let Some(super::Slot::Live(node)) = self.slots.get_mut(&id.slot())
                && let NodeKind::Element(element) = &mut node.dom.kind
            {
                let element = std::rc::Rc::make_mut(element);
                element.top_layer = None;
                element.leaves_top_layer = false;
            }
        }
        styled
    }

    fn traverse_styles(&mut self, stylist: &mut Stylist, url: &UrlExtraData, reset: bool) {
        let measure = std::env::var_os("VELLIUM_ENGINE_TIMINGS").is_some_and(|v| v == "1");
        let timer = || measure.then(std::time::Instant::now);
        let start = timer();
        self.queried.get_mut().clear();
        self.marker_styles.get_mut().clear();
        self.cancel_taken_out();
        let animation_targets = self.advance_animations(false);
        self.note_earlier_events();
        let lock = self.style_lock.clone();
        let quirks = self.quirks;
        let structural_edits = std::mem::take(&mut self.structural_edits);
        let relocated = std::mem::take(&mut self.relocated);
        if !relocated.is_empty() {
            self.motion.timelines.note_moves();
        }
        self.selector_pending.take(&mut self.slots, |_| {});
        let slots = &mut self.slots;
        let mut page_language = None;
        self.selector_dirty.take(slots, |node| {
            let language = node.dom.element().and_then(super::hints::content_language);
            if let Some(language) = language.filter(|_| node.dom.parent.is_some()) {
                page_language = Some(language.to_owned());
            }
            // A reset does it for all.
            if !reset {
                refresh_selector_data(node, &lock, url, quirks);
            }
        });
        if reset {
            self.snapshots.clear();
            for node in self.live_nodes_mut() {
                if node.has_data.get() {
                    node.style
                        .borrow_mut()
                        .hint
                        .insert(RestyleHint::restyle_subtree());
                    node.dirty_descendants.set(true);
                }
                node.selector_flags.set(0);
                refresh_selector_data(node, &lock, url, quirks);
            }
        }

        // As in Chromium, it stays when the element goes.
        let old = self.content_language.as_ref().map(|(old, _)| &***old);
        let page_language = page_language.filter(|language| old != Some(language.as_str()));
        let has_new_language = page_language.is_some();
        if let Some(language) = page_language {
            let hint = super::hints::language(&language, &lock, url);
            self.content_language = Some((language.as_str().into(), hint));
        }

        self.examined_elements.set(0);
        let after_prepare = timer();
        let visited = AtomicUsize::new(0);
        let restyled = self
            .accessibility
            .as_ref()
            .map(|_| std::sync::Mutex::new(Vec::new()));
        let changed = std::sync::Mutex::new(Vec::new());
        let overlays = AtomicBool::new(false);
        let unseen = std::sync::Mutex::new(Vec::new());
        let parsed = AtomicUsize::new(0);
        let tree = TraversalTree::new(self);
        if let Some(root) = tree.document().first_element_child() {
            let _layout = LayoutThread::enter();
            let guard = lock.read();
            let guards = StylesheetGuards {
                author: &guard,
                ua_or_user: &guard,
            };
            let sheet_changes = stylist.flush(&guards);
            for id in self.reanimated(stylist) {
                if let Some(node) = self.node(id).filter(|node| node.has_data.get()) {
                    NodeRef(node).add_hint(RestyleHint::RESTYLE_SELF);
                    self.containers.reanimated.borrow_mut().insert(id);
                }
            }
            let edited =
                !(self.snapshots.is_empty() && structural_edits.is_empty() && relocated.is_empty());
            for &root in self.scoped_slots.iter().filter(|_| edited) {
                let host = self.shadow_host(root);
                let children = host.and_then(|host| self.children(host));
                for node in children
                    .into_iter()
                    .flatten()
                    .filter_map(|&id| self.node(id))
                {
                    if node.has_data.get() {
                        let hint = RestyleHint::RESTYLE_SELF;
                        node.style.borrow_mut().hint.insert(hint);
                        NodeRef(node).mark_ancestors_dirty();
                    }
                }
            }
            self.restyle_relocated(relocated);
            if has_new_language {
                NodeRef(root.0).add_hint(RestyleHint::restyle_subtree());
            }
            if !reset {
                self.invalidate_structure(stylist, structural_edits);
            }
            for id in animation_targets {
                if let Some(node) = self.node(id).filter(|node| node.has_data.get()) {
                    node.style
                        .borrow_mut()
                        .hint
                        .insert(RestyleHint::RESTYLE_SELF);
                    NodeRef(node).mark_ancestors_dirty();
                }
            }

            let mut snapshot_map = SnapshotMap::new();
            let mut reaches = FxHashMap::default();
            let sees_style = self.sees_style(stylist);
            let sibling_rules = std::cell::LazyCell::new(|| self.sibling_rules(stylist));
            // What is in an element has its language, and so can `:has()`
            // anchors around it.
            let sees_languages = std::cell::LazyCell::new(|| {
                let lang = GenericAtomIdent(markup5ever::local_name!("lang"));
                self.rules_in_effect(stylist)
                    .any(|data| data.might_have_attribute_dependency(&lang))
            });
            let counts_by_others = std::cell::LazyCell::new(|| {
                self.rules_in_effect(stylist)
                    .any(|data| data.sibling_reach().counts_by_others())
            });
            for (&id, old) in &self.snapshots {
                let Some(node) = self.node(id) else {
                    continue;
                };
                let Some(new) = node.element() else {
                    continue;
                };
                let element = NodeRef(node);
                if !element.is_in_document() {
                    continue;
                }
                node.handled_snapshot.set(false);
                let snapshot = snapshot(old, new, sees_style, quirks);
                for attr in &snapshot.changed_attrs {
                    match &*attr.0 {
                        "part" => element.add_hint(RestyleHint::RESTYLE_SELF),
                        "exportparts" => element.restyle_parts(),
                        "lang" if *sees_languages => {
                            NodeRef(root.0).add_hint(RestyleHint::restyle_subtree())
                        }
                        _ => {}
                    }
                }
                if element.reads_any(&snapshot.changed_attrs) {
                    element.add_hint(RestyleHint::RESTYLE_SELF);
                }
                let is_counted = element.parent_node().is_some_and(|parent| {
                    let of = ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF;
                    parent.flags().contains(of)
                });
                if (is_counted || *counts_by_others)
                    && self
                        .rules_in_effect(stylist)
                        .any(|data| changes_what_counts(data, element, old, &snapshot))
                {
                    if *counts_by_others {
                        NodeRef(root.0).add_hint(RestyleHint::restyle_subtree());
                    } else {
                        element.restyle_counted();
                    }
                }
                snapshot_map.insert(TNode::opaque(&element), snapshot);
                let old = &old.element;
                let [hints, cell_hints] = super::hints::changed(old, new);
                if node.has_data.get()
                    && (hints
                        || old.inline != new.inline
                        || old.attr(&ns!(), &markup5ever::local_name!("style"))
                            != new.attr(&ns!(), &markup5ever::local_name!("style")))
                {
                    let hint = if cell_hints {
                        RestyleHint::restyle_subtree()
                    } else {
                        RestyleHint::RESTYLE_SELF
                    };
                    node.style.borrow_mut().hint.insert(hint);
                }
                if element.host_around().is_some() {
                    element.mark_ancestors_dirty();
                    continue;
                }
                // The traversal finds the siblings the change reaches.
                let reach = element.parent_node().and_then(|parent| {
                    *reaches
                        .entry(parent.0.id)
                        .or_insert_with(|| self.sibling_reach(&sibling_rules, parent))
                });
                element.mark_ancestors_and_siblings_dirty(reach);
            }
            // A removed rule can have matched a class that is gone as well.
            sheet_changes.process_style(root, Some(&snapshot_map));
            for (&id, old) in &self.snapshots {
                if let Some(element) = self.node(id).map(NodeRef)
                    && snapshot_map.get(&element).is_some()
                {
                    invalidate_relative_selectors(element, &old.element, stylist, &snapshot_map);
                }
            }
            let after_invalidation = timer();
            let context = SharedStyleContext {
                traversal_flags: style::traversal_flags::TraversalFlags::empty(),
                stylist,
                options: GLOBAL_STYLE_DATA.options.clone(),
                guards,
                visited_styles_enabled: false,
                animations: self.motion.sets.clone(),
                current_time_for_animations: self.motion.now,
                snapshot_map: &snapshot_map,
                registered_speculative_painters: &NoPaintWorklets,
            };
            for id in self.snapshots.keys() {
                if let Some(element) = self.node(*id).map(NodeRef)
                    && element.host_around().is_some()
                    && snapshot_map.get(&element).is_some()
                {
                    invalidate_child_of_host(element, &context);
                }
            }
            for host in self.dirty_hosts.take() {
                let children = self.node(host).map(NodeRef).into_iter();
                for child in children.flat_map(|host| host.dom_children()) {
                    if child.is_element()
                        && (child.0.dirty_descendants.get()
                            || !child.0.style.borrow().hint.is_empty())
                    {
                        child.mark_ancestors_dirty();
                    }
                }
            }
            let token = RecalcStyle::pre_traverse(root, &context);
            if token.should_traverse() {
                style::driver::traverse_dom(
                    &RecalcStyle(
                        context,
                        &visited,
                        restyled.as_ref(),
                        &changed,
                        Compared::default(),
                        &overlays,
                        self.document_selection
                            .is_some_and(|selection| selection.anchor != selection.focus),
                        &unseen,
                        &parsed,
                        stylist.device().default_computed_values().get_ui(),
                    ),
                    token,
                    None,
                );
            }
            if let (Some(start), Some(prepared), Some(invalidated)) =
                (start, after_prepare, after_invalidation)
            {
                eprintln!(
                    "vellium-style prepare_us={} invalidate_us={} traverse_us={} elements={}",
                    (prepared - start).as_micros(),
                    (invalidated - prepared).as_micros(),
                    invalidated.elapsed().as_micros(),
                    visited.load(Ordering::Relaxed)
                );
            }
        }
        drop(tree);
        // The traversal has joined, so no other thread uses the rule tree. Without
        // this, rule nodes whose styles are gone sit on Stylo's free list for the
        // whole session and keep their declaration blocks alive.
        stylist.rule_tree().maybe_gc();
        for &id in self.snapshots.keys() {
            if let Some(node) = self.node(id) {
                node.handled_snapshot.set(false);
            }
        }
        self.snapshots.clear();
        let taken_out = std::mem::take(&mut self.taken_out);
        if !taken_out.is_empty() && self.has_containers() {
            self.follow_containers(true);
            self.containers.note_taken_out(taken_out);
        }
        self.restyled_elements = visited.load(Ordering::Relaxed);
        self.parsed_values = parsed.load(Ordering::Relaxed);
        // Marks on elements the traversal did not reach stay, without a list.
        self.dirty_children.get_mut().clear();
        let changed = changed.into_inner().unwrap();
        let changes = &mut self.layout_changes;
        let known = std::mem::take(&mut changes.styles);
        let ids = |wanted: fn(&Restyled) -> bool| {
            let wanted = changed.iter().filter(move |change| wanted(change));
            wanted.map(|change| change.id)
        };
        let first = |id: &NodeId| !known.contains(id);
        changes.hidden.extend(ids(|it| it.hidden).filter(first));
        for id in ids(|it| !it.repainted) {
            changes.repainted.remove(&id);
        }
        for id in ids(|it| !it.alike_but_parts) {
            changes.alike_but_parts.remove(&id);
        }
        let alike = ids(|it| it.alike_but_parts).filter(first);
        changes.alike_but_parts.extend(alike);
        add_ids(&mut changes.repainted, ids(|it| it.repainted).filter(first));
        changes.decorated.extend(ids(|it| it.decorated));
        changes.placed.extend(ids(|it| it.placed));
        changes.lifted.extend(ids(|it| it.lifted));
        changes.styles = known;
        add_ids(&mut changes.styles, ids(|_| true));
        add_ids(&mut changes.unseen, unseen.into_inner().unwrap());
        self.layout_changes.overlays |= overlays.into_inner();
        self.containers.reanimated.get_mut().clear();
        self.drop_restarted_events();
        let animated = self.advance_animations(true);
        if let (Some(tracking), Some(restyled)) = (&mut self.accessibility, restyled) {
            tracking
                .changes
                .restyled
                .extend(restyled.into_inner().unwrap());
            tracking.changes.restyled.extend(animated);
        }
    }

    /// Takes over the sizes that layout gave the containers. Marks what has to
    /// be styled again and returns whether anything has.
    pub fn resize_containers(
        &mut self,
        stylist: &Stylist,
        measured: impl IntoIterator<Item = (NodeId, ContainerSize)>,
    ) -> bool {
        let mut resized = Vec::new();
        let mut resumed = Vec::new();
        for (id, size) in measured {
            if self.containers.postponed.get_mut().remove(&id) {
                self.containers.sizes.get_mut().insert(id, size);
                resumed.push(id);
            } else if let Some(known) = self.containers.sizes.get_mut().get_mut(&id)
                && *known != size
            {
                let old = std::mem::replace(known, size);
                resized.push((id, old, size));
            }
        }
        if let Some(update) = &mut self.containers.update {
            // What the others have around a new one is not final.
            if !resumed.is_empty() {
                update.forget_sizes();
            }
            for &(id, old, size) in &resized {
                update.resized(id, old, size);
            }
        }
        if resumed.is_empty() && resized.is_empty() {
            return false;
        }
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let mut marked = false;
        for id in resumed {
            if let Some(node) = self.node(id) {
                node.dirty_descendants.set(true);
                // Nothing says which of the children wait.
                self.dirty_children.borrow_mut().remove(&id);
                // Its own `::before` was styled along with it.
                if self.containers.is_dependent(id) {
                    node.style
                        .borrow_mut()
                        .hint
                        .insert(RestyleHint::RESTYLE_SELF);
                }
                NodeRef(node).mark_ancestors_dirty();
                marked = true;
            }
        }
        if resized.is_empty() {
            return marked;
        }
        let mut dependents = self.containers.dependents();
        // Keyframes can use units of a container that the style does not.
        let animated = self.motion.owners.borrow();
        let animated = animated.values().map(|&id| (id, ANIMATED));
        dependents.extend(animated);
        if dependents.is_empty() {
            return marked;
        }
        // Whether any answer changes, for each container with another size.
        // Containers beside each other mostly share their style and size.
        let conditions: Vec<_> = stylist
            .iter_origins()
            .flat_map(|(data, _)| data.container_conditions())
            .chain(
                self.shadow_styles
                    .values()
                    .flat_map(|data| data.container_conditions()),
            )
            .collect();
        let mut answers = FxHashMap::default();
        let resized: FxHashMap<_, _> = resized
            .into_iter()
            .filter_map(|(id, old, new)| {
                let css = self.computed_style(id)?;
                let element = NodeRef(self.node(id)?);
                let sizes = [old.width, old.height, new.width, new.height];
                let changed = *answers
                    .entry(((&raw const *css).addr(), sizes))
                    .or_insert_with(|| {
                        conditions
                            .iter()
                            .any(|condition| condition.may_change(stylist, element, &css, old, new))
                    });
                Some((id, changed))
            })
            .collect();
        // Whether an element is in one of those, and in one with other answers.
        let mut inside: FxHashMap<NodeId, [bool; 2]> = FxHashMap::default();
        let mut path = Vec::new();
        for (id, flags) in dependents {
            let mut around = Some(id);
            let mut found = [false; 2];
            while let Some(node) = around {
                if let Some(&known) = inside.get(&node) {
                    found = known;
                    break;
                }
                path.push(node);
                around = self.flat_parent(node);
            }
            for node in path.drain(..).rev() {
                if let Some(&changed) = resized.get(&node) {
                    found = [true, found[1] || changed];
                }
                inside.insert(node, found);
            }
            let hint = if found[0] && flags == ANIMATED {
                self.containers.reanimated.borrow_mut().insert(id);
                RestyleHint::RESTYLE_SELF
            } else if found[1] && flags.contains(QUERIES) {
                RestyleHint::RESTYLE_SELF
            } else if found[0] && flags.contains(UNITS) {
                RestyleHint::RECASCADE_SELF
            } else {
                continue;
            };
            if let Some(node) = self.node(id).filter(|node| node.has_data.get()) {
                NodeRef(node).add_hint(hint);
                marked = true;
            }
        }
        marked
    }

    /// Drops the computed styles of an element that left the document and of
    /// everything in it. Script can hold on to such a tree for a long time,
    /// and attaching it again styles it from scratch.
    fn clear_styles(&self, element: &Node) {
        let mut pending = vec![element];
        while let Some(node) = pending.pop() {
            // Nothing below an element without a style has one.
            if node.element().is_some() && !node.has_data.get() {
                continue;
            }
            self.containers.forget(node.id);
            self.motion.timelines.forget(node.id);
            node.clear_style();
            pending.extend(
                node.children
                    .iter()
                    .chain(&node.links.shadow_root)
                    .chain(self.assigned_nodes(node.id).iter())
                    .filter_map(|&id| self.node(id)),
            );
        }
    }

    /// Whether a traversal gets to an element: it is in the flat tree, in an
    /// element that is displayed. Others have no style to bring up to date.
    fn is_displayed_inside(&self, element: NodeRef<'_>) -> bool {
        let id = element.0.id;
        let Some(parent) = self.flat_parent(id).and_then(|parent| self.node(parent)) else {
            return false;
        };
        // A slot or a host that is not its own parent renders it.
        let rendered = element.0.parent != Some(parent.id)
            || parent.links.shadow_root.is_none() && self.assigned_nodes(parent.id).is_empty();
        let hidden = || !parent.has_data.get() || parent.style.borrow().styles.is_display_none();
        rendered && (parent.element().is_none() || !hidden())
    }

    /// Restyles the elements that have a new place in the document or the flat
    /// tree, and drops the styles of those that are no longer displayed.
    fn restyle_relocated(&self, relocated: impl IntoIterator<Item = NodeId>) {
        for id in relocated {
            if let Some(element) = self
                .node(id)
                .map(NodeRef)
                .and_then(|node| node.as_element())
            {
                if element.flags().intersects(ANCHORS) {
                    element.note_anchor();
                }
                if element.is_in_document() && self.is_displayed_inside(element) {
                    element.add_hint(RestyleHint::restyle_subtree());
                } else {
                    self.clear_styles(element.0);
                }
            }
        }
    }

    /// Some of the children of an element, from sorted ids. Those beside each
    /// other come in the order of the tree, since the visit of a changed one is
    /// what tells the siblings after it to match again.
    fn with_siblings_in_order(&self, children: &[NodeId]) -> Vec<NodeId> {
        let listed = |child: &NodeRef<'_>| children.binary_search(&child.0.id).is_ok();
        let elements = children.iter().filter_map(|&id| self.node(id)).map(NodeRef);
        elements
            .filter(|child| {
                !child
                    .prev_sibling_element()
                    .is_some_and(|prev| listed(&prev))
            })
            .flat_map(|first| {
                std::iter::successors(Some(first), |child| {
                    child.next_sibling_element().filter(listed)
                })
            })
            .map(|child| child.0.id)
            .collect()
    }

    /// The rules of the document and of each shadow root.
    fn rules_in_effect<'a>(
        &'a self,
        stylist: &'a Stylist,
    ) -> impl Iterator<Item = &'a CascadeData> {
        let document = stylist.iter_origins().map(|(data, _)| data);
        // Shadow roots with the same sheets share their rules.
        let mut seen = FxHashSet::default();
        let shadow = self.shadow_styles.values().map(|data| &**data);
        document.chain(shadow.filter(move |&data| seen.insert(std::ptr::from_ref(data))))
    }

    /// Whether a rule in effect depends on the `style` attribute.
    fn sees_style(&self, stylist: &Stylist) -> bool {
        let style = GenericAtomIdent(markup5ever::local_name!("style"));
        !self.snapshots.is_empty()
            && self
                .rules_in_effect(stylist)
                .any(|data| data.might_have_attribute_dependency(&style))
    }

    /// What the rules in effect see of the siblings before an element.
    fn sibling_rules<'a>(&'a self, stylist: &'a Stylist) -> SiblingRules<'a> {
        let mut rules = SiblingRules::default();
        let sees_style = self.sees_style(stylist);
        for data in self.rules_in_effect(stylist) {
            let reach = data.sibling_reach();
            rules.adjacent = rules.adjacent.max(reach.adjacent());
            if reach.counts() {
                rules.counting.push(reach);
            }
            if reach.sees_edges() {
                rules.edges.push(reach);
            }
        }
        for (&id, old) in &self.snapshots {
            let Some(node) = self.node(id) else {
                continue;
            };
            let note = |changed: &mut Changed| {
                changed.elements.insert(id);
                changed.parents.extend(node.parent);
            };
            note(&mut rules.changed);
            let lasting = |element: &Element| {
                let attrs = element.attrs.iter();
                let attrs = attrs.filter(|attr| sees_style || !is_style(attr));
                attrs.cloned().collect::<Vec<_>>()
            };
            let new = node.element();
            if new.is_none_or(|new| {
                lasting(&old.element) != lasting(new)
                    || sees_style && old.element.inline != new.inline
            }) {
                note(&mut rules.attributes_changed);
            }
        }
        rules
    }

    /// How many siblings after a change to or among the children of `parent` can
    /// match other rules for it, or `None` for any of them.
    fn sibling_reach(&self, rules: &SiblingRules<'_>, parent: NodeRef<'_>) -> Option<usize> {
        let parent = parent.as_element()?;
        if rules.counting.is_empty() {
            return Some(rules.adjacent);
        }
        // A rule can have matched the parent as it was before, or as the
        // elements beside it or around it were.
        if rules.changed.is_around(parent) {
            return None;
        }
        // Matching marks the parent of each element for which it gets to a `~`
        // or an `:nth-*()`. An element that changes so that it would is visited
        // for its own change.
        let marks = ElementSelectorFlags::HAS_SLOW_SELECTOR
            | ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS;
        if !parent.flags().intersects(marks)
            && !rules.counting.iter().any(|reach| reach.counts_anywhere())
        {
            return Some(rules.adjacent);
        }
        let counts = self.any_reach(&rules.counting, |reach, context| {
            reach.counts_children_of(parent, context)
        });
        (!counts).then_some(rules.adjacent)
    }

    /// What a child of `parent` needs that became the first or last one, or was
    /// it. Most rules for such a child are for nothing inside it.
    fn edge_hint(&self, rules: &SiblingRules<'_>, parent: NodeRef<'_>) -> RestyleHint {
        let inside = !rules.edges.is_empty()
            && parent.as_element().is_none_or(|parent| {
                // As above, but a press on the page alone changes the state of
                // all that is around the pressed element.
                rules.attributes_changed.is_around(parent)
                    || rules.edges.iter().any(|reach| reach.sees_edges_by_state())
                        && rules.changed.is_around(parent)
                    || self.any_reach(&rules.edges, |reach, context| {
                        reach.sees_edges_of(parent, context)
                    })
            });
        if inside {
            RestyleHint::restyle_subtree()
        } else {
            RestyleHint::RESTYLE_SELF
        }
    }

    fn any_reach(
        &self,
        rules: &[&SiblingReach],
        mut found: impl FnMut(&SiblingReach, &mut MatchingContext<'_, SelectorImpl>) -> bool,
    ) -> bool {
        use selectors::context::{
            MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, SelectorCaches,
        };
        let mut caches = SelectorCaches::default();
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut caches,
            self.quirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        rules.iter().any(|reach| found(reach, &mut context))
    }

    /// Changed child lists can alter sibling selectors. Relative selectors can
    /// also affect ancestors or their neighboring branches.
    fn invalidate_structure(
        &self,
        stylist: &Stylist,
        edits: impl IntoIterator<Item = (NodeId, StructuralEdit)>,
    ) {
        let hint = |element: NodeRef<'_>, hint| element.add_hint(hint);
        let flags = |element: NodeRef<'_>| element.flags();
        let subtree = RestyleHint::restyle_subtree();
        let mut ancestor_walked = std::collections::HashSet::new();
        let mut preceding_walked = std::collections::HashSet::new();
        let mut anchors_checked = std::collections::HashSet::new();
        // Without such a rule no anchor depends on the elements beside it, and
        // a long child list need not be gone through.
        let siblings_searched = std::cell::LazyCell::new(|| {
            self.rules_in_effect(stylist).any(|data| {
                data.relative_invalidation_map_attributes()
                    .searches_siblings
            })
        });
        // The rules of a scope are for what is in its root.
        let bounds_scopes = std::cell::LazyCell::new(|| {
            self.rules_in_effect(stylist)
                .any(|data| data.relative_invalidation_map_attributes().bounds_scopes)
        });
        let sibling_rules = std::cell::LazyCell::new(|| self.sibling_rules(stylist));
        // Where one of these is, the elements after it are too.
        let following_hinted = RefCell::new(std::collections::HashSet::new());
        let mark_following = |element: NodeRef<'_>| {
            for next in std::iter::successors(element.next_sibling_element(), |sibling| {
                sibling.next_sibling_element()
            }) {
                if !following_hinted.borrow_mut().insert(next.0.id) {
                    break;
                }
                hint(next, subtree);
            }
        };
        for (id, edit) in edits {
            let Some(parent) = self.node(id).map(NodeRef) else {
                continue;
            };
            if !parent.is_in_document() {
                continue;
            }
            let parent_flags = flags(parent);
            if edit.membership_changed {
                let children = || parent.dom_children().filter_map(|node| node.as_element());
                if parent_flags.intersects(
                    ElementSelectorFlags::HAS_SLOW_SELECTOR
                        | ElementSelectorFlags::MAY_HAVE_TREE_COUNTING_FUNCTION,
                ) {
                    for child in children() {
                        hint(child, subtree);
                    }
                } else if parent_flags
                    .contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS)
                {
                    let reach = self.sibling_reach(&sibling_rules, parent);
                    for node in edit.following.iter().filter_map(|&id| self.node(id)) {
                        let node = NodeRef(node);
                        if node.parent_node() != Some(parent) {
                            continue;
                        }
                        if let Some(reach) = reach {
                            let after = std::iter::successors(Some(node), |sibling| {
                                sibling.next_sibling_element()
                            });
                            for sibling in after.take(reach) {
                                hint(sibling, subtree);
                            }
                        } else if following_hinted.borrow_mut().insert(node.0.id) {
                            hint(node, subtree);
                            mark_following(node);
                        }
                    }
                }
                if parent_flags.contains(ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR) {
                    let first = parent.first_element_child();
                    let last = parent
                        .last_child()
                        .and_then(|node| node.as_element().or_else(|| node.prev_sibling_element()));
                    let previous = edit.old_edges.into_iter().flatten().filter_map(|id| {
                        let node = self.node(id).map(NodeRef)?;
                        (node.parent_node() == Some(parent)).then_some(node)
                    });
                    let edge_hint = self.edge_hint(&sibling_rules, parent);
                    for edge in previous.chain(first).chain(last) {
                        hint(edge, edge_hint);
                    }
                }
            }
            let mut consider_anchor = |element: NodeRef<'_>| {
                if !anchors_checked.insert(element.0.id) {
                    return;
                }
                let style_flags = flags(element);
                if style_flags.contains(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT)
                {
                    hint(element, subtree);
                    mark_following(element);
                } else if style_flags.contains(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR) {
                    hint(
                        element,
                        match *bounds_scopes {
                            true => subtree,
                            false => RestyleHint::RESTYLE_SELF,
                        },
                    );
                }
            };
            // Whether a rule for the element can look at the siblings after it.
            // Its flags do not say so where a filter rejected the search.
            let looks_at_siblings = |element: NodeRef<'_>| {
                flags(element).intersects(ANCHORS)
                    && stylist.any_applicable_rule_data(element, |data| {
                        data.relative_invalidation_map_attributes()
                            .searches_siblings
                    })
            };
            // Such an anchor before a changed place can match differently.
            if edit.membership_changed
                && parent.0.selector_flags.get() & HOLDS_ANCHOR != 0
                && *siblings_searched
            {
                self.count_examined(parent.0.children.len());
                for child in parent.dom_children().filter_map(|node| node.as_element()) {
                    if looks_at_siblings(child) {
                        consider_anchor(child);
                    }
                }
            }
            let Some(parent) = parent.as_element() else {
                continue;
            };
            let empty_changed = edit.was_empty != SelectorElement::is_empty(&parent);
            if empty_changed && flags(parent).contains(ElementSelectorFlags::HAS_EMPTY_SELECTOR) {
                hint(parent, subtree);
                parent.restyle_counted();
                mark_following(parent);
            }
            if !edit.membership_changed && !empty_changed {
                continue;
            }
            // The tree is stable throughout invalidation. An earlier walk
            // through this ancestor already covered its preceding siblings and
            // ancestors, even if many children were replaced in one batch.
            for ancestor in std::iter::successors(Some(parent), TNode::parent_element) {
                if !ancestor_walked.insert(ancestor.0.id) {
                    break;
                }
                consider_anchor(ancestor);
                if ancestor
                    .parent_node()
                    .is_none_or(|parent| parent.0.selector_flags.get() & HOLDS_ANCHOR == 0)
                    || !*siblings_searched
                {
                    continue;
                }
                for prior in std::iter::successors(ancestor.prev_sibling_element(), |sibling| {
                    sibling.prev_sibling_element()
                }) {
                    if !preceding_walked.insert(prior.0.id) {
                        break;
                    }
                    self.count_examined(1);
                    if looks_at_siblings(prior) {
                        consider_anchor(prior);
                    }
                }
            }
        }
    }

    /// Populate cached `id` and `class` atoms for selector queries on
    /// elements that changed since the last style pass, such as detached
    /// elements, which a restyle does not reach. The next restyle still
    /// refreshes their other selector data.
    pub fn refresh_selectors(&mut self) {
        self.selector_pending.take(&mut self.slots, |node| {
            if let Some(element) = node.dom.element() {
                let (id, classes) = names(element);
                let old = node.selectors.0.take();
                let (inline_style, hints) =
                    old.map_or((None, None), |old| (old.inline_style, old.hints));
                node.selectors = SelectorData {
                    id,
                    classes,
                    inline_style,
                    hints,
                }
                .into();
            }
        });
    }

    pub fn select(
        &self,
        scope: NodeId,
        source: &str,
        mode: vellium_types::engine::SelectMode,
        url: &UrlExtraData,
    ) -> Result<vellium_types::engine::QueryValue, vellium_types::engine::EngineError> {
        use selectors::context::{
            MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, SelectorCaches,
        };
        use style::selector_parser::SelectorParser;
        use vellium_types::engine::{EngineError, QueryValue, SelectMode};

        let selectors = SelectorParser::parse_author_origin_no_namespace(source, url)
            .map_err(|_| EngineError::InvalidSelector)?;
        let node = self.node(scope).ok_or(EngineError::MissingNode(scope))?;
        let _tree = TraversalTree::new(self);
        let node = NodeRef(node);
        let mut caches = SelectorCaches::default();
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut caches,
            self.quirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        context.scope_element = node
            .as_element()
            .map(|element| SelectorElement::opaque(&element));
        let filter = QueryFilter::new(&selectors, self.quirks);
        let mut matches = |element: NodeRef<'_>| {
            filter.admits(element.0)
                && selectors::matching::matches_selector_list(&selectors, element, &mut context)
        };
        match mode {
            SelectMode::Match => Ok(QueryValue::Bool(node.as_element().is_some_and(matches))),
            SelectMode::Closest => {
                let found = std::iter::successors(node.as_element(), TNode::parent_element)
                    .find(|&element| matches(element))
                    .map(|found| found.0.id);
                Ok(QueryValue::Node(found))
            }
            SelectMode::First => {
                let found = self.select_below(scope, true, filter.keys(), matches);
                Ok(QueryValue::Node(found.first().copied()))
            }
            SelectMode::All => Ok(QueryValue::Nodes(self.select_below(
                scope,
                false,
                filter.keys(),
                matches,
            ))),
        }
    }

    /// The matches below `scope` in tree order, or only the first. A match
    /// holds one of the keys, if there are any.
    fn select_below<'a>(
        &'a self,
        scope: NodeId,
        first: bool,
        keys: Option<Vec<Key>>,
        mut matches: impl FnMut(NodeRef<'a>) -> bool,
    ) -> Vec<NodeId> {
        let mut found = Vec::new();
        let mut below = self.descendants(scope);
        // Walks on by a number of elements, and tells whether that was enough.
        let mut walk = |count: usize| {
            for _ in 0..count {
                let Some(node) = below.next() else {
                    return true;
                };
                if matches(NodeRef(node)) {
                    found.push(node.id);
                    if first {
                        return true;
                    }
                }
            }
            false
        };
        if walk(SMALL_SCOPE) {
            return found;
        }
        if let Some(keys) = &keys
            && !self.holders.borrow().has(keys)
            && walk(self.slots.capacity() / FILL_AFTER)
        {
            return found;
        }
        // The walk can be shorter than the lookup, in a small scope or with an
        // early match, so it gets as long as the lookup takes. For the
        // whole document, the two together take less time than a walk.
        if let Some(keys) = keys
            && let Some(count) = self.count_holders(&keys)
            && 2 * count * HOLDER_COST < self.slots.capacity()
        {
            if walk(count * HOLDER_COST) {
                return found;
            }
            return self
                .holders_below(scope, &keys)
                .into_iter()
                .filter(|&node| matches(NodeRef(node)))
                .map(|node| node.id)
                .take(if first { 1 } else { usize::MAX })
                .collect();
        }
        walk(usize::MAX);
        found
    }

    /// The elements below `scope` in tree order, read straight from the
    /// slots rather than through the traversal's thread-local document.
    fn descendants(&self, scope: NodeId) -> impl Iterator<Item = &Node> {
        let mut pending: Vec<NodeId> = self
            .node(scope)
            .map(|node| node.children.iter().rev().copied().collect())
            .unwrap_or_default();
        std::iter::from_fn(move || {
            while let Some(id) = pending.pop() {
                let Some(node) = self.node(id) else {
                    continue;
                };
                pending.extend(node.children.iter().rev());
                if node.element().is_some() {
                    return Some(node);
                }
            }
            None
        })
    }

    pub fn compute_declarations(
        &self,
        stylist: &Stylist,
        environment: Option<NodeId>,
        block: PropertyDeclarationBlock,
    ) -> Arc<ComputedValues> {
        let parent = environment.and_then(|id| self.awaited_style(id, stylist));
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let parent = parent
            .as_deref()
            .unwrap_or_else(|| stylist.device().default_computed_values());
        let guard = self.style_lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        stylist.compute_for_declarations::<NodeRef<'_>>(
            &guards,
            parent,
            Arc::new(self.style_lock.wrap(block)),
        )
    }

    /// Whether layout reads a pseudo-element of the element that Stylo only
    /// cascades when asked. The styles of the element do not show that rules
    /// for one of these changed, so matching the element again counts as a
    /// change to it. Layout reads:
    ///
    /// - `::placeholder` of text fields,
    /// - `::-webkit-scrollbar` and its parts of scroll containers and list
    ///   boxes, and of the root and body elements for the viewport,
    /// - `::backdrop` of an element in the top layer,
    /// - `::highlight()` of any element, which it resolves in every update,
    /// - `::selection` around selected text, noted as an overlay.
    ///
    /// Scripts can ask for the others, and nothing keeps the answers.
    pub fn reads_lazy_pseudos(&self, id: NodeId, css: &ComputedValues) -> bool {
        matches!(
            self.html_element(id),
            Some("input" | "textarea" | "select" | "body")
        ) || self.parent(id) == Some(self.root)
            || self.top_layer_order(id).is_some()
            || css.get_overflow_x().is_scrollable()
            || css.get_overflow_y().is_scrollable()
    }

    /// Author or UA rules matching a virtual scrollbar part of this element.
    /// No matching rules leaves the platform free to draw its default control.
    pub fn scrollbar_style(
        &self,
        id: NodeId,
        pseudo: &PseudoElement,
        states: &[style::selector_parser::ScrollbarState],
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        let parent = self.computed_style(id)?;
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let element = NodeRef(self.node(id)?).as_element()?;
        let guard = self.style_lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        stylist.scrollbar_pseudo_style(&guards, element, pseudo, &parent, states)
    }

    /// The style of `::highlight(name)` on an element, if a rule matches.
    pub fn highlight_style(
        &self,
        id: NodeId,
        name: style::selector_parser::HighlightName,
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        self.lazy_style(id, &PseudoElement::Highlight(name), stylist)
    }

    /// The style of a pseudo-element that layout paints over text.
    fn lazy_style(
        &self,
        id: NodeId,
        pseudo: &PseudoElement,
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        let originating = self.computed_style(id)?;
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let node = NodeRef(self.node(id)?).as_element()?;
        let guard = self.style_lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        stylist.lazily_compute_pseudo_element_style(
            &guards,
            node,
            pseudo,
            style::stylist::RuleInclusion::All,
            &originating,
            true,
            Some(&|candidate| candidate == pseudo),
        )
    }

    /// The style of `::selection` on an element, if a rule matches. It is kept
    /// until the next change, and so is that there is none: each element in a
    /// selection asks for those of all elements around it.
    pub fn selection_style(&self, id: NodeId, stylist: &Stylist) -> Option<Arc<ComputedValues>> {
        let pseudo = PseudoElement::Selection;
        let key = (id, Some(pseudo));
        if let Some(style) = self.queried.borrow().get(&key) {
            return style.clone();
        }
        let style = self.lazy_style(id, &pseudo, stylist);
        self.queried.borrow_mut().insert(key, style.clone());
        style
    }

    /// The style of an element, also in a container that waits for its size.
    pub fn awaited_style(&self, id: NodeId, stylist: &Stylist) -> Option<Arc<ComputedValues>> {
        if self.awaits_containers() && self.is_connected(id) {
            self.queried_style(id, None, stylist)
        } else {
            self.computed_style(id)
        }
    }

    /// The style a script reads, also of what no restyle gives one: elements
    /// inside of one with `display: none`, and most pseudo-elements. Those are
    /// kept until the next change, as scripts read one property at a time.
    pub fn queried_style(
        &self,
        id: NodeId,
        pseudo: Option<&PseudoElement>,
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        let known = match pseudo {
            Some(pseudo) if self.computed_style(id).is_some() => self.pseudo_style(id, *pseudo),
            Some(_) => None,
            None => self.computed_style(id),
        };
        if known.is_some() {
            return known;
        }
        let key = (id, pseudo.copied());
        if let Some(Some(style)) = self.queried.borrow().get(&key) {
            return Some(style.clone());
        }
        let style = match pseudo {
            Some(pseudo) => self.query_pseudo_style(id, pseudo, stylist),
            None => {
                let styles = self.undisplayed_styles(id, None, stylist)?;
                Some(styles.primary().clone())
            }
        }?;
        self.queried.borrow_mut().insert(key, Some(style.clone()));
        Some(style)
    }

    /// The shadow root whose style sheets gave an element a value of this level, or
    /// none for those of the document. Its names are for that tree.
    pub fn tree_of(&self, id: NodeId, level: CascadeLevel) -> Option<NodeId> {
        let order = level.shadow_order();
        let same = CascadeLevel::same_tree_author_normal().shadow_order();
        match order.cmp(&same) {
            std::cmp::Ordering::Equal => self.containing_shadow_root(id),
            // `:host` and `::slotted()` are rules of a tree further in.
            std::cmp::Ordering::Less => self
                .shadow_root(id)
                .or_else(|| self.containing_shadow_root(self.assigned_slot(id)?)),
            // `::part()` is one further out.
            std::cmp::Ordering::Greater => self.outer_tree(self.containing_shadow_root(id)?),
        }
    }

    /// The tree that has the host of a shadow root in it.
    pub fn outer_tree(&self, root: NodeId) -> Option<NodeId> {
        self.containing_shadow_root(self.shadow_host(root)?)
    }

    /// The elements that have a style for which `test` holds.
    pub(crate) fn styled_nodes(&self, test: impl Fn(&ComputedValues) -> bool) -> Vec<NodeId> {
        let live = self.slots.values().filter_map(|slot| match slot {
            super::Slot::Live(node) => Some(node),
            _ => None,
        });
        live.filter(|node| node.has_data.get())
            .filter(|node| {
                let style = node.style.borrow();
                style.styles.get_primary().is_some_and(|css| test(css))
            })
            .map(|node| node.id)
            .collect()
    }

    /// Takes the `@position-try` rules. When they are others than before, the
    /// boxes that can have a fallback from them are made again, since nothing in
    /// their own styles changed.
    pub fn note_position_tries(&mut self, stylist: &Stylist) {
        let own = stylist.iter_extra_data_origins();
        let own = own.flat_map(|(data, _)| data.position_try_rules.iter());
        let shadows = self.shadow_styles.values();
        let shadows = shadows.flat_map(|data| data.position_try_rules().iter());
        let rules: Vec<_> = own
            .chain(shadows)
            .filter_map(|(_, rules)| Some(rules.last()?.0.clone()))
            .collect();
        let old = std::mem::replace(&mut self.position_tries, rules);
        let new = &self.position_tries;
        if old.len() == new.len() && old.iter().zip(new).all(|(a, b)| Arc::ptr_eq(a, b)) {
            return;
        }
        let boxes = self.styled_nodes(|css| {
            let fallbacks = &css.get_position().position_try_fallbacks.value.0;
            fallbacks.iter().any(|item| {
                matches!(item, PositionTryFallbacksItem::IdentAndOrTactic(item) if !item.ident.is_empty())
            })
        });
        self.layout_changes.content.extend(boxes);
    }

    /// The styles that `position-try-fallbacks` gives a box in place of its own,
    /// without those that name a missing rule.
    pub fn position_fallbacks(
        &self,
        id: NodeId,
        style: &ComputedValues,
        stylist: &Stylist,
    ) -> Vec<Arc<ComputedValues>> {
        let fallbacks = &style.get_position().position_try_fallbacks;
        if fallbacks.value.is_none() {
            return Vec::new();
        }
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let Some(element) = self.node(id).and_then(|node| NodeRef(node).as_element()) else {
            return Vec::new();
        };
        let guard = self.style_lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        let resolve =
            |item| stylist.resolve_position_try(style, &guards, fallbacks.scope, element, item);
        fallbacks.value.0.iter().filter_map(resolve).collect()
    }

    fn query_pseudo_style(
        &self,
        id: NodeId,
        pseudo: &PseudoElement,
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        // An element that is hidden itself keeps no styles for these either.
        let known = self
            .computed_style(id)
            .filter(|css| !(pseudo.is_eager() && css.get_display().is_none()));
        let originating = match known {
            Some(css) => css,
            None => {
                let styles = self.undisplayed_styles(id, Some(pseudo), stylist)?;
                if pseudo.is_eager()
                    && let Some(css) = styles.pseudos.get(pseudo)
                {
                    return Some(css.clone());
                }
                styles.primary().clone()
            }
        };
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let node = NodeRef(self.node(id)?).as_element()?;
        let guard = self.style_lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        if pseudo.is_lazy()
            && let Some(css) = stylist.lazily_compute_pseudo_element_style(
                &guards,
                node,
                pseudo,
                style::stylist::RuleInclusion::All,
                &originating,
                true,
                None,
            )
        {
            return Some(css);
        }
        Some(stylist.compute_pseudo_element_style_with_inputs(
            style::context::CascadeInputs::default(),
            pseudo,
            &guards,
            Some(&originating),
            Some(node),
        ))
    }

    /// The style of the first letter of a block. A letter in an inline box of the block
    /// inherits from that box.
    pub fn first_letter_style(
        &self,
        block: NodeId,
        around: NodeId,
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        let pseudo = PseudoElement::FirstLetter;
        let style = self.pseudo_style(block, pseudo)?;
        if around == block {
            return Some(style);
        }
        let parent = self.computed_style(around)?;
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let element = NodeRef(self.node(block)?).as_element()?;
        let guard = self.style_lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        Some(stylist.compute_pseudo_element_style_with_inputs(
            style::context::CascadeInputs::new_from_style(&style),
            &pseudo,
            &guards,
            Some(&parent),
            Some(element),
        ))
    }

    /// The style of the marker of a list item. Rules for `::marker` give one of their own
    /// to an item, and items with one style share that of their markers.
    pub fn marker_style(&self, item: NodeId, stylist: &Stylist) -> Option<Arc<ComputedValues>> {
        use style::computed_values::list_style_position::T as Position;
        use style::properties::longhands::{
            background_image, background_origin,
            background_origin::single_value::computed_value::T as Origin, background_repeat,
        };
        use style::values::specified::background::BackgroundRepeatKeyword as Repetition;
        use style::values::{computed, specified};
        let around = self.computed_style(item)?;
        let own = self.pseudo_style(item, PseudoElement::Marker);
        let key = [Some(&around), own.as_ref()].map(|css| css.map(|css| &raw const **css));
        if let Some((_, marker)) = self.marker_styles.borrow().get(&key) {
            return Some(marker.clone());
        }
        let mut marker = match &own {
            Some(own) => own.clone(),
            None => {
                let _layout = LayoutThread::enter();
                let guard = self.style_lock.read();
                let guards = StylesheetGuards {
                    author: &guard,
                    ua_or_user: &guard,
                };
                stylist.compute_pseudo_element_style_with_inputs::<NodeRef<'_>>(
                    style::context::CascadeInputs::default(),
                    &PseudoElement::Marker,
                    &guards,
                    Some(&around),
                    None,
                )
            }
        };
        let css = Arc::make_mut(&mut marker);
        // What Chromium's own style sheet says, unless the page has a rule for it.
        if css.get_font().font_variant_numeric == around.get_font().font_variant_numeric {
            css.mutate_font()
                .set_font_variant_numeric(computed::font::FontVariantNumeric::TABULAR_NUMS);
        }
        let text = css.mutate_inherited_text();
        if text.text_transform == around.get_inherited_text().text_transform {
            text.text_transform = specified::text::TextTransform::none();
        }
        text.text_indent = computed::text::TextIndent::zero();
        if *around.get_list_style_position() == Position::Outside {
            text.text_wrap_mode = style::computed_values::text_wrap_mode::T::Nowrap;
        }
        if !matches!(around.get_list().list_style_image, computed::Image::None) {
            let background = css.mutate_background();
            background.background_image = background_image::computed_value::List(
                vec![around.get_list().list_style_image.clone()].into(),
            );
            background.background_origin =
                background_origin::computed_value::List(vec![Origin::ContentBox].into());
            background.background_repeat = background_repeat::computed_value::List(
                vec![computed::BackgroundRepeat(
                    Repetition::NoRepeat,
                    Repetition::NoRepeat,
                )]
                .into(),
            );
        }
        let kept = ([Some(around), own], marker.clone());
        self.marker_styles.borrow_mut().insert(key, kept);
        Some(marker)
    }

    /// The styles of an element that no restyle reaches, since something around it is not displayed,
    /// or with those of a pseudo-element of one that is not displayed itself.
    fn undisplayed_styles(
        &self,
        id: NodeId,
        pseudo: Option<&PseudoElement>,
        stylist: &Stylist,
    ) -> Option<ElementStyles> {
        self.resolve_apart(id, stylist, |context, element| {
            style::traversal::resolve_style(
                context,
                element,
                style::stylist::RuleInclusion::All,
                pseudo,
                None,
            )
        })
    }

    /// The style of an element as if it were in one with the style `around`, as the
    /// copies are that an SVG `use` element shows. Classes, ids and names of the
    /// elements around `top`, which is what it copies, do not count.
    pub fn style_inside(
        &self,
        id: NodeId,
        top: NodeId,
        around: &ComputedValues,
        stylist: &Stylist,
    ) -> Option<Arc<ComputedValues>> {
        let top = self.node(top)?;
        self.resolve_apart(id, stylist, |context, element| {
            (context.thread_local.bloom_filter).rebuild_in(element, NodeRef(top));
            context.thread_local.current_dom_depth = TNode::depth(&element);
            StyleResolverForElement::new(
                element,
                context,
                style::stylist::RuleInclusion::All,
                PseudoElementResolution::IfApplicable,
            )
            .resolve_primary_style(Some(around), Some(around))
            .style
            .0
        })
    }

    /// Has `resolve` find styles for an element without keeping them.
    fn resolve_apart<'a, T>(
        &'a self,
        id: NodeId,
        stylist: &Stylist,
        resolve: impl FnOnce(&mut StyleContext<'_, NodeRef<'a>>, NodeRef<'a>) -> T,
    ) -> Option<T> {
        let _layout = LayoutThread::enter();
        let _tree = TraversalTree::new(self);
        let element = NodeRef(self.node(id)?).as_element()?;
        let guard = self.style_lock.read();
        let snapshot_map = SnapshotMap::new();
        let shared = SharedStyleContext {
            traversal_flags: style::traversal_flags::TraversalFlags::empty(),
            stylist,
            options: GLOBAL_STYLE_DATA.options.clone(),
            guards: StylesheetGuards {
                author: &guard,
                ua_or_user: &guard,
            },
            visited_styles_enabled: false,
            animations: self.motion.sets.clone(),
            current_time_for_animations: self.motion.now,
            snapshot_map: &snapshot_map,
            registered_speculative_painters: &NoPaintWorklets,
        };
        let mut context = style::context::StyleContext {
            shared: &shared,
            thread_local: &mut style::context::ThreadLocalStyleContext::new(),
        };
        Some(resolve(&mut context, element))
    }

    /// The first element with an id in the tree with this root.
    pub fn element_by_id(&self, root: NodeId, id: &str) -> Option<NodeId> {
        let key = [Key::Attribute(markup5ever::local_name!("id"))];
        self.count_holders(&key)?;
        let id = style::Atom::from(id);
        let has_id = |node: &Node| node.selectors.id.as_ref() == Some(&id);
        self.first_holder(root, &key[0], has_id)
    }

    pub fn computed_style(&self, id: NodeId) -> Option<Arc<ComputedValues>> {
        self.node(id)?.style.borrow().styles.get_primary().cloned()
    }
    /// Whether an element has a style other than `display: none`.
    pub fn is_displayed(&self, id: NodeId) -> bool {
        self.node(id)
            .is_some_and(|node| node.has_data.get() && !is_hidden(&node.style.borrow().styles))
    }

    pub fn pseudo_style(&self, id: NodeId, pseudo: PseudoElement) -> Option<Arc<ComputedValues>> {
        if !pseudo.is_eager() {
            return None;
        }
        self.node(id)?
            .style
            .borrow()
            .styles
            .pseudos
            .get(&pseudo)
            .cloned()
    }
}

fn refresh_selector_data(
    node: &mut Node,
    lock: &SharedRwLock,
    url: &UrlExtraData,
    quirks: QuirksMode,
) {
    if let Some(element) = node.dom.element() {
        let (id, classes) = names(element);
        node.selectors = SelectorData {
            id,
            classes,
            inline_style: inline_style(element, lock, url, quirks),
            hints: super::hints::hints(element, lock, url),
        }
        .into();
    }
}

/// The `id` and the classes of an element.
fn names(element: &Element) -> (Option<style::Atom>, Vec<style::Atom>) {
    let id = element.attr(&ns!(), &markup5ever::local_name!("id"));
    let id = id.map(|attr| style::Atom::from(attr.scalar.as_str()));
    (id, classes(element).collect())
}

/// Adds to a set, in one go if it is empty, which is faster for long lists.
fn add_ids(set: &mut std::collections::BTreeSet<NodeId>, ids: impl IntoIterator<Item = NodeId>) {
    if set.is_empty() {
        *set = ids.into_iter().collect();
    } else {
        set.extend(ids);
    }
}

/// The styles of an item and of its `::marker`, which the key has the addresses of, and
/// that of the marker.
pub(super) type MarkerStyles = FxHashMap<
    [Option<*const ComputedValues>; 2],
    ([Option<Arc<ComputedValues>>; 2], Arc<ComputedValues>),
>;

struct LayoutThread;

impl LayoutThread {
    fn enter() -> Self {
        thread_state::enter(ThreadState::LAYOUT);
        Self
    }
}

impl Drop for LayoutThread {
    fn drop(&mut self) {
        thread_state::exit(ThreadState::LAYOUT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field that a new version of Stylo adds has to be compared as well.
    #[test]
    fn every_part_of_a_style_is_compared() {
        use style::properties::style_structs::Font;
        let style = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let text = format!("{style:#?}");
        let fields: std::collections::BTreeSet<_> = text
            .lines()
            .filter_map(|line| line.strip_prefix("        "))
            .filter(|line| line.starts_with(|c: char| c.is_ascii_lowercase()))
            .filter_map(|line| line.split_once(':'))
            .map(|(name, _)| name)
            .collect();
        assert_eq!(fields, COMPARED.iter().copied().collect());
    }
}
