// SPDX-License-Identifier: MIT
//! Document-thread CSS paint and CPU hit testing.

pub mod display_items;

mod aligned;
mod animation;
mod border_image;
mod bullet;
mod counts;
mod damage;
mod debug_overlay;
mod drag_image;
mod frame;
mod gradient;
mod groups;
mod hit;
mod planes;
mod properties;
mod retained;
mod scrollbar;
mod scrolled;
mod shared;
mod solid;
mod spread;
mod stacking;
mod text_line;
mod visible;

mod input;

#[cfg(test)]
mod tests;

pub use animation::{AnimationSample, AnimationTarget};
pub use border_image::ImagePiece;
pub use counts::PaintCounts;
pub use damage::{chrome_damage, drawn_damage, frame_damage, project_bounds, same_below};
pub use debug_overlay::{DebugView, LayerKind, layers};
pub use drag_image::{
    DRAG_IMAGE_ALPHA, DragImage, DragOverlay, build_drag_image, build_drag_image_clipped,
};
pub use frame::*;
pub use gradient::resolve_gradient;
pub use hit::*;
pub use planes::{COPLANAR, Plane, plane_depth, planes, planes_of};
pub use properties::*;
pub use scrollbar::{
    Scrollbar, ScrollbarArrow, ScrollbarGeometry, ScrollbarInteraction, ScrollbarMark,
};
pub use scrolled::{Scrolled, scrolled};
pub use shared::{
    ProjectionCache, SelectionPaint, build_culled_hit_test, build_frame, build_frame_for_document,
    build_hit_test, build_hit_test_for_document, build_window_frame,
    build_window_frame_with_overlays, resolve_length, resolve_position, window_ime_area,
};
pub use spread::{backdrop_bounds, blur_kernel, effect_order, outsets};
pub use visible::{reaches, shows_effects, visible_items};
