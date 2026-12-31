//! Vellium: `min-height` and `max-height` by content. A box holds its own height between
//! those limits, and the box around it asks for the result where it needs that first.
use crate::geometry::{Line, MinMax, Size};
use crate::style::AvailableSpace;
use crate::tree::{LayoutPartialTree, LayoutPartialTreeExt, NodeId, SizingMode};
use crate::util::MaybeMath;
use crate::AbsoluteAxis;

/// No minimum or maximum size is `stretch`
pub(crate) const NO_STRETCH_LIMITS: MinMax<Size<bool>, Size<bool>> = MinMax {
    min: Size { width: false, height: false },
    max: Size { width: false, height: false },
};

/// The height of a box that gets this size, which its content can limit.
pub(crate) fn limited_height(
    tree: &mut impl LayoutPartialTree,
    node: NodeId,
    size: Size<Option<f32>>,
    parent_size: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
) -> f32 {
    tree.measure_child_size(
        node,
        size,
        parent_size,
        available_space,
        SizingMode::ContentSize,
        AbsoluteAxis::Vertical,
        Line::FALSE,
    )
}

/// Gives an item the height of its content as a limit, for a column that shares its height
/// among its items.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hold_content_height(
    tree: &mut impl LayoutPartialTree,
    node: NodeId,
    limits: MinMax<bool, bool>,
    width: Option<f32>,
    aspect_ratio: Option<f32>,
    around: Size<f32>,
    parent_size: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
    [min_size, max_size]: [&mut Size<Option<f32>>; 2],
) {
    let height = match (aspect_ratio, width) {
        (Some(ratio), Some(width)) => (width - around.width) / ratio + around.height,
        _ => limited_height(tree, node, Size { width, height: None }, parent_size, available_space),
    };
    if limits.min {
        min_size.height = Some(height.maybe_max(min_size.height));
    }
    if limits.max {
        max_size.height = Some(height.maybe_min(max_size.height));
    }
}
