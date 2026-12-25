/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! How far a change to a child list reaches among the siblings after it.

use crate::derives::*;
use crate::dom::TElement;
use crate::selector_parser::SelectorImpl;
use selectors::matching::{matches_selector, MatchingContext};
use selectors::parser::{Combinator, Component, NthType, Selector};

/// A selector with `~` or an `:nth-*()` that counts from the start, which can
/// look at every sibling before an element.
#[derive(Clone, Debug, MallocSizeOf)]
struct Counting {
    #[ignore_malloc_size_of = "Arc"]
    selector: Selector<SelectorImpl>,
    /// Where the part for the parent of the siblings starts.
    offset: usize,
    /// Whether that part can also match an element further up.
    any_ancestor: bool,
}

/// What the selectors of some rules see of the siblings before an element.
#[derive(Clone, Debug, Default, MallocSizeOf)]
pub struct SiblingReach {
    adjacent: usize,
    counting: Vec<Counting>,
    /// Some selector counts siblings, and does not say below what.
    counts_anywhere: bool,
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
    /// It has a `:host`, `::slotted()` or `::part()`, which take the match to
    /// another tree.
    other_tree: bool,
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
                self.note(data.selectors());
            },
            Component::Is(list) | Component::Where(list) | Component::Negation(list) => {
                self.note(list.slice())
            },
            Component::Has(list) => {
                let mut inner = Self::default();
                inner.note(list.iter().map(|relative| &relative.selector));
                if inner.adjacent != 0 || inner.counts {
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
            // The parent of these is not one in the document tree.
            Component::Scope
            | Component::ImplicitScope
            | Component::ParentSelector => {
                self.counts = true;
                self.crosses = true;
            },
            _ => {},
        }
    }
}

impl SiblingReach {
    /// Notes the selector of a rule, which may be in an `@scope`.
    pub fn note(&mut self, selector: &Selector<SelectorImpl>, scoped: bool) {
        let mut adjacent = 0;
        // Whether the siblings on the way to the next ancestor are counted.
        let mut counts = false;
        let mut other_tree = false;
        let mut found = Vec::new();
        for (index, component) in selector.iter_raw_match_order().enumerate() {
            if let Component::Combinator(combinator) = component {
                match combinator {
                    Combinator::Child | Combinator::Descendant => {
                        if std::mem::take(&mut counts) {
                            found.push(Counting {
                                selector: selector.clone(),
                                offset: index + 1,
                                any_ancestor: *combinator == Combinator::Descendant,
                            });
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
            adjacent += inner.adjacent + inner.edges;
            counts |= inner.counts;
            other_tree |= inner.other_tree;
            self.counts_anywhere |= inner.counts && inner.crosses;
        }
        other_tree &= adjacent != 0 || !found.is_empty();
        self.counts_anywhere |= counts || scoped || other_tree;
        self.adjacent = self.adjacent.max(adjacent);
        self.counting.append(&mut found);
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

    /// Whether a selector can look at all siblings before a child of `parent`.
    pub fn counts_children_of<E>(
        &self,
        parent: E,
        context: &mut MatchingContext<SelectorImpl>,
    ) -> bool
    where
        E: TElement,
    {
        self.counts_anywhere
            || self.counting.iter().any(|counting| {
                let mut next = Some(parent);
                while let Some(element) = next {
                    if matches_selector(&counting.selector, counting.offset, None, element, context) {
                        return true;
                    }
                    next = element.parent_element().filter(|_| counting.any_ancestor);
                }
                false
            })
    }
}
