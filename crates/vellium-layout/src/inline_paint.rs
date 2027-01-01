// SPDX-License-Identifier: MIT

use std::sync::Arc;

use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use style::values::computed::CSSPixelLength;
use vellium_mirror::Document;
use vellium_types::{
    NodeId, Rect,
    fragment::{Edges, PaintValues},
};

use crate::{Css, paint, relative::Piece};

pub(crate) struct Slices<'a> {
    /// Few lines have parts of more.
    list: SmallVec<[Slice; 4]>,
    with_blocks: &'a mut WithBlocks,
}

/// Whether the inline boxes of a paragraph have blocks right in them. Each
/// line asks, and looking takes longer with everything that is in the box.
pub(crate) type WithBlocks = FxHashMap<NodeId, bool>;

struct Slice {
    owner: NodeId,
    css: Css,
    x: [f32; 2],
    /// Around the baseline by the font of the box itself, not of what is in it.
    y: Option<[f32; 2]>,
    edges: [bool; 2],
    /// Of text in the box, at any depth, on the baseline of the box.
    baseline: Option<f32>,
    /// The place in the list of the inline box around this one.
    around: Option<usize>,
    /// Whether the box is as high as its font, whatever is in it. Without a
    /// background, edges, another font or a box with a margin in it, Chromium makes no box, and it
    /// covers what the ones in it cover.
    own_height: bool,
}

pub(crate) struct PaintedSlice {
    pub owner: NodeId,
    pub rect: Rect,
    pub border: Edges<f32>,
    pub padding: Edges<f32>,
    pub css: Css,
    pub style: Arc<PaintValues>,
}

impl<'a> Slices<'a> {
    pub fn new(with_blocks: &'a mut WithBlocks) -> Self {
        Self {
            list: SmallVec::new(),
            with_blocks,
        }
    }

    /// Adds an edge of the inline box `owner`. Its margin is only in the ones
    /// around it.
    pub fn edge(
        &mut self,
        document: &Document,
        owner: NodeId,
        container: NodeId,
        [x, width]: [f32; 2],
        margin: f32,
        left: bool,
    ) {
        self.include(document, owner, container, |slice, _| {
            if slice.owner == owner {
                let x = if left { x + margin } else { x };
                slice.extend_x(x, width - margin);
                slice.edges[usize::from(!left)] = true;
            } else {
                slice.extend_x(x, width);
            }
        });
    }

    /// Adds text that is right in the inline box `owner`.
    pub fn text(
        &mut self,
        document: &Document,
        owner: NodeId,
        container: NodeId,
        rect: Rect,
        baseline: f32,
    ) {
        self.include(document, owner, container, |slice, aligned| {
            if aligned {
                slice.baseline.get_or_insert(baseline);
            }
            slice.extend_x(rect.origin.x, rect.size.width);
            if slice.owner == owner && slice.y.is_none() {
                slice.y = Some([rect.origin.y, rect.max_y()]);
            }
        });
    }

    /// Whether the inline box `owner` has a part on this line yet.
    pub fn has(&self, owner: NodeId) -> bool {
        self.list.iter().any(|slice| slice.owner == owner)
    }

    /// Adds a box, or a place with no width, that is right in the inline box
    /// `owner`.
    pub fn inside(
        &mut self,
        document: &Document,
        owner: NodeId,
        container: NodeId,
        x: f32,
        width: f32,
    ) {
        self.include(document, owner, container, |slice, _| {
            slice.extend_x(x, width);
            slice.own_height |= slice.owner == owner && width > 0.0;
        });
    }

    /// Adds the place of an empty inline box after the last line break, where no line
    /// gives it a height. Those around it that are on a line stay there.
    pub fn below(
        &mut self,
        document: &Document,
        owner: NodeId,
        container: NodeId,
        [x, y]: [f32; 2],
    ) {
        self.include(document, owner, container, |slice, _| {
            if slice.x[0] > slice.x[1] {
                slice.extend_x(x, 0.0);
                slice.y = Some([y; 2]);
            }
        });
    }

    /// Adds the ellipsis after the last text of a clamped box, which is in the
    /// inline box `owner`. It is right in the paragraph, but Chromium makes no
    /// box for an inline box without a height of its own and takes the ellipsis
    /// for a part of the text in it.
    pub fn mark(
        &mut self,
        document: &Document,
        mut owner: NodeId,
        container: NodeId,
        [x, width]: [f32; 2],
    ) {
        while owner != container
            && let Some(css) = document.computed_style(owner)
            && !paint::has_own_height(&css)
        {
            let slice = self.list.iter_mut().find(|slice| slice.owner == owner);
            if let Some(slice) = slice {
                slice.extend_x(x, width);
            }
            let Some(parent) = document.flat_parent(owner) else {
                break;
            };
            owner = parent;
        }
    }

    /// Notes where the baselines of inline boxes without text on them are.
    pub fn set_baselines(&mut self, baselines: &[(NodeId, f32)]) {
        for &(owner, baseline) in baselines {
            let slice = self.list.iter_mut().find(|slice| slice.owner == owner);
            if let Some(slice) = slice {
                slice.baseline = Some(baseline);
            }
        }
    }

    /// Notes where the baselines of the others are, of which `baseline` knows
    /// some by their elements. What is in one of those is on its baseline.
    pub fn find_baselines(&mut self, baselines: &[(NodeId, f32)]) {
        // Those around others come before them.
        for index in 0..self.list.len() {
            let slice = &self.list[index];
            if slice.baseline.is_none() {
                let around = slice.around.and_then(|around| self.list[around].baseline);
                let own = baselines.iter().find(|(owner, _)| *owner == slice.owner);
                self.list[index].baseline = own.map(|&(_, baseline)| baseline).or(around);
            }
        }
    }

    /// Gives the inline boxes with no text of their own a height.
    /// `height` gets the baseline of text in them, if that is theirs too.
    pub fn set_heights(&mut self, mut height: impl FnMut(&Css, Option<f32>) -> [f32; 2]) {
        for slice in &mut self.list {
            if slice.y.is_none() {
                slice.y = Some(height(&slice.css, slice.baseline));
            }
        }
    }

    /// Gives a relative inline box the place that layout found for it, also
    /// where it holds nothing that takes space.
    pub fn place(&mut self, owner: NodeId, css: &Css, piece: &Piece) {
        let slice = Slice {
            owner,
            css: css.clone(),
            x: piece.x,
            y: Some(piece.y),
            edges: piece.edges,
            baseline: None,
            around: None,
            own_height: true,
        };
        match self.list.iter_mut().find(|slice| slice.owner == owner) {
            Some(old) => {
                *old = Slice {
                    around: old.around,
                    ..slice
                }
            }
            None => self.list.push(slice),
        }
    }

    /// Whether a box takes a size from the width that contains the paragraph.
    pub fn read_width(&self) -> bool {
        self.list.iter().any(|slice| {
            let css = slice.css.get_padding();
            [
                &css.padding_top,
                &css.padding_right,
                &css.padding_bottom,
                &css.padding_left,
            ]
            .iter()
            .any(|padding| padding.0.has_percentage())
        })
    }

    fn include(
        &mut self,
        document: &Document,
        mut owner: NodeId,
        container: NodeId,
        mut apply: impl FnMut(&mut Slice, bool),
    ) {
        let mut ancestors = SmallVec::<[_; 4]>::new();
        let mut aligned = true;
        while owner != container {
            let Some(css) = document.computed_style(owner) else {
                break;
            };
            use style::values::specified::box_::{DisplayInside, DisplayOutside};
            let display = css.get_display();
            if display.inside() == DisplayInside::Flow
                && display.outside() == DisplayOutside::Inline
            {
                let on_baseline =
                    vellium_text::vertical_align(&css) == parley::VerticalAlign::BASELINE;
                ancestors.push((owner, css, aligned));
                aligned &= on_baseline;
            }
            let Some(parent) = document.flat_parent(owner) else {
                break;
            };
            owner = parent;
        }
        let mut around: Option<usize> = None;
        for (owner, css, aligned) in ancestors.into_iter().rev() {
            if let Some(around) = around.map(|around| &mut self.list[around]) {
                around.own_height |= paint::has_margin(&css)
                    || vellium_text::vertical_align(&css) != parley::VerticalAlign::BASELINE;
            }
            let index = self
                .list
                .iter()
                .position(|slice| slice.owner == owner)
                .unwrap_or_else(|| {
                    self.list.push(Slice {
                        owner,
                        own_height: paint::has_own_height(&css)
                            || *self
                                .with_blocks
                                .entry(owner)
                                .or_insert_with(|| has_blocks(document, owner)),
                        around,
                        css,
                        x: [f32::INFINITY, f32::NEG_INFINITY],
                        y: None,
                        edges: [false; 2],
                        baseline: None,
                    });
                    self.list.len() - 1
                });
            apply(&mut self.list[index], aligned);
            around = Some(index);
        }
    }

    /// The top and bottom edges of the boxes that others can cover, if there
    /// are any with their own height.
    fn outer_heights(&mut self, containing_width: f32) -> SmallVec<[Option<[f32; 2]>; 4]> {
        let mut outer: SmallVec<_> = self.list.iter().map(|slice| slice.y).collect();
        if self.list.iter().all(|slice| slice.around.is_none()) {
            return outer;
        }
        // Another ascent or descent on the same baseline is one of another font.
        for (index, y) in outer.iter().enumerate() {
            if let Some(around) = self.list[index].around {
                self.list[around].own_height |= outer[around] != *y;
            }
        }
        // Those around others come before them.
        for (index, slice) in self.list.iter().enumerate().rev() {
            if slice.own_height
                && let Some(y) = &mut outer[index]
            {
                let [top, bottom] = paint::vertical_edges(&slice.css, containing_width);
                *y = [y[0] - top, y[1] + bottom];
            }
            if let (Some(around), Some(y)) = (slice.around, outer[index])
                && !self.list[around].own_height
                && let Some(covered) = &mut outer[around]
            {
                *covered = [covered[0].min(y[0]), covered[1].max(y[1])];
            }
        }
        outer
    }

    /// `blank` says that there is no line, and then nothing has a height. `style`
    /// gets which ends of the box a slice has.
    pub fn finish(
        mut self,
        blank: bool,
        containing_width: f32,
        mut style: impl FnMut(&Css, [bool; 2], paint::BoxSizes) -> Arc<PaintValues>,
    ) -> SmallVec<[PaintedSlice; 4]> {
        let outer = self.outer_heights(containing_width);
        self.list
            .into_iter()
            .zip(outer)
            .filter_map(|(slice, outer)| Some((slice.y?, outer, slice)))
            .map(|(mut y, outer, slice)| {
                if !slice.own_height
                    && let Some(outer) = outer
                {
                    y = outer;
                }
                let css = &slice.css;
                let pad = css.get_padding();
                let border = css.get_border();
                let resolve = |length: &style::values::computed::NonNegativeLengthPercentage| {
                    length.0.resolve(CSSPixelLength::new(containing_width)).px()
                };
                let border_width =
                    |style: style::values::specified::border::BorderStyle,
                     width: &style::values::computed::BorderSideWidth| {
                        if style.none_or_hidden() {
                            0.0
                        } else {
                            width.0.to_f32_px()
                        }
                    };
                let [left, right] = slice.edges;
                let height = |edge: f32| if blank { 0.0 } else { edge };
                let padding = Edges {
                    left: if left {
                        resolve(&pad.padding_left)
                    } else {
                        0.0
                    },
                    right: if right {
                        resolve(&pad.padding_right)
                    } else {
                        0.0
                    },
                    top: height(resolve(&pad.padding_top)),
                    bottom: height(resolve(&pad.padding_bottom)),
                };
                let border = Edges {
                    left: if left {
                        border_width(border.border_left_style, &border.border_left_width)
                    } else {
                        0.0
                    },
                    right: if right {
                        border_width(border.border_right_style, &border.border_right_width)
                    } else {
                        0.0
                    },
                    top: height(border_width(
                        border.border_top_style,
                        &border.border_top_width,
                    )),
                    bottom: height(border_width(
                        border.border_bottom_style,
                        &border.border_bottom_width,
                    )),
                };
                let rect = Rect::new(
                    slice.x[0],
                    y[0] - padding.top - border.top,
                    (slice.x[1] - slice.x[0]).max(0.0),
                    (y[1] - y[0] + padding.top + padding.bottom + border.top + border.bottom)
                        .max(0.0),
                );
                let padding_size = crate::fragments::inset(rect, border).size;
                let content_size =
                    crate::fragments::inset(crate::fragments::inset(rect, border), padding).size;
                let sizes = paint::BoxSizes {
                    margin: rect.size,
                    border: rect.size,
                    padding: padding_size,
                    content: content_size,
                };
                let style = style(css, slice.edges, sizes);
                PaintedSlice {
                    owner: slice.owner,
                    rect,
                    border,
                    padding,
                    css: slice.css,
                    style,
                }
            })
            .collect()
    }
}

/// Whether an inline box has blocks right in it.
fn has_blocks(document: &Document, owner: NodeId) -> bool {
    use style::values::specified::box_::DisplayOutside;
    document.flat_children(owner).iter().any(|&child| {
        document.computed_style(child).is_some_and(|css| {
            !css.get_box().position.is_absolutely_positioned()
                && !css.get_box().float.is_floating()
                && css.get_display().outside() == DisplayOutside::Block
        })
    })
}

impl Slice {
    fn extend_x(&mut self, x: f32, width: f32) {
        self.x[0] = self.x[0].min(x);
        self.x[1] = self.x[1].max(x + width);
    }
}
