/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The styles that rules came to in a traversal, for all elements and
//! pseudo-elements that have the same rules and inherit the same.

use crate::computed_value_flags::ComputedValueFlags;
use crate::context::CascadeInputs;
use crate::custom_properties::Name;
use crate::dom::TElement;
use crate::logical_geometry::WritingMode;
use crate::properties::{ComputedValues, InheritedAddresses, VariableReads};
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
    /// What rules read of custom properties.
    reads: FxHashMap<(StrongRuleNode, u8), Arc<VariableReads>>,
    /// The styles that pass on the same as another one but for some custom
    /// properties, by their address.
    variants: FxHashMap<usize, Variant>,
}

/// A style that passes on the same as another one but for custom properties.
#[derive(Clone)]
pub struct Variant {
    /// The other style.
    pub base: Arc<ComputedValues>,
    /// The custom properties that can differ. None of them is registered.
    pub names: std::sync::Arc<[Name]>,
    _style: Arc<ComputedValues>,
}

/// An element with declarations of its own.
pub struct Model {
    /// Its style.
    pub style: Arc<ComputedValues>,
    /// Whether its other rules come to a style that can be kept.
    pub has_base: bool,
    /// How often declarations could be applied to that style, less the times
    /// that they could not.
    pub gain: i32,
}

impl Model {
    /// Whether to apply declarations to the style of the others. It counts as if
    /// that does, so that only those that do not have to be noted.
    pub fn tries(&mut self) -> bool {
        self.gain += 1;
        self.has_base
    }

    /// Notes that declarations could not be applied to the style of the others.
    /// Where most cannot, it is not tried again.
    pub fn note_failure(&mut self) {
        self.gain -= 2;
        self.has_base &= self.gain > -4;
    }
}

impl Key {
    /// What the style of an element or one of its pseudo-elements depends on.
    /// There is none if the style is not only made from rules.
    #[inline(always)]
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

/// Whether a style depends on nothing but its rules and what it inherits.
pub fn can_share(style: &ComputedValues) -> bool {
    let own = ComputedValueFlags::USES_CONTAINER_UNITS
        | ComputedValueFlags::USES_ELEMENT_SCOPED_RANDOM
        | ComputedValueFlags::tree_counting_function_flags();
    !style.flags.intersects(own) && style.attribute_references.is_none()
}

/// Whether a style takes values from that of its parent that are not inherited
/// by themselves. With a zoom, it does so without a flag that says it.
pub fn takes_more(style: &ComputedValues) -> bool {
    let flags = style.flags;
    flags.contains(ComputedValueFlags::INHERITS_RESET_STYLE) || !style.get_box().zoom.is_one()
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
        if !can_share(style) {
            return false;
        }
        let key = if takes_more(style) {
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
                gain: 0,
            },
        );
    }

    /// The style that this one passes on the same as, but for custom properties.
    pub fn variant(&self, style: &ComputedValues) -> Option<&Variant> {
        self.variants.get(&style.address())
    }

    /// Notes that a style was made from another one with other values of these
    /// custom properties, if it passes on the same otherwise.
    pub fn note_variant(
        &mut self,
        style: &Arc<ComputedValues>,
        base: &Arc<ComputedValues>,
        names: std::sync::Arc<[Name]>,
    ) {
        if names.is_empty() {
            return;
        }
        let [mut passed_on, other] = [style, base].map(|css| Inherited::from(css));
        passed_on.custom_properties = other.custom_properties;
        if passed_on != other {
            return;
        }
        let variant = Variant {
            base: base.clone(),
            names,
            _style: style.clone(),
        };
        self.variants.insert(style.address(), variant);
    }

    /// What rules read of custom properties, which `find` works out once.
    pub fn reads(
        &mut self,
        rules: &StrongRuleNode,
        writing_mode: WritingMode,
        find: impl FnOnce() -> VariableReads,
    ) -> Arc<VariableReads> {
        let key = (rules.clone(), writing_mode.bits());
        self.reads.entry(key).or_insert_with(|| Arc::new(find())).clone()
    }
}
