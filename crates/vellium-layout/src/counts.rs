// SPDX-License-Identifier: MIT
//! What a layout update did, for `VELLIUM_ENGINE_TIMINGS` and tests.
use crate::{SpliceFallback, StackFallback};

/// The work one layout update did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCounts {
    /// Calls into a box's layout, answered from its cache or not.
    pub taffy_calls: u64,
    pub taffy_cache_hits: u64,
    /// Boxes placed again without their cached layout, segments apart.
    pub layouts_recomputed: u64,
    pub segments_recomputed: u64,
    /// Paragraphs whose text was shaped, and not taken from a cache.
    pub paragraphs_shaped: u64,
    /// Boxes the fragment emission went into.
    pub boxes_visited: u64,
    /// Fragments added, changed or removed, or all of them when the change
    /// log dropped the start of the update.
    pub fragments_changed: u64,
    /// Segments made, where no old one had the same items.
    pub segments_built: u64,
    /// Groups of fragments that wait again after most of what is in them changed.
    pub groups_closed: u64,
    /// Stacks given segments, and those kept or made flat, by reason.
    pub stacks_segmented: u64,
    pub stacks_rejected: [u64; StackFallback::ALL.len()],
    /// Child list changes that went into a stack's segments, and those that
    /// built the stack again, by reason.
    pub stacks_spliced: u64,
    /// The changes that went into a box without segments.
    pub lists_spliced: u64,
    /// Siblings read one by one to find the box before a new one.
    pub siblings_passed: u64,
    pub splices_rejected: [u64; SpliceFallback::ALL.len()],
}

impl LayoutCounts {
    pub fn rejected(&self, reason: StackFallback) -> u64 {
        self.stacks_rejected[reason as usize]
    }

    pub fn splice_rejected(&self, reason: SpliceFallback) -> u64 {
        self.splices_rejected[reason as usize]
    }
}

impl std::fmt::Display for LayoutCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "vellium-layout counts taffy_calls={} taffy_cache_hits={} layouts_recomputed={} \
             segments_recomputed={} paragraphs_shaped={} boxes_visited={} fragments_changed={} segments_built={} groups_closed={}\n\
             vellium-layout stacks segmented={} rejected=",
            self.taffy_calls,
            self.taffy_cache_hits,
            self.layouts_recomputed,
            self.segments_recomputed,
            self.paragraphs_shaped,
            self.boxes_visited,
            self.fragments_changed,
            self.segments_built,
            self.groups_closed,
            self.stacks_segmented,
        )?;
        list(
            f,
            StackFallback::ALL.map(|reason| (reason.name(), self.rejected(reason))),
        )?;
        write!(
            f,
            "\nvellium-layout splices done={} lists={} passed={} rejected=",
            self.stacks_spliced, self.lists_spliced, self.siblings_passed
        )?;
        list(
            f,
            SpliceFallback::ALL.map(|reason| (reason.name(), self.splice_rejected(reason))),
        )
    }
}

/// Writes the reasons that have a count.
fn list<const N: usize>(
    f: &mut std::fmt::Formatter<'_>,
    reasons: [(&str, u64); N],
) -> std::fmt::Result {
    let mut comma = "";
    for (name, count) in reasons {
        if count > 0 {
            write!(f, "{comma}{name}:{count}")?;
            comma = ",";
        }
    }
    Ok(())
}
