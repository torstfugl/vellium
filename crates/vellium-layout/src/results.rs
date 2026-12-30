// SPDX-License-Identifier: MIT
//! The layout results a box keeps. Unlike Taffy's own cache these can be
//! checked again after the box changed: when it still gives its parent the
//! same answers, nothing around it needs another layout.
use std::rc::Rc;

use taffy::{
    BlockContext, BlockPlace, FloatRecord, LayoutInput, LayoutOutput, RequestedAxis, RunMode,
};

use crate::clamp::{Lines, Used};

/// Flex boxes in one another ask the inner ones in ever more ways. One that
/// forgets an answer measures all that is in it again, and so does each box
/// around it. Most boxes keep one or two.
const SIZES: usize = 64;

#[derive(Debug, Default)]
pub(crate) struct Results {
    /// The last full layout.
    pub full: Option<Box<Answer>>,
    /// The sizes asked for, oldest first.
    pub sizes: Vec<Answer>,
    /// Whether an older size made room for a newer one. The parent can still
    /// go by it, so equal answers do not show that nothing changed.
    pub forgot: bool,
    /// The least and the greatest width of the content of a box that has a limit
    /// by content, without its limits.
    pub content: Option<Box<[Option<f32>; 2]>>,
}

/// A question the parent asked, and what the box answered.
#[derive(Clone, Debug)]
pub(crate) struct Answer {
    /// The box has the last one that placed it too.
    pub question: Rc<Question>,
    pub output: LayoutOutput,
    /// What it had from the floats around it, and the floats in it.
    pub floats: Option<Rc<FloatRecord>>,
    /// What it did with the lines in the question.
    pub used: Option<Used>,
}

#[derive(Clone, Debug)]
pub(crate) struct Question {
    pub input: LayoutInput,
    /// Whether the box shares its parent's block formatting context, so that
    /// its margins can collapse with those around it. This has the floats there.
    pub in_block: Option<BlockPlace>,
    /// How many lines it can have, in a box with `-webkit-line-clamp`.
    pub lines: Option<Lines>,
    /// The tracks a subgrid has from the grid around it.
    pub subgrid: Option<Rc<Subgrid>>,
}

pub(crate) type Subgrid = taffy::Subgrid<style::Atom>;

impl Question {
    /// Whether a full layout for the other question gives the same.
    pub fn is_like(&self, other: &Self) -> bool {
        same_layout(&self.input, &other.input)
            && self.lines == other.lines
            && self.subgrid == other.subgrid
    }
}

impl Results {
    /// An answer that is still right. If the box is among floats, this takes note
    /// of its own.
    pub fn get(
        &self,
        input: &LayoutInput,
        lines: Option<Lines>,
        subgrid: Option<&Rc<Subgrid>>,
        mut block: Option<&mut BlockContext<'_>>,
    ) -> Option<&Answer> {
        let mut fits = |answer: &Answer| match &mut block {
            Some(block) => block.reuse(&answer.floats),
            None => answer.floats.is_none(),
        };
        let mut fits =
            |answer: &Answer| answer.question.subgrid.as_ref() == subgrid && fits(answer);
        match input.run_mode {
            RunMode::PerformLayout => self
                .full
                .as_deref()
                .filter(|full| {
                    full.question.lines == lines && same_layout(&full.question.input, input)
                })
                .filter(|full| fits(full)),
            RunMode::ComputeSize => self.sizes.iter().find(|answer| {
                let known = &answer.question.input;
                answer.question.lines == lines
                    && same_constraints(known, input)
                    && (known.axis == RequestedAxis::Both || known.axis == input.axis)
                    && known.parent_size == input.parent_size
                    && fits(answer)
            }),
            RunMode::PerformHiddenLayout => None,
        }
    }

    pub fn store(&mut self, answer: Answer) {
        match answer.question.input.run_mode {
            RunMode::PerformLayout => self.full = Some(Box::new(answer)),
            RunMode::ComputeSize => self.store_size(answer),
            RunMode::PerformHiddenLayout => {}
        }
    }

    fn store_size(&mut self, answer: Answer) {
        if self.sizes.len() == SIZES {
            self.sizes.remove(0);
            self.forgot = true;
        }
        self.sizes.reserve_exact(1);
        self.sizes.push(answer);
    }

    /// Keeps the full layout among the sizes, for a parent that only measured the
    /// box with it. The next full layout takes its place.
    pub fn keep_measured(&mut self) {
        if let Some(full) = &self.full {
            self.store_size(Answer::clone(full));
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn same_layout(a: &LayoutInput, b: &LayoutInput) -> bool {
    same_constraints(a, b) && a.axis == b.axis && a.parent_size == b.parent_size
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
