/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Style resolution for a given element or pseudo-element.

use crate::applicable_declarations::ApplicableDeclarationList;
use crate::computed_value_flags::ComputedValueFlags;
use crate::context::{
    CascadeInputs, ElementCascadeInputs, StyleContext, ThreadLocalStyleContext,
};
use crate::data::{EagerPseudoStyles, ElementStyles};
use crate::dom::{TElement, TNode};
use crate::matching::MatchMethods;
use crate::properties::longhands::display::computed_value::T as Display;
use crate::properties::{
    Adds, AnimationDeclarations, ComputedValues, FirstLineReparenting, OnTop,
    PropertyDeclarationId, VariableReads, cascade_on_top,
};
use crate::rule_cache::RuleCacheConditions;
use crate::rule_tree::{
    CascadeLevel, CascadeOrigin, RuleCascadeFlags, RuleTree, StrongRuleNode,
};
use crate::selector_parser::{PseudoElement, SelectorImpl};
use crate::sharing::by_rules::{Key, Known, Variant, can_share, takes_more};
use crate::stylist::RuleInclusion;
use log::Level::Trace;
use selectors::matching::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, VisitedHandlingMode,
};
#[cfg(feature = "gecko")]
use selectors::parser::PseudoElement as PseudoElementTrait;
use servo_arc::Arc;
use smallvec::SmallVec;

/// Whether pseudo-elements should be resolved or not.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PseudoElementResolution {
    /// Only resolve pseudo-styles if possibly applicable.
    IfApplicable,
    /// Force pseudo-element resolution.
    Force,
}

/// A struct that takes care of resolving the style of a given element.
pub struct StyleResolverForElement<'a, 'ctx, 'le, E>
where
    'ctx: 'a,
    'le: 'ctx,
    E: TElement + MatchMethods + 'le,
{
    element: E,
    context: &'a mut StyleContext<'ctx, E>,
    rule_inclusion: RuleInclusion,
    pseudo_resolution: PseudoElementResolution,
    /// The container queries that rules for pseudo-elements of the element asked.
    pseudo_queries: ComputedValueFlags,
    _marker: ::std::marker::PhantomData<&'le E>,
}

struct MatchingResults {
    rule_node: StrongRuleNode,
    flags: ComputedValueFlags,
}

/// The last rules of an element, down to the first of those that are its own.
#[derive(Default)]
struct OwnRules<'a> {
    /// The last one first, each with whether it is its own.
    rules: SmallVec<[(&'a StrongRuleNode, bool); 6]>,
    /// How many are its own.
    count: usize,
}

impl OwnRules<'_> {
    /// All rules of the element without this many of its own, from the last one.
    fn without(&self, count: usize, tree: &RuleTree) -> StrongRuleNode {
        let (last, _) = self.rules[0];
        if count == 0 {
            return last.clone();
        }
        let mut own = self.count;
        let &(first, _) = self.rules.last().unwrap();
        let mut path = first.parent().unwrap_or(first).clone();
        for (rules, is_own) in self.rules.iter().rev() {
            own -= usize::from(*is_own);
            if !is_own || own >= count {
                path = tree.path_with(&path, rules);
            }
        }
        path
    }
}

/// A style returned from the resolver machinery.
pub struct ResolvedStyle(pub Arc<ComputedValues>);

impl ResolvedStyle {
    /// Convenience accessor for the style.
    #[inline]
    pub fn style(&self) -> &ComputedValues {
        &self.0
    }
}

/// The primary style of an element or an element-backed pseudo-element.
pub struct PrimaryStyle {
    /// The style itself.
    pub style: ResolvedStyle,
    /// Whether the style was reused from another element via the rule node (see
    /// `StylesByRules`).
    pub reused_via_rule_node: bool,
}

/// A set of style returned from the resolver machinery.
pub struct ResolvedElementStyles {
    /// Primary style.
    pub primary: PrimaryStyle,
    /// Pseudo styles.
    pub pseudos: EagerPseudoStyles,
}

impl ResolvedElementStyles {
    /// Convenience accessor for the primary style.
    pub fn primary_style(&self) -> &Arc<ComputedValues> {
        &self.primary.style.0
    }

    /// Convenience mutable accessor for the style.
    pub fn primary_style_mut(&mut self) -> &mut Arc<ComputedValues> {
        &mut self.primary.style.0
    }
}

impl PrimaryStyle {
    /// Convenience accessor for the style.
    pub fn style(&self) -> &ComputedValues {
        &self.style.0
    }
}

impl From<ResolvedElementStyles> for ElementStyles {
    fn from(r: ResolvedElementStyles) -> ElementStyles {
        ElementStyles {
            primary: Some(r.primary.style.0),
            pseudos: r.pseudos,
        }
    }
}

pub(crate) fn with_default_parent_styles<E, F, R>(element: E, f: F) -> R
where
    E: TElement,
    F: FnOnce(Option<&ComputedValues>, Option<&ComputedValues>) -> R,
{
    let parent_el = element.inheritance_parent();
    let parent_data = parent_el.as_ref().and_then(|e| e.borrow_data());
    let parent_style = parent_data.as_ref().map(|d| d.styles.primary());

    let mut layout_parent_el = parent_el;
    let layout_parent_data;
    let mut layout_parent_style = parent_style;
    if parent_style.is_some_and(|s| s.is_display_contents()) {
        layout_parent_el = Some(layout_parent_el.unwrap().layout_parent());
        layout_parent_data = layout_parent_el.as_ref().unwrap().borrow_data().unwrap();
        layout_parent_style = Some(layout_parent_data.styles.primary());
    }

    f(
        parent_style.map(|x| &**x),
        layout_parent_style.map(|s| &**s),
    )
}

fn layout_parent_style_for_pseudo<'a>(
    primary_style: &'a PrimaryStyle,
    layout_parent_style: Option<&'a ComputedValues>,
) -> Option<&'a ComputedValues> {
    if primary_style.style().is_display_contents() {
        layout_parent_style
    } else {
        Some(primary_style.style())
    }
}

fn eager_pseudo_is_definitely_not_generated(
    pseudo: &PseudoElement,
    style: &ComputedValues,
) -> bool {
    if !pseudo.is_before_or_after() {
        return false;
    }

    if style
        .flags
        .intersects(ComputedValueFlags::DISPLAY_OR_CONTENT_DEPEND_ON_INHERITED_STYLE)
    {
        return false;
    }

    *style.get_box().get_display() == Display::None || style.ineffective_content_property()
}

impl<'a, 'ctx, 'le, E> StyleResolverForElement<'a, 'ctx, 'le, E>
where
    'ctx: 'a,
    'le: 'ctx,
    E: TElement + MatchMethods + 'le,
{
    /// Trivially construct a new StyleResolverForElement.
    pub fn new(
        element: E,
        context: &'a mut StyleContext<'ctx, E>,
        rule_inclusion: RuleInclusion,
        pseudo_resolution: PseudoElementResolution,
    ) -> Self {
        debug_assert_eq!(
            element.as_node().depth(),
            context.thread_local.current_dom_depth
        );
        Self {
            element,
            context,
            rule_inclusion,
            pseudo_resolution,
            pseudo_queries: ComputedValueFlags::empty(),
            _marker: ::std::marker::PhantomData,
        }
    }

    /// Resolve just the style of a given element.
    pub fn resolve_primary_style(
        &mut self,
        parent_style: Option<&ComputedValues>,
        layout_parent_style: Option<&ComputedValues>,
    ) -> PrimaryStyle {
        let primary_results = self.match_primary(VisitedHandlingMode::AllLinksUnvisited);

        let inside_link = parent_style.is_some_and(|s| s.visited_style().is_some());

        let visited_rules = if self.context.shared.visited_styles_enabled
            && (inside_link || self.element.is_link())
        {
            if self.needs_visited_matching() {
                let visited_matching_results =
                    self.match_primary(VisitedHandlingMode::RelevantLinkVisited);
                Some(visited_matching_results.rule_node)
            } else {
                // Not `None`: the style sharing cache compares these against
                // the candidate's visited rules, which are the same node.
                Some(primary_results.rule_node.clone())
            }
        } else {
            None
        };

        self.cascade_primary_style(
            CascadeInputs {
                rules: Some(primary_results.rule_node),
                visited_rules,
                flags: primary_results.flags,
                included_cascade_flags: RuleCascadeFlags::empty(),
            },
            parent_style,
            layout_parent_style,
        )
    }

    /// Whether matching again with the relevant link treated as visited can give a different rule
    /// node than the pass we already did.
    ///
    /// `:link` and `:visited` only match links, so for anything else other than them (and their
    /// pseudo-elements), this needs a selector testing link state from a position that reaches a
    /// non-link, like `a:visited span`.
    fn needs_visited_matching(&self) -> bool {
        if self.element.is_link() {
            return true;
        }
        if self.element.implemented_pseudo_element().is_some()
            && self
                .element
                .pseudo_element_originating_element()
                .is_some_and(|e| e.is_link())
        {
            return true;
        }
        self.context
            .shared
            .stylist
            .any_applicable_rule_data(self.element, |data| data.has_non_link_visited_dependency())
    }

    fn cascade_primary_style(
        &mut self,
        inputs: CascadeInputs,
        parent_style: Option<&ComputedValues>,
        layout_parent_style: Option<&ComputedValues>,
    ) -> PrimaryStyle {
        let (style, reused_via_rule_node) = self.cascade_or_reuse(
            inputs,
            parent_style,
            layout_parent_style,
            /* pseudo = */ None,
        );
        PrimaryStyle {
            style,
            reused_via_rule_node,
        }
    }

    /// Resolve the style of a given element, and all its eager pseudo-elements.
    pub fn resolve_style(
        &mut self,
        parent_style: Option<&ComputedValues>,
        layout_parent_style: Option<&ComputedValues>,
    ) -> ResolvedElementStyles {
        let mut primary_style = self.resolve_primary_style(parent_style, layout_parent_style);
        let pseudo_styles = self.resolve_pseudos(&mut primary_style, layout_parent_style);
        ResolvedElementStyles {
            primary: primary_style,
            pseudos: pseudo_styles,
        }
    }

    /// Matches and cascades the eager pseudo-elements of an element with this
    /// style. One with `display: none` has none, unless they are asked for.
    fn resolve_pseudos(
        &mut self,
        primary_style: &mut PrimaryStyle,
        layout_parent_style: Option<&ComputedValues>,
    ) -> EagerPseudoStyles {
        self.pseudo_queries = ComputedValueFlags::empty();

        let mut pseudo_styles = EagerPseudoStyles::default();
        if self.leaves_out_pseudos(primary_style) {
            return pseudo_styles;
        }

        if self
            .element
            .implemented_pseudo_element()
            .is_none_or(|p| p.is_element_backed())
        {
            let layout_parent_style_for_pseudo =
                layout_parent_style_for_pseudo(primary_style, layout_parent_style);
            SelectorImpl::each_eagerly_cascaded_pseudo_element(|pseudo| {
                let pseudo_style = self.resolve_pseudo_style(
                    &pseudo,
                    primary_style,
                    layout_parent_style_for_pseudo,
                );

                if let Some(style) = pseudo_style {
                    if !matches!(self.pseudo_resolution, PseudoElementResolution::Force)
                        && eager_pseudo_is_definitely_not_generated(&pseudo, &style.0)
                    {
                        return;
                    }
                    pseudo_styles.set(&pseudo, style.0);
                }
            })
        }

        // A pseudo-element that is not there with this answer has no style to keep the flags.
        let flags = primary_style.style().flags;
        if !flags.contains(self.pseudo_queries) {
            let pseudo = primary_style.style().pseudo();
            let style = primary_style
                .style()
                .clone_with_flags(flags | self.pseudo_queries, pseudo.as_ref());
            primary_style.style = ResolvedStyle(style);
        }
        pseudo_styles
    }

    /// Whether the pseudo-elements of an element with this style are not styled.
    fn leaves_out_pseudos(&self, primary_style: &PrimaryStyle) -> bool {
        cfg!(feature = "servo")
            && !matches!(self.pseudo_resolution, PseudoElementResolution::Force)
            && primary_style.style().get_box().get_display().is_none()
    }

    /// Matches the pseudo-elements of an element that is no longer
    /// `display: none`, where only its own rules were cascaded.
    pub fn resolve_shown_pseudos(&mut self, styles: &mut ResolvedElementStyles) {
        let depth = self.context.thread_local.current_dom_depth;
        let bloom_filter = &mut self.context.thread_local.bloom_filter;
        bloom_filter.insert_parents_recovering(self.element, depth);
        with_default_parent_styles(self.element, |_, layout_parent_style| {
            styles.pseudos = self.resolve_pseudos(&mut styles.primary, layout_parent_style);
        });
    }

    /// Cascades the pseudo-elements that have the rules again, once the element has another style
    /// to inherit from.
    #[cfg(feature = "servo")]
    pub fn cascade_pseudos_again(&mut self, styles: &mut ResolvedElementStyles) {
        for index in 0..styles.pseudos.as_array().len() {
            let Some(style) = styles.pseudos.as_array()[index].clone() else {
                continue;
            };
            let pseudo = PseudoElement::from_eager_index(index);
            let inputs = CascadeInputs::new_from_style(&style);
            let style = self.cascade_style_and_visited_for_pseudo_with_default_parents(
                inputs,
                &pseudo,
                &styles.primary,
            );
            styles.pseudos.set(&pseudo, style.0);
        }
    }

    /// Resolve an element's styles with the default inheritance parent/layout
    /// parents.
    pub fn resolve_style_with_default_parents(&mut self) -> ResolvedElementStyles {
        with_default_parent_styles(self.element, |parent_style, layout_parent_style| {
            self.resolve_style(parent_style, layout_parent_style)
        })
    }

    /// Cascade a set of rules, using the default parent for inheritance.
    pub fn cascade_style_and_visited_with_default_parents(
        &mut self,
        inputs: CascadeInputs,
    ) -> ResolvedStyle {
        with_default_parent_styles(self.element, |parent_style, layout_parent_style| {
            self.cascade_style_and_visited(
                inputs,
                parent_style,
                layout_parent_style,
                /* pseudo = */ None,
            )
        })
    }

    /// Cascade a set of rules for pseudo element, using the default parent for inheritance.
    pub fn cascade_style_and_visited_for_pseudo_with_default_parents(
        &mut self,
        inputs: CascadeInputs,
        pseudo: &PseudoElement,
        primary_style: &PrimaryStyle,
    ) -> ResolvedStyle {
        with_default_parent_styles(self.element, |_, layout_parent_style| {
            let layout_parent_style_for_pseudo =
                layout_parent_style_for_pseudo(primary_style, layout_parent_style);

            self.cascade_style_and_visited(
                inputs,
                Some(primary_style.style()),
                layout_parent_style_for_pseudo,
                Some(pseudo),
            )
        })
    }

    fn cascade_style_and_visited(
        &mut self,
        inputs: CascadeInputs,
        parent_style: Option<&ComputedValues>,
        layout_parent_style: Option<&ComputedValues>,
        pseudo: Option<&PseudoElement>,
    ) -> ResolvedStyle {
        self.cascade_or_reuse(inputs, parent_style, layout_parent_style, pseudo)
            .0
    }

    /// Takes the style that the same rules came to in this traversal for an
    /// element that inherits the same, or cascades them. Also returns whether it
    /// took one.
    fn cascade_or_reuse(
        &mut self,
        inputs: CascadeInputs,
        parent_style: Option<&ComputedValues>,
        layout_parent_style: Option<&ComputedValues>,
        pseudo: Option<&PseudoElement>,
    ) -> (ResolvedStyle, bool) {
        let parents = parent_style
            .zip(layout_parent_style)
            .filter(|_| !self.context.shared.options.disable_style_sharing_cache);
        let key = parents.and_then(|(parent, layout)| {
            Key::new(self.element, pseudo, &inputs, parent, layout)
        });
        let Some((key, parents)) = key.zip(parents) else {
            let known = self.cascade(&inputs, parent_style, layout_parent_style, pseudo, None);
            return (ResolvedStyle(known.style), false);
        };
        let styles = &self.context.thread_local.styles_by_rules;
        if let Some(known) = styles.find(&key, self.element, parents.0).cloned() {
            #[cfg(debug_assertions)]
            self.check(&known.style, &inputs, parents, pseudo);
            self.context.thread_local.statistics.styles_reused += 1;
            return (ResolvedStyle(known.style), true);
        }
        let known = self.make_style(&inputs, &key, parents, pseudo);
        (ResolvedStyle(known.style), false)
    }

    /// Makes a style that no element had yet, and keeps it for others.
    #[inline(never)]
    fn make_style(
        &mut self,
        inputs: &CascadeInputs,
        key: &Key,
        parents: (&ComputedValues, &ComputedValues),
        pseudo: Option<&PseudoElement>,
    ) -> Known {
        let known = match self.style_below_variant(inputs, parents, pseudo) {
            Some(known) => known,
            None => {
                let plain = pseudo.is_none()
                    && inputs.visited_rules.is_none()
                    && parents.0.visited_style().is_none();
                let own_rules = inputs.rules.as_ref().filter(|_| plain);
                let own_rules =
                    own_rules.map_or_else(OwnRules::default, |rules| self.own_rules(rules));
                if own_rules.count == 0 {
                    self.cascade(inputs, Some(parents.0), Some(parents.1), pseudo, None)
                } else {
                    self.cascade_with_own_rules(inputs, *key, &own_rules, parents)
                }
            },
        };
        let styles = &mut self.context.thread_local.styles_by_rules;
        let parents = [parents.0, parents.1].map(|css| css.to_arc());
        styles.insert(*key, self.element, known.clone(), parents);
        known
    }

    /// Where only custom properties set the parent apart from others, makes the
    /// style from the one that the rules come to below these.
    fn style_below_variant(
        &mut self,
        inputs: &CascadeInputs,
        parents: (&ComputedValues, &ComputedValues),
        pseudo: Option<&PseudoElement>,
    ) -> Option<Known> {
        let (parent, layout_parent) = parents;
        let Variant { base, names, .. } =
            (self.context.thread_local.styles_by_rules.variant(parent)?).clone();
        if inputs.visited_rules.is_some() || !std::ptr::eq(parent, layout_parent) {
            return None;
        }
        let key = Key::new(self.element, pseudo, inputs, &base, &base)?;
        let styles = &mut self.context.thread_local.styles_by_rules;
        let Some(model) = styles.model(&key) else {
            // It is only worth it for the second one.
            styles.insert_model(key, base);
            return None;
        };
        if !model.tries() {
            return None;
        }
        let styles = &self.context.thread_local.styles_by_rules;
        let known = match styles.find(&key, self.element, &base) {
            Some(known) => known.clone(),
            None => self.make_style(inputs, &key, (&base, &base), pseudo),
        };
        let applied = (can_share(&known.style) && !takes_more(&known.style))
            .then(|| {
                let on_top = OnTop {
                    base: &known,
                    rules: inputs.rules.clone()?,
                    pseudo,
                    adds: Adds::Inherited(&names),
                };
                self.cascade_on_top(on_top, parents)
            })
            .flatten();
        let styles = &mut self.context.thread_local.styles_by_rules;
        let Some(applied) = applied else {
            styles.model(&key)?.note_failure();
            return None;
        };
        styles.note_variant(&applied.style, &known.style, names);
        #[cfg(debug_assertions)]
        self.check(&applied.style, inputs, parents, pseudo);
        Some(applied)
    }

    /// Applies something to a known style, if that does.
    fn cascade_on_top(
        &mut self,
        on_top: OnTop,
        (parent, layout_parent): (&ComputedValues, &ComputedValues),
    ) -> Option<Known> {
        let ThreadLocalStyleContext {
            styles_by_rules,
            rule_cache,
            tree_counting_caches,
            ..
        } = &mut *self.context.thread_local;
        let guards = &self.context.shared.guards;
        let (rules, writing_mode) = (
            on_top.base.style.rules().clone(),
            on_top.base.style.writing_mode,
        );
        cascade_on_top(
            self.context.shared.stylist,
            on_top,
            || {
                let find = || VariableReads::new(&rules, guards, writing_mode);
                styles_by_rules.reads(&rules, writing_mode, find)
            },
            guards,
            parent,
            layout_parent,
            self.element,
            rule_cache,
            tree_counting_caches,
        )
    }

    /// Finds the rules of an element that can be applied to the style that its
    /// others come to: its style attribute, and rules that only declare a few
    /// custom properties. Pages have a lot of these that are each for one
    /// element, such as for the number of a list item. A few rules can come
    /// after them, if they declare other properties.
    fn own_rules<'r>(&self, rules: &'r StrongRuleNode) -> OwnRules<'r> {
        const FEW: usize = 16;
        const MOST_AFTER: usize = 4;
        let guards = &self.context.shared.guards;
        let mut last = OwnRules::default();
        let mut count = 0;
        for rules in rules.self_and_ancestors() {
            let priority = rules.cascade_priority();
            let level = priority.cascade_level();
            if level.origin() != CascadeOrigin::Author {
                break;
            }
            let Some(source) = rules.style_source() else {
                break;
            };
            let block = source.read(level.guard(guards));
            let is_attribute = priority.layer_order().is_style_attribute_layer();
            let is_own = level == CascadeLevel::same_tree_author_normal()
                && priority.flags().is_empty()
                && (is_attribute || block.len() <= FEW)
                && !block.any_important()
                && block.declarations().iter().all(|declaration| {
                    let id = declaration.id();
                    let mut after = last.rules.iter().filter(|(_, is_own)| !is_own);
                    (is_attribute || matches!(id, PropertyDeclarationId::Custom(..)))
                        && !after.any(|(after, _)| {
                            let guard = after.cascade_level().guard(guards);
                            let after = after.style_source().unwrap().read(guard);
                            // Which side is meant depends on the writing mode.
                            let any_side = || {
                                let mut others = after.declarations().iter();
                                id.is_logical() || others.any(|other| other.id().is_logical())
                            };
                            after.contains(id) || id.as_longhand().is_some() && any_side()
                        })
                });
            if !is_own && last.rules.len() - last.count == MOST_AFTER {
                break;
            }
            last.rules.push((rules, is_own));
            if is_own {
                last.count += 1;
                count = last.rules.len();
            }
        }
        last.rules.truncate(count);
        last
    }

    /// Cascades the rules of an element with some of its own. Where others have
    /// the same rules but for these, it shares the values from them, so that what
    /// is in all of them can have the same styles.
    fn cascade_with_own_rules(
        &mut self,
        inputs: &CascadeInputs,
        key: Key,
        own_rules: &OwnRules<'_>,
        parents: (&ComputedValues, &ComputedValues),
    ) -> Known {
        let (parent, layout_parent) = parents;
        let tree = self.context.shared.stylist.rule_tree();
        let others = own_rules.without(own_rules.count, tree);
        let base_key = key.with_rules(&others);
        let styles = &mut self.context.thread_local.styles_by_rules;
        let Some(model) = styles.model(&base_key) else {
            let known = self.cascade(inputs, Some(parent), Some(layout_parent), None, None);
            let styles = &mut self.context.thread_local.styles_by_rules;
            styles.insert_model(base_key, known.style.clone());
            return known;
        };
        let (tries, model) = (model.tries(), model.style.clone());
        if tries {
            if let Some(known) = self.apply_own_rules(inputs, key, own_rules, others, parents) {
                #[cfg(debug_assertions)]
                self.check(&known.style, inputs, parents, None);
                return known;
            }
            let styles = &mut self.context.thread_local.styles_by_rules;
            if let Some(model) = styles.model(&base_key) {
                model.note_failure();
            }
        }
        self.cascade(
            inputs,
            Some(parent),
            Some(layout_parent),
            None,
            Some(&model),
        )
    }

    /// Applies the rules of an element that are its own to the style that the
    /// others come to, if that does.
    fn apply_own_rules(
        &mut self,
        inputs: &CascadeInputs,
        key: Key,
        own_rules: &OwnRules<'_>,
        others: StrongRuleNode,
        parents: (&ComputedValues, &ComputedValues),
    ) -> Option<Known> {
        let (parent, layout_parent) = parents;
        let others_key = key.with_rules(&others);
        let base = CascadeInputs {
            rules: Some(others),
            visited_rules: None,
            flags: inputs.flags,
            included_cascade_flags: RuleCascadeFlags::empty(),
        };
        let mut known = self.base_style(&base, others_key, parents)?;
        // The last step that others share, and the custom properties since then.
        let mut shared = known.style.clone();
        let mut names = Vec::new();
        let own = own_rules.rules.iter().filter(|(_, is_own)| *is_own);
        for (index, (own, _)) in own.enumerate().collect::<SmallVec<[_; 2]>>().iter().rev() {
            let tree = self.context.shared.stylist.rule_tree();
            let rules = own_rules.without(*index, tree);
            // Others can have all but the last of these rules as well.
            let key = key.with_rules(&rules);
            let styles = &self.context.thread_local.styles_by_rules;
            if *index > 0
                && let Some(same) = styles.find(&key, self.element, parent)
            {
                known = same.clone();
                shared = known.style.clone();
                names.clear();
                continue;
            }
            let on_top = OnTop {
                base: &known,
                rules,
                pseudo: None,
                adds: Adds::Rule(own),
            };
            known = self.cascade_on_top(on_top, parents)?;
            let guard = own.cascade_level().guard(&self.context.shared.guards);
            let declarations = own.style_source()?.read(guard).declarations();
            names.extend(declarations.iter().filter_map(|declaration| {
                match declaration.id() {
                    PropertyDeclarationId::Custom(name) => Some(name.clone()),
                    PropertyDeclarationId::Longhand(..) => None,
                }
            }));
            if *index > 0 {
                let kept = [parent, layout_parent].map(|css| css.to_arc());
                let styles = &mut self.context.thread_local.styles_by_rules;
                if !styles.insert(key, self.element, known.clone(), kept) {
                    return None;
                }
            }
        }
        let styles = &mut self.context.thread_local.styles_by_rules;
        styles.note_variant(&known.style, &shared, names.into());
        Some(known)
    }

    /// The style that the rules of an element come to without its own.
    fn base_style(
        &mut self,
        inputs: &CascadeInputs,
        key: Key,
        parents: (&ComputedValues, &ComputedValues),
    ) -> Option<Known> {
        let styles = &self.context.thread_local.styles_by_rules;
        if let Some(known) = styles.find(&key, self.element, parents.0) {
            return Some(known.clone());
        }
        let known = self.cascade(inputs, Some(parents.0), Some(parents.1), None, None);
        let styles = &mut self.context.thread_local.styles_by_rules;
        let kept = [parents.0, parents.1].map(|css| css.to_arc());
        if styles.insert(key, self.element, known.clone(), kept) {
            return Some(known);
        }
        if let Some(model) = styles.model(&key) {
            model.has_base = false;
        }
        None
    }

    /// Checks a style from a shortcut against a cascade that takes nothing over
    /// from other elements.
    #[cfg(debug_assertions)]
    fn check(
        &mut self,
        style: &ComputedValues,
        inputs: &CascadeInputs,
        (parent, layout_parent): (&ComputedValues, &ComputedValues),
        pseudo: Option<&PseudoElement>,
    ) {
        let cascaded = self.context.shared.stylist.cascade_style_and_visited(
            Some(self.element),
            pseudo,
            inputs,
            &self.context.shared.guards,
            Some(parent),
            Some(layout_parent),
            FirstLineReparenting::No,
            /* try_tactic = */ &Default::default(),
            /* rule_cache = */ None,
            &mut Default::default(),
            &mut self.context.thread_local.tree_counting_caches,
        );
        style.assert_same(&cascaded);
    }

    /// Cascades rules. Values for the children that are the same as in `model` are
    /// taken from there.
    fn cascade(
        &mut self,
        inputs: &CascadeInputs,
        parent_style: Option<&ComputedValues>,
        layout_parent_style: Option<&ComputedValues>,
        pseudo: Option<&PseudoElement>,
        model: Option<&ComputedValues>,
    ) -> Known {
        debug_assert!(pseudo.is_none_or(|p| p.is_eager()));

        let mut conditions = RuleCacheConditions::default();
        let mut values = self.context.shared.stylist.cascade_style_and_visited(
            Some(self.element),
            pseudo,
            inputs,
            &self.context.shared.guards,
            parent_style,
            layout_parent_style,
            FirstLineReparenting::No,
            /* try_tactic = */ &Default::default(),
            Some(&self.context.thread_local.rule_cache),
            &mut conditions,
            &mut self.context.thread_local.tree_counting_caches,
        );

        if let Some((model, values)) = model.zip(Arc::get_mut(&mut values)) {
            values.share_inherited(model);
        }

        self.context.thread_local.rule_cache.insert_if_possible(
            &self.context.shared.guards,
            &values,
            pseudo,
            inputs,
            &conditions,
        );

        Known {
            style: values,
            adjusted: conditions.adjusted(),
        }
    }

    /// Cascade the element and pseudo-element styles with the default parents.
    pub fn cascade_styles_with_default_parents(
        &mut self,
        inputs: ElementCascadeInputs,
    ) -> ResolvedElementStyles {
        with_default_parent_styles(self.element, move |parent_style, layout_parent_style| {
            let primary_style =
                self.cascade_primary_style(inputs.primary, parent_style, layout_parent_style);

            let mut pseudo_styles = EagerPseudoStyles::default();
            let pseudos = inputs.pseudos.into_array();
            if let Some(mut pseudo_array) = pseudos.filter(|_| !self.leaves_out_pseudos(&primary_style))
            {
                let layout_parent_style_for_pseudo = if primary_style.style().is_display_contents()
                {
                    layout_parent_style
                } else {
                    Some(primary_style.style())
                };

                for (i, inputs) in pseudo_array.iter_mut().enumerate() {
                    if let Some(inputs) = inputs.take() {
                        let pseudo = PseudoElement::from_eager_index(i);

                        let style = self.cascade_style_and_visited(
                            inputs,
                            Some(primary_style.style()),
                            layout_parent_style_for_pseudo,
                            Some(&pseudo),
                        );

                        if !matches!(self.pseudo_resolution, PseudoElementResolution::Force)
                            && eager_pseudo_is_definitely_not_generated(&pseudo, &style.0)
                        {
                            continue;
                        }

                        pseudo_styles.set(&pseudo, style.0);
                    }
                }
            }

            ResolvedElementStyles {
                primary: primary_style,
                pseudos: pseudo_styles,
            }
        })
    }

    fn resolve_pseudo_style(
        &mut self,
        pseudo: &PseudoElement,
        originating_element_style: &PrimaryStyle,
        layout_parent_style: Option<&ComputedValues>,
    ) -> Option<ResolvedStyle> {
        let MatchingResults {
            rule_node,
            mut flags,
        } = self.match_pseudo(
            &originating_element_style.style.0,
            pseudo,
            VisitedHandlingMode::AllLinksUnvisited,
        )?;

        let mut visited_rules = None;
        if originating_element_style.style().visited_style().is_some() {
            visited_rules = self
                .match_pseudo(
                    &originating_element_style.style.0,
                    pseudo,
                    VisitedHandlingMode::RelevantLinkVisited,
                )
                .map(|results| {
                    flags |= results.flags;
                    results.rule_node
                });
        }

        Some(self.cascade_style_and_visited(
            CascadeInputs {
                rules: Some(rule_node),
                visited_rules,
                flags,
                included_cascade_flags: RuleCascadeFlags::empty(),
            },
            Some(originating_element_style.style()),
            layout_parent_style,
            Some(pseudo),
        ))
    }

    fn match_primary(&mut self, visited_handling: VisitedHandlingMode) -> MatchingResults {
        debug!(
            "Match primary for {:?}, visited: {:?}",
            self.element, visited_handling
        );
        let animation_declarations = self.element.animation_declarations(self.context.shared);
        let mut applicable_declarations = ApplicableDeclarationList::new();

        let bloom_filter = self.context.thread_local.bloom_filter.filter();
        let selector_caches = &mut self.context.thread_local.selector_caches;
        let mut matching_context = MatchingContext::new_for_visited(
            MatchingMode::Normal,
            Some(bloom_filter),
            selector_caches,
            visited_handling,
            self.context.shared.quirks_mode(),
            NeedsSelectorFlags::Yes,
            MatchingForInvalidation::No,
        );

        let stylist = &self.context.shared.stylist;
        // Compute the primary rule node.
        stylist.push_applicable_declarations(
            self.element,
            None,
            self.element.style_attribute(),
            self.element.smil_override(),
            &animation_declarations,
            self.rule_inclusion,
            &mut applicable_declarations,
            &mut matching_context,
        );

        let rule_node = stylist
            .rule_tree()
            .compute_rule_node(&mut applicable_declarations, &self.context.shared.guards);

        if log_enabled!(Trace) {
            trace!("Matched rules for {:?}:", self.element);
            for rn in rule_node.self_and_ancestors() {
                let source = rn.style_source();
                if source.is_some() {
                    trace!(" > {:?}", source);
                }
            }
        }

        MatchingResults {
            rule_node,
            flags: matching_context.extra_data.cascade_input_flags,
        }
    }

    fn match_pseudo(
        &mut self,
        originating_element_style: &ComputedValues,
        pseudo_element: &PseudoElement,
        visited_handling: VisitedHandlingMode,
    ) -> Option<MatchingResults> {
        debug!(
            "Match pseudo {:?} for {:?}, visited: {:?}",
            self.element, pseudo_element, visited_handling
        );
        debug_assert!(pseudo_element.is_eager());

        let animation_declarations = AnimationDeclarations::default();
        let mut applicable_declarations = ApplicableDeclarationList::new();

        let stylist = &self.context.shared.stylist;

        if !self
            .element
            .may_generate_pseudo(pseudo_element, originating_element_style)
        {
            return None;
        }

        let bloom_filter = self.context.thread_local.bloom_filter.filter();
        let selector_caches = &mut self.context.thread_local.selector_caches;

        let mut matching_context = MatchingContext::<'_, E::Impl>::new_for_visited(
            MatchingMode::ForStatelessPseudoElement,
            Some(bloom_filter),
            selector_caches,
            visited_handling,
            self.context.shared.quirks_mode(),
            NeedsSelectorFlags::Yes,
            MatchingForInvalidation::No,
        );
        matching_context.extra_data.originating_element_style = Some(originating_element_style);

        // NB: We handle animation rules for ::before and ::after when
        // traversing them.
        stylist.push_applicable_declarations(
            self.element,
            Some(pseudo_element),
            None,
            None,
            &animation_declarations,
            self.rule_inclusion,
            &mut applicable_declarations,
            &mut matching_context,
        );

        self.pseudo_queries |= matching_context.extra_data.cascade_input_flags
            & (ComputedValueFlags::container_query_flags()
                | ComputedValueFlags::USES_VIEWPORT_UNITS_ON_CONTAINER_QUERIES
                | ComputedValueFlags::USES_FONT_OR_WM_RELATIVE_UNITS_ON_CONTAINER_QUERIES);
        if applicable_declarations.is_empty() {
            return None;
        }

        let rule_node = stylist
            .rule_tree()
            .compute_rule_node(&mut applicable_declarations, &self.context.shared.guards);

        Some(MatchingResults {
            rule_node,
            flags: matching_context.extra_data.cascade_input_flags,
        })
    }

    /// Resolve the starting style by recascading with @starting-style rules included, similar to
    /// how after_change_style works.
    pub fn resolve_starting_style(
        &mut self,
        primary_style: &Arc<ComputedValues>,
        pseudo: Option<(PseudoElement, &PrimaryStyle)>,
    ) -> Option<ResolvedStyle> {
        if !RuleTree::has_starting_style(primary_style.rules()) {
            return None;
        }
        let inputs = CascadeInputs {
            rules: Some(primary_style.rules().clone()),
            visited_rules: primary_style.visited_rules().cloned(),
            flags: primary_style.flags.for_cascade_inputs(),
            included_cascade_flags: RuleCascadeFlags::STARTING_STYLE,
        };
        Some(self.cascade_with_default_parents(inputs, pseudo))
    }

    /// Cascades an element, or one of its pseudo-elements given with the style of the element.
    fn cascade_with_default_parents(
        &mut self,
        inputs: CascadeInputs,
        pseudo: Option<(PseudoElement, &PrimaryStyle)>,
    ) -> ResolvedStyle {
        match pseudo {
            Some((pseudo, primary)) => self
                .cascade_style_and_visited_for_pseudo_with_default_parents(inputs, &pseudo, primary),
            None => self.cascade_style_and_visited_with_default_parents(inputs),
        }
    }

    /// The style of an element or pseudo-element as it is without its animations.
    pub fn style_without_animations(
        &mut self,
        style: &Arc<ComputedValues>,
        pseudo: Option<(PseudoElement, &PrimaryStyle)>,
    ) -> Arc<ComputedValues> {
        let stylist = self.context.shared.stylist;
        let rules = stylist.rule_tree().remove_animation_rules(style.rules());
        if rules == *style.rules() {
            return style.clone();
        }
        let inputs = CascadeInputs {
            rules: Some(rules),
            visited_rules: style.visited_rules().cloned(),
            flags: style.flags.for_cascade_inputs(),
            included_cascade_flags: RuleCascadeFlags::empty(),
        };
        self.cascade_with_default_parents(inputs, pseudo).0
    }

    /// If there is no transition rule in the ComputedValues, it returns None.
    pub fn after_change_style(
        &mut self,
        primary_style: &Arc<ComputedValues>,
        pseudo: Option<(PseudoElement, &PrimaryStyle)>,
    ) -> Option<Arc<ComputedValues>> {
        let rule_node = primary_style.rules();
        let without_transition_rules = self
            .context
            .shared
            .stylist
            .rule_tree()
            .remove_transition_rule_if_applicable(rule_node);
        if without_transition_rules == *rule_node {
            // We don't have transition rule in this case, so return None to let
            // the caller use the original ComputedValues.
            return None;
        }

        // FIXME(bug 868975): We probably need to transition visited style as well.
        let inputs = CascadeInputs {
            rules: Some(without_transition_rules),
            visited_rules: primary_style.visited_rules().cloned(),
            flags: primary_style.flags.for_cascade_inputs(),
            included_cascade_flags: RuleCascadeFlags::empty(),
        };

        Some(self.cascade_with_default_parents(inputs, pseudo).0)
    }
}
