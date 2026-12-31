// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Data structures to store the result of shaping.

use core::ops::Range;

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use parlance::{BidiLevel, FontFeature, Language, NormalizedCoord, Script};
use skrifa::MetadataProvider;

use crate::{
    CharInfo, FontInstance, Glyph,
    installed_face::installed_face,
    itemize::{Segment, TextRange},
};

use super::expandable::is_expandable;
use super::{
    Character, CharacterFlags, ShapedCluster, ShapedClusterFlags, Whitespace, atom::ShapedSlice,
    shaper::ShapeOptions,
};

/// Metrics that apply to the glyphs of a font.
///
/// These metrics are scaled by the font size.
///
/// The `underline_*` and `strikethrough_*` fields are derived if not set by the font.
///
// TODO: Perhaps it'd be nicer if we exposed unscaled metrics (design units) instead. This currently
// just follows what `parley` used to do in its `RunMetrics`. If we go unscaled, we should then
// either also store units per em, or em-normalize the values like CSS does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// Distance from the baseline to the top of the alignment box.
    pub ascent: f32,
    /// Distance from the baseline to the bottom of the alignment box.
    pub descent: f32,
    /// Recommended additional spacing between lines.
    pub leading: f32,
    /// Offset of the top of underline decoration from the baseline.
    pub underline_offset: f32,
    /// Thickness of the underline decoration.
    pub underline_size: f32,
    /// Offset of the top of strikethrough decoration from the baseline.
    pub strikethrough_offset: f32,
    /// Thickness of the strikethrough decoration.
    pub strikethrough_size: f32,
    /// Distance from the baseline to the top of a typical English capital.
    pub cap_height: Option<f32>,
    /// Distance from the baseline to the top of the lowercase "x" or
    /// similar character.
    pub x_height: Option<f32>,
}

impl FontMetrics {
    /// Metrics to use when no font is available at all.
    ///
    /// These roughly match common Latin fonts, so that a layout without fonts still has plausible
    /// line heights.
    pub const fn fallback(font_size: f32) -> Self {
        Self {
            ascent: font_size * 0.8,
            descent: font_size * 0.2,
            leading: 0.,
            underline_offset: 0.,
            underline_size: 0.,
            strikethrough_offset: 0.,
            strikethrough_size: 0.,
            cap_height: None,
            x_height: None,
        }
    }

    /// Compute the metrics of `font` at `font_size`, positioned at the variable font location
    /// given by the `synthesis` and `variations` axis settings.
    ///
    /// Returns `None` if the font data cannot be parsed.
    pub fn from_font_instance(
        font: &FontInstance,
        font_size: f32,
        variations: &[parlance::FontVariation],
    ) -> Option<Self> {
        let font_ref =
            skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).ok()?;
        let location = location(&font_ref, font, variations);
        let metrics = face_metrics(&font_ref, font_size, &location);
        Some(Self::from_face_metrics(&font_ref, &metrics, font_size))
    }

    /// The units per em and the metrics of a run in `font`.
    pub(crate) fn of_run(
        font: &FontInstance,
        font_size: f32,
        normalized_coords: &[harfrust::font::NormalizedCoord],
    ) -> (f32, Self) {
        let font_ref =
            skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).unwrap();
        let metrics = face_metrics(&font_ref, font_size, normalized_coords);
        let font_metrics = Self::from_face_metrics(&font_ref, &metrics, font_size);
        (metrics.units_per_em as f32, font_metrics)
    }

    /// The ascent, descent and line gap of a font in its units as `DirectWrite` has them, from
    /// its `OS/2` and `hhea` tables. `None` for a font that asks for its typographic metrics.
    pub fn win_lines<'a>(table: impl Fn(&[u8; 4]) -> Option<&'a [u8]>) -> Option<[f32; 3]> {
        const USE_TYPO_METRICS: u16 = 1 << 7;
        let (os2, hhea) = (table(b"OS/2")?, table(b"hhea")?);
        let read = |table: &[u8], at: usize| Some([*table.get(at)?, *table.get(at + 1)?]);
        let unsigned = |at| read(os2, at).map(u16::from_be_bytes);
        let signed = |at| read(hhea, at).map(|bytes| f32::from(i16::from_be_bytes(bytes)));
        let [ascent, descent] = [unsigned(74)?, unsigned(76)?].map(f32::from);
        if unsigned(62)? & USE_TYPO_METRICS != 0 || ascent + descent == 0. {
            return None;
        }
        // What the line of `hhea` has above the other two.
        let line = signed(4)? - signed(6)? + signed(8)?;
        Some([ascent, descent, (line - ascent - descent).max(0.)])
    }

    /// The advance of a space in the font at this size.
    pub fn space_advance(
        font: &FontInstance,
        font_size: f32,
        variations: &[parlance::FontVariation],
    ) -> Option<f32> {
        let font_ref =
            skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).ok()?;
        let location = location(&font_ref, font, variations);
        let size = skrifa::prelude::Size::unscaled();
        let glyph = font_ref.charmap().map(' ')?;
        let advance = font_ref
            .glyph_metrics(size, &location)
            .advance_width(glyph)?;
        let units = font_ref.metrics(size, &location).units_per_em;
        Some(advance * font_size / f32::from(units))
    }

    fn from_face_metrics(
        _font: &skrifa::FontRef<'_>,
        metrics: &skrifa::metrics::Metrics,
        font_size: f32,
    ) -> Self {
        let result = Self::from_skrifa_metrics(metrics, font_size);
        #[cfg(all(target_os = "macos", feature = "macos-legacy-ascent"))]
        let result = Self {
            // Determine the adjustment from Blink's rounded inputs. Preserve
            // the fractional part for callers doing unquantized layout.
            ascent: result.ascent
                + macos_ascent_increase(_font, result.ascent.round(), result.descent.round()),
            ..result
        };
        result
    }

    /// Returns Blink's extra macOS ascent for a resolved font family.
    /// Supply the rounded ascent and descent of the face at its used size.
    #[cfg(all(target_os = "macos", feature = "macos-legacy-ascent"))]
    pub fn macos_ascent_increase(
        family: impl Iterator<Item = char> + Clone,
        ascent: f32,
        descent: f32,
    ) -> f32 {
        if ["Times", "Helvetica", "Courier"]
            .iter()
            .any(|name| family.clone().eq(name.chars()))
        {
            ((ascent + descent) * 0.15 + 0.5).floor()
        } else {
            0.0
        }
    }

    fn from_skrifa_metrics(metrics: &skrifa::metrics::Metrics, font_size: f32) -> Self {
        // Default values from HarfBuzz: https://github.com/harfbuzz/harfbuzz/blob/12ee77ee00514c442bcd28f9aa9d56b708c37382/src/hb-ot-metrics.cc#L355-L372
        let fallback_decoration_size = font_size / 18.0;

        let (underline_offset, underline_size) = if let Some(underline) = metrics.underline {
            (underline.offset, underline.thickness)
        } else {
            (-fallback_decoration_size, fallback_decoration_size)
        };
        let (strikethrough_offset, strikethrough_size) = if let Some(strikeout) = metrics.strikeout
        {
            (strikeout.offset, strikeout.thickness)
        } else {
            (metrics.ascent / 2.0, fallback_decoration_size)
        };

        Self {
            // Normalize ascender and descender to magnitudes, as a hack to deal with fonts with mixed-up signs.
            ascent: metrics.ascent.abs(),
            descent: metrics.descent.abs(),
            leading: metrics.leading,
            underline_offset,
            underline_size,
            strikethrough_offset,
            strikethrough_size,
            x_height: metrics.x_height,
            cap_height: metrics.cap_height,
        }
    }
}

#[cfg(all(target_os = "macos", feature = "macos-legacy-ascent"))]
fn macos_ascent_increase(font: &skrifa::FontRef<'_>, ascent: f32, descent: f32) -> f32 {
    use skrifa::string::StringId;

    // Blink's FontPlatformData takes the first nonempty family name of the
    // selected typeface. This can differ from the requested CSS family.
    font.localized_strings(StringId::FAMILY_NAME)
        .find(|name| name.chars().next().is_some())
        .map_or(0.0, |name| {
            FontMetrics::macos_ascent_increase(name.chars(), ascent, descent)
        })
}

/// The result of shaping.
///
/// After [analyzing][crate::Analysis] your text, [shape the text][crate::Shaper::shape_text],
/// writing the result into this [`ShapedText`]. This then holds your shaped paragraph of text.
///
/// This shaped text holds spans of the source text's characters that were shaped into
/// [`ShapedCluster`]s. Note that the boundaries of shaped clusters and graphemes need not coincide;
/// see [`ShapedCluster`]s documentation for more information.
///
/// Use [`Self::run_slice`] to get a run's [`ShapedSlice`]. From there, you can interact with slices
/// of shaped text, such as walking [atoms](crate::Atom) (e.g., [`ShapedSlice::atoms_start`]) and
/// [graphemes](crate::Grapheme) (e.g., [`ShapedSlice::graphemes_start`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedText {
    /// Clones share this until one of them changes.
    parts: Arc<Parts>,
    /// See [`Self::has_safe_to_concat_flags`].
    pub(crate) has_safe_to_concat_flags: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Parts {
    runs: Vec<ShapedRun>,
    characters: Vec<Character>,
    shaped_clusters: Vec<ShapedCluster>,
    glyphs: Vec<Glyph>,
    fonts: Vec<FontInstance>,
    normalized_coords: Vec<NormalizedCoord>,
    features: Vec<FontFeature>,
    /// Vellium: whether there are tabs, soft hyphens or characters that justified lines get wider
    /// beside.
    special: bool,
}

impl ShapedText {
    /// Create a reusable [`ShapedText`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve capacity for at least `additional_chars` more characters.
    ///
    /// This speculatively reserves capacity for `additional_chars` more clusters and glyphs.
    #[inline]
    pub(crate) fn reserve(&mut self, additional_chars: usize) {
        let parts = Arc::make_mut(&mut self.parts);
        parts.characters.reserve(additional_chars);
        parts.shaped_clusters.reserve(additional_chars);
        parts.glyphs.reserve(additional_chars);
    }

    /// Give back the capacity that the text did not need.
    #[inline]
    pub(crate) fn shrink_to_fit(&mut self) {
        let parts = Arc::make_mut(&mut self.parts);
        parts.runs.shrink_to_fit();
        parts.characters.shrink_to_fit();
        parts.shaped_clusters.shrink_to_fit();
        parts.glyphs.shrink_to_fit();
        parts.fonts.shrink_to_fit();
        parts.normalized_coords.shrink_to_fit();
        parts.features.shrink_to_fit();
    }

    /// A copy without unused capacity.
    pub(crate) fn compact(&self) -> Self {
        Self {
            parts: Arc::new(Parts::clone(&self.parts)),
            has_safe_to_concat_flags: self.has_safe_to_concat_flags,
        }
    }

    /// Clear the result, retaining capacity that no clone shares.
    #[inline]
    pub fn clear(&mut self) {
        if let Some(parts) = Arc::get_mut(&mut self.parts) {
            parts.runs.clear();
            parts.characters.clear();
            parts.shaped_clusters.clear();
            parts.glyphs.clear();
            parts.fonts.clear();
            parts.normalized_coords.clear();
            parts.features.clear();
            parts.special = false;
        } else {
            self.parts = Arc::default();
        }
        self.has_safe_to_concat_flags = false;
    }

    /// Vellium: whether there are tabs, soft hyphens or characters that justified lines get wider
    /// beside, which all need more work when lines are broken.
    #[inline]
    pub fn is_special(&self) -> bool {
        self.parts.special
    }

    /// Whether this text was shaped with production of [`ShapedCluster::is_safe_to_concat_before`]
    /// flags.
    ///
    /// See the `produce_safe_to_concat_flags` argument of
    /// [`Shaper::shape_text`](crate::Shaper::shape_text).
    #[inline]
    pub fn has_safe_to_concat_flags(&self) -> bool {
        self.has_safe_to_concat_flags
    }

    /// Get a [`ShapedSlice`] of the run at `run_index`.
    pub fn run_slice(&self, run_index: u32) -> ShapedSlice<'_> {
        let run = &self.parts.runs[run_index as usize];
        ShapedSlice {
            characters: &self.parts.characters,

            shaped_clusters: &self.parts.shaped_clusters,
            glyphs: &self.parts.glyphs,

            clusters: (
                run.shaped_clusters_range.start,
                run.shaped_clusters_range.end,
            ),
        }
    }

    /// The shaped runs.
    ///
    /// Each run contains glyphs that can be rendered with a single font.
    #[inline(always)]
    pub fn runs(&self) -> &[ShapedRun] {
        &self.parts.runs
    }

    /// Set the advance of the inline object whose shaped cluster is at `cluster_index`, which
    /// indexes into [`Self::shaped_clusters`].
    ///
    /// An inline object's shaped cluster consists of just its U+FFFC character, so it can be found
    /// by searching on [`ShapedCluster::chars_range`].
    ///
    /// Its advance is initially zero, see [`ShapedCluster::is_inline_object`].
    ///
    /// # Panics
    ///
    /// Panics if the shaped cluster is not an inline object.
    pub fn set_inline_object_advance(&mut self, cluster_index: u32, advance: f32) {
        let cluster = &self.parts.shaped_clusters[cluster_index as usize];
        assert!(
            cluster.is_inline_object(),
            "shaped cluster {cluster_index} is not an inline object"
        );
        if cluster.advance != advance {
            let parts = Arc::make_mut(&mut self.parts);
            parts.shaped_clusters[cluster_index as usize].advance = advance;
        }
    }

    /// Set the advance of the tab whose shaped cluster is at `cluster_index`, which depends on
    /// where it is on its line.
    ///
    /// # Panics
    ///
    /// Panics if the shaped cluster is not a tab.
    pub fn set_tab_advance(&mut self, cluster_index: u32, advance: f32) {
        let cluster = &self.parts.shaped_clusters[cluster_index as usize];
        assert!(
            cluster.whitespace() == Whitespace::Tab,
            "shaped cluster {cluster_index} is not a tab"
        );
        if cluster.advance != advance {
            let parts = Arc::make_mut(&mut self.parts);
            parts.shaped_clusters[cluster_index as usize].advance = advance;
        }
    }

    /// Show the soft hyphen whose shaped cluster is at `cluster_index` with the glyphs of a
    /// [`ShapedRun::hyphen`], or hide it.
    ///
    /// # Panics
    ///
    /// Panics if the shaped cluster is not a soft hyphen.
    pub fn set_soft_hyphen(&mut self, cluster_index: u32, shown: Option<&Hyphen>) {
        let cluster = &self.parts.shaped_clusters[cluster_index as usize];
        assert!(
            cluster.is_soft_hyphen(),
            "shaped cluster {cluster_index} is not a soft hyphen"
        );
        if shown.is_some() || cluster.glyph_len() != 0 {
            let parts = Arc::make_mut(&mut self.parts);
            let cluster = &mut parts.shaped_clusters[cluster_index as usize];
            let glyphs = shown.map_or(&[][..], |hyphen| &hyphen.glyphs);
            cluster.advance = shown.map_or(0., |hyphen| hyphen.advance);
            cluster.flags = cluster.flags.with_own_glyph(glyphs.len() == 1);
            cluster.glyph_offset = glyphs.first().map_or(0, |glyph| glyph.id);
            if glyphs.len() > 1 {
                cluster.flags = cluster.flags.with_glyphs(glyphs.len() as u8);
                // Lines that are broken again show the same glyphs.
                let known = parts.glyphs.windows(glyphs.len()).rposition(|own| own == glyphs);
                let start = known.unwrap_or_else(|| {
                    parts.glyphs.extend_from_slice(glyphs);
                    parts.glyphs.len() - glyphs.len()
                });
                cluster.glyph_offset = start as u32;
            }
        }
    }

    /// Escape hatch for `parley` tests that remap style indices to check whether layouts are
    /// otherwise identical. This is not for public consumption!
    #[doc(hidden)]
    #[inline(always)]
    pub fn remap_styles(&mut self, remap: &[u16]) {
        let parts = Arc::make_mut(&mut self.parts);
        for character in parts.characters.iter_mut() {
            character.style_index = remap[character.style_index as usize];
        }
        for shaped_cluster in parts.shaped_clusters.iter_mut() {
            shaped_cluster.style_index = remap[shaped_cluster.style_index as usize];
        }
    }

    /// The character data of the text, in logical order.
    ///
    /// [`ShapedRun::characters_range`] indexes into this. The nth [`Character`] corresponds exactly
    /// to the nth character of the source text (in the Unicode scalar value sense). This contains
    /// every character of the source text unless shaping was aborted due to
    /// [`FontSelector::select_font`][crate::FontSelector::select_font] failing to return a font.
    #[inline(always)]
    pub fn characters(&self) -> &[Character] {
        &self.parts.characters
    }

    /// The shaped clusters.
    ///
    /// [`ShapedRun::shaped_clusters_range`] indexes into this.
    #[inline(always)]
    pub fn shaped_clusters(&self) -> &[ShapedCluster] {
        &self.parts.shaped_clusters
    }

    /// The shaped glyphs.
    ///
    /// [`ShapedRun::glyphs_range`] indexes into this.
    #[inline(always)]
    pub fn glyphs(&self) -> &[Glyph] {
        &self.parts.glyphs
    }

    /// The fonts.
    ///
    /// [`ShapedRun::font_index`] indexes into this.
    #[inline(always)]
    pub fn fonts(&self) -> &[FontInstance] {
        &self.parts.fonts
    }

    /// The normalized font coordinates used by runs in this shaped text.
    ///
    /// [`ShapedRun::normalized_coords_range`] splits this into per-run slices.
    #[inline(always)]
    pub fn normalized_coords(&self) -> &[NormalizedCoord] {
        &self.parts.normalized_coords
    }

    /// The font features used by runs in this shaped text.
    ///
    /// [`ShapedRun::features_range`] splits this into per-run slices.
    #[inline(always)]
    pub fn features(&self) -> &[FontFeature] {
        &self.parts.features
    }

    #[expect(clippy::cast_possible_truncation, reason = "Deferred")]
    pub(crate) fn push_run(
        &mut self,
        text: &str,
        range: TextRange,
        segment: &Segment,
        is_item_start: bool,
        options: &ShapeOptions<'_>,
        char_info: &[CharInfo],
        char_style_indices: &[u16],
        font: &FontInstance,
        glyph_buffer: &harfrust::Buffer,
        normalized_coords: &[harfrust::font::NormalizedCoord],
        (units_per_em, font_metrics): (f32, Arc<FontMetrics>),
    ) {
        debug_assert_eq!(
            range.char_range.len(),
            text[range.byte_range.clone()].chars().count(),
            "The claimed character range and the text's covered byte range should agree"
        );

        let parts = Arc::make_mut(&mut self.parts);
        let glyph_infos = glyph_buffer.glyph_infos();

        let normalized_coords_range = {
            let start = parts.normalized_coords.len();
            parts.normalized_coords.extend(
                normalized_coords
                    .iter()
                    .map(|c| NormalizedCoord::from_bits(c.to_bits())),
            );
            start as u32..parts.normalized_coords.len() as u32
        };

        let features_range = {
            let start = parts.features.len();
            parts.features.extend_from_slice(options.features);
            start as u32..parts.features.len() as u32
        };

        let font_index = parts.fonts
            .iter()
            .position(|f| f == font)
            .unwrap_or_else(|| {
                let index = parts.fonts.len();
                parts.fonts.push(font.clone());
                index
            });

        // `HarfRust` returns glyphs in visual order, so we need to process them as such while
        // maintaining logical ordering of clusters.

        let glyph_positions = glyph_buffer.glyph_positions();
        let scale_factor = options.font_size / units_per_em;
        let shaped_clusters_start = parts.shaped_clusters.len();

        // Push all characters.
        let characters_start = parts.characters.len();
        // Vellium: whether there are soft hyphens, and the characters that justified lines get wider
        // beside.
        let mut soft_hyphens = Vec::new();
        let mut expandable = Vec::new();
        let run_text = &text[range.byte_range.clone()];
        parts.special |= run_text.as_bytes().contains(&b'\t');
        if !run_text.is_ascii() {
            for (index, ch) in run_text.chars().enumerate() {
                if ch == '\u{ad}' {
                    soft_hyphens.push((characters_start + index) as u32);
                } else if is_expandable(ch) {
                    expandable.push((characters_start + index) as u32);
                }
            }
        }
        for (((byte_offset, ch), info), style_index) in text[range.byte_range.clone()]
            .char_indices()
            .zip(&char_info[range.char_range.clone()])
            .zip(&char_style_indices[range.char_range.clone()])
        {
            parts.characters.push(Character {
                text_byte_start: (range.byte_range.start + byte_offset) as u32,
                style_index: *style_index,
                whitespace: Whitespace::from_char(ch),
                flags: CharacterFlags::new(
                    ch,
                    info.is_word_boundary(),
                    info.is_soft_wrap_opportunity(),
                    info.is_default_ignorable(),
                )
                .with_inline_object(info.is_inline_object())
                .with_grapheme_start(info.is_grapheme_start()),
            });
        }
        // TODO: we force a grapheme break at the start of an item, as itemization could have split
        // a grapheme into two. Ideally, grapheme segmentation would be reset at item boundaries
        // instead, at which point this will always be true.
        if is_item_start && range.char_range.start == segment.range.char_range.start {
            let first = &mut parts.characters[characters_start];
            first.flags = first.flags.with_grapheme_start(true);
        }

        let hyphen = (options.hyphenates || !soft_hyphens.is_empty()).then(|| {
            // The runs of a text mostly have the same one.
            let last = parts.runs.last().filter(|last| {
                let coords = |range: &Range<u32>| {
                    &parts.normalized_coords[range.start as usize..range.end as usize]
                };
                last.font_index == font_index as u32
                    && last.font_size == options.font_size
                    && coords(&last.normalized_coords_range) == coords(&normalized_coords_range)
            });
            let last = last.and_then(|last| last.hyphen.as_ref());
            if let Some(last) = last.filter(|last| last.text.as_deref() == options.hyphen) {
                return Some(Arc::clone(last));
            }
            Hyphen::new(font, options, normalized_coords).map(Arc::new)
        });

        let glyphs_start = parts.glyphs.len();
        if segment.bidi_level.is_ltr() {
            process_shaped_clusters(
                &mut parts.shaped_clusters,
                &mut parts.glyphs,
                scale_factor,
                glyph_infos.iter(),
                glyph_positions.iter(),
                &parts.characters,
                characters_start,
                self.has_safe_to_concat_flags,
            );
        } else {
            process_shaped_clusters(
                &mut parts.shaped_clusters,
                &mut parts.glyphs,
                scale_factor,
                glyph_infos.iter().rev(),
                glyph_positions.iter().rev(),
                &parts.characters,
                characters_start,
                self.has_safe_to_concat_flags,
            );
            // Reverse each cluster's glyphs, such that they are in paint order.
            //
            // TODO: could this become a single `reverse` over the range?
            for cluster in &parts.shaped_clusters[shaped_clusters_start..] {
                if cluster.glyph_len() > 1 {
                    let start = cluster.glyph_offset as usize;
                    parts.glyphs[start..start + cluster.glyph_len() as usize].reverse();
                }
            }
        }

        let next = text[range.byte_range.end..].chars().next();
        if next.is_some_and(is_expandable) {
            expandable.push(parts.characters.len() as u32);
        }
        if !soft_hyphens.is_empty() {
            for cluster in &mut parts.shaped_clusters[shaped_clusters_start..] {
                let start = cluster.chars_start;
                if cluster.chars_len == 1 && soft_hyphens.binary_search(&start).is_ok() {
                    // It has no glyph and no advance until it is shown.
                    cluster.flags = cluster.flags.with_soft_hyphen().with_own_glyph(false);
                    cluster.glyph_offset = 0;
                    cluster.advance = 0.;
                }
            }
        }
        parts.special |= !soft_hyphens.is_empty() || !expandable.is_empty();
        if !expandable.is_empty() {
            let mut expandable = expandable.into_iter().peekable();
            for cluster in &mut parts.shaped_clusters[shaped_clusters_start..] {
                let end = cluster.chars_range().end;
                let mut beside = false;
                while expandable.next_if(|&at| at < end).is_some() {
                    beside = true;
                }
                if beside || expandable.peek() == Some(&end) {
                    cluster.flags = cluster.flags.with_expandable_after();
                }
            }
        }

        let shaped_clusters_range = shaped_clusters_start as u32..parts.shaped_clusters.len() as u32;

        parts.runs.push(ShapedRun {
            range,
            font_size: options.font_size,
            font_index: font_index as u32,
            characters_range: characters_start as u32..parts.characters.len() as u32,
            shaped_clusters_range,
            glyphs_range: glyphs_start as u32..parts.glyphs.len() as u32,
            normalized_coords_range,
            features_range,
            bidi_level: segment.bidi_level,
            script: segment.script,
            language: options.language,
            font_metrics,
            hyphen: hyphen.flatten(),
        });
    }
}

/// The metrics of a font. Chromium has the height of lines from `DirectWrite` on Windows.
fn face_metrics<'a>(
    font: &skrifa::FontRef<'a>,
    font_size: f32,
    location: impl Into<skrifa::instance::LocationRef<'a>>,
) -> skrifa::metrics::Metrics {
    let size = skrifa::prelude::Size::new(font_size);
    let mut metrics = skrifa::metrics::Metrics::new(font, size, location);
    let table = |tag: &[u8; 4]| Some(font.table_data(skrifa::Tag::new(tag))?.as_bytes());
    if cfg!(windows)
        && let Some(lines) = FontMetrics::win_lines(table)
    {
        let scale = size.linear_scale(metrics.units_per_em);
        [metrics.ascent, metrics.descent, metrics.leading] = lines.map(|line| line * scale);
        metrics.descent = -metrics.descent;
    }
    metrics
}

/// Where a font instance is on the axes of its font.
fn location(
    font_ref: &skrifa::FontRef<'_>,
    font: &FontInstance,
    variations: &[parlance::FontVariation],
) -> skrifa::instance::Location {
    let face = installed_face(font.font.data.id());
    if let Some(settings) = face.as_ref().and_then(|face| face.settings.as_ref()) {
        let settings = settings.iter();
        let settings = settings.map(|(tag, value)| (skrifa::Tag::new(tag), *value));
        return font_ref.axes().location(settings);
    }
    font_ref.axes().location(
        font.synthesis
            .variation_settings()
            .iter()
            .map(|(tag, value)| (skrifa::Tag::new(&tag.to_be_bytes()), *value))
            .chain(
                variations
                    .iter()
                    .map(|v| (skrifa::Tag::new(&v.tag.to_bytes()), v.value)),
            ),
    )
}

/// One shaped run, belonging to a [`ShapedText`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ShapedRun {
    /// The range of text this run corresponds to.
    pub range: TextRange,
    /// Font size.
    pub font_size: f32,
    /// This run's font, as an index into [`ShapedText::fonts`].
    //
    // Note: We carry the font index instead of having `ShapedRun` carry `Arc<FontInstance>`,
    // meaning `ShapedRun` could become `Copy` once we have access to `core::range::Range`.
    // Vellium: this and the ranges have 32 bits, and the runs in a font share its metrics.
    pub font_index: u32,
    /// This run's characters, as a range into [`ShapedText::characters`].
    pub characters_range: Range<u32>,
    /// This run's shaped clusters, as a range into [`ShapedText::shaped_clusters`].
    pub shaped_clusters_range: Range<u32>,
    /// This run's glyphs, as a range into [`ShapedText::glyphs`].
    pub glyphs_range: Range<u32>,
    /// The normalized variation coords of this run, as a range into [`ShapedText::normalized_coords`].
    pub normalized_coords_range: Range<u32>,
    /// The font features this run was shaped with, as a range into [`ShapedText::features`].
    pub features_range: Range<u32>,
    /// The bidi level of the run.
    pub bidi_level: BidiLevel,
    /// The script this run was shaped with.
    pub script: Script,
    /// The language this run was shaped with.
    pub language: Option<Language>,
    /// The font metrics of this run.
    pub font_metrics: Arc<FontMetrics>,
    /// The hyphen of the run, if lines can wrap in its words.
    pub hyphen: Option<Arc<Hyphen>>,
}

/// Vellium: what a line shows where it wraps in a word.
#[derive(Clone, Debug, PartialEq)]
pub struct Hyphen {
    /// The text it was asked for as.
    text: Option<Box<str>>,
    /// Its glyphs, each from where the one before it ends.
    pub glyphs: Box<[Glyph]>,
    /// The advance of all of them.
    pub advance: f32,
}

impl Hyphen {
    fn new(
        font: &FontInstance,
        options: &ShapeOptions<'_>,
        coords: &[harfrust::font::NormalizedCoord],
    ) -> Option<Self> {
        let file = skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).ok()?;
        let charmap = file.charmap();
        let size = skrifa::prelude::Size::new(options.font_size);
        let metrics = skrifa::metrics::GlyphMetrics::new(&file, size, coords);
        let glyph = |id: skrifa::GlyphId| Glyph {
            id: id.to_u32(),
            advance: metrics.advance_width(id).unwrap_or(0.),
            ..Glyph::default()
        };
        let glyphs: Box<[Glyph]> = match options.hyphen {
            // A cluster has no more glyphs than this.
            Some(text) => text
                .chars()
                .take(255)
                .map(|char| glyph(charmap.map(char).unwrap_or_default()))
                .collect(),
            None => {
                let id = charmap.map('\u{2010}').or_else(|| charmap.map('-'))?;
                Box::new([glyph(id)])
            }
        };
        Some(Self {
            text: options.hyphen.map(Box::from),
            advance: glyphs.iter().map(|glyph| glyph.advance).sum(),
            glyphs,
        })
    }
}

/// Processes shaped glyphs from `HarfRust` and converts them into `ShapedCluster` and `Glyph`.
///
/// # Parameters
///
/// ## Output Parameters (mutated by this function):
/// * `shaped_clusters` - Vector where new `ShapedCluster` entries will be pushed.
/// * `glyphs` - Vector where new `Glyph` entries will be pushed. Note: single-glyph clusters
///   with zero offsets are inlined directly into `ShapedCluster`.
///
/// ## Input Parameters:
/// * `scale_factor` - Scaling factor used to convert font units to the target size.
/// * `glyph_infos` - `HarfRust` glyph information in logical order (i.e., reversed for RTL runs).
/// * `glyph_positions` - `HarfRust` glyph positioning data in logical order (i.e., reversed for RTL
///   runs).
/// * `characters` must contain the shaped characters whose clusters we're now processing, starting at
///   index `characters_start`.
/// * `characters_start` - See `characters`.
/// * `produce_safe_to_concat_flags` - Whether `HarfRust` was asked to produce the unsafe-to-concat
///   glyph flags.
fn process_shaped_clusters<'a>(
    shaped_clusters: &mut Vec<ShapedCluster>,
    glyphs: &mut Vec<Glyph>,
    scale_factor: f32,
    glyph_infos: impl Iterator<Item = &'a harfrust::GlyphInfo>,
    glyph_positions: impl Iterator<Item = &'a harfrust::GlyphPosition>,
    characters: &[Character],
    characters_start: usize,
    produce_safe_to_concat_flags: bool,
) {
    struct Cluster {
        id: u32,
        characters_start: usize,
        glyphs_start: usize,
        glyphs: u32,
        inline_glyph: Option<Glyph>,
        advance: f32,
        safe_to_break_before: bool,
        safe_to_concat_before: bool,
    }

    /// Flush `cluster`, whose characters end at `char_end`, onto `shaped_clusters`.
    #[expect(clippy::cast_possible_truncation, reason = "Deferred")]
    #[inline(always)]
    fn flush(
        cluster: &mut Cluster,
        char_end: usize,
        characters: &[Character],
        shaped_clusters: &mut Vec<ShapedCluster>,
    ) {
        let first_character = &characters[cluster.characters_start];
        let is_newline = first_character.whitespace == Whitespace::Newline;
        let is_inline_object = first_character.flags.is_inline_object();
        debug_assert!(
            !is_inline_object || char_end - cluster.characters_start == 1,
            "an inline object must be a cluster of its own"
        );
        let (glyph_offset, glyph_len, inline_glyph, advance) = if is_newline || is_inline_object {
            // Elide glyphs and advances of newlines and inline objects. Note that inline objects'
            // advances can be set later by the user.
            (cluster.glyphs_start as u32, 0, false, 0.)
        } else if let Some(inline_glyph) = cluster.inline_glyph.take() {
            (inline_glyph.id, 1, true, cluster.advance)
        } else {
            (
                cluster.glyphs_start as u32,
                cluster.glyphs as u8,
                false,
                cluster.advance,
            )
        };

        // Vellium: what goes past the longest one is in others without glyphs.
        let chars_len = (char_end - cluster.characters_start).min(usize::from(u16::MAX));
        shaped_clusters.push(ShapedCluster {
            chars_start: cluster.characters_start as u32,
            chars_len: chars_len as u16,
            style_index: first_character.style_index,
            flags: ShapedClusterFlags::new(glyph_len)
                .with_grapheme_start(first_character.is_grapheme_start())
                .with_safe_to_break_before(cluster.safe_to_break_before)
                .with_safe_to_concat_before(cluster.safe_to_concat_before)
                .with_inline_glyph(inline_glyph)
                .with_inline_object(is_inline_object)
                .with_first_char(
                    first_character.flags.is_soft_wrap_opportunity(),
                    first_character.whitespace,
                    first_character.flags.is_default_ignorable(),
                ),
            glyph_offset,
            advance,
        });
        let mut start = cluster.characters_start + chars_len;
        while start < char_end {
            let chars_len = (char_end - start).min(usize::from(u16::MAX));
            let first_character = &characters[start];
            shaped_clusters.push(ShapedCluster {
                chars_start: start as u32,
                chars_len: chars_len as u16,
                style_index: first_character.style_index,
                flags: ShapedClusterFlags::new(0)
                    .with_grapheme_start(first_character.is_grapheme_start()),
                glyph_offset: cluster.glyphs_start as u32,
                advance: 0.,
            });
            start += chars_len;
        }
    }

    let mut cluster = Cluster {
        id: 0,
        characters_start,
        glyphs_start: glyphs.len(),
        glyphs: 0,
        inline_glyph: None,
        advance: 0.,
        safe_to_break_before: true,
        // A run without glyphs is not necessarily safe to concat: `HarfRust` only produces flags on
        // glyphs, and a run can be glyphless conditional on the text before it.
        safe_to_concat_before: false,
    };

    for (glyph_info, glyph_pos) in glyph_infos.zip(glyph_positions) {
        if glyph_info.cluster != cluster.id {
            let char_end = characters_start + glyph_info.cluster as usize;
            flush(&mut cluster, char_end, characters, shaped_clusters);

            cluster = Cluster {
                id: glyph_info.cluster,
                characters_start: char_end,
                glyphs_start: glyphs.len(),
                glyphs: 0,
                inline_glyph: None,
                advance: 0.,
                safe_to_break_before: true,
                safe_to_concat_before: false,
            };
        }

        if cluster.glyphs == 0 {
            cluster.safe_to_break_before = !glyph_info.unsafe_to_break();

            // Without the flag being produced, we can't know whether it's safe to concat.
            cluster.safe_to_concat_before =
                produce_safe_to_concat_flags && !glyph_info.unsafe_to_concat();
        }

        let glyph = Glyph {
            id: glyph_info.glyph_id,
            x: (glyph_pos.x_offset as f32) * scale_factor,
            // Convert from font space (Y-up) to layout space (Y-down)
            y: -(glyph_pos.y_offset as f32) * scale_factor,
            advance: (glyph_pos.x_advance as f32) * scale_factor,
        };
        if cluster.glyphs == 0 && glyph.x == 0. && glyph.y == 0. {
            // Defer this potential zero-offset, single glyph cluster
            cluster.inline_glyph = Some(glyph);
        } else {
            if let Some(pending_glyph) = cluster.inline_glyph.take() {
                glyphs.push(pending_glyph);
            }
            glyphs.push(glyph);
        }
        cluster.advance += glyph.advance;
        cluster.glyphs += 1;
    }

    // Flush the final cluster.
    flush(&mut cluster, characters.len(), characters, shaped_clusters);
}

#[cfg(test)]
mod tests {
    use alloc::{sync::Arc, vec, vec::Vec};

    use fontique::Synthesis;
    use linebender_resource_handle::{Blob, FontData};

    use crate::{
        Analysis, AnalysisOptions, Analyzer, FontInstance, FontInstanceRef, FontSelector,
        ShapeOptions, Shaper,
        itemize::{Item, Segment},
        shape::CharCluster,
    };

    use super::{FontMetrics, ShapedText};

    #[test]
    fn font_descent_is_a_non_negative_distance() {
        // Franklin ITC is an example of a font with a positive descender.
        for (descent, expected) in [(-6.0, 6.0), (0.0, 0.0), (6.0, 6.0)] {
            let metrics = skrifa::metrics::Metrics {
                ascent: 18.0,
                descent,
                ..Default::default()
            };
            let font_metrics = FontMetrics::from_skrifa_metrics(&metrics, 24.0);
            assert_eq!(font_metrics.ascent, 18.0);
            assert_eq!(font_metrics.descent, expected);
        }
    }

    const ROBOTO: &[u8] =
        include_bytes!("../../../parley_dev/assets/fonts/roboto_fonts/Roboto-Regular.ttf");
    const NOTO_KUFI_ARABIC: &[u8] =
        include_bytes!("../../../parley_dev/assets/fonts/noto_fonts/NotoKufiArabic-Regular.otf");
    const NOTO_COLOR_EMOJI: &[u8] = include_bytes!(
        "../../../parley_dev/assets/fonts/noto_color_emoji/NotoColorEmoji-Subset.ttf"
    );

    /// A [`FontSelector`] shaping everything with a single font.
    struct SingleFont(FontInstance);

    impl FontSelector for SingleFont {
        fn select_font(
            &mut self,
            _item: &Segment,
            _options: &ShapeOptions<'_>,
            _cluster: &mut CharCluster,
        ) -> Option<FontInstanceRef<'_>> {
            Some(self.0.as_ref())
        }
    }

    /// A [`FontSelector`] shaping clusters starting with a particular character with one font, and
    /// all other clusters with another, to split the text into runs at that character.
    struct FontForChar {
        ch: char,
        font: FontInstance,
        other_font: FontInstance,
    }

    impl FontSelector for FontForChar {
        fn select_font(
            &mut self,
            _segment: &Segment,
            _options: &ShapeOptions<'_>,
            cluster: &mut CharCluster,
        ) -> Option<FontInstanceRef<'_>> {
            if cluster.chars()[0].ch == self.ch {
                Some(self.font.as_ref())
            } else {
                Some(self.other_font.as_ref())
            }
        }
    }

    fn analyze(text: &str) -> Analysis {
        let mut analysis = Analysis::new();
        Analyzer::new().analyze(
            text,
            &AnalysisOptions {
                line_break: &[],
                line_break_override: None,
                ..AnalysisOptions::default()
            },
            &mut analysis,
            &crate::AnalysisDataSources::default(),
        );
        analysis
    }

    fn font_instance(font_data: &'static [u8]) -> FontInstance {
        FontInstance {
            font: FontData::new(Blob::new(Arc::new(font_data)), 0),
            synthesis: Synthesis::default(),
        }
    }

    fn shape_with_font(text: &str, font_data: &'static [u8]) -> ShapedText {
        shape_with_font_selector(text, SingleFont(font_instance(font_data)), false)
    }

    fn shape_with_font_selector(
        text: &str,
        select_font: impl FontSelector,
        produce_safe_to_concat_flags: bool,
    ) -> ShapedText {
        let analysis = analyze(text);
        let mut shaper = Shaper::default();
        let mut shaped = ShapedText::new();

        let char_style_indices = vec![0; text.chars().count()];
        let items = [Item {
            char_end: text.chars().count().try_into().unwrap(),
            options: ShapeOptions {
                font_size: 32.0,
                point_size: 32.0,
                language: None,
                features: &[],
                variations: &[],
                caps: Default::default(),
                hyphen: None,
                hyphenates: false,
            },
        }];
        shaper.shape_text(
            text,
            &analysis,
            &char_style_indices,
            items,
            select_font,
            produce_safe_to_concat_flags,
            &mut shaped,
        );
        shaped
    }

    /// A run can shape into no glyphs at all: `HarfRust` normally shapes `default-ignorable`
    /// characters (like a soft-hyphen) into a space glyph with zero advance, but if the space glyph
    /// is not available, it just deletes the character.
    ///
    /// This checks whether we handle that.
    #[test]
    fn run_without_glyphs_is_kept() {
        // The soft hyphen is `default-ignorable`, and is a grapheme of its own, so font selection
        // gives it a run of its own.
        let shaped = shape_with_font_selector(
            "a\u{00AD}b",
            FontForChar {
                ch: '\u{00AD}',
                // Our Noto Color Emoji subset has no space character.
                font: font_instance(NOTO_COLOR_EMOJI),
                other_font: font_instance(ROBOTO),
            },
            false,
        );

        assert_eq!(
            shaped.characters().iter().count(),
            3,
            "the characters of a run without glyphs are shaped"
        );
        let [a, soft_hyphen, b] = shaped.runs() else {
            panic!("expected three runs, got {}", shaped.runs().len());
        };
        assert_eq!(a.characters_range, 0..1);
        assert_eq!(soft_hyphen.characters_range, 1..2);
        assert_eq!(b.characters_range, 2..3);

        assert!(soft_hyphen.glyphs_range.is_empty());

        // The soft-hyphen's run should have a single cluster, and it must be without glyphs.
        let clusters = shaped.run_slice(1).shaped_clusters();
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].glyph_len(), 0);
        assert_eq!(clusters[0].advance, 0.);
        assert_eq!(clusters[0].chars_range(), 1..2);
    }

    /// [U+0600 U+0623 U+064F] is a single grapheme, but U+0600 has bidi class AN while the
    /// following characters resolve to a different bidi level, so the grapheme is split over the
    /// segments [U+0600] [U+0623 U+064F]. Segment boundaries don't force a grapheme boundary:
    /// the grapheme spans across two shaped runs.
    #[test]
    fn one_grapheme_split_across_segments() {
        let shaped = shape_with_font("\u{0600}\u{0623}\u{064F}", NOTO_KUFI_ARABIC);

        let grapheme_starts: Vec<bool> =
            shaped.characters.iter().map(|c| c.is_grapheme_start()).collect();
        assert_eq!(grapheme_starts, [true, false, false]);

        let clusters: Vec<(u32, u32, bool)> = shaped
            .shaped_clusters
            .iter()
            .map(|c| {
                (
                    c.chars_range().start,
                    c.chars_range().end,
                    c.is_grapheme_start(),
                )
            })
            .collect();
        assert_eq!(clusters, [(0, 1, true), (1, 3, false)]);

        assert_eq!(shaped.runs().len(), 2);
        let (first, second) = (shaped.run_slice(0), shaped.run_slice(1));
        assert!(!first.grapheme_continues_before());
        assert!(first.grapheme_continues_after());
        assert!(second.grapheme_continues_before());
        assert!(!second.grapheme_continues_after());

        // The runs' atoms and graphemes stop at the run edges, and report the continuation.
        let atom = first.atoms_start().next().unwrap();
        assert_eq!(atom.char_range(), 0..1);
        assert!(!atom.grapheme_continues_before());
        assert!(atom.grapheme_continues_after());
        let atom = second.atoms_end().prev().unwrap();
        assert_eq!(atom.char_range(), 1..3);
        assert!(atom.grapheme_continues_before());
        assert!(!atom.grapheme_continues_after());

        let grapheme = first.graphemes_start().next().unwrap();
        assert_eq!(grapheme.char_range(), 0..1);
        assert!(!grapheme.continues_before());
        assert!(grapheme.continues_after());
        let grapheme = second.graphemes_end().prev().unwrap();
        assert_eq!(grapheme.char_range(), 1..3);
        assert!(grapheme.continues_before());
        assert!(!grapheme.continues_after());
        // And walking the other way.
        let grapheme = first.graphemes_end().prev().unwrap();
        assert!(!grapheme.continues_before() && grapheme.continues_after());
        let grapheme = second.graphemes_start().next().unwrap();
        assert!(grapheme.continues_before() && !grapheme.continues_after());
    }

    /// "ffi" is three graphemes but shapes into one cluster.
    #[test]
    fn three_graphemes_one_cluster() {
        let shaped = shape_with_font("ffi", ROBOTO);

        let grapheme_starts: Vec<bool> =
            shaped.characters.iter().map(|c| c.is_grapheme_start()).collect();
        assert_eq!(grapheme_starts, [true, true, true]);

        let clusters: Vec<(u32, u32, bool)> = shaped
            .shaped_clusters
            .iter()
            .map(|c| {
                (
                    c.chars_range().start,
                    c.chars_range().end,
                    c.is_grapheme_start(),
                )
            })
            .collect();
        assert_eq!(clusters, [(0, 3, true)]);
    }

    #[test]
    fn newlines_removed() {
        for newline in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            let shaped = shape_with_font(&alloc::format!("a{newline}b"), ROBOTO);

            let index = shaped
                .shaped_clusters
                .iter()
                .position(|cluster| cluster.chars_range().start == 1)
                .unwrap();
            let newline_cluster = &shaped.shaped_clusters[index];
            assert_eq!(newline_cluster.glyph_len(), 0, "newline glyphs are removed");
            assert_eq!(newline_cluster.advance, 0., "newline advance is set to 0");
        }
    }

    /// An item boundary forces a grapheme boundary.
    #[test]
    fn item_boundaries_force_grapheme_start() {
        // Two regional indicators forming a single flag grapheme...
        let text = "\u{1F1E6}\u{1F1E7}";
        let char_style_indices = vec![0; text.chars().count()];
        let analysis = analyze(text);
        assert_eq!(
            analysis
                .char_info()
                .iter()
                .map(|info| info.is_grapheme_start())
                .collect::<Vec<_>>(),
            [true, false]
        );

        let font = font_instance(ROBOTO);
        let mut shaper = Shaper::default();
        let mut shaped = ShapedText::new();

        // ...split over two items.
        let items = [
            Item {
                char_end: 1,
                options: ShapeOptions {
                    font_size: 32.0,
                    point_size: 32.0,
                    language: None,
                    features: &[],
                    variations: &[],
                    caps: Default::default(),
                    hyphen: None,
                    hyphenates: false,
                },
            },
            Item {
                char_end: text.chars().count().try_into().unwrap(),
                options: ShapeOptions {
                    font_size: 32.0,
                    point_size: 32.0,
                    language: None,
                    features: &[],
                    variations: &[],
                    caps: Default::default(),
                    hyphen: None,
                    hyphenates: false,
                },
            },
        ];
        shaper.shape_text(
            text,
            &analysis,
            &char_style_indices,
            items,
            SingleFont(font),
            false,
            &mut shaped,
        );

        let grapheme_starts: Vec<bool> =
            shaped.characters.iter().map(|c| c.is_grapheme_start()).collect();
        assert_eq!(grapheme_starts, [true, true]);

        assert_eq!(shaped.runs().len(), 2);
        assert!(!shaped.run_slice(0).grapheme_continues_after());
        assert!(!shaped.run_slice(1).grapheme_continues_before());

        // But note that, had we had three regional indicator symbols, like `[R0 R1 R2]` itemized as
        // `[R0] [R1 R2]`, the last pair should form a single grapheme. We don't do that currently.
    }
}
