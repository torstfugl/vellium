// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Shaping of text.

use alloc::sync::Arc;
use alloc::vec::Vec;
use harfrust::ShapeOptions as HarfShapeOptions;
use linebender_resource_handle::{Blob, FontData};
use parlance::{FontFeature, FontVariation, Language};

use crate::installed_face::{InstalledFace, installed_face};
use crate::{
    Analysis, CharInfo, FontMetrics, ShapedText,
    itemize::{Item, Segment, TextRange},
    lru_cache::LruCache,
    shape::{
        CharCluster, cache,
        caps::{self, Caps, CapsKind, Case, Part, Plan},
    },
};

/// Shaping options for one item.
///
/// These are styling options relevant for shaping. They're styling, in that they're not derived
/// from the underlying text. When you [shape the text][`Shaper::shape_text`], you should split the
/// text into [`Item`]s at the points where these options change.
#[derive(Debug)]
pub struct ShapeOptions<'a> {
    /// The font size to shape the item with.
    ///
    /// This is a number of device/physical points, i.e. the logical font size
    /// multiplied by any active scale factor.
    pub font_size: f32,
    /// The logical font size in points (CSS pixels), i.e. ignoring any scale factor.
    ///
    /// Used by size-dependent shaping, such as the AAT `trak` table's tracking.
    pub point_size: f32,
    /// The language to shape the item with.
    pub language: Option<Language>,
    /// The font features to shape the item with.
    ///
    /// If there are font features with duplicate [tags][`FontFeature::tag`], later values override
    /// earlier values.
    pub features: &'a [FontFeature],
    /// The font variations that are constant over an item.
    pub variations: &'a [FontVariation],
    /// Vellium: the small capitals to shape an item with.
    pub caps: Caps,
    /// Vellium: the text of the hyphens in an item, if not what the font has for one.
    pub hyphen: Option<&'a str>,
    /// Vellium: whether lines can wrap at other places in words than soft hyphens.
    pub hyphenates: bool,
}

/// The font instance to shape an item with.
#[derive(Clone, Debug, PartialEq)]
pub struct FontInstance {
    /// The font.
    pub font: FontData,
    /// Font synthesis suggestions.
    // TODO: Synthesis carries more than we need, and ties us to `fontique`. We can likely change
    // this to opaque user data.
    pub synthesis: fontique::Synthesis,
}

impl FontInstance {
    /// Borrow this font instance.
    #[inline]
    pub fn as_ref(&self) -> FontInstanceRef<'_> {
        FontInstanceRef {
            data: &self.font.data,
            index: self.font.index,
            synthesis: &self.synthesis,
        }
    }
}

/// A borrowed [`FontInstance`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontInstanceRef<'a> {
    /// Blob containing the content of the font file.
    pub data: &'a Blob<u8>,
    /// Index of the font in a collection, or 0 for a single font.
    pub index: u32,
    /// Font synthesis suggestions.
    pub synthesis: &'a fontique::Synthesis,
}

impl From<FontInstanceRef<'_>> for FontInstance {
    #[inline]
    fn from(font: FontInstanceRef<'_>) -> Self {
        Self {
            font: FontData {
                data: font.data.clone(),
                index: font.index,
            },
            synthesis: *font.synthesis,
        }
    }
}

/// Reusable scratch to shape text using [`Self::shape_text`].
pub struct Shaper {
    shape_data_cache: LruCache<cache::ShapeDataKey, harfrust::Font>,
    shape_instance_cache: LruCache<cache::ShapeInstanceId, harfrust::Font>,
    shape_plan_cache: LruCache<cache::ShapePlanId, harfrust::ShapePlan>,
    /// The units per em and the metrics of runs.
    metrics_cache: LruCache<cache::MetricsId, (f32, Arc<FontMetrics>)>,
    /// The features for small capitals that fonts have for a script.
    caps_cache: LruCache<cache::CapsKey, Vec<[u8; 4]>>,
    /// What text is shaped into before it is copied without unused capacity.
    scratch: Option<ShapedText>,
    buffer: harfrust::Buffer,
    features: Vec<harfrust::Feature>,
    char_cluster: CharCluster,
}

impl Default for Shaper {
    fn default() -> Self {
        const MAX_ENTRIES: usize = 16;
        Self {
            shape_data_cache: LruCache::new(MAX_ENTRIES),
            shape_instance_cache: LruCache::new(MAX_ENTRIES),
            shape_plan_cache: LruCache::new(MAX_ENTRIES),
            metrics_cache: LruCache::new(MAX_ENTRIES),
            caps_cache: LruCache::new(MAX_ENTRIES),
            scratch: None,
            buffer: harfrust::Buffer::new(),
            features: Vec::new(),
            char_cluster: CharCluster::default(),
        }
    }
}

impl core::fmt::Debug for Shaper {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Shaper").finish_non_exhaustive()
    }
}

impl Shaper {
    /// Shape text into glyphs, overwriting `shaped_text`.
    ///
    /// The `text` passed in must be the same as used for producing `analysis`.
    ///
    /// This uses the items returned by `items`, and further itemizes the text into
    /// individually-shapeable segments of constant bidi level and script. `items` should be used to
    /// split on properties like shaping-relevant style changes (e.g., font size) or properties like
    /// language.
    ///
    /// `char_style_indices` holds per-character style indices; these are copied onto
    /// [`Character`][super::Character`] and [`ShapedCluster`][super::ShapedCluster]. A shaped
    /// cluster's style index is that of its logically first constituent character.
    ///
    /// Characters that don't have a particular script have their script resolved based on
    /// surrounding context (see [`Segment::script`]).
    ///
    /// Each segment is then broken into runs of maximal sequences of character clusters for which
    /// `select_font` returns the same font.
    ///
    /// If `produce_safe_to_concat_flags` is `true`, shaping records which shaped clusters are [safe
    /// to concatenate before](super::ShapedCluster::is_safe_to_concat_before), and
    /// [`ShapedText::has_safe_to_concat_flags`] will be `true`. These flags can be used to perform
    /// bounded reshapes with the result remaining fully correct, but producing them increases
    /// shaping time under some fonts. Note that a font examining a neighboring character clears the
    /// flag, even if the resulting glyph or kerning was unaffected. For fonts like Roboto, that can
    /// result in entire lines needing reshaping. Reshaping from the nearest
    /// [`ShapedCluster::is_safe_to_break_before`](super::ShapedCluster::is_safe_to_break_before)
    /// cluster can be much cheaper, and almost always gives the same result.
    ///
    /// # Panics
    ///
    /// Panics if `items` does not cover the entire source text, or the font returned by
    /// `select_font` is malformed.
    pub fn shape_text<'options>(
        &mut self,
        text: &str,
        analysis: &Analysis,
        // TODO: rename to something like `user_data` (s.t. we don't assume it's a style per se).
        char_style_indices: &[u16],
        items: impl IntoIterator<Item = Item<'options>>,
        select_font: impl FontSelector,
        produce_safe_to_concat_flags: bool,
        shaped_text: &mut ShapedText,
    ) {
        /// The most text to keep room for.
        const MAX_SCRATCH: usize = 4096;

        let small = text.len() <= MAX_SCRATCH;
        let mut scratch = self.scratch.take().filter(|_| small).unwrap_or_default();
        self.shape_into(
            text,
            analysis,
            char_style_indices,
            items,
            select_font,
            produce_safe_to_concat_flags,
            &mut scratch,
        );
        if small {
            *shaped_text = scratch.compact();
            scratch.clear();
            self.scratch = Some(scratch);
        } else {
            scratch.shrink_to_fit();
            *shaped_text = scratch;
        }
    }

    fn shape_into<'options>(
        &mut self,
        text: &str,
        analysis: &Analysis,
        char_style_indices: &[u16],
        items: impl IntoIterator<Item = Item<'options>>,
        mut select_font: impl FontSelector,
        produce_safe_to_concat_flags: bool,
        shaped_text: &mut ShapedText,
    ) {
        shaped_text.clear();
        shaped_text.has_safe_to_concat_flags = produce_safe_to_concat_flags;
        shaped_text.reserve(text.len());

        let char_count = analysis.char_info().len();
        debug_assert_eq!(
            char_style_indices.len(),
            char_count,
            "The number of character style indices must be equal to the character count"
        );

        let mut previous_item_end = 0;
        let mut itemizer = analysis.itemize(text);

        for item in items {
            assert!(
                item.char_end > previous_item_end,
                "item ends must be strictly increasing"
            );
            assert!(
                item.char_end as usize <= char_count,
                "items must not span past the text"
            );

            let mut is_item_start = true;
            loop {
                let segment = itemizer
                    .next(
                        #[inline(always)]
                        |text_range| text_range.char_range.end == item.char_end as usize,
                    )
                    .expect("A segment must be yielded, given items tile the full text exactly");

                if shape_segment(
                    self,
                    text,
                    &segment,
                    is_item_start,
                    &item.options,
                    &mut select_font,
                    analysis.char_info(),
                    char_style_indices,
                    shaped_text,
                )
                .is_err()
                {
                    // Abort on error. This happens iff `FontSelector::select_font` failed to return a
                    // font. By aborting we ensure `ShapedText` covers the source text contiguously (as
                    // we need a font to construct `ShapedRun`).
                    return;
                };

                debug_assert!(
                    segment.range.char_range.end <= item.char_end as usize,
                    "Segments must not span past the item."
                );
                if segment.range.char_range.end == item.char_end as usize {
                    break;
                }
                is_item_start = false;
            }

            previous_item_end = item.char_end;
        }

        assert_eq!(
            previous_item_end as usize, char_count,
            "`items` does not cover the entire source text"
        );
        debug_assert_eq!(
            shaped_text.characters().len(),
            char_count,
            "All characters must have been processed"
        );
    }
}

/// Shape one segment.
///
/// `is_item_start` is `true` iff the segment is the first of its [`Item`].
///
/// Returns `Err(())` if shaping should be aborted, which happens iff [`FontSelector::select_font`]
/// returned `None`.
fn shape_segment(
    scx: &mut Shaper,
    text: &str,
    segment: &Segment,
    is_item_start: bool,
    options: &ShapeOptions<'_>,
    select_font: &mut impl FontSelector,
    char_info: &[CharInfo],
    char_style_indices: &[u16],
    shaped_text: &mut ShapedText,
) -> Result<(), ()> {
    select_font.begin_segment(segment, options);

    let text_range = &segment.range.byte_range;
    let char_range = &segment.range.char_range;

    let segment_text = &text[text_range.clone()];

    // Only process current segment
    let segment_char_info = &char_info[char_range.start..char_range.end];
    let segment_char_style_indices = &char_style_indices[char_range.start..char_range.end];

    if segment_text.is_empty() {
        return Ok(()); // No clusters
    }

    let mut char_cluster = core::mem::take(&mut scx.char_cluster);

    // Shaping inputs that are constant over the segment.
    let direction = if segment.bidi_level.is_rtl() {
        harfrust::Direction::RightToLeft
    } else {
        harfrust::Direction::LeftToRight
    };
    let hb_script = script_to_harfrust(segment.script);
    let language = options
        .language
        .as_ref()
        .and_then(|lang| lang.as_str().parse::<harfrust::Language>().ok());
    scx.features.clear();
    scx.features.extend(options.features.iter().map(|feature| {
        harfrust::Feature::new(
            harfrust::Tag::new(&feature.tag.to_bytes()),
            feature.value as u32,
            ..,
        )
    }));

    // Shape a part of a run with a single font and size, appending it to `shaped_text`.
    let mut shape_part = |scx: &mut Shaper,
                          font: &FontInstance,
                          range: TextRange,
                          options: &ShapeOptions<'_>,
                          case: Case| {
        // Create harfrust font instance
        let base_font = scx.shape_data_cache.entry(
            cache::ShapeDataKey::new(font.font.data.id(), font.font.index),
            || {
                let (data, _) = font.font.data.clone().into_raw_parts();
                // TODO: How do we want to handle errors like this?
                harfrust::Font::new(data, font.font.index).unwrap()
            },
        );
        let instance = scx.shape_instance_cache.entry(
            cache::ShapeInstanceKey::new(
                font.font.data.id(),
                font.font.index,
                &font.synthesis,
                Some(options.variations),
            ),
            || {
                base_font
                    .instance_builder()
                    .variations(match installed_face(font.font.data.id()).as_deref() {
                        Some(InstalledFace {
                            settings: Some(settings),
                            ..
                        }) => settings
                            .iter()
                            .map(|&(tag, value)| harfrust::font::Variation {
                                tag: harfrust::Tag::new(&tag),
                                value,
                            })
                            .collect(),
                        _ => variations_iter(&font.synthesis, options.variations)
                            .collect::<Vec<_>>(),
                    })
                    .build()
            },
        );

        let shaper_plan = scx.shape_plan_cache.entry(
            cache::ShapePlanKey::new(
                font.font.data.id(),
                font.font.index,
                direction,
                hb_script,
                language.clone(),
                &scx.features,
                instance.normalized_coords(),
            ),
            || {
                harfrust::ShapePlan::new(
                    instance,
                    direction,
                    Some(hb_script),
                    language.as_ref(),
                    &scx.features,
                )
            },
        );

        // Prepare harfrust buffer
        let buffer = &mut scx.buffer;
        buffer.clear();
        buffer.set_cluster_level(harfrust::ClusterLevel::MonotoneCharacters);
        buffer.set_flags(if shaped_text.has_safe_to_concat_flags {
            harfrust::BufferFlags::PRODUCE_UNSAFE_TO_CONCAT
        } else {
            harfrust::BufferFlags::empty()
        });

        // Use the entire run text including newlines.
        let run_text = &text[range.byte_range.clone()];
        buffer.reserve(run_text.len());
        #[expect(clippy::cast_possible_truncation, reason = "Deferred")]
        for (i, ch) in run_text.chars().enumerate() {
            // Ensure that each cluster's index matches the index into `infos`. This is required
            // for efficient cluster lookup within `data.rs`.
            //
            // In other words, instead of using `buffer.push_str`, which iterates `run_text`
            // with `char_indices`, push each char individually via `.chars` with a cluster index
            // that matches its `infos` counterpart. This allows us to lookup `infos` via cluster
            // index in `data.rs`.
            //
            // A tab takes the glyph of a space, as fonts have none for it.
            let ch = if ch == '\t' { ' ' } else { ch };
            match case {
                Case::Same => buffer.push(ch.into(), i as u32),
                Case::Upper => ch
                    .to_uppercase()
                    .for_each(|ch| buffer.push(ch.into(), i as u32)),
                Case::Lower => ch
                    .to_lowercase()
                    .for_each(|ch| buffer.push(ch.into(), i as u32)),
            }
        }

        buffer.set_pre_context(&text[..range.byte_range.start]);
        buffer.set_post_context(&text[range.byte_range.end..]);
        buffer.set_direction(direction);
        buffer.set_script(Some(hb_script));
        buffer.set_language(language.clone());

        harfrust::shape(
            &harfrust::ShaperFont::new(instance),
            buffer,
            HarfShapeOptions::new()
                .plan(Some(shaper_plan))
                .features(&scx.features)
                .point_size(Some(options.point_size)),
        )
        .expect("buffer direction and script match the shape plan");

        let metrics = scx.metrics_cache.entry(
            cache::MetricsKey::new(
                cache::ShapeDataKey::new(font.font.data.id(), font.font.index),
                options.font_size,
                instance.normalized_coords(),
            ),
            || {
                let coords = instance.normalized_coords();
                let (units, metrics) = FontMetrics::of_run(font, options.font_size, coords);
                (units, Arc::new(metrics))
            },
        );
        shaped_text.push_run(
            text,
            range,
            segment,
            is_item_start,
            options,
            char_info,
            char_style_indices,
            font,
            buffer,
            instance.normalized_coords(),
            metrics.clone(),
        );
    };

    // Shape a run of the segment with a single font.
    let mut shape_run = |scx: &mut Shaper, font: &FontInstance, range: TextRange| {
        if options.caps.kind == CapsKind::Normal
            || char_info[range.char_range.start].is_inline_object()
        {
            return shape_part(scx, font, range, options, Case::Same);
        }
        let script = segment.script.to_bytes();
        let key = cache::ShapeDataKey::new(font.font.data.id(), font.font.index);
        let has = scx.caps_cache.entry(cache::CapsKey::new(key, script), || {
            caps::features_of(font.font.data.as_ref(), font.font.index, script)
        });
        let plan = options.caps.plan(|tag| has.contains(tag));
        let small = ShapeOptions {
            font_size: caps::size(options.font_size),
            point_size: caps::size(options.point_size),
            ..*options
        };
        let mut shape = |range: TextRange, part: Part| {
            // Features that the item asks for by name come later and win.
            let count = part.features.len();
            let own = part.features.iter();
            let own = own.map(|tag| harfrust::Feature::new(harfrust::Tag::new(tag), 1, ..));
            scx.features.splice(..0, own);
            let options = if part.small { &small } else { options };
            shape_part(scx, font, range, options, part.case);
            scx.features.drain(..count);
        };
        let (lower_part, upper_part) = match plan {
            Plan::Whole(part) => return shape(range, part),
            Plan::Split { lower, upper } => (lower, upper),
        };
        // Letters with a capital are apart from the rest, and marks stay with their letter.
        let mut start = (range.byte_range.start, range.char_range.start);
        let mut lower = None;
        let mut part = |end: (usize, usize), lower: bool| {
            let range = TextRange {
                byte_range: start.0..end.0,
                char_range: start.1..end.1,
            };
            start = end;
            shape(range, if lower { lower_part } else { upper_part });
        };
        let chars = text[range.byte_range.clone()].char_indices();
        for ((byte, ch), char) in chars.zip(range.char_range.clone()) {
            let changes = caps::has_capital(ch);
            let differs = lower.is_some_and(|lower| lower != changes);
            if differs && char_info[char].is_grapheme_start() {
                part((range.byte_range.start + byte, char), !changes);
                lower = Some(changes);
            } else if lower.is_none() {
                lower = Some(changes);
            }
        }
        part(
            (range.byte_range.end, range.char_range.end),
            lower.unwrap_or(false),
        );
    };

    // This is the run being accumulated, i.e., consecutive graphemes for which `select_font`
    // returns the same font, or a single inline object.
    let mut run: Option<(FontInstance, TextRange)> = None;
    let mut run_is_inline_object = false;
    // The ASCII characters for which `select_font` returned the font of `run`, for characters of
    // this style.
    let mut selected = (0_u16, 0_u128);

    // The segment's characters with their analysis data and style indices.
    let mut chars = segment_text
        .chars()
        .zip(segment_char_info)
        .zip(segment_char_style_indices)
        .map(|((ch, &info), &style_index)| (ch, info, style_index));

    // The lengths of the segment's graphemes in characters.
    let grapheme_lengths = segment_char_info
        .chunk_by(|_, info| !info.is_grapheme_start())
        .map(<[_]>::len);

    // The end of the previous grapheme.
    let mut byte_end = text_range.start;
    let mut char_end = char_range.start;

    for grapheme_length in grapheme_lengths {
        let (byte_start, char_start) = (byte_end, char_end);
        let style_index = segment_char_style_indices[char_start - char_range.start];
        let ascii = Some(text.as_bytes()[byte_start])
            .filter(|byte| grapheme_length == 1 && byte.is_ascii())
            .map(|byte| 1_u128 << byte);
        if selected.0 == style_index
            && ascii.is_some_and(|ascii| selected.1 & ascii != 0)
            && let Some((_, run_range)) = &mut run
        {
            _ = chars.next();
            (byte_end, char_end) = (byte_start + 1, char_start + 1);
            run_range.byte_range.end = byte_end;
            run_range.char_range.end = char_end;
            continue;
        }
        char_cluster.fill(chars.by_ref().take(grapheme_length), &mut byte_end);
        char_end += grapheme_length;
        let grapheme = TextRange {
            byte_range: byte_start..byte_end,
            char_range: char_start..char_end,
        };

        // An object is shaped as a run of its own, to ensure it becomes its own shaped cluster. It
        // doesn't need a font of its own, so it takes the current run's.
        let is_inline_object = char_info[char_start].is_inline_object();
        if is_inline_object && let Some((run_font, run_range)) = run.take() {
            shape_run(scx, &run_font, run_range);
            run = Some((run_font, grapheme));
            run_is_inline_object = true;
            selected = (0, 0);
            continue;
        }

        let font = select_font
            .select_font(segment, options, &mut char_cluster)
            .ok_or(())?;

        if let Some((run_font, run_range)) = &mut run
            && run_font.as_ref() == font
            && !run_is_inline_object
        {
            run_range.byte_range.end = byte_end;
            run_range.char_range.end = char_end;
            if selected.0 != style_index {
                selected = (style_index, 0);
            }
        } else {
            selected = (style_index, 0);
            if let Some((run_font, run_range)) = run.take() {
                // The font changed: shape the previous run.
                shape_run(scx, &run_font, run_range);
            }
            run = Some((font.into(), grapheme));
            run_is_inline_object = is_inline_object;
        }
        if !is_inline_object {
            selected.1 |= ascii.unwrap_or(0);
        }
    }
    if let Some((run_font, run_range)) = run {
        shape_run(scx, &run_font, run_range);
    }
    scx.char_cluster = char_cluster;

    Ok(())
}

#[inline]
fn variations_iter<'a>(
    synthesis: &'a fontique::Synthesis,
    item: &'a [FontVariation],
) -> impl Iterator<Item = harfrust::font::Variation> + 'a {
    synthesis
        .variation_settings()
        .iter()
        .map(|(tag, value)| harfrust::font::Variation {
            tag: *tag,
            value: *value,
        })
        .chain(item.iter().map(|variation| harfrust::font::Variation {
            tag: harfrust::Tag::new(&variation.tag.to_bytes()),
            value: variation.value,
        }))
}

pub(crate) fn script_to_harfrust(script: fontique::Script) -> harfrust::Script {
    harfrust::Script::from_iso15924_tag(harfrust::Tag::new(&script.to_bytes()))
        .unwrap_or(harfrust::Script::UNKNOWN)
}

/// Implements font selection for shaping.
pub trait FontSelector {
    /// Called when a new segment starts.
    ///
    /// This can be useful to inspect, e.g., the segment's script.
    fn begin_segment(&mut self, segment: &Segment, options: &ShapeOptions<'_>) {
        let _ = (segment, options);
    }

    /// Called for the character clusters within the current segment.
    ///
    /// The font for an ASCII character is taken again for the same character after it, while the
    /// style and the font stay the same.
    ///
    /// A character cluster will usually be a grapheme, though if text direction or script changes
    /// mid-grapheme, it will be split over segments.
    ///
    /// Shaping is aborted if this returns `None`; [`ShapedText`] then contains a partial result.
    fn select_font(
        &mut self,
        segment: &Segment,
        options: &ShapeOptions<'_>,
        cluster: &mut CharCluster,
    ) -> Option<FontInstanceRef<'_>>;
}
