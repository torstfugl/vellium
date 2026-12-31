// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc};

use parley::Layout;
use vellium_text::{LineCaret, LineMove, TextBrush, TextPositions, ValueCaret, fit_caret};
use vellium_types::{
    NodeId, Point, Rect,
    engine::{Affinity, CaretDirection, CaretGranularity, CaretMove, CaretPosition, MovedCaret},
    fragment::{Edges, FragmentId},
};

use crate::EditingPlatform;

pub(crate) type Fields = BTreeMap<NodeId, Field>;

#[derive(Debug)]
pub(crate) struct Field {
    pub fragment: FragmentId,
    pub origin: Point,
    pub positions: TextPositions,
    pub layout: Arc<Layout<TextBrush>>,
    pub font: Option<LineCaret>,
    /// How far the field has room for its text.
    pub room: f32,
    pub single_line: bool,
}

impl Field {
    pub fn caret(&self, offset: u32) -> Rect {
        self.fit(self.positions.caret(&self.layout, offset))
    }

    pub fn active_caret(&self) -> Rect {
        self.fit(self.positions.active_caret(&self.layout))
    }

    /// A place on a line of the field, as tall as the font.
    pub fn fit(&self, caret: Rect) -> Rect {
        let fitted = self.font.map(|font| fit_caret(&self.layout, caret, font));
        let mut caret = fitted.unwrap_or(caret);
        if caret.max_x() > self.room {
            // As in Chromium, one at the end of the longest line is in the line,
            // since nothing scrolls past that.
            let ends = self.layout.lines().map(|line| match self.single_line {
                true => line_end(&line).round(),
                false => line_end(&line),
            });
            let end = ends.fold(self.room, f32::max);
            caret.origin.x = caret.origin.x.min(end - caret.size.width);
        }
        place(self.origin, caret)
    }

    /// The caret nearest to a point. Past the first or last line it is at the
    /// end of the text, but for Windows, which keeps the horizontal place.
    pub fn caret_at(&self, point: Point, platform: EditingPlatform) -> ValueCaret {
        let point = Point {
            x: point.x - self.origin.x,
            y: point.y - self.origin.y,
        };
        match self.positions.past_lines(&self.layout, point.y) {
            Some(past) if platform != EditingPlatform::Windows => {
                self.positions.edge(past == LineMove::Down)
            }
            _ => self.positions.caret_at(&self.layout, point),
        }
    }

    /// Up, down, or to an end of the line. Other moves need no layout.
    pub fn move_caret(&self, node: NodeId, request: CaretMove) -> Option<MovedCaret> {
        use CaretDirection as D;
        let by = match (request.granularity, request.direction) {
            (CaretGranularity::Line, D::Up | D::Backward) => LineMove::Up,
            (CaretGranularity::Line, D::Down | D::Forward) => LineMove::Down,
            (CaretGranularity::LineBoundary, D::Backward) => LineMove::Start,
            (CaretGranularity::LineBoundary, D::Forward) => LineMove::End,
            _ => return None,
        };
        let from = ValueCaret {
            offset: request.from.offset,
            upstream: request.from.affinity == Affinity::Upstream,
        };
        let (to, x_hint) = self
            .positions
            .move_by_line(&self.layout, from, by, request.x_hint);
        Some(MovedCaret {
            canonical_anchor: None,
            focus: position(node, to),
            x_hint,
        })
    }
}

pub(crate) fn position(node: NodeId, caret: ValueCaret) -> CaretPosition {
    CaretPosition {
        node,
        offset: caret.offset,
        affinity: if caret.upstream {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        },
    }
}

pub(crate) fn place(origin: Point, rect: Rect) -> Rect {
    Rect::new(
        origin.x + rect.origin.x,
        origin.y + rect.origin.y,
        rect.size.width,
        rect.size.height,
    )
}

/// Where a line from the left ends, without the space that hangs there.
fn line_end(line: &parley::Line<'_, TextBrush>) -> f32 {
    let metrics = line.metrics();
    let start = metrics.inline_min_coord + metrics.offset;
    crate::inline::in_64ths(start + line.justified_advance() - metrics.hanging_advance)
}

/// How far a textarea scrolls. As in Chromium, text that needs more than the
/// width of the box gets no padding beside it.
pub(crate) fn textarea_overflow(
    layout: &Layout<TextBrush>,
    origin: Point,
    port: Rect,
    padding: Edges<f32>,
) -> Rect {
    let text = overflow(layout, origin, port, false);
    let start = text.origin.x.min(port.origin.x - padding.left);
    let end = text.max_x().max(port.max_x() + padding.right);
    let top = port.origin.y - padding.top;
    // Boxes that no text and no padding gives a width do not count.
    let bottom = if end > start {
        text.max_y() + padding.bottom
    } else {
        port.max_y()
    };
    Rect::new(start, top, end - start, bottom - top)
}

/// As in Chromium, text that is this much too wide fits.
const LEAST: f32 = 1.0 / 64.0;

pub(crate) fn overflow(
    layout: &Layout<TextBrush>,
    origin: Point,
    port: Rect,
    single_line: bool,
) -> Rect {
    let mut start = port.origin.x;
    let mut end = port.max_x();
    let mut top = port.origin.y;
    let mut bottom = port.max_y();
    for line in layout.lines() {
        let metrics = line.metrics();
        let x = origin.x + metrics.inline_min_coord + metrics.offset;
        // Pre-wrap whitespace can hang past a soft break without expanding
        // the scrollable area. Parley leaves pre and break-spaces advances
        // in the line's non-hanging content.
        let (line_start, line_end) = if layout.is_rtl() {
            // A bidi run may carry its trailing space to the opposite
            // visual edge. Parley then omits it from hanging_advance.
            let hanging = if x < start
                && metrics.hanging_advance == 0.0
                && line.break_reason() == parley::layout::BreakReason::Regular
            {
                line.runs()
                    .flat_map(|run| run.clusters())
                    .find(|cluster| {
                        cluster.text_range().end == line.text_range().end
                            && cluster.is_space_or_nbsp()
                    })
                    .map_or(0.0, |cluster| cluster.advance())
            } else {
                metrics.hanging_advance
            };
            let end = x + line.justified_advance();
            let width = end - x - hanging;
            (end - crate::inline::in_64ths(width), end)
        } else {
            (x, origin.x + line_end(&line))
        };
        if single_line && !layout.is_rtl() || line_start < port.origin.x - LEAST && !single_line {
            start = start.min(line_start);
        }
        if single_line {
            // Chromium rounds the width. A caret at the end is in it.
            let width = (line_end - line_start).round();
            if layout.is_rtl() {
                start = start.min(line_end - width);
                end = end.max(line_end);
            } else {
                end = end.max(line_start + width);
            }
        } else if line_end > port.max_x() + LEAST {
            end = end.max(line_end);
        }
        // Glyphs that reach past a small line height scroll no text area.
        if single_line {
            top = top.min(origin.y + metrics.content_block_min_coord);
            bottom = bottom.max(origin.y + metrics.content_block_max_coord);
        }
    }
    Rect::new(
        start,
        top,
        end - start,
        (origin.y + layout.height()).max(bottom) - top,
    )
}
