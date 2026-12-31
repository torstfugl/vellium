/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The styles that rules came to in a traversal, for all elements and
//! pseudo-elements that have the same rules and inherit the same.

use crate::computed_value_flags::ComputedValueFlags;
use crate::context::CascadeInputs;
use crate::dom::TElement;
use crate::properties::{ComputedValues, InheritedAddresses};
use crate::rule_tree::StrongRuleNode;
use crate::selector_parser::PseudoElement;
use crate::values::specified::align::AlignFlags;
use crate::{FxHashMap, LocalName, Namespace};
use servo_arc::Arc;
use smallvec::SmallVec;

/// All that a cascade reads, other than the name of the element. The addresses
/// are of what an `Entry` keeps alive.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct Key {
    rules: usize,
    visited_rules: usize,
    parent: Inherited,
    /// The parent style itself, for a style that takes more from it.
    whole_parent: usize,
    /// The style of the layout parent, if it is of a link that may be visited.
    whole_layout_parent: usize,
    layout_parent_display: u16,
    layout_parent_box: usize,
    flags: u64,
    pseudo: Option<PseudoElement>,
    /// Whether an element in a link that may be visited is that link.
    is_link: bool,
    /// Whether the parent of an SVG element is one as well, which decides what
    /// `display: contents` does on an `<svg>`.
    in_svg: bool,
}

/// What a style takes from the one of its parent, unless it inherits a property
/// that is not inherited by itself. Parents that differ only in other values,
/// such as each row of a list that has a place of its own, are alike here.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Inherited {
    structs: InheritedAddresses,
    custom_properties: usize,
    zoom: u32,
    flags: u32,
    writing_mode: u8,
    display: u16,
    /// The computed `justify-items`, if a child can take it over.
    justify_items: u8,
}

impl Inherited {
    fn from(parent: &ComputedValues) -> Self {
        let justify_items = parent.get_position().justify_items.computed.0.0;
        Self {
            structs: parent.inherited_addresses(),
            custom_properties: parent.custom_properties().inherited.address(),
            zoom: parent.effective_zoom.value().to_bits(),
            flags: parent.flags.maybe_inherited().bits(),
            writing_mode: parent.writing_mode.bits(),
            display: parent.get_display().to_u16(),
            justify_items: if justify_items.contains(AlignFlags::LEGACY) {
                justify_items.bits()
            } else {
                0
            },
        }
    }
}

/// A style by its rules.
#[derive(Clone)]
pub struct Known {
    /// The style.
    pub style: Arc<ComputedValues>,
    /// Whether it was adjusted after the cascade.
    pub adjusted: bool,
}

struct Entry {
    name: LocalName,
    namespace: Namespace,
    known: Known,
    _parents: [Arc<ComputedValues>; 2],
}

/// The styles by what they were made from.
#[derive(Default)]
pub struct StylesByRules {
    styles: FxHashMap<Key, SmallVec<[Entry; 1]>>,
    /// The first style of an element with declarations of its own, by its other
    /// rules. The key can be of a parent that is gone, which only means that a
    /// style is compared with one that has other values.
    models: FxHashMap<Key, Model>,
}

/// An element with declarations of its own.
pub struct Model {
    /// Its style.
    pub style: Arc<ComputedValues>,
    /// Whether its other rules come to a style that can be kept.
    pub has_base: bool,
}

impl Key {
    /// What the style of an element or one of its pseudo-elements depends on.
    /// There is none if the style is not only made from rules.
    pub fn new<E: TElement>(
        element: E,
        pseudo: Option<&PseudoElement>,
        inputs: &CascadeInputs,
        parent: &ComputedValues,
        layout_parent: &ComputedValues,
    ) -> Option<Self> {
        if !inputs.included_cascade_flags.is_empty() || !element.matches_user_and_content_rules() {
            return None;
        }
        let address = |rules: &StrongRuleNode| rules.address();
        let whole = |css: &ComputedValues| {
            let visited = css.visited_style().is_some();
            if visited { css.address() } else { 0 }
        };
        Some(Self {
            rules: address(inputs.rules.as_ref()?),
            visited_rules: inputs.visited_rules.as_ref().map_or(0, address),
            parent: Inherited::from(parent),
            whole_parent: whole(parent),
            whole_layout_parent: whole(layout_parent),
            layout_parent_display: layout_parent.get_display().to_u16(),
            layout_parent_box: std::ptr::from_ref(layout_parent.get_inherited_box()).addr(),
            flags: inputs.flags.bits().into(),
            pseudo: pseudo.cloned(),
            is_link: (inputs.visited_rules.is_some() || parent.visited_style().is_some())
                && element.is_link(),
            in_svg: element.is_svg_element()
                && element
                    .traversal_parent()
                    .is_some_and(|parent| parent.is_svg_element()),
        })
    }

    /// The key of a style that also takes values from its parent that are not
    /// inherited by themselves.
    fn below(self, parent: &ComputedValues) -> Self {
        Self {
            whole_parent: parent.address(),
            ..self
        }
    }

    /// The key of the style that other rules come to for the same element.
    pub fn with_rules(self, rules: &StrongRuleNode) -> Self {
        Self {
            rules: rules.address(),
            ..self
        }
    }
}

impl StylesByRules {
    /// Returns the style that another element with the same name got.
    pub fn find<E: TElement>(
        &self,
        key: &Key,
        element: E,
        parent: &ComputedValues,
    ) -> Option<&Known> {
        let find = |key: &Key| {
            self.styles.get(key)?.iter().find(|entry| {
                *entry.name == *element.local_name() && *entry.namespace == *element.namespace()
            })
        };
        let entry = find(key).or_else(|| find(&key.below(parent)))?;
        Some(&entry.known)
    }

    /// Keeps a style, unless it depends on something else about the element.
    /// Returns whether it was kept.
    pub fn insert<E: TElement>(
        &mut self,
        key: Key,
        element: E,
        known: Known,
        parents: [Arc<ComputedValues>; 2],
    ) -> bool {
        let style = &known.style;
        let own = ComputedValueFlags::USES_CONTAINER_UNITS
            | ComputedValueFlags::USES_ELEMENT_SCOPED_RANDOM
            | ComputedValueFlags::tree_counting_function_flags();
        if style.flags.intersects(own) || style.attribute_references.is_some() {
            return false;
        }
        // With a zoom, some values are taken over without a flag that says so.
        let takes_more = style
            .flags
            .contains(ComputedValueFlags::INHERITS_RESET_STYLE)
            || !style.get_box().zoom.is_one();
        let key = if takes_more {
            key.below(&parents[0])
        } else {
            key
        };
        self.styles.entry(key).or_default().push(Entry {
            name: LocalName::cast(element.local_name()).clone(),
            namespace: Namespace::cast(element.namespace()).clone(),
            known,
            _parents: parents,
        });
        true
    }

    /// The first element with declarations of its own on top of the same rules.
    pub fn model(&mut self, base: &Key) -> Option<&mut Model> {
        self.models.get_mut(base)
    }

    /// Keeps the first style of an element with declarations of its own.
    pub fn insert_model(&mut self, base: Key, style: Arc<ComputedValues>) {
        self.models.insert(
            base,
            Model {
                style,
                has_base: true,
            },
        );
    }
}
