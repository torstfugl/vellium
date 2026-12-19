// SPDX-License-Identifier: MIT
//! What a layout update did, for `VELLIUM_ENGINE_TIMINGS` and tests.
use crate::StackFallback;

/// The work one layout update did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCounts {
    /// Calls into a box's layout, answered from its cache or not.
    pub taffy_calls: u64,
    pub taffy_cache_hits: u64,
    /// Boxes placed again without their cached layout, segments apart.
    pub layouts_recomputed: u64,
    pub segments_recomputed: u64,
    /// Boxes the fragment emission went into.
    pub boxes_visited: u64,
    /// Fragments added, changed or removed, or all of them when the change
    /// log started over during the update.
    pub fragments_changed: u64,
    /// Segments made, where no old one had the same items.
    pub segments_built: u64,
    /// Stacks given segments, and those kept or made flat, by reason.
    pub stacks_segmented: u64,
    pub stacks_rejected: [u64; StackFallback::ALL.len()],
}

impl LayoutCounts {
    pub fn rejected(&self, reason: StackFallback) -> u64 {
        self.stacks_rejected[reason as usize]
    }
}

impl std::fmt::Display for LayoutCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "vellium-layout counts taffy_calls={} taffy_cache_hits={} layouts_recomputed={} \
             segments_recomputed={} boxes_visited={} fragments_changed={} segments_built={}\n\
             vellium-layout stacks segmented={} rejected=",
            self.taffy_calls,
            self.taffy_cache_hits,
            self.layouts_recomputed,
            self.segments_recomputed,
            self.boxes_visited,
            self.fragments_changed,
            self.segments_built,
            self.stacks_segmented,
        )?;
        let mut first = true;
        for reason in StackFallback::ALL {
            let count = self.rejected(reason);
            if count > 0 {
                let comma = if first { "" } else { "," };
                write!(f, "{comma}{}:{count}", reason.name())?;
                first = false;
            }
        }
        Ok(())
    }
}
