// SPDX-License-Identifier: MIT
//! Vellium: small capitals made from the capitals of a font that has none.

use alloc::vec::Vec;

use skrifa::{Tag, raw::TableProvider};

/// Which letters are to be small capitals.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CapsKind {
    /// None.
    #[default]
    Normal,
    /// The lowercase letters.
    Small,
    /// All letters.
    AllSmall,
    /// The lowercase letters, as petite capitals.
    Petite,
    /// All letters, as petite capitals.
    AllPetite,
    /// The capitals, among lowercase letters.
    Unicase,
}

/// The capitals to shape an item with.
///
/// The [features](super::ShapeOptions::features) of the item ask the font for them. This is for a
/// font that does not have them.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// Which letters they are for.
    pub kind: CapsKind,
    /// Whether they can be made from the font's capitals.
    pub synthesize: bool,
}

/// How a font gets the capitals that an item asks for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The features of the item do it, with these.
    Features(&'static [[u8; 4]]),
    /// They are made for the letters of this kind.
    Made(Made),
}

/// The parts of a text that get smaller glyphs.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Made {
    /// The lowercase letters, which become capitals.
    Lower,
    /// All text. The lowercase letters become capitals.
    All,
    /// All but the lowercase letters, which stay as they are.
    Upper,
}

/// The size of made capitals, as Chromium has it.
pub(crate) fn size(font_size: f32) -> f32 {
    (font_size * 0.7).round().max(1.)
}

impl Caps {
    /// `has` says whether the font has a feature.
    pub(crate) fn source(self, has: impl Fn(&[u8; 4]) -> bool) -> Source {
        let all = |tags: &[[u8; 4]]| tags.iter().all(&has);
        const SMALL: &[[u8; 4]] = &[*b"smcp"];
        const ALL_SMALL: &[[u8; 4]] = &[*b"smcp", *b"c2sc"];
        let (own, instead, made): (&[_], &'static [_], _) = match self.kind {
            CapsKind::Normal => return Source::Features(&[]),
            CapsKind::Small => (SMALL, &[], Made::Lower),
            CapsKind::AllSmall => (ALL_SMALL, &[], Made::All),
            CapsKind::Petite => (&[*b"pcap"], SMALL, Made::Lower),
            CapsKind::AllPetite => (&[*b"pcap", *b"c2pc"], ALL_SMALL, Made::All),
            CapsKind::Unicase => (&[*b"unic"], &[], Made::Upper),
        };
        if all(own) {
            Source::Features(&[])
        } else if !instead.is_empty() && all(instead) {
            Source::Features(instead)
        } else if self.synthesize {
            Source::Made(made)
        } else {
            Source::Features(&[])
        }
    }
}

/// Whether the uppercase of a character is another one.
pub(crate) fn has_capital(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_lowercase();
    }
    let mut upper = ch.to_uppercase();
    upper.next() != Some(ch) || upper.next().is_some()
}

/// The features for capitals that a font has for a script.
pub(crate) fn features_of(data: &[u8], index: u32, script: [u8; 4]) -> Vec<[u8; 4]> {
    let read = || {
        let font = skrifa::FontRef::from_index(data, index).ok()?;
        let gsub = font.gsub().ok()?;
        let scripts = gsub.script_list().ok()?;
        let features = gsub.feature_list().ok()?;
        // A script without a table of its own takes the default one, as in HarfBuzz.
        let own = script.map(|byte| byte.to_ascii_lowercase());
        let record = [own, *b"DFLT", *b"dflt", *b"latn"].into_iter().find_map(|tag| {
            let mut records = scripts.script_records().iter();
            records.find(|record| record.script_tag() == Tag::new(&tag))
        })?;
        let system = record.script(scripts.offset_data()).ok()?.default_lang_sys()?.ok()?;
        let tags = system.feature_indices().iter().filter_map(|index| {
            let record = features.feature_records().get(usize::from(index.get()))?;
            Some(record.feature_tag().to_be_bytes())
        });
        let caps = [*b"smcp", *b"c2sc", *b"pcap", *b"c2pc", *b"unic"];
        Some(tags.filter(|tag| caps.contains(tag)).collect())
    };
    read().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    #[test]
    fn capitals_are_made_where_the_font_has_none() {
        let source = |kind, synthesize, tags: &[&[u8; 4]]| {
            Caps { kind, synthesize }.source(|tag| tags.contains(&tag))
        };
        use CapsKind::*;
        let own = Source::Features(&[]);
        assert_eq!(source(Small, true, &[]), Source::Made(Made::Lower));
        assert_eq!(source(Small, false, &[]), own);
        assert_eq!(source(Small, true, &[b"smcp"]), own);
        assert_eq!(source(AllSmall, true, &[b"smcp"]), Source::Made(Made::All));
        assert_eq!(source(AllSmall, true, &[b"smcp", b"c2sc"]), own);
        let small = Source::Features(&[*b"smcp"]);
        assert_eq!(source(Petite, false, &[b"smcp"]), small);
        assert_eq!(source(Petite, true, &[b"smcp", b"pcap"]), own);
        assert_eq!(source(AllPetite, true, &[b"smcp"]), Source::Made(Made::All));
        assert_eq!(source(Unicase, true, &[b"smcp"]), Source::Made(Made::Upper));
    }

    #[test]
    fn letters_without_a_capital_stay() {
        let with: String = "aAßǅﬁıİ1 ñ日ʼŉ".chars().filter(|&ch| has_capital(ch)).collect();
        assert_eq!(with, "aßǅﬁıñŉ");
    }
}
