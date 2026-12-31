// Copyright 2026 the Vellium Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Vellium: lines that wrap in words without soft hyphens.

use alloc::{sync::Arc, vec::Vec};
use core::{fmt::Debug, ops::Range};

use parley_engine::shape::Whitespace;

use crate::layout::LayoutData;
use crate::style::Brush;

/// Finds where the words of a text can be hyphenated.
pub trait Hyphenator: Debug + Send + Sync {
    /// Adds the byte offsets where a hyphen can go to `places`, in their order. The text of
    /// `bytes` is what is between two other opportunities to wrap.
    fn hyphenate(&self, bytes: Range<usize>, word: WordPlace, places: &mut Vec<usize>);

    /// Where the part of the text ends that `byte` is in. Each part of a word is measured by
    /// itself.
    fn part_end(&self, byte: usize) -> usize;
}

/// Where a word is that can be hyphenated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordPlace {
    /// At the start of a line.
    LineStart,
    /// After something else on a line.
    Line,
    /// On no line yet, as the content widths are measured.
    Measured,
}

/// The hyphenator of a layout and its clones.
#[derive(Clone, Debug)]
pub(crate) struct SharedHyphenator(pub(crate) Arc<dyn Hyphenator>);

impl PartialEq for SharedHyphenator {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The most shaped clusters of a word to look for places in. Longer ones have none.
const LONGEST: usize = 256;

/// Where the words of a part of a text can be hyphenated.
#[derive(Debug, Default)]
pub(crate) struct Hyphens {
    /// The shaped clusters that a hyphen can be before.
    pub(crate) places: Vec<u32>,
    /// The shaped cluster that the part ends at.
    pub(crate) end: u32,
    offsets: Vec<usize>,
}

impl Hyphens {
    /// Forgets the part.
    pub(crate) fn reset(&mut self) {
        self.places.clear();
        self.end = 0;
    }

    /// Whether a hyphen can be before a shaped cluster.
    #[inline(always)]
    pub(crate) fn is_at(&self, cluster: u32) -> bool {
        !self.places.is_empty() && self.places.binary_search(&cluster).is_ok()
    }

    /// Looks through the text from the shaped cluster `start` to the next opportunity to wrap
    /// after `at`.
    pub(crate) fn find<B: Brush>(
        &mut self,
        data: &LayoutData<B>,
        start: u32,
        at: u32,
        word: WordPlace,
    ) {
        self.find_wider(data, start, at, word, f32::NEG_INFINITY);
    }

    /// Like [`Self::find`], but leaves out a word without spacing that is no wider than `known`
    /// and ends at an opportunity to wrap.
    pub(crate) fn find_wider<B: Brush>(
        &mut self,
        data: &LayoutData<B>,
        start: u32,
        at: u32,
        word: WordPlace,
        known: f32,
    ) {
        let on_line = word != WordPlace::Measured;
        self.places.clear();
        let Some(SharedHyphenator(hyphenator)) = &data.hyphenator else {
            self.end = u32::MAX;
            return;
        };
        let clusters = data.shaped_text.shaped_clusters();
        let characters = data.shaped_text.characters();
        let most = start as usize + LONGEST;
        let byte = |cluster: usize| {
            let cluster = clusters.get(cluster);
            cluster.map_or(data.text_len, |cluster| {
                characters[cluster.chars_range().start as usize].text_byte_start as usize
            })
        };
        let part = if on_line { usize::MAX } else { hyphenator.part_end(byte(at as usize)) };
        let mut end = at as usize + 1;
        while clusters.get(end).is_some_and(|cluster| {
            !cluster.is_soft_wrap_opportunity_before() && cluster.whitespace() != Whitespace::Newline
        }) && (on_line || byte(end) < part)
        {
            end += 1;
            if on_line && end > most {
                // It goes on for the rest of the line.
                self.end = u32::MAX;
                return;
            }
        }
        self.end = end as u32;
        if end > most {
            return;
        }
        if known > 0. {
            let word = &clusters[start as usize..end];
            let width = word.iter().map(|cluster| cluster.advance).sum::<f32>();
            if width <= known
                && clusters.get(end).is_none_or(|next| next.is_soft_wrap_opportunity_before())
                && word.iter().all(|cluster| cluster.whitespace() != Whitespace::Tab)
            {
                return;
            }
        }
        self.offsets.clear();
        hyphenator.hyphenate(byte(start as usize)..byte(end), word, &mut self.offsets);
        let mut cluster = start as usize;
        for &offset in &self.offsets {
            while cluster < end && byte(cluster) < offset {
                cluster += 1;
            }
            // There is none in a ligature.
            if cluster < end && byte(cluster) == offset && clusters[cluster].is_grapheme_start() {
                self.places.push(cluster as u32);
            }
        }
    }
}

impl<B: Brush> LayoutData<B> {
    /// The advance of the hyphen in the font of the text before a shaped cluster, which is in the
    /// run `run_idx`.
    pub(crate) fn hyphen_before(&self, run_idx: usize, cluster: u32) -> Option<f32> {
        let runs = self.shaped_text.runs();
        let before = |index: usize| runs[index].shaped_clusters_range.start < cluster;
        let index = (0..=run_idx).rev().find(|&index| before(index))?;
        let run = &runs[index];
        let hyphen = run.hyphen.as_ref().filter(|_| !run.bidi_level.is_rtl())?;
        Some(hyphen.advance)
    }
}
