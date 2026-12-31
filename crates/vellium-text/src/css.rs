// SPDX-License-Identifier: MIT
//! Conversion functions from Stylo types to Parley types
use std::{borrow::Cow, sync::Arc};
use vellium_types::NodeId;

use style::values::computed::Length;

use crate::{HyphenLanguage, Hyphenation, TextBrush};

// Module of type aliases so we can refer to stylo types with nicer names
pub(crate) mod stylo {
    pub(crate) use style::computed_values::direction::T as Direction;
    pub(crate) use style::computed_values::font_variant_caps::T as FontVariantCaps;
    pub(crate) use style::computed_values::font_variant_position::T as FontVariantPosition;
    pub(crate) use style::computed_values::text_wrap_mode::T as TextWrapMode;
    pub(crate) use style::computed_values::text_wrap_style::T as TextWrapStyle;
    pub(crate) use style::computed_values::unicode_bidi::T as UnicodeBidi;
    pub(crate) use style::computed_values::white_space_collapse::T as WhiteSpaceCollapse;
    pub(crate) use style::properties::ComputedValues;
    pub(crate) use style::properties::style_structs::Font;
    pub(crate) use style::values::computed::AlignmentBaseline;
    pub(crate) use style::values::computed::BaselineShift;
    pub(crate) use style::values::computed::FontKerning;
    pub(crate) use style::values::computed::HyphenateCharacter;
    pub(crate) use style::values::computed::Hyphens;
    pub(crate) use style::values::computed::LineBreak;
    pub(crate) use style::values::computed::OverflowWrap;
    pub(crate) use style::values::computed::TextJustify;
    pub(crate) use style::values::computed::TextTransform;
    pub(crate) use style::values::computed::WordBreak;
    pub(crate) use style::values::computed::font::FontFamilyList;
    pub(crate) use style::values::computed::font::FontFeatureSettings;
    pub(crate) use style::values::computed::font::FontOpticalSizing;
    pub(crate) use style::values::computed::font::FontStyle;
    pub(crate) use style::values::computed::font::FontSynthesis;
    pub(crate) use style::values::computed::font::FontVariantEastAsian;
    pub(crate) use style::values::computed::font::FontVariantLigatures;
    pub(crate) use style::values::computed::font::FontVariantNumeric;
    pub(crate) use style::values::computed::font::FontWeight;
    pub(crate) use style::values::computed::font::FontWidth;
    pub(crate) use style::values::computed::font::GenericFontFamily;
    pub(crate) use style::values::computed::font::LineHeight;
    pub(crate) use style::values::computed::font::SingleFontFamily;
    pub(crate) use style::values::generics::NumberOrAuto;
    pub(crate) use style::values::generics::box_::BaselineShiftKeyword;
    pub(crate) use style::values::generics::length::LengthOrNumber;
    pub(crate) use style::values::specified::TextAlignKeyword;
    pub(crate) use style::values::specified::TextAlignLast;
}

pub(crate) mod parley {
    pub(crate) use parley::BaseDirection;
    pub(crate) use parley::FontFeature;
    pub(crate) use parley::FontVariation;
    pub(crate) use parley::layout::Alignment;
    pub(crate) use parley::setting::*;
    pub(crate) use parley::style::*;
}

fn generic_font_family(input: stylo::GenericFontFamily) -> parley::GenericFamily {
    match input {
        stylo::GenericFontFamily::None => parley::GenericFamily::SansSerif,
        stylo::GenericFontFamily::Serif => parley::GenericFamily::Serif,
        stylo::GenericFontFamily::SansSerif => parley::GenericFamily::SansSerif,
        stylo::GenericFontFamily::Monospace => parley::GenericFamily::Monospace,
        stylo::GenericFontFamily::Cursive => parley::GenericFamily::Cursive,
        stylo::GenericFontFamily::Fantasy => parley::GenericFamily::Fantasy,
        stylo::GenericFontFamily::SystemUi => parley::GenericFamily::SystemUi,
    }
}

/// The family to end a `font-family` list with, if any. When none of the listed
/// families is available, browsers use their default font rather than the
/// system fallback for the script (CSS 2.1 § 15.5, step 4). Blitz's default font
/// is the initial value, `serif`. A list that names a generic family always
/// finds a font, so it needs none.
fn fallback_font_family(families: &stylo::FontFamilyList) -> Option<parley::GenericFamily> {
    let names_generic = families
        .iter()
        .any(|family| matches!(family, stylo::SingleFontFamily::Generic(_)));
    (!names_generic).then_some(parley::GenericFamily::Serif)
}

fn font_weight(input: stylo::FontWeight) -> parley::FontWeight {
    parley::FontWeight::new(input.value())
}

fn font_width(input: stylo::FontWidth) -> parley::FontWidth {
    parley::FontWidth::from_percentage(input.0.to_float())
}

pub(crate) fn font_style(input: stylo::FontStyle) -> parley::FontStyle {
    match input {
        stylo::FontStyle::NORMAL => parley::FontStyle::Normal,
        stylo::FontStyle::ITALIC => parley::FontStyle::Italic,
        val => parley::FontStyle::Oblique(Some(val.oblique_degrees())),
    }
}

/// Converts `font-variation-settings`, adding an `opsz` axis value equal to the font size in CSS
/// pixels when `font-optical-sizing` is `auto` (as browsers do), unless `opsz` is set explicitly.
pub(crate) fn font_variations(
    font_styles: &stylo::Font,
    font_size: f32,
) -> Vec<parley::FontVariation> {
    const OPSZ: parley::Tag = parley::Tag::new(b"opsz");
    let settings = &font_styles.font_variation_settings.0;
    let auto_opsz = font_styles.font_optical_sizing == stylo::FontOpticalSizing::Auto
        && !settings.iter().any(|v| v.tag.0.to_be_bytes() == *b"opsz");
    let mut variations = Vec::with_capacity(settings.len() + usize::from(auto_opsz));
    if auto_opsz {
        variations.push(parley::FontVariation {
            tag: OPSZ,
            value: font_size,
        });
    }
    variations.extend(settings.iter().map(|v| parley::FontVariation {
        tag: parley::Tag::from_bytes(v.tag.0.to_be_bytes()),
        value: v.value,
    }));
    variations
}

#[inline]
fn feature(tag: &[u8; 4], value: u16) -> parley::FontFeature {
    parley::FontFeature {
        tag: parley::Tag::from_bytes(*tag),
        value,
    }
}

/// Convert the `font-feature-settings` property (low-level OpenType feature control)
/// into a list of Parley font features.
fn font_feature_settings(input: &stylo::FontFeatureSettings, out: &mut Vec<parley::FontFeature>) {
    out.extend(input.0.iter().map(|v| parley::FontFeature {
        tag: parley::Tag::from_bytes(v.tag.0.to_be_bytes()),
        value: v.value as u16,
    }));
}

/// Map the `font-variant-ligatures` property to OpenType features.
fn font_variant_ligatures(input: stylo::FontVariantLigatures, out: &mut Vec<parley::FontFeature>) {
    use stylo::FontVariantLigatures as L;

    // `none` disables all optional ligature and contextual features.
    if input.contains(L::NONE) {
        out.push(feature(b"liga", 0));
        out.push(feature(b"clig", 0));
        out.push(feature(b"dlig", 0));
        out.push(feature(b"hlig", 0));
        out.push(feature(b"calt", 0));
        return;
    }

    if input.contains(L::COMMON_LIGATURES) {
        out.push(feature(b"liga", 1));
        out.push(feature(b"clig", 1));
    } else if input.contains(L::NO_COMMON_LIGATURES) {
        out.push(feature(b"liga", 0));
        out.push(feature(b"clig", 0));
    }
    if input.contains(L::DISCRETIONARY_LIGATURES) {
        out.push(feature(b"dlig", 1));
    } else if input.contains(L::NO_DISCRETIONARY_LIGATURES) {
        out.push(feature(b"dlig", 0));
    }
    if input.contains(L::HISTORICAL_LIGATURES) {
        out.push(feature(b"hlig", 1));
    } else if input.contains(L::NO_HISTORICAL_LIGATURES) {
        out.push(feature(b"hlig", 0));
    }
    if input.contains(L::CONTEXTUAL) {
        out.push(feature(b"calt", 1));
    } else if input.contains(L::NO_CONTEXTUAL) {
        out.push(feature(b"calt", 0));
    }
}

/// The small capitals that `font-variant-caps` asks for.
fn caps(font: &stylo::Font) -> parley::Caps {
    use parley::CapsKind;
    parley::Caps {
        kind: match font.font_variant_caps {
            stylo::FontVariantCaps::Normal | stylo::FontVariantCaps::TitlingCaps => {
                CapsKind::Normal
            }
            stylo::FontVariantCaps::SmallCaps => CapsKind::Small,
            stylo::FontVariantCaps::AllSmallCaps => CapsKind::AllSmall,
            stylo::FontVariantCaps::PetiteCaps => CapsKind::Petite,
            stylo::FontVariantCaps::AllPetiteCaps => CapsKind::AllPetite,
            stylo::FontVariantCaps::Unicase => CapsKind::Unicase,
        },
        synthesize: font.font_synthesis_small_caps == stylo::FontSynthesis::Auto,
    }
}

/// Map the `font-variant-position` property to OpenType features.
fn font_variant_position(input: stylo::FontVariantPosition, out: &mut Vec<parley::FontFeature>) {
    match input {
        stylo::FontVariantPosition::Normal => {}
        stylo::FontVariantPosition::Sub => out.push(feature(b"subs", 1)),
        stylo::FontVariantPosition::Super => out.push(feature(b"sups", 1)),
    }
}

/// Map the `font-variant-numeric` property to OpenType features.
fn font_variant_numeric(input: stylo::FontVariantNumeric, out: &mut Vec<parley::FontFeature>) {
    use stylo::FontVariantNumeric as N;

    if input.contains(N::LINING_NUMS) {
        out.push(feature(b"lnum", 1));
    }
    if input.contains(N::OLDSTYLE_NUMS) {
        out.push(feature(b"onum", 1));
    }
    if input.contains(N::PROPORTIONAL_NUMS) {
        out.push(feature(b"pnum", 1));
    }
    if input.contains(N::TABULAR_NUMS) {
        out.push(feature(b"tnum", 1));
    }
    if input.contains(N::DIAGONAL_FRACTIONS) {
        out.push(feature(b"frac", 1));
    }
    if input.contains(N::STACKED_FRACTIONS) {
        out.push(feature(b"afrc", 1));
    }
    if input.contains(N::ORDINAL) {
        out.push(feature(b"ordn", 1));
    }
    if input.contains(N::SLASHED_ZERO) {
        out.push(feature(b"zero", 1));
    }
}

/// Map the `font-variant-east-asian` property to OpenType features.
fn font_variant_east_asian(input: stylo::FontVariantEastAsian, out: &mut Vec<parley::FontFeature>) {
    use stylo::FontVariantEastAsian as E;

    if input.contains(E::JIS78) {
        out.push(feature(b"jp78", 1));
    }
    if input.contains(E::JIS83) {
        out.push(feature(b"jp83", 1));
    }
    if input.contains(E::JIS90) {
        out.push(feature(b"jp90", 1));
    }
    if input.contains(E::JIS04) {
        out.push(feature(b"jp04", 1));
    }
    if input.contains(E::SIMPLIFIED) {
        out.push(feature(b"smpl", 1));
    }
    if input.contains(E::TRADITIONAL) {
        out.push(feature(b"trad", 1));
    }
    if input.contains(E::FULL_WIDTH) {
        out.push(feature(b"fwid", 1));
    }
    if input.contains(E::PROPORTIONAL_WIDTH) {
        out.push(feature(b"pwid", 1));
    }
    if input.contains(E::RUBY) {
        out.push(feature(b"ruby", 1));
    }
}

/// Build the full list of OpenType font features for a computed font style.
///
/// Per the CSS Fonts feature precedence rules
/// (<https://drafts.csswg.org/css-fonts/#feature-precedence>), features implied by the
/// high-level `font-variant-*` properties are applied first, and the low-level
/// `font-feature-settings` property is applied last so that it takes precedence.
///
fn font_features(font_styles: &stylo::Font) -> Vec<parley::FontFeature> {
    let mut features = Vec::new();

    self::font_variant_ligatures(font_styles.font_variant_ligatures, &mut features);
    if font_styles.font_variant_caps == stylo::FontVariantCaps::TitlingCaps {
        features.push(feature(b"titl", 1));
    }
    self::font_variant_numeric(font_styles.font_variant_numeric, &mut features);
    self::font_variant_east_asian(font_styles.font_variant_east_asian, &mut features);
    self::font_variant_position(font_styles.font_variant_position, &mut features);

    if font_styles.font_kerning == stylo::FontKerning::None {
        features.push(feature(b"kern", 0));
    }
    self::font_feature_settings(&font_styles.font_feature_settings, &mut features);

    // Of features with the same tag, the last wins.
    features.reverse();
    features.sort_by_key(|feature| feature.tag);
    features.dedup_by_key(|feature| feature.tag);

    features
}

pub fn base_direction(
    direction: stylo::Direction,
    unicode_bidi: stylo::UnicodeBidi,
) -> parley::BaseDirection {
    if unicode_bidi == stylo::UnicodeBidi::Plaintext {
        return parley::BaseDirection::Auto;
    }
    match direction {
        stylo::Direction::Ltr => parley::BaseDirection::Ltr,
        stylo::Direction::Rtl => parley::BaseDirection::Rtl,
    }
}

/// Where a justified line gets wider.
pub fn text_justify(style: &stylo::ComputedValues) -> parley::TextJustify {
    match style.get_inherited_text().text_justify {
        stylo::TextJustify::Auto => parley::TextJustify::Auto,
        stylo::TextJustify::None => parley::TextJustify::None,
        stylo::TextJustify::InterWord => parley::TextJustify::InterWord,
        stylo::TextJustify::InterCharacter => parley::TextJustify::InterCharacter,
    }
}

pub fn text_align(input: stylo::TextAlignKeyword) -> parley::Alignment {
    match input {
        stylo::TextAlignKeyword::Start => parley::Alignment::Start,
        stylo::TextAlignKeyword::Left => parley::Alignment::Left,
        stylo::TextAlignKeyword::Right => parley::Alignment::Right,
        stylo::TextAlignKeyword::Center => parley::Alignment::Center,
        stylo::TextAlignKeyword::Justify => parley::Alignment::Justify,
        stylo::TextAlignKeyword::End => parley::Alignment::End,
        stylo::TextAlignKeyword::MozCenter => parley::Alignment::Center,
        stylo::TextAlignKeyword::MozLeft => parley::Alignment::Left,
        stylo::TextAlignKeyword::MozRight => parley::Alignment::Right,
    }
}

/// Returns `None` for `text-align-last: auto`
pub fn text_align_last(input: stylo::TextAlignLast) -> Option<parley::Alignment> {
    match input {
        stylo::TextAlignLast::Auto => None,
        stylo::TextAlignLast::Start => Some(parley::Alignment::Start),
        stylo::TextAlignLast::End => Some(parley::Alignment::End),
        stylo::TextAlignLast::Left => Some(parley::Alignment::Left),
        stylo::TextAlignLast::Right => Some(parley::Alignment::Right),
        stylo::TextAlignLast::Center => Some(parley::Alignment::Center),
        stylo::TextAlignLast::Justify => Some(parley::Alignment::Justify),
    }
}

fn text_wrap_mode(input: stylo::TextWrapMode) -> parley::TextWrapMode {
    match input {
        stylo::TextWrapMode::Wrap => parley::TextWrapMode::Wrap,
        stylo::TextWrapMode::Nowrap => parley::TextWrapMode::NoWrap,
    }
}

pub fn wrap_style(style: &stylo::ComputedValues) -> crate::WrapStyle {
    match style.get_inherited_text().text_wrap_style {
        // Lines that an edit does not reach stay as they are with `auto` too.
        stylo::TextWrapStyle::Auto | stylo::TextWrapStyle::Stable => crate::WrapStyle::Fill,
        stylo::TextWrapStyle::Balance => crate::WrapStyle::Balance,
        stylo::TextWrapStyle::Pretty => crate::WrapStyle::Pretty,
    }
}

pub fn white_space_collapse(input: stylo::WhiteSpaceCollapse) -> parley::WhiteSpaceCollapse {
    match input {
        stylo::WhiteSpaceCollapse::Collapse => parley::WhiteSpaceCollapse::Collapse,
        stylo::WhiteSpaceCollapse::Preserve => parley::WhiteSpaceCollapse::Preserve,

        stylo::WhiteSpaceCollapse::PreserveBreaks => parley::WhiteSpaceCollapse::PreserveBreaks,
        stylo::WhiteSpaceCollapse::BreakSpaces => parley::WhiteSpaceCollapse::BreakSpaces,
        // Parley has no mode that preserves spaces but converts segment breaks to spaces
        stylo::WhiteSpaceCollapse::PreserveSpaces => parley::WhiteSpaceCollapse::Preserve,
    }
}

/// Map the css-inline-3 `alignment-baseline` and `baseline-shift` longhands (which Stylo
/// stores in place of the `vertical-align` shorthand) to Parley's `VerticalAlign`.
///
/// Percentages are resolved against the element's own `line-height`.
pub fn vertical_align(style: &stylo::ComputedValues) -> parley::VerticalAlign {
    let box_styles = style.get_box();
    let alignment = match box_styles.slow_clone_alignment_baseline() {
        stylo::AlignmentBaseline::Baseline => parley::AlignmentBaseline::Baseline,
        stylo::AlignmentBaseline::TextTop => parley::AlignmentBaseline::TextTop,
        stylo::AlignmentBaseline::TextBottom => parley::AlignmentBaseline::TextBottom,
        stylo::AlignmentBaseline::Middle => parley::AlignmentBaseline::Middle,
    };
    let shift = match box_styles.get_baseline_shift() {
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Sub) => {
            parley::BaselineShift::Sub
        }
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Super) => {
            parley::BaselineShift::Super
        }
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Top) => {
            parley::BaselineShift::Top
        }
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Bottom) => {
            parley::BaselineShift::Bottom
        }
        // TODO: `center` (align the aligned subtree's centre with the line box's centre) is not
        // representable in Parley yet. Approximate it with `middle`.
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Center) => {
            return parley::VerticalAlign::MIDDLE;
        }
        stylo::BaselineShift::Length(lp) => {
            let shift = if lp.has_percentage() {
                let font_styles = style.get_font();
                let font_size = font_styles.font_size.used_size.0.px();
                let line_height = match font_styles.line_height {
                    // TODO: `normal` resolves against the first available font's metrics, which
                    // aren't available here; 1.2 is the usual approximation.
                    stylo::LineHeight::Normal => font_size * 1.2,
                    stylo::LineHeight::Number(num) => font_size * num.0,
                    stylo::LineHeight::Length(value) => value.0.px(),
                };
                lp.resolve(Length::new(line_height)).px()
            } else {
                lp.resolve(Length::new(0.0)).px()
            };
            parley::BaselineShift::Length(shift)
        }
    };
    parley::VerticalAlign::new(alignment, shift)
}

/// The part of a line with a normal height that `vertical-align` raises by.
/// Only the font knows how high that line is.
pub fn raised_by_normal_line(style: &stylo::ComputedValues) -> Option<f32> {
    let stylo::BaselineShift::Length(length) = style.get_box().get_baseline_shift() else {
        return None;
    };
    let is_normal = matches!(style.get_font().line_height, stylo::LineHeight::Normal);
    length
        .to_percentage()
        .filter(|_| is_normal)
        .map(|part| part.0)
}

/// The `font-family` list as Parley families, ending with the default font
/// when the list names no generic family.
pub(crate) fn font_families(font: &stylo::Font) -> Vec<parley::FontFamilyName<'static>> {
    let mut families: Vec<_> = font
        .font_family
        .families
        .list
        .iter()
        .map(|family| match family {
            stylo::SingleFontFamily::FamilyName(name) => {
                'ret: {
                    let name = name.name.as_str();

                    // Legacy web compatibility
                    #[cfg(target_vendor = "apple")]
                    if name == "-apple-system" {
                        break 'ret parley::FontFamilyName::Generic(
                            parley::GenericFamily::SystemUi,
                        );
                    }
                    #[cfg(target_os = "macos")]
                    if name == "BlinkMacSystemFont" {
                        break 'ret parley::FontFamilyName::Generic(
                            parley::GenericFamily::SystemUi,
                        );
                    }

                    break 'ret parley::FontFamilyName::Named(Cow::Owned(name.to_string()));
                }
            }
            stylo::SingleFontFamily::Generic(generic) => {
                parley::FontFamilyName::Generic(self::generic_font_family(*generic))
            }
        })
        .collect();
    families.extend(
        self::fallback_font_family(&font.font_family.families).map(parley::FontFamilyName::Generic),
    );
    families
}

/// The word spacing and the letter spacing.
pub fn spacing(style: &stylo::ComputedValues) -> [f32; 2] {
    let font_size = Length::new(style.get_font().font_size.used_size.0.px());
    let text = style.get_inherited_text();
    [
        text.word_spacing.resolve(font_size).px(),
        text.letter_spacing.0.resolve(font_size).px(),
    ]
}

/// How lines hyphenate the words of a text, unless only at soft hyphens.
pub fn hyphenation(style: &stylo::ComputedValues) -> Option<Hyphenation> {
    let text = style.get_inherited_text();
    if text.hyphens != stylo::Hyphens::Auto {
        return None;
    }
    let language = HyphenLanguage::of(&style.get_font()._x_lang.0)?;
    let limits = &text.hyphenate_limit_chars;
    let limits = [
        &limits.total_word_length,
        &limits.pre_hyphen_length,
        &limits.post_hyphen_length,
    ];
    Some(Hyphenation::new(
        language,
        limits.map(|limit| match limit {
            stylo::NumberOrAuto::Auto => None,
            stylo::NumberOrAuto::Number(count) => Some(u16::try_from(*count).unwrap_or(u16::MAX)),
        }),
    ))
}

/// The size that text is shaped at. On Linux Chromium cuts it off to whole
/// 64ths of a pixel, the unit of FreeType, which adds up over a line.
fn shaped_size(font_size: f32) -> f32 {
    if cfg!(target_os = "linux") {
        (font_size * 64.0 + 0.001).floor() / 64.0
    } else {
        font_size
    }
}

pub fn style(
    span_id: NodeId,
    style: &stylo::ComputedValues,
) -> parley::TextStyle<'static, 'static, TextBrush> {
    let font_styles = style.get_font();
    let itext_styles = style.get_inherited_text();

    // Convert font size and line height
    let font_size = font_styles.font_size.used_size.0.px();
    let line_height = match font_styles.line_height {
        stylo::LineHeight::Normal => parley::LineHeight::NORMAL,
        // Chromium's lines are whole 64ths of a pixel high. It cuts off what a number
        // gives and rounds a length, which adds up over a long text.
        stylo::LineHeight::Number(num) => {
            parley::LineHeight::Absolute((font_size * num.0 * 64.0 + 0.001).floor() / 64.0)
        }
        stylo::LineHeight::Length(value) => {
            parley::LineHeight::Absolute((value.0.px() * 64.0).round() / 64.0)
        }
    };
    let vertical_align = self::vertical_align(style);

    let [word_spacing, letter_spacing] = self::spacing(style);
    let tab_size = match itext_styles.tab_size {
        stylo::LengthOrNumber::Number(count) => parley::TabSize::Spaces(count.0),
        stylo::LengthOrNumber::Length(length) => parley::TabSize::Length(length.0.px()),
    };

    // Convert Bold/Italic
    let font_weight = self::font_weight(font_styles.font_weight);
    let font_style = self::font_style(font_styles.font_style);
    let font_width = self::font_width(font_styles.font_width);
    let font_variations = self::font_variations(font_styles, font_size);
    let font_features = self::font_features(font_styles);
    let families = font_families(font_styles);

    // Wrapping and breaking
    let word_break = match itext_styles.word_break {
        stylo::WordBreak::Normal => parley::WordBreak::Normal,
        stylo::WordBreak::BreakAll => parley::WordBreak::BreakAll,
        stylo::WordBreak::KeepAll => parley::WordBreak::KeepAll,
        stylo::WordBreak::BreakWord => parley::WordBreak::Normal,
    };
    let line_break = match itext_styles.line_break {
        stylo::LineBreak::Loose => parley::LineBreak::Loose,
        stylo::LineBreak::Auto | stylo::LineBreak::Normal => parley::LineBreak::Normal,
        stylo::LineBreak::Strict => parley::LineBreak::Strict,
        stylo::LineBreak::Anywhere => parley::LineBreak::Anywhere,
    };
    // `word-break: break-word` implies `overflow-wrap: anywhere`
    let overflow_wrap = match itext_styles.overflow_wrap {
        _ if itext_styles.word_break == stylo::WordBreak::BreakWord => {
            parley::OverflowWrap::Anywhere
        }
        stylo::OverflowWrap::Normal => parley::OverflowWrap::Normal,
        stylo::OverflowWrap::BreakWord => parley::OverflowWrap::BreakWord,
        stylo::OverflowWrap::Anywhere => parley::OverflowWrap::Anywhere,
    };
    let text_wrap_mode = text_wrap_mode(itext_styles.text_wrap_mode);

    parley::TextStyle {
        // font_family: parley::FontFamily::Single(FontFamilyName::Generic(GenericFamily::SystemUi)),
        font_family: parley::FontFamily::List(Cow::Owned(families)),
        font_size: shaped_size(font_size),
        font_width,
        font_style,
        font_weight,
        font_variations: parley::FontVariations::List(Cow::Owned(font_variations)),
        font_features: parley::FontFeatures::List(Cow::Owned(font_features)),
        locale: parley::Language::parse(&font_styles._x_lang.0).ok(),
        line_height,
        vertical_align,
        word_spacing,
        letter_spacing,
        text_wrap_mode,
        white_space_collapse: white_space_collapse(itext_styles.white_space_collapse),
        collapsed_space: if itext_styles
            .text_transform
            .contains(stylo::TextTransform::FULL_WIDTH)
        {
            parley::CollapsedSpace::IdeographicSpace
        } else {
            parley::CollapsedSpace::Space
        },
        tab_size,
        caps: caps(font_styles),
        soft_hyphens: itext_styles.hyphens != stylo::Hyphens::None,
        hyphen: match &itext_styles.hyphenate_character {
            stylo::HyphenateCharacter::Auto => None,
            stylo::HyphenateCharacter::String(text) => Some(Arc::from(&**text)),
        },
        hyphenates: hyphenation(style).is_some(),
        overflow_wrap,
        word_break,
        line_break,

        // Contains NodeId
        brush: TextBrush(span_id),

        // We avoid sending these styles through Parley because they don't affect layout
        // and handling them separately allows us to update them without rebuilding the Parley layout.
        //
        // Instead of setting them here we pass the NodeId in the `brush` field and use that to read these
        // styles lazily when rendering.
        has_underline: Default::default(),
        underline_offset: Default::default(),
        underline_size: Default::default(),
        underline_brush: Default::default(),
        has_strikethrough: Default::default(),
        strikethrough_offset: Default::default(),
        strikethrough_size: Default::default(),
        strikethrough_brush: Default::default(),
    }
}

/// The same style without copies of its names and settings.
pub fn borrowed<'a>(
    style: &'a parley::TextStyle<'static, 'static, TextBrush>,
) -> parley::TextStyle<'a, 'a, TextBrush> {
    use parley::{FontFamily, FontFamilyName, FontFeatures, FontVariations};
    let name = |name: &'a FontFamilyName<'static>| match name {
        FontFamilyName::Named(name) => FontFamilyName::Named(Cow::Borrowed(name)),
        FontFamilyName::Generic(generic) => FontFamilyName::Generic(*generic),
    };
    parley::TextStyle {
        font_family: match &style.font_family {
            FontFamily::Source(source) => FontFamily::Source(Cow::Borrowed(source)),
            FontFamily::Single(single) => FontFamily::Single(name(single)),
            FontFamily::List(names) => FontFamily::List(names.iter().map(name).collect()),
        },
        font_variations: match &style.font_variations {
            FontVariations::Source(source) => FontVariations::Source(Cow::Borrowed(source)),
            FontVariations::List(list) => FontVariations::List(Cow::Borrowed(list)),
        },
        font_features: match &style.font_features {
            FontFeatures::Source(source) => FontFeatures::Source(Cow::Borrowed(source)),
            FontFeatures::List(list) => FontFeatures::List(Cow::Borrowed(list)),
        },
        font_size: style.font_size,
        font_width: style.font_width,
        font_style: style.font_style,
        font_weight: style.font_weight,
        locale: style.locale,
        brush: style.brush,
        line_height: style.line_height,
        vertical_align: style.vertical_align,
        word_spacing: style.word_spacing,
        letter_spacing: style.letter_spacing,
        word_break: style.word_break,
        line_break: style.line_break,
        overflow_wrap: style.overflow_wrap,
        text_wrap_mode: style.text_wrap_mode,
        white_space_collapse: style.white_space_collapse,
        tab_size: style.tab_size,
        caps: style.caps,
        soft_hyphens: style.soft_hyphens,
        hyphen: style.hyphen.clone(),
        hyphenates: style.hyphenates,
        collapsed_space: style.collapsed_space,
        has_underline: style.has_underline,
        underline_offset: style.underline_offset,
        underline_size: style.underline_size,
        underline_brush: style.underline_brush,
        has_strikethrough: style.has_strikethrough,
        strikethrough_offset: style.strikethrough_offset,
        strikethrough_size: style.strikethrough_size,
        strikethrough_brush: style.strikethrough_brush,
    }
}
