// SPDX-License-Identifier: MIT
//! Breaks the lines of a paragraph beside floats, and places the floats in it.
use std::rc::Rc;

use parley::{BreakLines, BreakReason, Layout as TextLayout, YieldData};
use taffy::{BlockContext, Clear, FloatDirection, FloatShape, LineSlot, Point, Size};
use vellium_text::{LineWidths, TextBrush};

/// A float among the text.
#[derive(Clone, Debug)]
pub(crate) struct Float {
    pub id: u64,
    /// The size of its margin box.
    pub size: Size<f32>,
    pub side: FloatDirection,
    /// The width of a space before it, which goes if nothing comes after the
    /// float on the line.
    pub space: f32,
    pub clear: Clear,
    pub shape: Option<Rc<FloatShape>>,
}

impl Float {
    /// Puts it no higher than `top`, and returns the corner of its margin box.
    fn place(&self, block: &mut BlockContext<'_>, top: f32) -> Point<f32> {
        let shape = self.shape.clone();
        block.place_floated_box(self.size, top, self.side, self.clear, false, shape)
    }
}

/// `text-indent`, resolved.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Indent {
    pub amount: f32,
    pub hanging: bool,
    pub each_line: bool,
    /// Whether the first line is not the one of its block.
    pub continues: bool,
}

impl Indent {
    /// The indent of the line after one that ended like this.
    fn after(&self, last: Option<BreakReason>) -> f32 {
        let first = match last {
            None => !self.continues,
            Some(BreakReason::Explicit) => self.each_line,
            Some(_) => false,
        };
        if first == self.hanging {
            0.0
        } else {
            self.amount
        }
    }
}

/// As in Chromium, what is less than a 64th of a pixel too wide fits.
const EPSILON: f32 = 1.0 / 64.0;

/// How the text of a paragraph goes on lines.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lines<'a> {
    pub indent: Indent,
    /// Whether a line with no room beside the floats goes below them. In
    /// Chromium, text that does not wrap and edges of inline boxes with nothing
    /// in them do not.
    pub drops: bool,
    /// The line breaks with `clear`, by how many others are before them.
    pub clears: &'a [(usize, Clear)],
    /// The width of the block if its lines start on the right.
    pub from_right: Option<f32>,
    /// Whether what is too wide for a line is so for all narrower ones too: there
    /// are no tabs, and no words that break anywhere.
    pub is_rigid: bool,
    /// How wide the first lines get at most.
    pub widths: &'a [f32],
}

impl Lines<'_> {
    /// How far a line starts from the edge that tab stops count from.
    fn start(&self, slot: &LineSlot) -> f32 {
        self.from_right
            .map_or(slot.x, |width| width - slot.x - slot.width)
    }
}

/// The room for the lines of a paragraph, whose floats are placed, if it takes no
/// more than one change of their width. Chromium chooses no other breaks where
/// more floats end beside the text, or where the lines are not all as high.
pub(crate) fn line_widths(
    layout: &TextLayout<TextBrush>,
    block: &mut BlockContext<'_>,
) -> Option<LineWidths> {
    let mut heights = layout.lines().map(|line| line.metrics().line_height);
    let height = heights.next()?;
    let slot = block.find_line_slot(0.0, 0.0);
    let mut widths = LineWidths::all(slot.width);
    if let Some(end) = slot.next.filter(|_| slot.beside) {
        let below = block.find_line_slot(end, 0.0);
        if below.beside || height <= 0.0 || heights.any(|other| other != height) {
            return None;
        }
        widths = LineWidths {
            first: slot.width,
            count: (end / height).ceil() as usize,
            rest: below.width,
        };
    }
    let has_room = |(index, line): (usize, parley::Line<'_, _>)| {
        let metrics = line.metrics();
        let room = metrics.inline_max_coord - metrics.inline_min_coord;
        (room - widths.of(index)).abs() <= EPSILON
    };
    layout.lines().enumerate().all(has_room).then_some(widths)
}

/// The first float after the line that ended last. How far along the line one is
/// does not tell, since a negative margin can end the line before what is on it.
fn next_float(lines: &mut BreakLines<'_, TextBrush>, floats: &[Float]) -> Option<usize> {
    if lines.is_done() {
        return None;
    }
    let state = lines.state().clone();
    lines.state_mut().set_line_max_advance(f32::INFINITY);
    let next = match lines.break_next() {
        Some(YieldData::InlineBoxBreak(met)) => Some(met.inline_box_id),
        _ => None,
    };
    lines.revert_to(state);
    floats.iter().position(|float| Some(float.id) == next)
}

/// Breaks the lines in the space that floats leave them. Returns the corners of
/// the margin boxes of `floats`, which are in the order of the text, and where
/// each line ends.
pub(crate) fn break_lines(
    layout: &mut TextLayout<TextBrush>,
    text: Lines<'_>,
    block: &mut BlockContext<'_>,
    floats: &[Float],
) -> (Vec<Point<f32>>, Vec<f32>) {
    let mut places = vec![None; floats.len()];
    let mut lines = layout.break_lines();
    lines.state_mut().set_layout_max_advance(f32::INFINITY);
    if !text.widths.is_empty() {
        lines.hyphenate_whole_words();
    }
    let mut last = None;
    let mut ends = Vec::new();
    let mut breaks = 0;
    while !lines.is_done() {
        let start = lines.state().clone();
        let mut before = (block.mark_floats(), places.clone());
        let mut top = start.line_y() as f32;
        let mut height = 0.0;
        let line_indent = text.indent.after(last);
        // Floats that go below this line, and those in a word that the line has
        // no room for.
        let mut waiting = Vec::new();
        let mut skipped = Vec::new();
        let mut ends_at = text.widths.get(ends.len()).copied();
        loop {
            // The floats met on the line and how far along that was.
            let mut on_line = Vec::new();
            let mut slot = block.find_line_slot(top, height);
            // Those on the line itself do not send it further down.
            let mut above = slot;
            let state = lines.state_mut();
            state.set_line_y(f64::from(top));
            state.set_line_x(slot.x);
            state.set_line_start(text.start(&slot));
            state.set_line_max_advance(ends_at.unwrap_or(slot.width));
            let line = loop {
                let met = match lines.break_next() {
                    Some(YieldData::LineBreak(line)) => break line,
                    Some(YieldData::InlineBoxBreak(met)) => met,
                    _ => unreachable!("lines have no greatest height"),
                };
                let state = lines.state_mut();
                state.append_inline_box_to_line(met.advance, f32::NEG_INFINITY, f32::NEG_INFINITY);
                let index = floats
                    .iter()
                    .position(|float| float.id == met.inline_box_id)
                    .expect("a float in the text");
                // The text before one can go on the next line without it.
                if places[index].is_some() {
                    continue;
                }
                on_line.push((index, met.advance));
                if skipped.contains(&index) {
                    waiting.push(index);
                    continue;
                }
                let float = &floats[index];
                let leads = met.advance == 0.0;
                let fits = line_indent + met.advance - float.space + float.size.width
                    <= slot.room + EPSILON
                    && block.lets_float_start_at(top, float.clear);
                if !waiting.is_empty() || !leads && !fits {
                    waiting.push(index);
                    continue;
                }
                places[index] = Some(float.place(block, top));
                if leads {
                    // It stays there when the line goes further down.
                    before = (block.mark_floats(), places.clone());
                    above = block.find_line_slot(top, height);
                }
                slot = block.find_line_slot(top, height);
                state.set_line_x(slot.x);
                state.set_line_start(text.start(&slot));
                state.set_line_max_advance(ends_at.unwrap_or(slot.width));
            };
            let metrics = &line.metrics;
            let width = metrics.advance - metrics.hanging_advance;
            // The line can end before the word around a float, which then goes
            // to the next line with the word. It still ends there without it.
            let mut stays = true;
            let past = on_line
                .iter()
                .any(|&(_, at)| at > metrics.advance + EPSILON);
            let next = past.then(|| next_float(&mut lines, floats)).flatten();
            let is_alone = on_line.is_empty() && ends_at.is_none();
            for (index, _) in on_line {
                if next.is_some_and(|next| index >= next) {
                    stays &= places[index].is_none();
                    waiting.retain(|&waiting| waiting != index);
                    skipped.push(index);
                }
            }
            let retry = if !stays {
                ends_at = Some(line_indent + width.max(0.0));
                Some((top, height))
            } else if text.drops
                && width > 0.0
                && above.beside
                && line_indent + width > slot.width + EPSILON
                && let Some(mut next) = above.next
                // Far down an `f32` can tell no lower place apart.
                && next > top
            {
                // The same text needs no try where the room is still too narrow.
                let is_too_narrow = |below: &LineSlot| {
                    let is_same =
                        below.width == slot.width && text.start(below) == text.start(&slot);
                    is_same || text.is_rigid && line_indent + width > below.width + EPSILON
                };
                while is_alone
                    && let below = block.find_line_slot(next, 0.0)
                    && below.beside
                    && is_too_narrow(&below)
                    && let Some(lower) = below.next
                    && lower > next
                {
                    next = lower;
                }
                Some((next, 0.0))
            } else {
                let whole = block.find_line_slot(top, metrics.line_height);
                let is_narrower = if above.has_shape || whole.has_shape {
                    // As in Chromium, a line does not go around the shape of a float
                    // on it, and an empty one goes around none.
                    let before = || block.width_before(&before.0, top, metrics.line_height);
                    above.has_shape && metrics.advance > 0.0 && before() < above.width
                } else {
                    whole.width < slot.width
                };
                (is_narrower && metrics.line_height > height).then_some((top, metrics.line_height))
            };
            let Some(retry) = retry else {
                last = Some(line.reason);
                if ends_at.is_some() {
                    lines.set_prior_line_width(slot.width);
                }
                break;
            };
            if retry.0 > top {
                skipped.clear();
                ends_at = None;
            }
            (top, height) = retry;
            waiting.clear();
            lines.revert_to(start.clone());
            block.undo_floats(&before.0);
            places.clone_from(&before.1);
        }
        let mut end = lines.state().line_y() as f32;
        if last == Some(BreakReason::Explicit) {
            let clear = text.clears.iter().find(|(place, _)| *place == breaks);
            if let Some(below) = clear.and_then(|&(_, clear)| block.cleared_threshold(clear))
                && below > end
            {
                end = below;
                lines.state_mut().set_line_y(f64::from(end));
            }
            breaks += 1;
        }
        ends.push(end);
        for index in waiting {
            places[index] = Some(floats[index].place(block, end));
        }
    }
    drop(lines);
    let places = places.into_iter();
    let places = places.map(|place| place.expect("a float on a line"));
    (places.collect(), ends)
}
