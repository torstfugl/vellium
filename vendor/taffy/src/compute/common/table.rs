//! Vellium: a table is never smaller than its content, whatever its size, its
//! maximum size or the box around it say.
use crate::AbsoluteAxis;
use crate::geometry::{Line, Size};
use crate::style::AvailableSpace;
use crate::style_helpers::{TaffyMaxContent, TaffyMinContent};
use crate::tree::{LayoutPartialTree, LayoutPartialTreeExt, NodeId, SizingMode};
use crate::util::MaybeMath;

/// Raises the minimum width of a table to that of its content.
pub(crate) fn hold_table_width(
    tree: &mut impl LayoutPartialTree,
    node: NodeId,
    parent_size: Size<Option<f32>>,
    min_size: &mut Size<Option<f32>>,
) {
    let width = tree.measure_child_size(
        node,
        Size::NONE,
        parent_size,
        Size { width: AvailableSpace::MIN_CONTENT, height: AvailableSpace::MAX_CONTENT },
        SizingMode::ContentSize,
        AbsoluteAxis::Horizontal,
        Line::FALSE,
    );
    min_size.width = Some(width.maybe_max(min_size.width));
}

/// Raises the minimum height of a table to that of its content at this width.
pub(crate) fn hold_table_height(
    tree: &mut impl LayoutPartialTree,
    node: NodeId,
    width: Option<f32>,
    available_width: AvailableSpace,
    parent_size: Size<Option<f32>>,
    min_size: &mut Size<Option<f32>>,
) {
    let height = tree.measure_child_size(
        node,
        Size { width, height: None },
        parent_size,
        Size { width: available_width, height: AvailableSpace::MIN_CONTENT },
        SizingMode::ContentSize,
        AbsoluteAxis::Vertical,
        Line::FALSE,
    );
    min_size.height = Some(height.maybe_max(min_size.height));
}
