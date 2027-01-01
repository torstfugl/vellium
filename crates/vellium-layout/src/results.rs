// SPDX-License-Identifier: MIT
//! The layout results a box keeps. Unlike Taffy's own cache these can be
//! checked again after the box changed: when it still gives its parent the
//! same answers, nothing around it needs another layout.
use std::rc::Rc;

use taffy::{
    BlockContext, BlockPlace, FloatRecord, LayoutInput, LayoutOutput, RequestedAxis, RunMode,
};

use crate::{
    clamp::{Lines, Used},
    table::InTable,
};

/// Flex boxes in one another ask the inner ones in ever more ways. One that
/// forgets an answer measures all that is in it again, and so does each box
/// around it. Most boxes keep one or two.
const SIZES: usize = 64;

#[derive(Debug, Default)]
pub(crate) struct Results {
    /// The last full layout.
    pub full: Option<Box<Answer>>,
    /// Whether a box around measured itself with it, as one with a table does. That
    /// one can remember what came of it for longer.
    pub measured: bool,
    /// The sizes asked for, oldest first.
    pub sizes: Vec<Answer>,
    /// Whether an older answer made room for a newer one. A box around can still
    /// go by it, so equal answers do not show that nothing changed.
    pub forgot: bool,
    /// What few boxes have.
    pub found: Option<Box<Found>>,
}

/// What else came of the answers of a box.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// The least and the greatest width of the content of a box that has a limit
    /// by content, without its limits.
    pub content: Option<[Option<f32>; 2]>,
    /// What the table around a cell found out.
    pub in_table: InTable,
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
    /// Which layout of the box around asked, or none.
    pub pass: u32,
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

/// The last questions. Boxes of one kind, such as the cells of a table, are all asked
/// the same few, and then share them.
#[derive(Debug, Default)]
pub(crate) struct Questions {
    last: [Option<Rc<Question>>; 8],
    next: usize,
}

impl Questions {
    pub fn share(&mut self, question: Question) -> Rc<Question> {
        // What is beside floats or in a subgrid is asked something of its own.
        if question.in_block.is_some() || question.subgrid.is_some() {
            return Rc::new(question);
        }
        let mut known = self.last.iter().flatten();
        if let Some(known) = known.find(|known| known.is_same(&question)) {
            return Rc::clone(known);
        }
        let question = Rc::new(question);
        self.last[self.next] = Some(Rc::clone(&question));
        self.next = (self.next + 1) % self.last.len();
        question
    }
}

impl Question {
    fn is_same(&self, other: &Self) -> bool {
        let Self {
            input,
            in_block,
            lines,
            subgrid,
        } = self;
        *input == other.input
            && in_block.is_none()
            && other.in_block.is_none()
            && *lines == other.lines
            && subgrid.is_none()
            && other.subgrid.is_none()
    }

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

    /// Keeps an answer. `measures` is for one that a box around only measures
    /// itself with.
    pub fn store(&mut self, answer: Answer, measures: bool) {
        match answer.question.input.run_mode {
            RunMode::PerformLayout => {
                // A box that looks for a place beside floats can be asked for each that
                // it does not fit in, and the box around goes by all of those answers.
                let other = self.full.take_if(|full| {
                    answer.pass > 0
                        && full.pass == answer.pass
                        && !full.question.is_like(&answer.question)
                });
                if let Some(other) = other {
                    let is_kept = |size: &Answer| {
                        size.question.input.run_mode == RunMode::PerformLayout
                            && size.question.is_like(&other.question)
                    };
                    if !self.sizes.iter().any(is_kept) {
                        self.store_size(*other);
                    }
                }
                self.forgot |= self.loses_full(&answer.question);
                self.measured = measures;
                self.full = Some(Box::new(answer));
            }
            RunMode::ComputeSize => self.store_size(answer),
            RunMode::PerformHiddenLayout => {}
        }
    }

    /// Whether a box around can still go by the last full layout, which is for
    /// another question and kept nowhere else.
    fn loses_full(&self, question: &Question) -> bool {
        self.full
            .as_ref()
            .filter(|_| self.measured)
            .is_some_and(|full| {
                let is_kept = |size: &Answer| {
                    size.question.input.run_mode == RunMode::PerformLayout
                        && size.question.is_like(&full.question)
                };
                !full.question.is_like(question) && !self.sizes.iter().any(is_kept)
            })
    }

    fn store_size(&mut self, answer: Answer) {
        if self.sizes.len() == SIZES {
            self.sizes.remove(0);
            self.forgot = true;
        }
        // Most that are asked for one are asked for two, the least and the greatest.
        self.sizes
            .reserve_exact(if self.sizes.is_empty() { 2 } else { 1 });
        self.sizes.push(answer);
    }

    /// Keeps the full layout among the sizes, for a parent that only measured the
    /// box with it. The next full layout takes its place.
    pub fn keep_measured(&mut self) {
        if let Some(full) = &self.full {
            self.store_size(Answer::clone(full));
        }
    }

    /// The answer that [`Self::keep_measured`] kept for a question.
    pub fn measured_before(&self, input: &LayoutInput) -> Option<&LayoutOutput> {
        let is_for = |answer: &&Answer| {
            let known = &answer.question;
            known.input.run_mode == RunMode::PerformLayout
                && (known.lines.is_none() && known.subgrid.is_none() && answer.floats.is_none())
                && same_layout(&known.input, input)
        };
        self.sizes.iter().find(is_for).map(|answer| &answer.output)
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
