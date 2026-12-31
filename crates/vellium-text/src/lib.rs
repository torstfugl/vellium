// SPDX-License-Identifier: MIT
//! Font discovery, packed web fonts and the Parley shaping context.

mod css;
mod document_fonts;
mod edge_sides;
mod editing;
mod hyphens;
mod installed;
mod line_breaks;
mod measure;
mod metrics;
mod outline;
mod raster;
mod shapers;
mod web_fonts;
#[cfg(windows)]
mod windows_fonts;
mod wrap_style;
pub use css::{
    base_direction, borrowed, hyphenation, raised_by_normal_line, spacing, style, text_align,
    text_align_last, text_justify, vertical_align, white_space_collapse, wrap_style,
};
pub use document_fonts::{DocumentFont, FaceAttributes, FontRequest, decode_font, matching_faces};
pub use edge_sides::{EdgeSides, EdgedBox, edge_sides};
pub use editing::{EditText, LineCaret, LineMove, TextPositions, ValueCaret, fit_caret};
pub use hyphens::{HyphenLanguage, HyphenatedPart, Hyphenation, WordHyphens};
pub use installed::{LazyFontContext, read_installed_fonts_ahead};
pub use line_breaks::LineBreaks;
pub use measure::{CanvasAlign, CanvasBaseline, CanvasRun, CanvasText, ControlMetrics, UnitSpan};
pub use metrics::FontMetricsSource;
pub use raster::{GlyphRasterizer, MAX_BITMAP_SIZE};
pub use shapers::Shapers;
pub use web_fonts::{FaceSource, WebFont};
pub use wrap_style::{LineWidths, WrapStyle, break_lines, choose_widths, hyphen_cost, widest_word};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use installed::InstalledFonts;
use parley::{FontData, LayoutContext, fontique};
use vellium_assets::Resources;
use vellium_types::{NodeId, Point, fragment::PathCommand, render::FontInstanceId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextBrush(pub NodeId);

impl Default for TextBrush {
    fn default() -> Self {
        Self(NodeId::NONE)
    }
}

#[derive(Clone, Debug)]
pub struct FontInstance {
    pub font: FontData,
    pub size: f32,
    pub coords: Vec<i16>,
    pub synthesis: Synthesis,
}

/// The faux bold and italic a run's glyphs are drawn with when its font
/// lacks the weight or style asked for.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Synthesis {
    /// Embolden the outlines, as Skia's fake bold does.
    pub bold: bool,
    /// Slant the outlines, as Skia's fake italic does.
    pub italic: bool,
}

#[derive(Eq, Hash, PartialEq)]
struct InstanceKey {
    blob: u64,
    index: u32,
    size: u32,
    coords: Vec<i16>,
    synthesis: Synthesis,
}

/// How many outlines of glyphs to keep, a few hundred bytes each.
const KEPT_OUTLINES: usize = 4096;

/// The outline of each glyph of a run.
pub type Outlines = Box<[Arc<[PathCommand]>]>;

/// A font, a glyph and the bits of a scale.
type OutlineKey = (FontInstanceId, u32, u32);

pub struct Fonts {
    pub context: LazyFontContext,
    installed: InstalledFonts,
    pub layout: LayoutContext<TextBrush>,
    /// Counts the changes to the fonts registered in `context`, from 1.
    revision: u64,
    shapers: Shapers,
    set: Arc<document_fonts::FaceSet>,
    web: web_fonts::WebFaces,
    /// The ID of the font each document face registered, in `set` order.
    document_blobs: Vec<u64>,
    metrics: Arc<FontMetricsSource>,
    keys: HashMap<InstanceKey, FontInstanceId>,
    instances: Vec<FontInstance>,
    measured_sources: HashMap<u64, fontique::Blob<u8>>,
    widest_labels: HashMap<NodeId, measure::WidestLabel>,
    canvas_ink: outline::CanvasInkBounds,
    /// The device pixels in a CSS pixel, for which [`Self::outline`] hints.
    pub outline_scale: f32,
    outlines: Mutex<HashMap<OutlineKey, Arc<[PathCommand]>>>,
}

impl Default for Fonts {
    fn default() -> Self {
        let installed = InstalledFonts::default();
        // The metrics provider shares the system font list.
        let metrics = Arc::new(FontMetricsSource::new(installed.clone()));
        Self {
            context: installed.lazy_context(),
            installed,
            layout: LayoutContext::new(),
            revision: 1,
            shapers: Shapers::default(),
            set: Arc::default(),
            web: Default::default(),
            document_blobs: Vec::new(),
            metrics,
            keys: HashMap::new(),
            instances: Vec::new(),
            measured_sources: HashMap::new(),
            widest_labels: HashMap::new(),
            canvas_ink: outline::CanvasInkBounds::default(),
            outline_scale: 1.0,
            outlines: Default::default(),
        }
    }
}

impl std::fmt::Debug for Fonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fonts")
            .field("faces", &self.set.rules)
            .field("instances", &self.instances.len())
            .finish_non_exhaustive()
    }
}

impl Fonts {
    /// Refresh web font registrations when the effective @font-face rules
    /// or the loaded `document.fonts` faces change, including when rules
    /// cross a media-query boundary. Rule faces register when text first
    /// matches them.
    pub fn sync_web_fonts(
        &mut self,
        resources: Resources<'_>,
        faces: Vec<WebFont>,
        document_fonts: &[DocumentFont],
    ) -> bool {
        if self.set.rules == faces && self.set.documents == document_fonts {
            return false;
        }
        // Rebuild registrations when active faces change. The new context has
        // the same source cache, with its backing mappings.
        self.context = self.installed.lazy_context();
        let set = document_fonts::FaceSet::new(resources, faces, document_fonts, &self.set);
        self.web.sync(&set);
        self.document_blobs = set
            .documents
            .iter()
            .zip(&set.document_coverage)
            .map(|(face, coverage)| face.register(&mut self.context, coverage))
            .collect();
        self.set = Arc::new(set);
        self.revision += 1;
        self.metrics.set_faces(self.set.clone());
        true
    }

    /// What other threads shape text with. It has the fonts registered now.
    pub fn shapers(&mut self) -> Shapers {
        if self.shapers.revision != self.revision {
            let old = std::mem::take(&mut self.shapers);
            self.shapers = old.renewed(&self.context, self.revision);
        }
        self.shapers.clone()
    }

    /// The provider of the metrics that font-relative CSS units resolve
    /// against. It follows the web fonts this context syncs.
    pub fn metrics_source(&self) -> Arc<FontMetricsSource> {
        self.metrics.clone()
    }

    pub fn intern(
        &mut self,
        font: &FontData,
        size: f32,
        coords: &[i16],
        synthesis: Synthesis,
    ) -> FontInstanceId {
        let key = InstanceKey {
            blob: font.data.id(),
            index: font.index,
            size: size.to_bits(),
            coords: coords.to_vec(),
            synthesis,
        };
        *self.keys.entry(key).or_insert_with(|| {
            self.instances.push(FontInstance {
                font: font.clone(),
                size,
                coords: coords.to_vec(),
                synthesis,
            });
            FontInstanceId(self.instances.len() as u64)
        })
    }

    /// The parts of a horizontal band that glyphs cover, one for each glyph
    /// that reaches into it.
    pub fn ink_within(
        &self,
        font: FontInstanceId,
        glyphs: impl Iterator<Item = (u32, Point)>,
        band: [f32; 2],
    ) -> Vec<[f32; 2]> {
        let instance = self.instance(font);
        instance.map_or_else(Vec::new, |font| outline::ink_within(font, glyphs, band))
    }

    /// The outline of a glyph from its place on the baseline, hinted as its
    /// bitmap is. It is empty for a glyph that has none.
    pub fn outline(&self, font: FontInstanceId, glyph: u32) -> Arc<[PathCommand]> {
        let scale = self.outline_scale;
        let key = (font, glyph, scale.to_bits());
        let mut known = self.outlines.lock().expect("no panic with outlines");
        // Text whose size is animated has others in every frame.
        if known.len() == KEPT_OUTLINES && !known.contains_key(&key) {
            known.clear();
        }
        let outline = known.entry(key).or_insert_with(|| {
            self.instance(font)
                .and_then(|font| outline::outline(font, glyph, scale))
                .unwrap_or_default()
        });
        outline.clone()
    }

    /// The outlines to fill for glyphs that are too large for bitmaps.
    pub fn filled(
        &self,
        font: FontInstanceId,
        glyphs: impl Iterator<Item = u32>,
    ) -> Option<Outlines> {
        let instance = self.instance(font)?;
        if instance.size * self.outline_scale <= MAX_BITMAP_SIZE {
            return None;
        }
        let glyphs: Vec<_> = glyphs.collect();
        outline::all_plain(instance, &glyphs)
            .then(|| glyphs.iter().map(|&id| self.outline(font, id)).collect())
    }

    pub fn instance(&self, id: FontInstanceId) -> Option<&FontInstance> {
        self.instances
            .get(usize::try_from(id.0.checked_sub(1)?).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use parley::{FontFamily, FontFamilyName, GenericFamily, TextStyle};
    use skrifa::{MetadataProvider, string::StringId};
    use std::borrow::Cow;
    use url::Url;

    use super::*;

    fn data_url(bytes: &[u8]) -> Url {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Url::parse(&format!("data:font/woff2;base64,{encoded}")).unwrap()
    }

    fn families(style: &TextStyle<'_, '_, TextBrush>) -> Vec<String> {
        match &style.font_family {
            FontFamily::List(names) => names
                .iter()
                .map(|name| match name {
                    FontFamilyName::Named(name) => name.to_string(),
                    FontFamilyName::Generic(generic) => format!("{generic:?}"),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The registered font's PostScript name, weight, and whether its cmap
    /// maps each of `chars`.
    fn registered(
        fonts: &mut Fonts,
        family: &str,
        chars: &str,
    ) -> Option<(String, f32, Vec<bool>)> {
        let info = fonts.context.collection.family_by_name(family)?;
        let font = info.fonts().first()?;
        let blob = font.load(Some(&mut fonts.context.source_cache))?;
        let file = skrifa::FontRef::from_index(blob.data(), font.index()).ok()?;
        let name = file
            .localized_strings(StringId::POSTSCRIPT_NAME)
            .english_or_first()?
            .chars()
            .collect();
        let charmap = file.charmap();
        let mapped = chars.chars().map(|ch| charmap.map(ch).is_some()).collect();
        Some((name, font.weight().value(), mapped))
    }

    #[test]
    fn rule_faces_register_under_their_own_alias_when_text_matches_them() {
        let doc_url = Url::parse("https://app.test/index.html").unwrap();
        let resources = Resources {
            pack: None,
            blob_resolver: None,
            document_url: &doc_url,
        };
        let regular = data_url(include_bytes!(
            "../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2"
        ));
        let bold = data_url(include_bytes!(
            "../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Bold.woff2"
        ));
        let mono = data_url(include_bytes!(
            "../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.woff2"
        ));
        // The descriptors, not the files, decide the weights: the regular
        // file is the bold face and the bold file the regular one.
        let faces = vec![
            WebFont {
                family: "Fixture".into(),
                attributes: FaceAttributes {
                    weight: [700.0; 2],
                    ..Default::default()
                },
                sources: vec![FaceSource::Url(regular)],
            },
            WebFont {
                family: "Fixture".into(),
                attributes: FaceAttributes::default(),
                sources: vec![
                    FaceSource::Local("Vellium Missing Font".into()),
                    FaceSource::Url(bold),
                ],
            },
            WebFont {
                family: "fixture".into(),
                attributes: FaceAttributes {
                    ranges: vec![std::ops::RangeInclusive::new(0x400, 0x4FF)],
                    ..Default::default()
                },
                sources: vec![FaceSource::Url(mono)],
            },
        ];
        let mut fonts = Fonts::default();
        assert!(fonts.sync_web_fonts(resources, faces.clone(), &[]));
        assert!(!fonts.sync_web_fonts(resources, faces.clone(), &[]));
        let alias = web_fonts::alias;
        for index in 0..3 {
            assert!(
                fonts
                    .context
                    .collection
                    .family_by_name(&alias(index))
                    .is_none()
            );
        }
        let style = |weight| TextStyle {
            font_family: FontFamily::List(Cow::Owned(vec![
                FontFamilyName::Named(Cow::Borrowed("Fixture")),
                FontFamilyName::Generic(GenericFamily::SansSerif),
            ])),
            font_weight: parley::FontWeight::new(weight),
            ..TextStyle::default()
        };

        // Only the faces whose coverage meets the text load, and the face
        // covering a space comes first. The family name itself no longer
        // reaches installed fonts.
        let latin = fonts.with_web_fonts("A", style(400.0));
        assert_eq!(families(&latin), [alias(1), "SansSerif".into()]);
        assert!(fonts.context.collection.family_by_name(&alias(2)).is_none());
        let mixed = fonts.with_web_fonts("AЖ", style(400.0));
        assert_eq!(families(&mixed), [alias(1), alias(2), "SansSerif".into()]);
        // Each face's cmap keeps only the characters it renders: the
        // Cyrillic face wins Cyrillic, which the bold file also maps.
        assert_eq!(
            registered(&mut fonts, &alias(1), "AЖ"),
            Some(("LiberationSans-Bold".into(), 400.0, vec![true, false]))
        );
        assert_eq!(
            registered(&mut fonts, &alias(2), "AЖ"),
            Some(("LiberationMono".into(), 400.0, vec![false, true]))
        );
        assert!(fonts.context.collection.family_by_name(&alias(0)).is_none());

        let bold = fonts.with_web_fonts("AЖ", style(700.0));
        assert_eq!(families(&bold), [alias(0), "SansSerif".into()]);
        assert_eq!(
            registered(&mut fonts, &alias(0), "AЖ"),
            Some(("LiberationSans".into(), 700.0, vec![true, true]))
        );

        // A family without rules keeps resolving to installed fonts.
        let mut other = style(400.0);
        other.font_family = FontFamily::List(Cow::Owned(vec![FontFamilyName::Named(
            Cow::Borrowed("Other"),
        )]));
        assert_eq!(families(&fonts.with_web_fonts("A", other)), ["Other"]);

        // A changed rule set registers the faces again from the same
        // restricted fonts, so their font instances carry over.
        let blob_id = |fonts: &mut Fonts, family: &str| {
            let info = fonts.context.collection.family_by_name(family)?;
            let font = info.fonts().first()?;
            Some(font.load(Some(&mut fonts.context.source_cache))?.id())
        };
        let restricted = blob_id(&mut fonts, &alias(1)).unwrap();
        let mut more = faces.clone();
        more.push(WebFont {
            family: "Other".into(),
            ..faces[0].clone()
        });
        assert!(fonts.sync_web_fonts(resources, more, &[]));
        assert!(fonts.context.collection.family_by_name(&alias(1)).is_none());
        fonts.with_web_fonts("AЖ", style(400.0));
        assert_eq!(blob_id(&mut fonts, &alias(1)), Some(restricted));

        fonts.sync_web_fonts(resources, Vec::new(), &[]);
        assert!(fonts.context.collection.family_by_name(&alias(0)).is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn shares_one_font_mapping_across_relayouts_and_contexts() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/vellium-text-font-mapping");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join(format!("font-{}.ttf", std::process::id()));
    std::fs::write(
        &file,
        include_bytes!("../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.ttf"),
    )
    .unwrap();
    let file = file.canonicalize().unwrap();
    let source = fontique::SourceInfo::new(
        fontique::SourceId::new(),
        fontique::SourceKind::Path(std::sync::Arc::from(file.as_path())),
    );
    let count = || {
        std::fs::read_to_string("/proc/self/maps")
            .unwrap()
            .lines()
            .filter(|line| line.ends_with(file.to_str().unwrap()))
            .count()
    };

    let mut fonts = Fonts::default();
    let blob = fonts.context.source_cache.get(&source).unwrap();
    let blob_id = blob.id();
    fonts.intern(&FontData::new(blob, 0), 16.0, &[], Synthesis::default());
    assert_eq!(count(), 1);
    let mut other = Fonts::default();
    for _ in 0..3 {
        for _ in 0..256 {
            // An unrelated layout advances Parley's source cache epoch.
            let mut builder = fonts
                .layout
                .style_run_builder(&mut fonts.context, "text", 1.0, true);
            let default = builder.push_style(parley::TextStyle::default());
            builder.push_style_run(default, ..);
            let mut line = builder.build("text");
            line.break_all_lines(None);
        }
        assert_eq!(
            fonts.context.source_cache.get(&source).unwrap().id(),
            blob_id
        );
        assert_eq!(
            other.context.source_cache.get(&source).unwrap().id(),
            blob_id
        );
        assert_eq!(count(), 1);
    }
    std::fs::remove_file(&file).unwrap();
}

/// Emoji are in color where the system has a font for them, whatever other fonts
/// have a drawing.
#[cfg(test)]
#[test]
fn emoji_come_from_the_font_for_them() {
    use parley::{FontFamily, FontFamilyName, GenericFamily, TextStyle};

    fn font_of(fonts: &mut Fonts, text: &str, family: GenericFamily) -> Option<u64> {
        let families = vec![
            FontFamilyName::Named("No such font".into()),
            FontFamilyName::Generic(family),
        ];
        let mut builder = fonts
            .layout
            .style_run_builder(&mut fonts.context, text, 1.0, true);
        let style = builder.push_style(TextStyle {
            font_family: FontFamily::List(families.into()),
            ..TextStyle::default()
        });
        builder.push_style_run(style, ..);
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        let line = layout.lines().next()?;
        line.items().find_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(run) => Some(run.run().font().data.id()),
            parley::PositionedLayoutItem::InlineBox(_) => None,
        })
    }

    let mut fonts = Fonts::default();
    let installed = installed::EMOJI
        .iter()
        .any(|name| fonts.context.collection.family_id(name).is_some());
    if !installed {
        return;
    }
    let emoji = font_of(&mut fonts, "\u{1f600}", GenericFamily::Emoji);
    assert!(emoji.is_some());
    for text in ["\u{1f600}", "\u{263a}\u{fe0f}", "\u{1f1f3}\u{1f1f4}"] {
        assert_eq!(
            font_of(&mut fonts, text, GenericFamily::SansSerif),
            emoji,
            "{text}"
        );
    }
    let letters = font_of(&mut fonts, "abc", GenericFamily::SansSerif);
    assert_ne!(letters, emoji);
}

/// A character can have any number of marks, and all of them stay in the text.
#[cfg(test)]
#[test]
fn a_very_long_cluster_covers_its_text() {
    let mut fonts = Fonts::default();
    let text = format!("x a{} b", "\u{301}".repeat(70_000));
    let mut builder = fonts
        .layout
        .style_run_builder(&mut fonts.context, &text, 1.0, true);
    let style = builder.push_style(parley::TextStyle::default());
    builder.push_style_run(style, ..);
    let mut layout = builder.build(&text);
    layout.break_all_lines(None);
    let mut end = 0;
    for line in layout.lines() {
        for run in line.runs() {
            for cluster in run.clusters() {
                let range = cluster.text_range();
                assert_eq!(range.start, end);
                end = range.end;
            }
        }
    }
    assert_eq!(end, text.len());
}

#[cfg(test)]
#[test]
fn outlines_of_many_sizes_do_not_pile_up() {
    let mut fonts = Fonts::default();
    let font = FontInstanceId(1);
    for step in 0..3 * KEPT_OUTLINES {
        fonts.outline_scale = 1.0 + step as f32 / 1024.0;
        fonts.outline(font, 7);
    }
    assert!(fonts.outlines.lock().unwrap().len() <= KEPT_OUTLINES);
}
