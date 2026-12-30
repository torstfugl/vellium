// SPDX-License-Identifier: MIT
//! Vellium: small capitals, from the font or made from its capitals.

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
/// The font's own are taken where it has them.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// Which letters they are for.
    pub kind: CapsKind,
    /// Whether they can be made from the font's capitals.
    pub synthesize: bool,
}

/// How to shape the text of an item.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// All of it alike.
    Whole(Part),
    /// The letters that have a capital apart from the rest.
    Split {
        /// Those letters.
        lower: Part,
        /// The rest.
        upper: Part,
    },
}

/// How to shape a part of a text.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    /// The features of the font that give capitals.
    pub(crate) features: &'static [[u8; 4]],
    /// Whether it gets the size of made capitals.
    pub(crate) small: bool,
    pub(crate) case: Case,
}

/// What letters are shaped as.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Case {
    Same,
    Upper,
    Lower,
}

const fn part(features: &'static [[u8; 4]], small: bool, case: Case) -> Part {
    Part {
        features,
        small,
        case,
    }
}

/// The size of made capitals, as Chromium has it.
pub(crate) fn size(font_size: f32) -> f32 {
    (font_size * 0.7).round().max(1.)
}

impl Caps {
    /// `has` says whether the font has a feature. A font with only some of the features for a kind
    /// counts as one without them, as in Chromium.
    pub(crate) fn plan(self, has: impl Fn(&[u8; 4]) -> bool) -> Plan {
        const SMALL: &[[u8; 4]] = &[*b"smcp"];
        const ALL_SMALL: &[[u8; 4]] = &[*b"smcp", *b"c2sc"];
        const PETITE: &[[u8; 4]] = &[*b"pcap"];
        const ALL_PETITE: &[[u8; 4]] = &[*b"pcap", *b"c2pc"];
        const UNICASE: &[[u8; 4]] = &[*b"unic"];
        const PLAIN: Part = part(&[], false, Case::Same);
        const MADE: Part = part(&[], true, Case::Upper);
        const SMALLER: Part = part(&[], true, Case::Same);
        let (own, instead, lower, upper): (&[_], &[_], _, _) = match self.kind {
            CapsKind::Normal => return Plan::Whole(PLAIN),
            CapsKind::Small => (SMALL, &[], MADE, PLAIN),
            CapsKind::AllSmall => (ALL_SMALL, &[], MADE, SMALLER),
            CapsKind::Petite => (PETITE, SMALL, MADE, PLAIN),
            CapsKind::AllPetite => (ALL_PETITE, ALL_SMALL, MADE, SMALLER),
            CapsKind::Unicase => (UNICASE, SMALL, PLAIN, SMALLER),
        };
        let all = |tags: &[[u8; 4]]| tags.iter().all(&has);
        if all(own) {
            return Plan::Whole(part(own, false, Case::Same));
        }
        let falls_back = !instead.is_empty() && all(instead);
        let like = if falls_back {
            part(instead, false, Case::Same)
        } else {
            PLAIN
        };
        if !self.synthesize {
            return Plan::Whole(like);
        }
        if !falls_back {
            return Plan::Split { lower, upper };
        }
        if self.kind == CapsKind::Unicase {
            // Only lowercase letters have small capitals in a font.
            let upper = part(instead, false, Case::Lower);
            return Plan::Split { lower, upper };
        }
        // Chromium still shapes the letters apart from the rest.
        Plan::Split {
            lower: like,
            upper: like,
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
        let record = [own, *b"DFLT", *b"dflt", *b"latn"]
            .into_iter()
            .find_map(|tag| {
                let mut records = scripts.script_records().iter();
                records.find(|record| record.script_tag() == Tag::new(&tag))
            })?;
        let system = record
            .script(scripts.offset_data())
            .ok()?
            .default_lang_sys()?
            .ok()?;
        let tags = system.feature_indices().iter().filter_map(|index| {
            let record = features.feature_records().get(usize::from(index.get()))?;
            Some(record.feature_tag().to_be_bytes())
        });
        let caps = [*b"smcp", *b"c2sc", *b"pcap", *b"c2pc", *b"unic"];
        Some(tags.filter(|tag| caps.contains(tag)).collect())
    };
    read().unwrap_or_default()
}
