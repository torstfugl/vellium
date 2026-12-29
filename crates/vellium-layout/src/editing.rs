// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc};

use parley::Layout;
use vellium_text::{LineCaret, LineMove, TextBrush, TextPositions, ValueCaret, fit_caret};
use vellium_types::{
    NodeId, Point, Rect,
    engine::{Affinity, CaretDirection, CaretGranularity, CaretMove, CaretPosition, MovedCaret},
    fragment::FragmentId,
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
        place(self.origin, fitted.unwrap_or(caret))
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
            (x + hanging, x + line.justified_advance())
        } else {
            (x, x + line.justified_advance() - metrics.hanging_advance)
        };
        start = start.min(line_start);
        // A multiline caret must not create horizontal scrolling for a line
        // that already fits. Keep space for the caret on overflowing lines.
        let caret_width = if single_line || line_end > port.max_x() {
            1.0
        } else {
            0.0
        };
        end = end.max(line_end + caret_width);
        top = top.min(origin.y + metrics.content_block_min_coord);
        bottom = bottom.max(origin.y + metrics.content_block_max_coord);
    }
    Rect::new(
        start,
        top,
        end - start,
        (origin.y + layout.height()).max(bottom) - top,
    )
}
