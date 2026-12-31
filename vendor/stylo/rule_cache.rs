/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A cache from rule node to computed values, in order to cache reset
//! properties.

use crate::FxHashMap;
use crate::computed_value_flags::ComputedValueFlags;
use crate::context::CascadeInputs;
use crate::custom_properties::Name;
use crate::custom_properties_map::CustomPropertiesMap;
use crate::logical_geometry::WritingMode;
use crate::properties::{
    ComputedValues, LonghandId, PropertyDeclaration, StyleBuilder, UnparsedValue,
};
use crate::rule_tree::{RuleCascadeFlags, StrongRuleNode};
use crate::selector_parser::PseudoElement;
use crate::shared_lock::StylesheetGuards;
use crate::values::computed::{Context, NonNegativeLength};
use crate::values::specified::color::ColorSchemeFlags;
use servo_arc::Arc;
use smallvec::SmallVec;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// The conditions for caching and matching a style in the rule cache.
#[derive(Clone, Debug, Default)]
pub struct RuleCacheConditions {
    uncacheable: bool,
    font_size: Option<NonNegativeLength>,
    line_height: Option<NonNegativeLength>,
    writing_mode: Option<WritingMode>,
    color_scheme: Option<ColorSchemeFlags>,
    adjusted: bool,
}

impl RuleCacheConditions {
    /// Notes that the style was adjusted after the cascade.
    pub fn set_adjusted(&mut self) {
        self.adjusted = true;
    }

    /// Whether the style was adjusted after the cascade.
    pub fn adjusted(&self) -> bool {
        self.adjusted
    }

    /// Sets the style as depending in the font-size value.
    pub fn set_font_size_dependency(&mut self, font_size: NonNegativeLength) {
        debug_assert!(self.font_size.is_none_or(|f| f == font_size));
        self.font_size = Some(font_size);
    }

    /// Sets the style as depending in the line-height value.
    pub fn set_line_height_dependency(&mut self, line_height: NonNegativeLength) {
        debug_assert!(self.line_height.is_none_or(|l| l == line_height));
        self.line_height = Some(line_height);
    }

    /// Sets the style as depending in the color-scheme property value.
    pub fn set_color_scheme_dependency(&mut self, color_scheme: ColorSchemeFlags) {
        debug_assert!(self.color_scheme.is_none_or(|cs| cs == color_scheme));
        self.color_scheme = Some(color_scheme);
    }

    /// Sets the style as uncacheable.
    pub fn set_uncacheable(&mut self) {
        self.uncacheable = true;
    }

    /// Sets the style as depending in the writing-mode value `writing_mode`.
    pub fn set_writing_mode_dependency(&mut self, writing_mode: WritingMode) {
        debug_assert!(self.writing_mode.is_none_or(|wm| wm == writing_mode));
        self.writing_mode = Some(writing_mode);
    }

    /// Returns whether the current style's reset properties are cacheable.
    fn cacheable(&self) -> bool {
        !self.uncacheable
    }
}

#[derive(Debug)]
struct CachedConditions {
    font_size: Option<NonNegativeLength>,
    line_height: Option<NonNegativeLength>,
    color_scheme: Option<ColorSchemeFlags>,
    writing_mode: Option<WritingMode>,
}

impl CachedConditions {
    /// Returns whether `style` matches the conditions.
    fn matches(&self, cached_style: &ComputedValues, style: &StyleBuilder) -> bool {
        if cached_style.effective_zoom != style.effective_zoom {
            return false;
        }

        if cached_style
            .flags
            .intersects(ComputedValueFlags::IS_IN_APPEARANCE_BASE_SUBTREE)
            != style
                .flags()
                .intersects(ComputedValueFlags::IS_IN_APPEARANCE_BASE_SUBTREE)
        {
            return false;
        }

        if let Some(fs) = self.font_size
            && style.get_font().slow_clone_font_size().computed_size != fs
        {
            return false;
        }

        if let Some(lh) = self.line_height {
            let new_line_height =
                style
                    .device
                    .calc_line_height(style.get_font(), style.writing_mode, None);
            if new_line_height != lh {
                return false;
            }
        }

        if self
            .color_scheme
            .is_some_and(|cs| style.get_inherited_ui().color_scheme_bits() != cs)
        {
            return false;
        }

        if self.writing_mode.is_some_and(|wm| style.writing_mode != wm) {
            return false;
        }

        true
    }
}

/// The declarations that values with `var()` or `env()` came to in this
/// traversal. Elements for which the custom properties in a value are the same
/// get the same declaration, and parsing it can cost more than the rest of
/// their cascade.
#[derive(Default)]
pub struct SubstitutionCache {
    known: RefCell<SubstitutionMap>,
    /// How many values were substituted and parsed.
    parsed: Cell<usize>,
    /// Maps that elements with custom properties of their own came to.
    maps: RefCell<FxHashMap<usize, VecDeque<CustomPropertiesMap>>>,
}

type SubstitutionMap = FxHashMap<(usize, LonghandId), KnownValue>;

struct KnownValue {
    /// Kept alive, so that no other value gets its address.
    _value: Arc<UnparsedValue>,
    /// The custom properties that it can read, if that is known.
    names: Option<Vec<Name>>,
    substituted: SmallVec<[Substituted; 1]>,
}

struct Substituted {
    /// Kept alive, so that nothing changes it in place.
    variables: CustomPropertiesMap,
    writing_mode: WritingMode,
    declaration: PropertyDeclaration,
}

impl SubstitutionCache {
    /// For how many other custom properties the value of one declaration is kept.
    const VARIANTS: usize = 4;

    /// How many maps with the same first name are kept.
    const MAPS: usize = 16;

    /// Takes the map of another element that has the same custom properties, so
    /// that the children of both can have the same styles.
    pub fn share_map(&self, map: &mut CustomPropertiesMap) {
        let Some(name) = map.first_own_name() else {
            return;
        };
        let mut maps = self.maps.borrow_mut();
        let known = maps.entry(name.get_hash() as usize).or_default();
        if let Some(same) = known.iter().find(|known| known.is_same_addition(map)) {
            *map = same.clone();
            return;
        }
        if known.len() == Self::MAPS {
            known.pop_front();
        }
        known.push_back(map.clone());
    }

    /// How many values were substituted and parsed.
    pub fn parsed(&self) -> usize {
        self.parsed.get()
    }

    /// Counts a value that is substituted and parsed.
    pub fn count_parsed(&self) {
        self.parsed.set(self.parsed.get() + 1);
    }

    /// Returns the declaration for `value` with the custom properties and the
    /// writing mode of an element.
    pub fn find(
        &self,
        value: &Arc<UnparsedValue>,
        longhand: LonghandId,
        variables: &CustomPropertiesMap,
        writing_mode: WritingMode,
    ) -> Option<PropertyDeclaration> {
        let cache = self.known.borrow();
        let KnownValue {
            names, substituted, ..
        } = cache.get(&(value.heap_ptr().addr(), longhand))?;
        let mut alike = substituted
            .iter()
            .filter(|known| known.writing_mode == writing_mode);
        let found = alike
            .clone()
            .find(|known| known.variables.ptr_eq(variables))
            .or_else(|| {
                let names = names.as_ref()?;
                alike.find(|known| known.variables.has_same(names, variables))
            })?;
        Some(found.declaration.clone())
    }

    /// Keeps a declaration in place of the oldest one for the same value.
    pub fn insert(
        &self,
        value: &Arc<UnparsedValue>,
        longhand: LonghandId,
        variables: &CustomPropertiesMap,
        writing_mode: WritingMode,
        declaration: PropertyDeclaration,
    ) {
        let mut cache = self.known.borrow_mut();
        let known = cache
            .entry((value.heap_ptr().addr(), longhand))
            .or_insert_with(|| KnownValue {
                _value: value.clone(),
                names: value.names(),
                substituted: SmallVec::new(),
            });
        if known.substituted.len() == Self::VARIANTS {
            known.substituted.remove(0);
        }
        known.substituted.push(Substituted {
            variables: variables.clone(),
            writing_mode,
            declaration,
        });
    }
}

/// A TLS cache from rules matched to computed values.
pub struct RuleCache {
    /// What the values with variables came to.
    pub substitutions: SubstitutionCache,
    // FIXME(emilio): Consider using LRUCache or something like that?
    map: FxHashMap<StrongRuleNode, SmallVec<[(CachedConditions, Arc<ComputedValues>); 1]>>,
}

impl Default for RuleCache {
    fn default() -> Self {
        Self::new()
    }
}

impl RuleCache {
    /// Creates an empty `RuleCache`.
    pub fn new() -> Self {
        Self {
            substitutions: SubstitutionCache::default(),
            map: FxHashMap::default(),
        }
    }

    /// Walk the rule tree and return a rule node for using as the key
    /// for rule cache.
    ///
    /// It currently skips animation / style attribute / preshint rules when they don't contain any
    /// declaration of a reset property. We don't skip other levels because walking the whole
    /// parent chain can be expensive.
    ///
    /// TODO(emilio): Measure this, this was not super-well measured for performance (this was done
    /// for memory in bug 1427681)... Walking the rule tree might be worth it if we hit the cache
    /// enough?
    fn get_rule_node_for_cache<'r>(
        guards: &StylesheetGuards,
        mut rule_node: Option<&'r StrongRuleNode>,
    ) -> Option<&'r StrongRuleNode> {
        use crate::rule_tree::CascadeOrigin;
        while let Some(node) = rule_node {
            let priority = node.cascade_priority();
            let cascade_level = priority.cascade_level();
            let should_try_to_skip = cascade_level.is_animation()
                || cascade_level.origin() == CascadeOrigin::PresHints
                || priority.layer_order().is_style_attribute_layer();
            if !should_try_to_skip {
                break;
            }
            if let Some(source) = node.style_source() {
                let decls = source.get().read_with(cascade_level.guard(guards));
                if decls.contains_any_reset() {
                    break;
                }
            }
            rule_node = node.parent();
        }
        rule_node
    }

    /// Finds a node in the properties matched cache.
    ///
    /// This needs to receive a `StyleBuilder` with the `early` properties
    /// already applied.
    pub fn find(&self, guards: &StylesheetGuards, context: &Context) -> Option<&ComputedValues> {
        // A pseudo-element with property restrictions can result in different
        // computed values if it's also used for a non-pseudo.
        if context
            .builder
            .pseudo
            .is_some_and(|p| !p.property_restriction().is_empty())
        {
            return None;
        }

        if context
            .included_cascade_flags
            .contains(RuleCascadeFlags::STARTING_STYLE)
        {
            // We don't want to cache nor include starting-style rules.
            return None;
        }

        let rules = context.builder.rules.as_ref();
        let rules = Self::get_rule_node_for_cache(guards, rules)?;
        let cached_values = self.map.get(rules)?;

        for (conditions, values) in cached_values.iter() {
            if conditions.matches(values, &context.builder) {
                debug!("Using cached reset style with conditions {:?}", conditions);
                return Some(&**values);
            }
        }
        None
    }

    /// Inserts a node into the rules cache if possible.
    ///
    /// Returns whether the style was inserted into the cache.
    pub fn insert_if_possible(
        &mut self,
        guards: &StylesheetGuards,
        style: &Arc<ComputedValues>,
        pseudo: Option<&PseudoElement>,
        inputs: &CascadeInputs,
        conditions: &RuleCacheConditions,
    ) -> bool {
        if !conditions.cacheable() {
            return false;
        }

        // A pseudo-element with property restrictions can result in different computed values if
        // it's also used for a non-pseudo.
        // TODO: we could consider inserting them and just checking the builder like we do for zoom.
        if pseudo.is_some_and(|p| !p.property_restriction().is_empty()) {
            return false;
        }

        // Don't insert @starting-style styles in the cache, for the same reason.
        if inputs
            .included_cascade_flags
            .contains(RuleCascadeFlags::STARTING_STYLE)
        {
            return false;
        }

        let rules = style.rules.as_ref();
        let rules = match Self::get_rule_node_for_cache(guards, rules) {
            Some(r) => r.clone(),
            None => return false,
        };

        debug!(
            "Inserting cached reset style with conditions {:?}",
            conditions
        );
        let cached_conditions = CachedConditions {
            writing_mode: conditions.writing_mode,
            font_size: conditions.font_size,
            line_height: conditions.line_height,
            color_scheme: conditions.color_scheme,
        };
        self.map
            .entry(rules)
            .or_default()
            .push((cached_conditions, style.clone()));
        true
    }
}
