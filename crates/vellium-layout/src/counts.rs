// SPDX-License-Identifier: MIT
//! What a layout update did, for `VELLIUM_ENGINE_TIMINGS` and tests.

/// The work one layout update did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCounts {
    /// Calls into a box's layout, answered from its cache or not.
    pub taffy_calls: u64,
    pub taffy_cache_hits: u64,
    /// Boxes placed again without their cached layout.
    pub layouts_recomputed: u64,
    /// Boxes the fragment emission went into.
    pub boxes_visited: u64,
    /// Fragments added, changed or removed, counted only while timings are.
    pub fragments_changed: u64,
}

impl std::fmt::Display for LayoutCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "vellium-layout counts taffy_calls={} taffy_cache_hits={} layouts_recomputed={} \
             boxes_visited={} fragments_changed={}",
            self.taffy_calls,
            self.taffy_cache_hits,
            self.layouts_recomputed,
            self.boxes_visited,
            self.fragments_changed,
        )
    }
}
