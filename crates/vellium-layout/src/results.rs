// SPDX-License-Identifier: MIT
//! The layout results a box keeps. Unlike Taffy's own cache these can be
//! checked again after the box changed: when it still gives its parent the
//! same answers, nothing around it needs another layout.
use taffy::{LayoutInput, LayoutOutput, RequestedAxis, RunMode};

/// As many measurements as Taffy keeps for a node.
const SIZES: usize = 9;

#[derive(Debug, Default)]
pub(crate) struct Results {
    /// The last full layout.
    pub full: Option<Box<Answer>>,
    /// The sizes asked for, oldest first.
    pub sizes: Vec<Answer>,
    /// Whether an older size made room for a newer one. The parent can still
    /// go by it, so equal answers do not show that nothing changed.
    pub forgot: bool,
}

/// A question the parent asked, and what the box answered.
#[derive(Clone, Debug)]
pub(crate) struct Answer {
    pub question: Question,
    pub output: LayoutOutput,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Question {
    pub input: LayoutInput,
    /// Whether the box shares its parent's block formatting context, so that
    /// its margins can collapse with those around it.
    pub in_block: bool,
}

impl Results {
    pub fn get(&self, input: &LayoutInput) -> Option<LayoutOutput> {
        match input.run_mode {
            RunMode::PerformLayout => self
                .full
                .as_ref()
                .filter(|full| {
                    same_constraints(&full.question.input, input)
                        && full.question.input.axis == input.axis
                        && full.question.input.parent_size == input.parent_size
                })
                .map(|full| full.output.clone()),
            RunMode::ComputeSize => self
                .sizes
                .iter()
                .find(|answer| {
                    let known = &answer.question.input;
                    same_constraints(known, input)
                        && (known.axis == RequestedAxis::Both || known.axis == input.axis)
                        && known.parent_size == input.parent_size
                })
                .map(|answer| answer.output.clone()),
            RunMode::PerformHiddenLayout => None,
        }
    }

    pub fn store(&mut self, question: Question, output: LayoutOutput) {
        let answer = Answer { question, output };
        match question.input.run_mode {
            RunMode::PerformLayout => self.full = Some(Box::new(answer)),
            RunMode::ComputeSize => {
                if self.sizes.len() == SIZES {
                    self.sizes.remove(0);
                    self.forgot = true;
                }
                // Most boxes have one or two.
                self.sizes.reserve_exact(1);
                self.sizes.push(answer);
            }
            RunMode::PerformHiddenLayout => {}
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Whether two inputs leave the box the same space. A known dimension makes
/// the space available in its axis irrelevant.
fn same_constraints(a: &LayoutInput, b: &LayoutInput) -> bool {
    let axis = |a_known: Option<f32>, b_known: Option<f32>, a_space, b_space| {
        a_known == b_known && (a_known.is_some() || a_space == b_space)
    };
    let definite = |input: &LayoutInput| {
        let known = input.known_dimensions;
        let definite = input.known_dimensions_are_definite;
        (
            definite.width || known.width.is_none(),
            definite.height || known.height.is_none(),
        )
    };
    a.sizing_mode == b.sizing_mode
        && a.vertical_margins_are_collapsible == b.vertical_margins_are_collapsible
        && definite(a) == definite(b)
        && axis(
            a.known_dimensions.width,
            b.known_dimensions.width,
            a.available_space.width,
            b.available_space.width,
        )
        && axis(
            a.known_dimensions.height,
            b.known_dimensions.height,
            a.available_space.height,
            b.available_space.height,
        )
}
