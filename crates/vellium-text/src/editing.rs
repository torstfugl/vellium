// SPDX-License-Identifier: MIT

use std::ops::Range;

use parley::{
    BoundingBox, Layout,
    editing::{Cursor, Selection},
    layout::{Affinity, BreakReason, Line},
};
use vellium_types::{Point, Rect};

use crate::TextBrush;

/// The committed value stays in the mirror. Build the visual value with the
/// composition spliced in, and keep the relationship between both offsets.
#[derive(Clone, Debug)]
pub struct EditText {
    value_len: u32,
    selection: Range<u32>,
    backward: bool,
    upstream: bool,
    preedit_len: u32,
    preedit_cursor: u32,
}

impl EditText {
    pub fn project(
        value: &[u16],
        selection: Range<u32>,
        backward: bool,
        upstream: bool,
        preedit: &[u16],
        cursor: u32,
        password: bool,
    ) -> (Self, Vec<u16>) {
        let value_len = value.len() as u32;
        let end = selection.end.min(value_len);
        let selection = selection.start.min(end)..end;
        let preedit_len = preedit.len() as u32;
        let mut display = if preedit.is_empty() {
            value.to_vec()
        } else {
            let start = selection.start as usize;
            let end = selection.end as usize;
            [&value[..start], preedit, &value[end..]].concat()
        };
        if password {
            display.fill(0x2022);
        }
        (
            Self {
                value_len,
                selection,
                backward,
                upstream,
                preedit_len,
                preedit_cursor: cursor.min(preedit_len),
            },
            display,
        )
    }

    pub fn focus(&self) -> u32 {
        if self.backward {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    fn preedit(&self) -> Option<Range<u32>> {
        (self.preedit_len > 0)
            .then(|| self.selection.start..self.selection.start + self.preedit_len)
    }

    fn visual_offset(&self, value_offset: u32) -> u32 {
        let offset = value_offset.min(self.value_len);
        match self.preedit() {
            None => offset,
            Some(_) if offset < self.selection.start => offset,
            Some(range) if offset > self.selection.end => range.end + (offset - self.selection.end),
            Some(range) => range.start + self.preedit_cursor,
        }
    }

    fn value_offset(&self, visual_offset: u32) -> u32 {
        match self.preedit() {
            Some(range) if visual_offset >= range.end => {
                (self.selection.end + (visual_offset - range.end)).min(self.value_len)
            }
            Some(range) if visual_offset >= range.start => self.selection.start,
            _ => visual_offset.min(self.value_len),
        }
    }
}

/// Where a caret goes among the lines a text field shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineMove {
    Up,
    Down,
    Start,
    End,
}

/// The vertical place of a caret, which is as tall as the font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineCaret {
    /// From the top of the line.
    pub baseline: f32,
    pub ascent: f32,
    pub height: f32,
}

/// A caret in a value. At a soft wrap, `upstream` keeps it on the line before.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ValueCaret {
    pub offset: u32,
    pub upstream: bool,
}

/// Maps original UTF-16 positions in the displayed value to Parley's UTF-8
/// cluster positions. The layout supplies visual ordering and line affinity.
#[derive(Debug)]
pub struct TextPositions {
    edit: EditText,
    offsets: Vec<(u32, usize)>,
}

impl TextPositions {
    pub fn new(
        edit: EditText,
        starts: impl Iterator<Item = (u32, usize)>,
        end_byte: usize,
        placeholder: bool,
    ) -> Self {
        let end_unit = edit.preedit().map_or(edit.value_len, |range| {
            range.end + (edit.value_len - edit.selection.end)
        });
        let offsets = if placeholder {
            vec![(0, 0)]
        } else {
            starts.chain([(end_unit, end_byte)]).collect()
        };
        Self { edit, offsets }
    }

    fn cursor(&self, layout: &Layout<TextBrush>, offset: u32, affinity: Affinity) -> Cursor {
        let right = self.offsets.partition_point(|&(unit, _)| unit < offset);
        let index = match self.offsets.get(right) {
            Some(&(unit, _)) if unit == offset => right,
            _ => right.saturating_sub(1),
        };
        Cursor::from_byte_index(layout, self.offsets[index].1, affinity)
    }

    pub fn caret(&self, layout: &Layout<TextBrush>, offset: u32) -> Rect {
        let caret = ValueCaret {
            offset,
            upstream: false,
        };
        rect(self.cursor_at(layout, caret).geometry(layout, 1.0))
    }

    /// The caret at the selection's focus, on its own side of a soft wrap.
    pub fn active_caret(&self, layout: &Layout<TextBrush>) -> Rect {
        let caret = ValueCaret {
            offset: self.edit.focus(),
            upstream: self.edit.upstream && self.edit.preedit_len == 0,
        };
        rect(self.cursor_at(layout, caret).geometry(layout, 1.0))
    }

    fn cursor_at(&self, layout: &Layout<TextBrush>, caret: ValueCaret) -> Cursor {
        let affinity = if caret.upstream {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        self.cursor(layout, self.edit.visual_offset(caret.offset), affinity)
    }

    fn value_caret(&self, layout: &Layout<TextBrush>, cursor: Cursor) -> ValueCaret {
        let offset = self.source_at_byte(cursor.index());
        let line = |upstream| {
            line_at(
                layout,
                self.cursor_at(layout, ValueCaret { offset, upstream }),
            )
        };
        ValueCaret {
            offset,
            // Both sides are the same place but at a soft wrap.
            upstream: cursor.affinity() == Affinity::Upstream && line(true) != line(false),
        }
    }

    pub fn caret_at(&self, layout: &Layout<TextBrush>, point: Point) -> ValueCaret {
        self.value_caret(layout, Cursor::from_point(layout, point.x, point.y))
    }

    /// Whether a point is above the first line or below the last one.
    pub fn past_lines(&self, layout: &Layout<TextBrush>, y: f32) -> Option<LineMove> {
        let first = layout.get(0)?.metrics().block_min_coord;
        let last = layout.get(layout.len() - 1)?.metrics().block_max_coord;
        if y < first {
            Some(LineMove::Up)
        } else if y > last {
            Some(LineMove::Down)
        } else {
            None
        }
    }

    /// The first caret position, or the last one.
    pub fn edge(&self, end: bool) -> ValueCaret {
        ValueCaret {
            offset: if end { self.edit.value_len } else { 0 },
            upstream: false,
        }
    }

    /// Move a caret by the lines on screen. `x_hint` is the horizontal place
    /// that moving up and down keeps, which the result carries on.
    pub fn move_by_line(
        &self,
        layout: &Layout<TextBrush>,
        from: ValueCaret,
        by: LineMove,
        x_hint: Option<f32>,
    ) -> (ValueCaret, Option<f32>) {
        let cursor = self.cursor_at(layout, from);
        let index = line_at(layout, cursor);
        let Some(line) = layout.get(index) else {
            return (from, x_hint);
        };
        let middle = |line: &Line<'_, TextBrush>| {
            let metrics = line.metrics();
            (metrics.block_min_coord + metrics.block_max_coord) / 2.0
        };
        let bytes = line.text_range();
        let line_end = {
            let metrics = line.metrics();
            let shown = metrics.offset + line.justified_advance() - metrics.hanging_advance;
            metrics
                .inline_max_coord
                .max(metrics.inline_min_coord + shown)
        };
        let line = match by {
            LineMove::Up => index.checked_sub(1),
            LineMove::Down => Some(index + 1),
            LineMove::Start => {
                let start = Cursor::from_byte_index(layout, bytes.start, Affinity::Downstream);
                return (self.value_caret(layout, start), None);
            }
            // The break that ends a line comes after the caret at its end.
            LineMove::End if line.break_reason() == BreakReason::Explicit => {
                let end = Cursor::from_point(layout, f32::MAX, middle(&line));
                return (self.value_caret(layout, end), None);
            }
            LineMove::End => {
                let end = Cursor::from_byte_index(layout, bytes.end, Affinity::Upstream);
                return (self.value_caret(layout, end), None);
            }
        };
        // Chromium goes by the left edge of the caret, in whole pixels. The caret
        // stays in the box after a space that hangs over its edge.
        let end = f64::from(line_end);
        let x = x_hint
            .unwrap_or_else(|| (cursor.geometry(layout, 0.0).x0.min(end) - 0.5).round() as f32);
        let to = match line.and_then(|line| layout.get(line)) {
            Some(line) => self.value_caret(layout, Cursor::from_point(layout, x, middle(&line))),
            None => self.edge(by == LineMove::Down),
        };
        (to, Some(x))
    }

    /// DOM offset for an endpoint in the shaped display, including preedit.
    pub fn source_at_byte(&self, byte: usize) -> u32 {
        self.edit.value_offset(self.unit_from_byte(byte))
    }

    pub fn is_collapsed(&self) -> bool {
        self.edit.selection.is_empty()
    }

    /// Logical UTF-8 offsets of the displayed anchor and focus. During
    /// composition both point to the provisional caret within the preedit.
    pub fn selection_bytes(&self) -> (usize, usize) {
        let byte = |offset| {
            let visual = self.edit.visual_offset(offset);
            let i = self.offsets.partition_point(|&(unit, _)| unit < visual);
            self.offsets
                .get(i)
                .or(self.offsets.last())
                .map_or(0, |p| p.1)
        };
        let selection = &self.edit.selection;
        let (start, end) = (byte(selection.start), byte(selection.end));
        if self.edit.backward {
            (end, start)
        } else {
            (start, end)
        }
    }

    fn unit_from_byte(&self, byte: usize) -> u32 {
        let index = self.offsets.partition_point(|&(_, start)| start <= byte);
        self.offsets[index.saturating_sub(1)].0
    }

    pub fn selected_at_byte(&self, byte: usize) -> bool {
        self.edit.preedit_len == 0 && self.edit.selection.contains(&self.unit_from_byte(byte))
    }

    pub fn focus(&self) -> u32 {
        self.edit.focus()
    }

    pub fn upstream(&self) -> bool {
        self.edit.upstream
    }

    pub fn selection(&self, layout: &Layout<TextBrush>) -> Vec<(Rect, usize)> {
        if self.edit.preedit_len > 0 {
            return Vec::new();
        }
        self.range_rects(layout, self.edit.selection.clone())
    }

    pub fn preedit(&self, layout: &Layout<TextBrush>) -> Vec<(Rect, usize)> {
        self.edit
            .preedit()
            .map_or_else(Vec::new, |range| self.range_rects(layout, range))
    }

    fn range_rects(&self, layout: &Layout<TextBrush>, range: Range<u32>) -> Vec<(Rect, usize)> {
        if range.is_empty() {
            return Vec::new();
        }
        let start = self.cursor(layout, range.start, Affinity::Downstream);
        let end = self.cursor(layout, range.end, Affinity::Upstream);
        Selection::new(start, end)
            .geometry(layout)
            .into_iter()
            .map(|(bounds, line)| (rect(bounds), line))
            .collect()
    }
}

/// The line that shows a cursor.
/// Gives a caret that is as tall as its line the height of the font.
pub fn fit_caret(layout: &Layout<TextBrush>, caret: Rect, font: LineCaret) -> Rect {
    let middle = caret.origin.y + caret.size.height / 2.0;
    let Some(line) = layout.get(line_below(layout, middle)) else {
        return caret;
    };
    let top = line.metrics().baseline - font.ascent;
    Rect::new(caret.origin.x, top, caret.size.width, font.height)
}

fn line_below(layout: &Layout<TextBrush>, y: f32) -> usize {
    layout
        .lines()
        .position(|line| y < line.metrics().block_max_coord)
        .unwrap_or(layout.len().saturating_sub(1))
}

fn line_at(layout: &Layout<TextBrush>, cursor: Cursor) -> usize {
    let bounds = cursor.geometry(layout, 0.0);
    line_below(layout, ((bounds.y0 + bounds.y1) / 2.0) as f32)
}

fn rect(bounds: BoundingBox) -> Rect {
    Rect::new(
        bounds.x0 as f32,
        bounds.y0 as f32,
        (bounds.x1 - bounds.x0) as f32,
        (bounds.y1 - bounds.y0) as f32,
    )
}
