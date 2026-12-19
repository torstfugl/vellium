// SPDX-License-Identifier: MIT
//! What a frame's paint did, for `VELLIUM_ENGINE_TIMINGS` and tests.

/// The work one frame's paint did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintCounts {
    /// Group fragments with a fragment below them that changed since the
    /// frame before, or all of them when that is not known. Counted only
    /// after `ProjectionCache::count_groups`.
    pub paint_groups_invalidated: u64,
    /// Group fragments whose display items and hit regions were built.
    pub paint_groups_rebuilt: u64,
    pub display_items_rebuilt: u64,
    pub hit_regions_rebuilt: u64,
    /// Fragments projected into paint's input because they were new or
    /// changed when paint read them.
    pub fragments_projected: u64,
}

impl std::fmt::Display for PaintCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "vellium-paint counts paint_groups_invalidated={} paint_groups_rebuilt={} \
             display_items_rebuilt={} hit_regions_rebuilt={} fragments_projected={}",
            self.paint_groups_invalidated,
            self.paint_groups_rebuilt,
            self.display_items_rebuilt,
            self.hit_regions_rebuilt,
            self.fragments_projected,
        )
    }
}
