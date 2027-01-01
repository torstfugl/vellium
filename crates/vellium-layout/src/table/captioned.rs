// SPDX-License-Identifier: MIT
//! The box of a table with captions: the captions above it, the box with its
//! rows and columns, and the captions below.
//!
//! As in Chromium, the box belongs to the element and all of it counts as the
//! table's size, while the inner box has the borders, the padding, the
//! backgrounds and what `height` sets.

use super::*;

/// Where a caption goes, without its place from top to bottom.
struct Caption {
    id: Id,
    size: Size<f32>,
    margin: Rect<f32>,
    x: f32,
}

/// Lays out the box `id`, of which one child is the table without captions.
pub(crate) fn compute(tree: &mut BoxTree<'_>, id: Id, input: LayoutInput) -> LayoutOutput {
    let children = tree[id].children.clone();
    let is_table = |&child: &Id| matches!(tree[child].content, Content::Table(_));
    let above = children.iter().position(is_table);
    let above = above.expect("a table among its captions");
    let grid = children[above];

    let least = children
        .iter()
        .filter(|&&child| child != grid)
        .map(|&child| least_width(tree, child))
        .fold(0.0, f32::max);
    if let Content::Table(table) = &mut tree[grid].content
        && std::mem::replace(&mut table.least_width, least) != least
    {
        tree[grid].cache.clear();
    }
    let measure_width = LayoutInput {
        run_mode: RunMode::ComputeSize,
        axis: RequestedAxis::Horizontal,
        ..input
    };
    let width = input
        .known_dimensions
        .width
        .unwrap_or_else(|| tree.compute_child_layout(grid, measure_width).size.width);
    if input.run_mode == RunMode::ComputeSize && input.axis == RequestedAxis::Horizontal {
        return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
    }

    let hides_columns = matches!(&tree[grid].content, Content::Table(table)
        if table.hidden.as_ref().is_some_and(|hidden| hidden.columns.contains(&true)));
    let width = if hides_columns && input.known_dimensions.width.is_none() {
        // The captions get no more than what is left.
        let question = LayoutInput {
            run_mode: RunMode::ComputeSize,
            ..input
        };
        let size = tree.compute_child_layout(grid, question).size;
        size.width.max(least)
    } else {
        width
    };

    let calcs = Rc::clone(&tree.calcs);
    let mut outputs = Vec::with_capacity(children.len());
    let mut captions = Vec::with_capacity(children.len());
    for &child in children.iter().filter(|&&child| child != grid) {
        let (caption, output) = lay_out(tree, id, child, width, input.run_mode);
        captions.push(caption);
        outputs.push(output);
    }
    let caption_height: f32 = captions
        .iter()
        .map(|caption| caption.size.height + caption.margin.vertical_axis_sum())
        .sum();
    let mut grid_input = input;
    grid_input.known_dimensions.width = Some(width);
    grid_input.known_dimensions_are_definite.width = true;
    // A height of its own is for the rows, and any other is for the captions
    // too. A box around that asks for the least height wants it without.
    if input.available_space.height != AvailableSpace::MinContent {
        grid_input.sizing_mode = SizingMode::InherentSize;
    }
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let style = &tree[grid].style;
    let parent = input.parent_size;
    let own_height = style.size.height.maybe_resolve(parent.height, resolve);
    // A column makes it higher or lower than that, but nothing stretches it.
    let in_column = tree[id].parent.is_some_and(|around| {
        let around = &tree[around].style;
        around.display == Display::Flex
            && matches!(
                around.flex_direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            )
    });
    let known = input.known_dimensions.height;
    let known = known.filter(|_| own_height.is_none() || in_column);
    grid_input.known_dimensions.height = known.map(|height| {
        let max = style.max_size.height.maybe_resolve(parent.height, resolve);
        let around = match style.box_sizing {
            BoxSizing::ContentBox => {
                let padding = style.padding.resolve_or_zero(parent.width, resolve);
                let border = style.border.resolve_or_zero(parent.width, resolve);
                (padding + border).vertical_axis_sum()
            }
            BoxSizing::BorderBox => 0.0,
        };
        let max = max.map(|max: f32| max + around);
        (height - caption_height).max(0.0).maybe_min(max)
    });
    let grid_output = tree.compute_child_layout(grid, grid_input);
    let size = Size {
        width,
        height: grid_output.size.height + caption_height,
    };
    let above_height: f32 = captions[..above]
        .iter()
        .map(|caption| caption.size.height + caption.margin.vertical_axis_sum())
        .sum();
    let baselines = Baselines {
        first: grid_output.baselines.first.map(|line| line + above_height),
        last: grid_output.baselines.last.map(|line| line + above_height),
    };
    if input.run_mode == RunMode::ComputeSize {
        let mut output = LayoutOutput::from_outer_size(size);
        output.baselines = baselines;
        return output;
    }

    let parent = input.parent_size.width;
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let style = &tree[id].style;
    let rtl = style.direction.is_rtl();
    let padding = style.padding.resolve_or_zero(parent, resolve);
    let border = style.border.resolve_or_zero(parent, resolve);
    let mut overflow: Option<Rect<f32>> = None;
    let mut candidates = OofCandidates::new();
    captions.insert(
        above,
        Caption {
            id: grid,
            size: grid_output.size,
            margin: Rect::ZERO,
            x: 0.0,
        },
    );
    outputs.insert(above, grid_output);
    let mut top = 0.0;
    for (order, (part, mut output)) in captions.into_iter().zip(outputs).enumerate() {
        let is_grid = part.id == grid;
        let node = &tree[part.id];
        let (padding, border) = if is_grid {
            (padding, border)
        } else {
            (
                node.style.padding.resolve_or_zero(Some(width), resolve),
                node.style.border.resolve_or_zero(Some(width), resolve),
            )
        };
        let basis = Size {
            width: Some(width),
            height: None,
        };
        let relative = crate::relative_offset(&node.style, basis, rtl, &calcs);
        let location = Point {
            x: part.x + relative.x,
            y: top + part.margin.top + relative.y,
        };
        top += part.margin.vertical_axis_sum() + part.size.height;
        let scrollbar = |overflow: Overflow| match overflow {
            Overflow::Scroll => node.style.scrollbar_width,
            _ => 0.0,
        };
        let inside = output.scrollable_overflow_rect.rect();
        let reach = if is_grid {
            // Its border is that of the box around, so only its cells count.
            Some(Rect {
                left: location.x + border.left + inside.left,
                right: location.x + border.left + inside.right,
                top: location.y + border.top + inside.top,
                bottom: location.y + border.top + inside.bottom,
            })
        } else {
            overflow_contribution(
                location,
                part.size,
                inside,
                border,
                node.style.overflow,
                node.style.contain.contains_scrollable_overflow(),
            )
        };
        include(&mut overflow, reach);
        let layout = Layout {
            order: order as u32,
            location,
            size: part.size,
            scrollable_overflow_rect: output.scrollable_overflow_rect,
            scrollbar_size: Size {
                width: scrollbar(node.style.overflow.y),
                height: scrollbar(node.style.overflow.x),
            },
            padding,
            border,
            margin: part.margin,
        };
        tree.set_unrounded_layout(part.id, &layout);
        output.oof_candidates.translate(location);
        candidates.append(&mut output.oof_candidates);
    }
    let overflow = overflow.map_or(Rect::ZERO, |rect| Rect {
        left: rect.left - border.left,
        right: rect.right - border.left,
        top: rect.top - border.top,
        bottom: rect.bottom - border.top,
    });
    let mut output =
        LayoutOutput::from_sizes_and_baselines(size, finalize_overflow(overflow, false), baselines);
    output.oof_candidates = candidates;
    output.oof_positioning_area = Some(OofPositioningArea {
        size: (size - border.sum_axes()).map(|size| size.max(0.0)),
        offset: Point {
            x: border.left,
            y: border.top,
        },
    });
    output
}

/// How wide the table must be for a caption, with its margins. Percentages
/// have nothing to be of yet.
fn least_width(tree: &mut BoxTree<'_>, id: Id) -> f32 {
    let output = tree.compute_child_layout(
        id,
        LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Horizontal,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: false,
                height: false,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: AvailableSpace::MinContent,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        },
    );
    let calcs = Rc::clone(&tree.calcs);
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let margin = tree[id].style.margin.resolve_or_zero(None, resolve);
    output.size.width + margin.horizontal_axis_sum()
}

/// Lays out a caption as a block in a box as wide as the table.
fn lay_out(
    tree: &mut BoxTree<'_>,
    table: Id,
    id: Id,
    table_width: f32,
    run_mode: RunMode,
) -> (Caption, LayoutOutput) {
    let calcs = Rc::clone(&tree.calcs);
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let rtl = tree[table].style.direction.is_rtl();
    let style = &tree[id].style;
    let basis = Some(table_width);
    let auto = style.margin.map(|margin| margin.is_auto());
    let mut margin = style.margin.resolve_or_zero(basis, resolve);
    let room = table_width - margin.horizontal_axis_sum();
    let around = match style.box_sizing {
        BoxSizing::ContentBox => {
            let padding = style.padding.resolve_or_zero(basis, resolve);
            let border = style.border.resolve_or_zero(basis, resolve);
            (padding + border).horizontal_axis_sum()
        }
        BoxSizing::BorderBox => 0.0,
    };
    let width_of = |value: Option<f32>| value.map(|width| width + around);
    let min = width_of(style.min_size.width.maybe_resolve(basis, resolve));
    let max = width_of(style.max_size.width.maybe_resolve(basis, resolve));
    let width = match style.size.width {
        width if width.is_auto() => Some(room.max(0.0)),
        width => width_of(width.maybe_resolve(basis, resolve)),
    };
    let mut question = LayoutInput {
        run_mode,
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        known_dimensions: Size {
            width: width.maybe_clamp(min, max),
            height: None,
        },
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size {
            width: basis,
            height: None,
        },
        available_space: Size {
            width: AvailableSpace::Definite(room.max(0.0)),
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    };
    if width.is_none() {
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Horizontal,
            ..question
        };
        let width = tree.compute_child_layout(id, measure).size.width;
        question.known_dimensions.width = Some(width.maybe_clamp(min, max));
    }
    let output = tree.compute_child_layout(id, question);
    let size = output.size;
    let free = room - size.width;
    let share = free.max(0.0);
    match (auto.left, auto.right) {
        (true, true) => {
            margin.left = share / 2.0;
            margin.right = share / 2.0;
        }
        (true, false) => margin.left = share,
        (false, true) => margin.right = share,
        (false, false) => {}
    }
    let x = if rtl {
        table_width - margin.right - size.width
    } else {
        margin.left
    };
    let caption = Caption {
        id,
        size,
        margin,
        x,
    };
    (caption, output)
}
