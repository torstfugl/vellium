/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The styles that rules came to in a traversal, for all elements and
//! pseudo-elements that have the same rules and the same parent style.

use crate::computed_value_flags::ComputedValueFlags;
use crate::context::CascadeInputs;
use crate::dom::TElement;
use crate::properties::ComputedValues;
use crate::rule_tree::StrongRuleNode;
use crate::selector_parser::PseudoElement;
use crate::{FxHashMap, LocalName, Namespace};
use servo_arc::Arc;
use smallvec::SmallVec;

/// All that a cascade reads, other than the name of the element. The addresses
/// are of what an `Entry` keeps alive.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct Key {
    rules: usize,
    visited_rules: usize,
    parent: usize,
    layout_parent: usize,
    flags: u64,
    pseudo: Option<PseudoElement>,
    /// Whether an element in a link that may be visited is that link.
    is_link: bool,
    /// Whether the parent of an SVG element is one as well, which decides what
    /// `display: contents` does on an `<svg>`.
    in_svg: bool,
}

struct Entry {
    name: LocalName,
    namespace: Namespace,
    style: Arc<ComputedValues>,
    _parents: [Arc<ComputedValues>; 2],
}

/// The styles by what they were made from.
#[derive(Default)]
pub struct StylesByRules(FxHashMap<Key, SmallVec<[Entry; 1]>>);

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
        Some(Self {
            rules: address(inputs.rules.as_ref()?),
            visited_rules: inputs.visited_rules.as_ref().map_or(0, address),
            parent: std::ptr::from_ref(parent).addr(),
            layout_parent: std::ptr::from_ref(layout_parent).addr(),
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
}

impl StylesByRules {
    /// Returns the style that another element with the same name got.
    pub fn find<E: TElement>(&self, key: &Key, element: E) -> Option<&Arc<ComputedValues>> {
        let entry = self.0.get(key)?.iter().find(|entry| {
            *entry.name == *element.local_name() && *entry.namespace == *element.namespace()
        })?;
        Some(&entry.style)
    }

    /// Keeps a style, unless it depends on something else about the element.
    pub fn insert<E: TElement>(
        &mut self,
        key: Key,
        element: E,
        style: &Arc<ComputedValues>,
        parents: [Arc<ComputedValues>; 2],
    ) {
        let own = ComputedValueFlags::USES_CONTAINER_UNITS
            | ComputedValueFlags::USES_ELEMENT_SCOPED_RANDOM
            | ComputedValueFlags::tree_counting_function_flags();
        if style.flags.intersects(own) || style.attribute_references.is_some() {
            return;
        }
        self.0.entry(key).or_default().push(Entry {
            name: LocalName::cast(element.local_name()).clone(),
            namespace: Namespace::cast(element.namespace()).clone(),
            style: style.clone(),
            _parents: parents,
        });
    }
}
