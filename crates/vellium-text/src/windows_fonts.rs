// SPDX-License-Identifier: MIT
//! Installed fonts on Windows by the names and the faces that Chromium has for them. It asks
//! DirectWrite, where a variable font is the instances that it names, and takes the word for
//! a weight or a width off a name that no family has.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use parley::{
    FontContext,
    fontique::{
        Attributes, Blob, FamilyId, FamilyInfo, FontInfo, FontInfoOverride, FontStyle, FontWeight,
        FontWidth, QueryFamily, SourceKind,
    },
};
use parley_engine::installed_face::{InstalledFace, set_installed_face};
use skrifa::{
    FontRef, MetadataProvider,
    raw::{
        TableProvider,
        tables::stat::{AxisValue, AxisValueTableFlags},
        types::Tag,
    },
    string::StringId,
};

/// The weights in Blink's `TypefacesHasWeightSuffix`.
const WEIGHTS: [(&str, f32); 12] = [
    (" thin", 100.0),
    (" extralight", 200.0),
    (" ultralight", 200.0),
    (" light", 300.0),
    (" regular", 400.0),
    (" medium", 500.0),
    (" semibold", 600.0),
    (" demibold", 600.0),
    (" extrabold", 800.0),
    (" ultrabold", 800.0),
    (" black", 900.0),
    (" heavy", 900.0),
];
/// The widths in its `TypefacesHasStretchSuffix`, of which only the side of normal counts.
const WIDTHS: [(&str, f32); 9] = [
    (" narrow", 75.0),
    (" condensed", 75.0),
    (" semicondensed", 75.0),
    (" extracondensed", 75.0),
    (" ultracondensed", 75.0),
    (" expanded", 125.0),
    (" semiexpanded", 125.0),
    (" extraexpanded", 125.0),
    (" ultraexpanded", 125.0),
];
/// Blink's `AlternateFamilyName`.
const ALTERNATES: [(&str, &str); 5] = [
    ("Helvetica", "Arial"),
    ("Times", "Times New Roman"),
    ("Courier", "Courier New"),
    ("MS Sans Serif", "Microsoft Sans Serif"),
    ("MS Serif", "Times New Roman"),
];

/// A face that text can ask for.
struct Face {
    font: FontInfo,
    weight: f32,
    /// A percentage.
    width: f32,
    italic: bool,
    /// Where an instance of a variable font is on all axes.
    settings: Option<Vec<(Tag, f32)>>,
    /// Its font, and the family with only this face.
    used: OnceLock<Option<(Blob<u8>, String)>>,
}

/// The faces of the families that text has asked for. All documents share them, so they have
/// the same fonts.
static FAMILIES: Mutex<Option<HashMap<String, Arc<[Face]>>>> = Mutex::new(None);

/// The family with the one face for this name, or a family of the page.
pub(crate) fn find_family(
    context: &mut FontContext,
    name: &str,
    wanted: Attributes,
) -> Option<FamilyId> {
    let (family, wanted) = named(context, name, wanted)?;
    let font = family.default_font()?;
    if matches!(font.source().kind(), SourceKind::Memory(_)) {
        return Some(family.id());
    }
    let faces = faces(context, &family);
    let face = &faces[best(&faces, wanted)?];
    let (font, alias) = face.used.get_or_init(|| face.load(context)).as_ref()?;
    if let Some(id) = context.collection.family_id(alias) {
        return Some(id);
    }
    let attributes = FontInfoOverride {
        family_name: Some(alias),
        weight: Some(FontWeight::new(face.weight)),
        width: Some(FontWidth::from_percentage(face.width)),
        style: Some(if face.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }),
        axes: None,
    };
    let collection = &mut context.collection;
    collection.register_fonts(font.clone(), Some(attributes));
    collection.family_id(alias)
}

/// The same for one entry of a `font-family` list.
pub(crate) fn query_family(
    context: &mut FontContext,
    family: QueryFamily<'_>,
    wanted: Attributes,
) -> Option<QueryFamily<'static>> {
    let name = match family {
        QueryFamily::Named(name) => name.to_owned(),
        QueryFamily::Id(id) => context.collection.family_name(id)?.to_owned(),
        QueryFamily::Generic(generic) => {
            let id = context.collection.generic_families(generic).next()?;
            context.collection.family_name(id)?.to_owned()
        }
    };
    find_family(context, &name, wanted).map(QueryFamily::Id)
}

/// The family with this name, or the one that the name has a weight or a width of.
fn named(
    context: &mut FontContext,
    name: &str,
    wanted: Attributes,
) -> Option<(FamilyInfo, Attributes)> {
    let mut find = |name: &str| context.collection.family_by_name(name);
    if let Some(family) = find(name) {
        return Some((family, wanted));
    }
    if let Some((family, weight)) = without_word(name, &WEIGHTS) {
        let weight = FontWeight::new(weight);
        return Some((find(family)?, Attributes { weight, ..wanted }));
    }
    if let Some((family, width)) = without_word(name, &WIDTHS) {
        let width = FontWidth::from_percentage(width);
        return Some((find(family)?, Attributes { width, ..wanted }));
    }
    let mut others = ALTERNATES.iter();
    let (_, other) = others.find(|(missing, _)| missing.eq_ignore_ascii_case(name))?;
    Some((find(other)?, wanted))
}

/// A name without the word at its end, and what that stands for.
fn without_word<'a>(name: &'a str, words: &[(&str, f32)]) -> Option<(&'a str, f32)> {
    words.iter().find_map(|&(word, value)| {
        let (family, end) = name.split_at_checked(name.len().checked_sub(word.len())?)?;
        end.eq_ignore_ascii_case(word).then_some((family, value))
    })
}

/// The face that DirectWrite takes. The nearest weight counts, and of two as near the one
/// further from normal, where CSS would have 400 for 500.
fn best(faces: &[Face], wanted: Attributes) -> Option<usize> {
    let weight = wanted.weight.value();
    // Blink asks for no width beyond semi-condensed and semi-expanded.
    let width = match wanted.width.percentage() {
        width if width <= 87.5 => 87.5,
        width if width >= 112.5 => 112.5,
        _ => 100.0,
    };
    let italic = match wanted.style {
        FontStyle::Normal => false,
        FontStyle::Italic => true,
        FontStyle::Oblique(angle) => angle.is_none_or(|angle| angle > 0.0 && angle <= 14.0),
    };
    // DirectWrite slants a face that has no italic one with it.
    let slants = |face: &Face| {
        let with = |other: &Face| other.weight == face.weight && other.width == face.width;
        italic && !face.italic && !faces.iter().any(|other| other.italic && with(other))
    };
    let distance = |face: &Face| {
        let slants = slants(face);
        let wrong_side = (face.width > width) != (width > 100.0) && face.width != width;
        let lighter = (face.weight < weight) == (weight >= 400.0);
        (
            wrong_side,
            (face.width - width).abs(),
            face.italic != italic && !slants,
            (face.weight - weight).abs(),
            slants,
            lighter,
        )
    };
    let all = faces.iter().map(distance).enumerate();
    let nearest = all.min_by(|(_, a), (_, b)| a.partial_cmp(b).expect("no weight is NaN"))?;
    Some(nearest.0)
}

fn faces(context: &mut FontContext, family: &FamilyInfo) -> Arc<[Face]> {
    let mut families = FAMILIES.lock().unwrap_or_else(PoisonError::into_inner);
    let families = families.get_or_insert_default();
    if let Some(faces) = families.get(family.name()) {
        return faces.clone();
    }
    let mut faces = Vec::new();
    for font in family.fonts() {
        // The file has nothing to add for the others.
        if font.axes().is_empty() && font.weight() != FontWeight::NORMAL {
            faces.push(Face::new(font, None));
            continue;
        }
        if let Some(blob) = font.load(Some(&mut context.source_cache))
            && let Ok(file) = FontRef::from_index(blob.data(), font.index())
        {
            faces.extend(Face::all(font, &file, family.name()));
        }
    }
    let faces: Arc<[Face]> = faces.into();
    families.insert(family.name().to_owned(), faces.clone());
    faces
}

impl Face {
    fn new(font: &FontInfo, settings: Option<Vec<(Tag, f32)>>) -> Self {
        let on = |axis: &[u8; 4]| {
            let mut settings = settings.iter().flatten();
            settings.find_map(|(tag, value)| (*tag == Tag::new(axis)).then_some(*value))
        };
        Self {
            weight: on(b"wght").unwrap_or(font.weight().value()),
            width: on(b"wdth").unwrap_or(font.width().percentage()),
            italic: font.style() != FontStyle::Normal,
            font: font.clone(),
            settings,
            used: OnceLock::new(),
        }
    }

    /// The faces of a font in this family.
    fn all(font: &FontInfo, file: &FontRef<'_>, family: &str) -> Vec<Self> {
        let axes = file.axes();
        if axes.is_empty() {
            let mut face = Self::new(font, None);
            face.weight = named_weight(file, family).unwrap_or(face.weight);
            return vec![face];
        }
        let tags: Vec<_> = axes.iter().map(|axis| axis.tag()).collect();
        let mut instances: Vec<Vec<_>> = (file.named_instances().iter())
            .map(|instance| tags.iter().copied().zip(instance.user_coords()).collect())
            .collect();
        if instances.is_empty() {
            let at_default = axes.iter().map(|axis| (axis.tag(), axis.default_value()));
            instances.push(at_default.collect());
        }
        // Text and display sizes are families of their own.
        let base = name(file, StringId::TYPOGRAPHIC_FAMILY_NAME)
            .or_else(|| name(file, StringId::FAMILY_NAME))
            .unwrap_or_default();
        let belongs = |settings: &Vec<_>| {
            let words = other_axes(file, settings);
            format!("{base}{words}").eq_ignore_ascii_case(family)
        };
        if instances.iter().any(belongs) {
            instances.retain(belongs);
        }
        let instances = instances.into_iter();
        instances
            .map(|settings| Self::new(font, Some(settings)))
            .collect()
    }

    fn load(&self, context: &mut FontContext) -> Option<(Blob<u8>, String)> {
        let mut font = self.font.load(Some(&mut context.source_cache))?;
        // A blob of its own tells the face from the others in the file.
        if self.settings.is_some() || font.data().starts_with(b"ttcf") {
            font = Blob::new(Arc::new(font));
        }
        let settings = self.settings.as_ref().map(|settings| {
            let settings = settings.iter();
            settings
                .map(|(tag, value)| (tag.to_be_bytes(), *value))
                .collect()
        });
        set_installed_face(
            font.id(),
            InstalledFace {
                index: self.font.index(),
                weight: self.weight,
                settings,
            },
        );
        let alias = format!("Vellium Installed Face {}", font.id());
        Some((font, alias))
    }
}

fn name(file: &FontRef<'_>, id: StringId) -> Option<String> {
    let name = file.localized_strings(id).english_or_first()?;
    Some(name.chars().collect())
}

/// The weight that the name of a font has and its `OS/2` table does not.
fn named_weight(file: &FontRef<'_>, family: &str) -> Option<f32> {
    let name = name(file, StringId::TYPOGRAPHIC_SUBFAMILY_NAME)
        .or_else(|| name(file, StringId::FAMILY_NAME).filter(|name| name != family))?;
    let name = format!(" {}", name.trim_end_matches(" Italic"));
    without_word(&name, &[(" semilight", 350.0)])
        .or_else(|| without_word(&name, &WEIGHTS))
        .map(|(_, weight)| weight)
}

/// The words for where an instance is on the axes that CSS has no property for.
fn other_axes(file: &FontRef<'_>, settings: &[(Tag, f32)]) -> String {
    const CSS: [&[u8; 4]; 4] = [b"wght", b"wdth", b"ital", b"slnt"];
    let mut words = String::new();
    let Ok(stat) = file.stat() else {
        return words;
    };
    let (Ok(axes), Some(Ok(values))) = (stat.design_axes(), stat.offset_to_axis_values()) else {
        return words;
    };
    for value in values.axis_values().iter().flatten() {
        let axis = value
            .axis_index()
            .and_then(|axis| axes.get(usize::from(axis)));
        let Some(axis) = axis.map(|axis| axis.axis_tag()) else {
            continue;
        };
        let Some(&(_, at)) = settings.iter().find(|(tag, _)| *tag == axis) else {
            continue;
        };
        let applies = match &value {
            AxisValue::Format2(range) => {
                (range.range_min_value().to_f32()..range.range_max_value().to_f32()).contains(&at)
                    || range.nominal_value().to_f32() == at
            }
            value => value.value().is_some_and(|value| value.to_f32() == at),
        };
        let elidable = AxisValueTableFlags::ELIDABLE_AXIS_VALUE_NAME;
        if applies
            && !CSS.contains(&&axis.to_be_bytes())
            && !value.flags().contains(elidable)
            && let Some(word) = name(file, value.value_name_id())
        {
            words.push(' ');
            words.push_str(&word);
        }
    }
    words
}

/// Whether an instance of a variable font has this full or PostScript name, in lowercase.
/// Chromium knows the instances by the family and the words for the weight and the width.
pub(crate) fn names_instance(file: &FontRef<'_>, family: &str, wanted: &str) -> bool {
    fn words(name: &str) -> BTreeSet<&str> {
        let words = name.split([' ', '-']);
        words
            .filter(|word| !["", "regular"].contains(word))
            .collect()
    }
    let family = family.to_lowercase();
    let instances = file.named_instances();
    words(wanted).is_superset(&words(&family))
        && instances.iter().any(|instance| {
            let Some(instance) = name(file, instance.subfamily_name_id()) else {
                return false;
            };
            let instance = instance.to_lowercase();
            let all = words(&family).union(&words(&instance)).copied().collect();
            words(wanted) == all
        })
}

#[cfg(test)]
#[test]
fn installed_fonts_are_emboldened_as_in_chromium() {
    use style::{
        properties::style_structs::Font, values::computed::font::FontWeight as ComputedWeight,
    };

    let mut fonts = crate::Fonts::default();
    for (name, weight, bold) in [
        ("Lucida Sans Unicode", 500.0, false),
        ("Lucida Sans Unicode", 600.0, true),
        ("Franklin Gothic Medium", 700.0, true),
        ("Segoe UI Semibold", 900.0, false),
        ("Bahnschrift", 700.0, false),
        ("Bahnschrift Light", 599.0, false),
        ("Bahnschrift Light", 700.0, true),
        ("Yu Gothic Medium", 700.0, true),
    ] {
        let context = &mut *fonts.context;
        let wanted = Attributes {
            weight: FontWeight::new(weight),
            ..Attributes::default()
        };
        let Some(id) = find_family(context, name, wanted) else {
            continue;
        };
        let mut query = context.collection.query(&mut context.source_cache);
        query.set_families([QueryFamily::Id(id)]);
        query.set_attributes(wanted);
        let found = query.first_available_font().unwrap();
        drop(query);
        let mut style = Font::initial_values();
        style.font_weight = ComputedWeight::from_float(weight);
        let font = parley::FontData::new(found.blob, found.index);
        let synthesis = fonts.synthesis(&font, found.synthesis, &style);
        assert_eq!(synthesis.bold, bold, "{name} {weight}");
    }
}
