// SPDX-License-Identifier: MIT
//! Builds CSS boxes from the styled mirror, then emits unscrolled fragments.

mod accessibility;
mod anchor;
mod anchored;
mod beside;
mod boxes;
mod canvas;
mod clamp;
mod controls;
mod counts;
mod engine;
mod fieldset;
mod first_letter;
mod float_shapes;
mod font_loads;
mod highlights;
mod html_fragment;
mod image_loads;
mod image_scale;
mod late;
mod leftovers;
mod markers;
mod query;
mod reach;
mod relative;
mod resources;
mod results;
mod script_animations;
mod scroll;
mod scrollbars;
mod shaping;
mod sharing;
mod sources;
mod splice;
mod stacks;
mod svg;
mod svg_filter;
mod svg_map;
mod svg_refs;
mod svg_text;
mod worker_pool;
pub use counts::LayoutCounts;
pub use engine::StaticDocument;
pub use font_loads::FontCompletion;
pub use splice::SpliceFallback;
pub use stacks::StackFallback;
pub use vellium_style::imported_sheets;
pub use vellium_text::read_installed_fonts_ahead;
pub use vellium_types::engine::ImageEvent;
pub use worker_pool::configure_worker_pool;
mod css;
mod decorations;
mod editing;
mod foresight;
mod fragments;
mod inline;
mod inline_paint;
mod limits;
mod motion;
mod observers;
mod paint;
mod table;
mod taffy_tree;
mod text_flow;
mod text_scale;
mod tree;
mod update;
pub use text_flow::movement::EditingPlatform;
pub use text_flow::selectability::SelectionUnit;
pub use text_flow::selection::{Affinity, SelectionSpan};

use style::{properties::ComputedValues, servo_arc::Arc};
use vellium_assets::{ImageCatalog, IntrinsicSize};
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_text::{DocumentFont, Fonts, WebFont};
use vellium_types::{
    Size,
    fragment::{FragmentId, FragmentTree, Fragments},
};

use css::Calcs;

type Id = taffy::NodeId;
type Css = Arc<ComputedValues>;

#[derive(Debug, Default)]
pub struct LayoutEngine {
    fonts: Fonts,
    document_fonts: Vec<DocumentFont>,
    /// The style sheets whose faces are in `fonts`, unless the document's
    /// own faces changed since.
    font_sheets: Option<u64>,
    lines: inline::LineCache,
    pub(crate) images: ImageCatalog,
    out: fragments::Output,
    /// The boxes of the last update, until something outside the document
    /// changes that went into them.
    retained: Option<update::Retained>,
    leftovers: leftovers::Leftovers,
    /// Something other than the document that went into the boxes changed.
    outdated: bool,
    /// The fragments of the last `layout` call, whose ids the next one reuses.
    last: Fragments,
    scrollbar_theme: vellium_types::engine::ScrollbarTheme,
    hide_scrollbars: bool,
    /// Whether a scrollbar that is no longer needed stays.
    keep_scrollbars: bool,
    /// Whether boxes in each other are laid out without the shortcuts for them.
    without_shortcuts: bool,
    measure_timings: bool,
    /// Lets fragments wait until something needs them.
    late: bool,
    /// What the next update makes in any case.
    wanted: late::Wanted,
    /// Lays long block stacks out without segments.
    flat_stacks: bool,
    /// Shapes all text on this thread.
    one_text_thread: bool,
    /// How much text goes to another thread at once instead of the usual, in tests.
    text_part: Option<usize>,
    /// Whether boxes do not keep the fallbacks that they had.
    forgets_fallbacks: bool,
    counts: LayoutCounts,
    /// The scrollbars the next update starts with, in tests.
    start: Option<scrollbars::Carried>,
    /// Kept between updates so counting the changed fragments allocates
    /// only when an update changes more than any before it.
    changed: std::collections::HashSet<FragmentId>,
}

impl LayoutEngine {
    /// Lay out a mirror after the cascade has been updated for this viewport.
    pub fn layout(
        &mut self,
        document: &Document,
        cascade: &Cascade<'_>,
        viewport: Size,
    ) -> FragmentTree {
        let mut fragments = FragmentTree {
            nodes: std::mem::take(&mut self.last),
            ..empty_fragments()
        };
        self.update(document, cascade, viewport, None, false, &mut fragments);
        self.out.take_changes();
        self.last = fragments.nodes.clone();
        fragments
    }

    pub(crate) fn set_document_fonts(&mut self, fonts: Vec<DocumentFont>) {
        self.document_fonts = fonts;
        self.font_sheets = None;
    }

    fn sync_fonts(&mut self, document: &Document, cascade: &Cascade<'_>) {
        let sheets = cascade.sheets_revision();
        if self.font_sheets.replace(sheets) == Some(sheets) {
            return;
        }
        let faces = cascade
            .font_faces(document)
            .iter()
            .filter_map(WebFont::from_descriptors)
            .collect();
        if self
            .fonts
            .sync_web_fonts(cascade.resources(), faces, &self.document_fonts)
        {
            self.lines = inline::LineCache::for_new_fonts();
            self.outdated = true;
        }
    }

    /// Has the next update build every box again.
    pub(crate) fn invalidate(&mut self) {
        self.outdated = true;
    }

    pub fn images(&self) -> &ImageCatalog {
        &self.images
    }

    pub(crate) fn images_mut(&mut self) -> &mut ImageCatalog {
        &mut self.images
    }

    pub fn fonts(&self) -> &Fonts {
        &self.fonts
    }
}

pub(crate) fn empty_fragments() -> FragmentTree {
    FragmentTree {
        root: FragmentId(0),
        caret: None,
        ime_area: None,
        nodes: Fragments::default(),
        generation: 0,
        scroll_revision: 0,
    }
}

fn replaced_size(intrinsic: IntrinsicSize, known: taffy::Size<Option<f32>>) -> taffy::Size<f32> {
    let ratio = intrinsic
        .ratio
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0);
    let (width, height) = match (known.width, known.height) {
        (Some(width), Some(height)) => (width, height),
        (Some(width), None) => (
            width,
            ratio
                .map(|ratio| width / ratio)
                .or(intrinsic.height)
                .unwrap_or(150.0),
        ),
        (None, Some(height)) => (
            ratio
                .map(|ratio| height * ratio)
                .or(intrinsic.width)
                .unwrap_or(300.0),
            height,
        ),
        (None, None) => {
            let [width, height] = intrinsic.default_object_size();
            (width, height)
        }
    };
    taffy::Size { width, height }
}

/// The size of a replaced box within its limits. One with two automatic sides
/// keeps its ratio where they allow that (CSS 2 § 10.4).
fn limited_size(
    size: taffy::Size<f32>,
    automatic: bool,
    min: taffy::Size<Option<f32>>,
    max: taffy::Size<Option<f32>>,
) -> taffy::Size<f32> {
    let min = min.map(|min| min.unwrap_or(0.0));
    let max = max.zip_map(min, |max, min| max.unwrap_or(f32::INFINITY).max(min));
    let limit = |size: taffy::Size<f32>| size.zip_map(min, f32::max).zip_map(max, f32::min);
    let limited = limit(size);
    if !automatic || limited == size || size.width <= 0.0 || size.height <= 0.0 {
        return limited;
    }
    // Single precision would leave a side a bit past its limit.
    let part = |limit: f32, side: f32| f64::from(limit) / f64::from(side);
    let shrunk = part(max.width, size.width).min(part(max.height, size.height));
    let grown = part(min.width, size.width).max(part(min.height, size.height));
    // Too large on one side and too small on the other gives up the ratio.
    if shrunk < 1.0 && grown > 1.0 {
        return limited;
    }
    let scale = if shrunk < 1.0 { shrunk } else { grown };
    limit(size.map(|side| (f64::from(side) * scale) as f32))
}

/// The offset `position: relative` gives a box (CSS 2 § 9.4.3): `left` wins
/// over `right`, or the reverse in a right-to-left containing block, and
/// `top` over `bottom`. A percentage without a basis is `auto`.
fn relative_offset(
    style: &taffy::Style<style::Atom>,
    basis: taffy::Size<Option<f32>>,
    rtl: bool,
    calcs: &Calcs,
) -> taffy::Point<f32> {
    use taffy::MaybeResolve;

    if style.position != taffy::Position::Relative {
        return taffy::Point::ZERO;
    }
    let resolve = |value: taffy::LengthPercentageAuto, basis: Option<f32>| {
        value.maybe_resolve(basis, |handle, basis| calcs.resolve(handle, basis))
    };
    let inset = style.inset;
    let left = resolve(inset.left, basis.width);
    let right = resolve(inset.right, basis.width).map(|right| -right);
    taffy::Point {
        x: if rtl { right.or(left) } else { left.or(right) }.unwrap_or(0.0),
        y: resolve(inset.top, basis.height)
            .or_else(|| resolve(inset.bottom, basis.height).map(|bottom| -bottom))
            .unwrap_or(0.0),
    }
}
