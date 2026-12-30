/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! How far a change to a child list reaches among the siblings after it.

use crate::derives::*;
use crate::dom::TElement;
use crate::selector_parser::SelectorImpl;
use selectors::matching::{matches_selector, MatchingContext};
use selectors::parser::{Combinator, Component, NthType, Selector};

/// A selector that looks at the place of an element among its siblings.
#[derive(Clone, Debug, MallocSizeOf)]
struct Placed {
    #[ignore_malloc_size_of = "Arc"]
    selector: Selector<SelectorImpl>,
    /// Where the part for the parent of the siblings starts.
    offset: usize,
    /// Whether that part can also match an element further up.
    any_ancestor: bool,
    /// Whether that part looks at more than names, classes and attributes. A
    /// state or the `style` attribute changes far more often than those.
    fleeting: bool,
}

/// What the selectors of some rules see of the siblings before an element.
#[derive(Clone, Debug, Default, MallocSizeOf)]
pub struct SiblingReach {
    adjacent: usize,
    /// Those with `~` or an `:nth-*()` that counts from the start, which can
    /// look at every sibling before an element.
    counting: Vec<Placed>,
    /// Some selector counts siblings, and does not say below what.
    counts_anywhere: bool,
    /// Those that match an element by whether one around it is the first or
    /// the last child.
    edges: Vec<Placed>,
    /// Some selector does that, and does not say below what.
    edges_anywhere: bool,
    /// Some `:nth-child(... of ...)` counts elements by others, or is in a
    /// `:has()`.
    counts_by_others: bool,
}

/// What a selector in another one has.
#[derive(Default)]
struct Inner {
    adjacent: usize,
    /// How many `:first-child` or `:only-child` it has. The sibling after a new
    /// first child was the first one before.
    edges: usize,
    counts: bool,
    crosses: bool,
    /// It has a `:scope`, whose parent is not one in the document tree unless
    /// the rule is in an `@scope`.
    scope: bool,
    /// It has a `:host`, `::slotted()` or `::part()`, which take the match to
    /// another tree.
    other_tree: bool,
    /// It has an `:nth-child(... of ...)`.
    counts_some: bool,
    /// It has one with a selector that looks at more than one element, or one
    /// in a `:has()`, which is for an element further away.
    counts_by_others: bool,
}

impl Placed {
    fn new(
        selector: &Selector<SelectorImpl>,
        combinator: Combinator,
        combinator_index: usize,
    ) -> Self {
        let offset = combinator_index + 1;
        let mut part = selector.iter_raw_match_order().skip(offset);
        Self {
            selector: selector.clone(),
            offset,
            any_ancestor: combinator == Combinator::Descendant,
            fleeting: part.any(is_fleeting),
        }
    }

    /// Whether the part for the parent matches this one.
    fn is_in<E>(&self, parent: E, context: &mut MatchingContext<SelectorImpl>) -> bool
    where
        E: TElement,
    {
        let mut next = Some(parent);
        while let Some(element) = next {
            if matches_selector(&self.selector, self.offset, None, element, context) {
                return true;
            }
            next = element.parent_element().filter(|_| self.any_ancestor);
        }
        false
    }
}

fn is_fleeting(component: &Component<SelectorImpl>) -> bool {
    match component {
        Component::Combinator(_)
        | Component::LocalName(_)
        | Component::ID(_)
        | Component::Class(_)
        | Component::ExplicitUniversalType
        | Component::ExplicitAnyNamespace
        | Component::ExplicitNoNamespace
        | Component::DefaultNamespace(_)
        | Component::Namespace(..)
        | Component::Root => false,
        Component::AttributeInNoNamespaceExists { local_name, .. }
        | Component::AttributeInNoNamespace { local_name, .. } => {
            *local_name == local_name!("style")
        },
        Component::Is(list) | Component::Where(list) | Component::Negation(list) => list
            .slice()
            .iter()
            .any(|selector| selector.iter_raw_match_order().any(is_fleeting)),
        _ => true,
    }
}

/// Whether a component looks at another element than the one that it is for.
fn sees_others(component: &Component<SelectorImpl>) -> bool {
    match component {
        Component::Combinator(_) | Component::Has(_) => true,
        Component::Is(list) | Component::Where(list) | Component::Negation(list) => list
            .slice()
            .iter()
            .any(|selector| selector.iter_raw_match_order().any(sees_others)),
        _ => false,
    }
}

impl Inner {
    fn note<'a>(&mut self, selectors: impl IntoIterator<Item = &'a Selector<SelectorImpl>>) {
        for selector in selectors {
            for component in selector.iter_raw_match_order() {
                self.component(component);
            }
        }
    }

    fn component(&mut self, component: &Component<SelectorImpl>) {
        match component {
            Component::Combinator(Combinator::NextSibling) => self.adjacent += 1,
            Component::Combinator(Combinator::LaterSibling) => self.counts = true,
            Component::Combinator(_) => self.crosses = true,
            // It matches as `:first-child:last-child` does.
            Component::Nth(data) if data.is_simple_edge() || data.ty == NthType::OnlyChild => {
                self.edges += 1
            },
            Component::Nth(..) => self.counts = true,
            Component::NthOf(data) => {
                self.counts = true;
                self.counts_some = true;
                self.counts_by_others |= data
                    .selectors()
                    .iter()
                    .any(|selector| selector.iter_raw_match_order().any(sees_others));
                self.note(data.selectors());
            },
            Component::Is(list) | Component::Where(list) | Component::Negation(list) => {
                self.note(list.slice())
            },
            Component::Has(list) => {
                let mut inner = Self::default();
                inner.note(list.iter().map(|relative| &relative.selector));
                self.counts_by_others |= inner.counts_some;
                if inner.adjacent != 0 || inner.counts || inner.scope {
                    self.counts = true;
                    self.crosses = true;
                }
            },
            Component::Host(selector) => {
                self.other_tree = true;
                self.note(selector);
            },
            Component::Slotted(selector) => {
                self.other_tree = true;
                self.note([selector]);
            },
            Component::Part(..) => self.other_tree = true,
            Component::Scope | Component::ImplicitScope => self.scope = true,
            // The parent of this is not one in the document tree.
            Component::ParentSelector => {
                self.counts = true;
                self.crosses = true;
            },
            _ => {},
        }
    }
}

impl SiblingReach {
    /// Notes the selector of a rule in an `@scope`, or one that says where the
    /// scope starts or ends. It can be about any element around that of the rule.
    pub fn note_scoped(&mut self, selector: &Selector<SelectorImpl>) {
        let mut inner = Inner::default();
        inner.note([selector]);
        self.counts_by_others |= inner.counts_some;
        let adjacent = inner.adjacent + inner.edges;
        if adjacent != 0 || inner.counts {
            self.adjacent = self.adjacent.max(adjacent);
            self.counts_anywhere = true;
            self.edges_anywhere = true;
        }
    }

    /// Notes the selector of a rule that is in no `@scope`.
    pub fn note(&mut self, selector: &Selector<SelectorImpl>) {
        let mut adjacent = 0;
        // Whether the siblings on the way to the next ancestor are counted.
        let mut counts = false;
        let mut other_tree = false;
        let mut found = Vec::new();
        let mut edges = false;
        for (index, component) in selector.iter_raw_match_order().enumerate() {
            if let Component::Combinator(combinator) = component {
                match combinator {
                    Combinator::Child | Combinator::Descendant => {
                        if std::mem::take(&mut counts) {
                            found.push(Placed::new(selector, *combinator, index));
                        }
                    },
                    Combinator::NextSibling => adjacent += 1,
                    Combinator::LaterSibling => counts = true,
                    Combinator::PseudoElement => {},
                    Combinator::SlotAssignment | Combinator::Part => other_tree = true,
                }
                continue;
            }
            let mut inner = Inner::default();
            inner.component(component);
            inner.counts |= inner.scope;
            inner.crosses |= inner.scope;
            adjacent += inner.adjacent + inner.edges;
            counts |= inner.counts;
            other_tree |= inner.other_tree;
            self.counts_anywhere |= inner.counts && inner.crosses;
            edges |= inner.edges != 0;
            self.counts_by_others |= inner.counts_by_others;
        }
        self.edges_anywhere |= edges && other_tree;
        if edges && !self.edges_anywhere {
            self.note_edges(selector, false);
        }
        other_tree &= adjacent != 0 || !found.is_empty();
        self.counts_anywhere |= counts || other_tree;
        self.adjacent = self.adjacent.max(adjacent);
        self.counting.append(&mut found);
    }

    /// Notes where a selector looks at a first or last child around the element
    /// that the rule is for. `around` says that the last compound is already
    /// for such an element. Returns whether that compound looks at its own place.
    fn note_edges(&mut self, selector: &Selector<SelectorImpl>, around: bool) -> bool {
        let mut passed = false;
        let mut edge = false;
        for (index, component) in selector.iter_raw_match_order().enumerate() {
            match component {
                Component::Combinator(combinator @ (Combinator::Child | Combinator::Descendant)) => {
                    if std::mem::take(&mut edge) && (around || passed) {
                        self.edges.push(Placed::new(selector, *combinator, index));
                    }
                    passed = true;
                },
                Component::Is(list) | Component::Where(list) | Component::Negation(list) => {
                    for inner in list.slice() {
                        edge |= self.note_edges(inner, around || passed);
                    }
                },
                component => {
                    let mut inner = Inner::default();
                    inner.component(component);
                    edge |= inner.edges != 0;
                    self.edges_anywhere |= inner.edges != 0 && (inner.crosses || inner.scope);
                },
            }
        }
        // Nothing says below what the element at the edge has to be.
        self.edges_anywhere |= edge && passed;
        edge && !passed
    }

    /// Forgets all selectors.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The most `+` and `:first-child` in one selector.
    pub fn adjacent(&self) -> usize {
        self.adjacent
    }

    /// Whether some selector can look at all siblings before an element.
    pub fn counts(&self) -> bool {
        self.counts_anywhere || !self.counting.is_empty()
    }

    /// Whether some selector counts siblings, and does not say below what.
    pub fn counts_anywhere(&self) -> bool {
        self.counts_anywhere
    }

    /// Whether some `:nth-child(... of ...)` counts elements by what is around,
    /// beside or in them, or decides for an anchor of a `:has()`.
    pub fn counts_by_others(&self) -> bool {
        self.counts_by_others
    }

    /// Whether a selector can look at all siblings before a child of `parent`.
    pub fn counts_children_of<E>(
        &self,
        parent: E,
        context: &mut MatchingContext<SelectorImpl>,
    ) -> bool
    where
        E: TElement,
    {
        self.counts_anywhere || self.counting.iter().any(|placed| placed.is_in(parent, context))
    }

    /// Whether some selector matches an element by whether one around it is the
    /// first or the last child.
    pub fn sees_edges(&self) -> bool {
        self.edges_anywhere || !self.edges.is_empty()
    }

    /// Whether a changed state or `style` attribute can change what
    /// [`Self::sees_edges_of`] tells.
    pub fn sees_edges_by_state(&self) -> bool {
        self.edges.iter().any(|placed| placed.fleeting)
    }

    /// Whether such a selector can look at a child of `parent`.
    pub fn sees_edges_of<E>(
        &self,
        parent: E,
        context: &mut MatchingContext<SelectorImpl>,
    ) -> bool
    where
        E: TElement,
    {
        self.edges_anywhere || self.edges.iter().any(|placed| placed.is_in(parent, context))
    }
}
