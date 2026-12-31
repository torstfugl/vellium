// SPDX-License-Identifier: MIT
//! Where words can be hyphenated, by the patterns of Liang's algorithm. The build
//! script packs those of each language, and nothing is unpacked: a word is looked up
//! right in the bytes of the program.
//!
//! A packed file has the letters, which its entries are labelled by, then a trie of
//! the patterns and the levels they give to the places between letters. A list of the
//! trie has five bytes for each letter that can follow: its label, with a bit for the
//! last one, and 18 bits for the list after it and 14 for the levels of the pattern
//! that ends there.

use std::{cell::RefCell, hash::BuildHasher, ops::Range, sync::Arc};

use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup},
};

use parley::{Hyphenator, WordPlace};
use rustc_hash::FxBuildHasher;

use crate::line_breaks::OBJECT;

/// The longest word that Chromium hyphenates, in UTF-16 code units.
const LONGEST: usize = 62;
/// The fewest letters that Chromium leaves before and after a hyphen in any
/// language, whatever `hyphenate-limit-chars` says.
const LEAST: [usize; 2] = [2, 3];
/// The fewest letters of a word by default.
const LEAST_WORD: u16 = 5;

struct Packed {
    letters: &'static [u8],
    entries: &'static [u8],
    start: usize,
    levels: &'static [u8],
}

impl Packed {
    const fn new(bytes: &'static [u8]) -> Self {
        const fn number(bytes: &[u8]) -> usize {
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize
        }
        let (letters, rest) = bytes.split_at(1).1.split_at(2 * bytes[0] as usize);
        let (sizes, rest) = rest.split_at(8);
        let (entries, levels) = rest.split_at(number(sizes));
        Self {
            letters,
            entries,
            start: number(sizes.split_at(4).1),
            levels,
        }
    }

    /// The label of a letter in lower case.
    fn label(&self, letter: char) -> Option<u8> {
        let letters = self.letters.as_chunks::<2>().0;
        let find = |bytes: &[u8; 2]| u32::from(u16::from_le_bytes(*bytes)).cmp(&letter.into());
        let label = letters.binary_search_by(find).ok()?;
        // The first one is the end of a word.
        (label > 0).then_some(label as u8)
    }

    /// Raises the `levels` before each letter of a word to those of the patterns in it.
    /// `labels` has the ends of the word too.
    fn raise(&self, labels: &[u8], levels: &mut [u8]) {
        for start in 0..labels.len() {
            let mut list = self.start;
            for (index, &label) in labels.iter().enumerate().skip(start) {
                let Some((next, place)) = self.entry(list, label) else {
                    break;
                };
                if place != 0 {
                    let [count, back] = [self.levels[place], self.levels[place + 1]];
                    let own = &self.levels[place + 2..][..usize::from(count)];
                    let at = index + 1 - usize::from(back);
                    for (level, &own) in levels[at..].iter_mut().zip(own) {
                        *level = own.max(*level);
                    }
                }
                if next == 0 {
                    break;
                }
                list = next;
            }
        }
    }

    /// The list after a letter in `list`, and where its levels are.
    fn entry(&self, list: usize, label: u8) -> Option<(usize, usize)> {
        for entry in self.entries.as_chunks::<5>().0.get(list..)? {
            let &[own, rest @ ..] = entry;
            if own & 0x7f == label {
                let rest = u32::from_le_bytes(rest);
                return Some(((rest & 0x3_ffff) as usize, (rest >> 18) as usize));
            }
            if own & 0x80 != 0 {
                break;
            }
        }
        None
    }
}

macro_rules! packed {
    ($name:ident, $file:literal) => {
        static $name: Packed = Packed::new(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/",
            $file,
            ".hyphens"
        )));
    };
}
packed!(EN_US, "en-us");
packed!(EN_GB, "en-gb");
packed!(NORWEGIAN, "no");
packed!(NB, "nb");
packed!(NN, "nn");

/// A language with hyphenation patterns.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyphenLanguage {
    AmericanEnglish,
    BritishEnglish,
    Bokmal,
    Nynorsk,
}

impl HyphenLanguage {
    /// The patterns that Chromium has for a language tag.
    pub fn of(tag: &str) -> Option<Self> {
        let mut parts = tag.split('-');
        let is =
            |part: &str, names: &[&str]| names.iter().any(|name| part.eq_ignore_ascii_case(name));
        let language = parts.next()?;
        if is(language, &["en"]) {
            const AMERICAN: [&str; 8] = ["us", "as", "gu", "mh", "mp", "pr", "um", "vi"];
            let american = parts.next().is_none_or(|region| is(region, &AMERICAN));
            Some(match american {
                true => Self::AmericanEnglish,
                false => Self::BritishEnglish,
            })
        } else if is(language, &["nb", "no"]) {
            Some(Self::Bokmal)
        } else if is(language, &["nn"]) {
            Some(Self::Nynorsk)
        } else {
            None
        }
    }

    /// Its patterns, and its own words where others have the same ones.
    fn patterns(self) -> (&'static Packed, Option<&'static Packed>) {
        match self {
            Self::AmericanEnglish => (&EN_US, None),
            Self::BritishEnglish => (&EN_GB, None),
            Self::Bokmal => (&NORWEGIAN, Some(&NB)),
            Self::Nynorsk => (&NORWEGIAN, Some(&NN)),
        }
    }

    /// Whether a word can begin with a capital letter.
    fn takes_capitals(self) -> bool {
        matches!(self, Self::Bokmal | Self::Nynorsk)
    }
}

/// The longest text of a word that is kept, and how many a thread keeps.
const KEPT_BYTES: usize = 32;
const KEPT_WORDS: usize = 1024;

/// A word with its length and where hyphens can go in it, as bits by byte offset.
type KeptWord = ((Hyphenation, u8, [u8; KEPT_BYTES]), u32);

thread_local! {
    /// The last words looked up, by their hash. It takes no memory before the first one.
    static KEPT: RefCell<Vec<Option<KeptWord>>> = const { RefCell::new(Vec::new()) };
}

/// How words are hyphenated.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Hyphenation {
    pub language: HyphenLanguage,
    /// The fewest letters of the word, before the hyphen and after it.
    pub limits: [u16; 3],
}

impl Hyphenation {
    /// `limits` are those of `hyphenate-limit-chars`, or `None` for `auto`.
    pub fn new(language: HyphenLanguage, limits: [Option<u16>; 3]) -> Self {
        let [word, before, after] = limits;
        Self {
            language,
            limits: [
                word.unwrap_or(LEAST_WORD),
                before.unwrap_or(0),
                after.unwrap_or(0),
            ],
        }
    }

    /// Adds the byte offsets in `text` where a hyphen can go to `places`, in their
    /// order. `text` is a word with the punctuation and spaces around it. The result is
    /// kept for the next time, as a text is measured and broken more than once.
    pub fn find(&self, text: &str, places: &mut Vec<usize>) {
        if text.len() > KEPT_BYTES {
            return self.look_up(text, places);
        }
        let mut word = [0; KEPT_BYTES];
        word[..text.len()].copy_from_slice(text.as_bytes());
        let key = (*self, text.len() as u8, word);
        let slot = FxBuildHasher.hash_one(key) as usize % KEPT_WORDS;
        KEPT.with_borrow_mut(|kept| {
            if kept.is_empty() {
                kept.resize(KEPT_WORDS, None);
            }
            let known = kept[slot].filter(|(known, _)| *known == key);
            let mut offsets = known.map_or_else(
                || {
                    let before = places.len();
                    self.look_up(text, places);
                    let offsets = places.drain(before..);
                    let offsets = offsets.fold(0, |all, offset| all | 1 << offset);
                    kept[slot] = Some((key, offsets));
                    offsets
                },
                |(_, offsets)| offsets,
            );
            while offsets != 0 {
                places.push(offsets.trailing_zeros() as usize);
                offsets &= offsets - 1;
            }
        });
    }

    fn look_up(&self, text: &str, places: &mut Vec<usize>) {
        let word = text.trim_start_matches(opens_word);
        let start = text.len() - word.len();
        let word = word.trim_end_matches(closes_word);
        let least = self.limits.map(usize::from);
        // No letter of these languages takes more than a code unit.
        let length = word.chars().take(LONGEST + 1).count();
        if length > LONGEST
            || length < least[0].max(LEAST[0] + LEAST[1])
            || !self.language.takes_capitals() && word.starts_with(char::is_uppercase)
        {
            return;
        }
        let mut levels = [0; LONGEST + 3];
        let mut raise = |packed: &Packed| {
            let mut labels = [0; LONGEST + 2];
            for (label, char) in labels[1..].iter_mut().zip(word.chars()) {
                let own = char.to_lowercase().next();
                *label = own.and_then(|char| packed.label(char))?;
            }
            packed.raise(&labels[..length + 2], &mut levels);
            Some(())
        };
        let (patterns, words) = self.language.patterns();
        if raise(patterns).is_none() {
            return;
        }
        words.and_then(raise);
        let first = least[1].max(LEAST[0]);
        let last = length.saturating_sub(least[2].max(LEAST[1]));
        for (index, (offset, _)) in word.char_indices().enumerate() {
            if (first..=last).contains(&index) && levels[index + 1] & 1 == 1 {
                places.push(start + offset);
            }
        }
    }
}

/// A part of a paragraph that comes from one text node, with a style that hyphenates.
#[derive(Clone, Debug, PartialEq)]
pub struct HyphenatedPart {
    pub range: Range<usize>,
    pub hyphenation: Hyphenation,
}

/// Where the words of a paragraph can be hyphenated.
#[derive(Debug, PartialEq)]
pub struct WordHyphens {
    pub text: Arc<String>,
    pub parts: Box<[HyphenatedPart]>,
    /// Where the text has the character of an inline box that starts or ends.
    pub edges: Box<[usize]>,
}

impl Hyphenator for WordHyphens {
    /// Chromium hyphenates the text of each node by itself. On a line it takes the word
    /// there to go on to its end, and where it measures words, to the end of the node. The
    /// last word of a paragraph stays whole after other text of its node on a line.
    fn hyphenate(&self, bytes: Range<usize>, word: WordPlace, places: &mut Vec<usize>) {
        let on_line = word != WordPlace::Measured;
        let is_last = || {
            let rest = &self.text[bytes.end..];
            let rest = rest.strip_prefix('\n').unwrap_or(rest);
            rest.chars().all(|char| char == OBJECT)
                && self.edges.partition_point(|&edge| edge < bytes.end)
                    + rest.len() / OBJECT.len_utf8()
                    == self.edges.len()
        };
        let first = self
            .parts
            .partition_point(|part| part.range.end <= bytes.start);
        let parts = self.parts[first..].iter();
        for HyphenatedPart { range, hyphenation } in
            parts.take_while(|part| part.range.start < bytes.end)
        {
            let start = range.start.max(bytes.start);
            if word == WordPlace::Line && start > range.start && is_last() {
                continue;
            }
            let end = if on_line {
                bytes.end
            } else {
                bytes.end.min(range.end)
            };
            let text = &self.text[start..end];
            let before = places.len();
            if text.contains(OBJECT) {
                // An edge is not in the text of Chromium, and any other box ends a word.
                let is_edge = |at: usize| self.edges.binary_search(&(start + at)).is_ok();
                let chars = text.char_indices();
                let chars = chars.filter(|&(at, char)| char != OBJECT || !is_edge(at));
                let text: String = chars.map(|(_, char)| char).collect();
                hyphenation.find(&text, places);
            } else {
                hyphenation.find(text, places);
            }
            // The node itself has no edges, so its places are those of the text.
            let mut kept = before;
            for index in before..places.len() {
                let place = start + places[index];
                if place < range.end {
                    places[kept] = place;
                    kept += 1;
                }
            }
            places.truncate(kept);
        }
    }

    fn part_end(&self, byte: usize) -> usize {
        let after = self.parts.partition_point(|part| part.range.end <= byte);
        self.parts
            .get(after)
            .map_or(self.text.len(), |part| match part.range.start {
                start if start > byte => start,
                _ => part.range.end,
            })
    }
}

/// Whether Chromium skips a character before a word: a space, a bracket or a quotation
/// mark.
fn opens_word(char: char) -> bool {
    const OPENING: GeneralCategoryGroup = GeneralCategoryGroup::OpenPunctuation
        .union(GeneralCategoryGroup::InitialPunctuation)
        .union(GeneralCategoryGroup::FinalPunctuation);
    matches!(char, ' ' | '"' | '\'' | '\u{a1}' | '\u{bf}') || is_in(OPENING, char)
}

/// The same after a word: a space, any punctuation or a control.
fn closes_word(char: char) -> bool {
    const CLOSING: GeneralCategoryGroup = GeneralCategoryGroup::Punctuation
        .union(GeneralCategoryGroup::SpaceSeparator)
        .union(GeneralCategoryGroup::Control);
    is_in(CLOSING, char)
}

fn is_in(group: GeneralCategoryGroup, char: char) -> bool {
    group.contains(CodePointMapData::<GeneralCategory>::new().get(char))
}

#[cfg(test)]
#[path = "../build.rs"]
#[allow(dead_code, reason = "the tests only read the patterns")]
mod build;

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO: [Option<u16>; 3] = [None; 3];

    fn hyphenated(tag: &str, limits: [Option<u16>; 3], text: &str) -> String {
        let language = HyphenLanguage::of(tag).expect("a language with patterns");
        let mut places = Vec::new();
        Hyphenation::new(language, limits).find(text, &mut places);
        let mut text = text.to_owned();
        for &place in places.iter().rev() {
            text.insert(place, '-');
        }
        text
    }

    /// The hyphens are those of Chromium 159.
    #[test]
    fn words_have_the_hyphens_of_chromium() {
        for (tag, expected) in [
            ("en", "hy-phen-ation as-so-ciate present dotally ta-ble ago"),
            (
                "en",
                "Hyphenation hy-phen-ATION don't caf\u{e9}teria associ\u{ad}ation",
            ),
            (
                "en",
                "\u{201c}as-so-ci-a-tion,\u{201d} (hy-phen-ation...) $association",
            ),
            ("en-GB", "pro-cess as-so-ci-ate dot-ally pret-tily London"),
            (
                "nb",
                "men-neske-ret-tig-he-ter at-tende be-tre bil-der hoste",
            ),
            (
                "nn",
                "att-ende betre \u{d8}st-lands-sen-din-gen L\u{fc}beck",
            ),
        ] {
            for expected in expected.split(' ') {
                let word = expected.replace('-', "");
                assert_eq!(hyphenated(tag, AUTO, &word), expected, "{tag}");
            }
        }
        let long = format!("{}hyphenation", "b".repeat(51));
        assert!(hyphenated("en", AUTO, &long).contains('-'));
        assert_eq!(
            hyphenated("en", AUTO, &format!("b{long}")),
            format!("b{long}")
        );
    }

    #[test]
    fn limits_only_take_hyphens_away() {
        for (limits, expected) in [
            ([Some(12), None, None], "hyphenation"),
            ([Some(11), None, None], "hy-phen-ation"),
            ([None, Some(3), None], "hyphen-ation"),
            ([None, None, Some(6)], "hy-phenation"),
            ([Some(1), Some(1), Some(1)], "hy-phen-ation"),
        ] {
            assert_eq!(hyphenated("en", limits, "hyphenation"), expected);
        }
    }

    #[test]
    fn tags_name_the_patterns_of_chromium() {
        use HyphenLanguage::*;
        for (tag, expected) in [
            ("en", Some(AmericanEnglish)),
            ("EN-us", Some(AmericanEnglish)),
            ("en-US-posix", Some(AmericanEnglish)),
            ("en-PR", Some(AmericanEnglish)),
            ("en-AU", Some(BritishEnglish)),
            ("en-Latn-US", Some(BritishEnglish)),
            ("no-NO", Some(Bokmal)),
            ("nb", Some(Bokmal)),
            ("nn-NO", Some(Nynorsk)),
            ("en_US", None),
            ("eng", None),
            ("de", None),
            ("", None),
        ] {
            assert_eq!(HyphenLanguage::of(tag), expected, "{tag}");
        }
    }

    /// The packed patterns find what going through all of them does.
    #[test]
    fn packed_patterns_are_those_of_the_files() {
        let mut state = 5_u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % below
        };
        let packed = [&EN_US, &EN_GB, &NORWEGIAN, &NB, &NN];
        for (packed, (name, patterns)) in packed.into_iter().zip(build::languages()) {
            let pieces: Vec<_> = patterns.keys().collect();
            for _ in 0..4000 {
                // Words of the pieces that patterns are for have the most of them.
                let mut word = String::new();
                for _ in 0..random(3) + 1 {
                    word.push_str(pieces[random(pieces.len())].trim_matches('.'));
                }
                let padded: Vec<char> = format!(".{word}.").chars().collect();
                let mut expected = vec![0; padded.len() + 1];
                for start in 0..padded.len() {
                    for end in start + 1..=padded.len() {
                        let piece: String = padded[start..end].iter().collect();
                        for (index, &level) in
                            patterns.get(&piece).into_iter().flatten().enumerate()
                        {
                            expected[start + index] = level.max(expected[start + index]);
                        }
                    }
                }
                let labels = padded.iter().map(|&char| packed.label(char).unwrap_or(0));
                let labels: Vec<_> = labels.collect();
                let mut levels = vec![0; padded.len() + 1];
                packed.raise(&labels, &mut levels);
                assert_eq!(levels, expected, "{name} {word}");
            }
        }
    }

    /// A word that comes again, in another language or with other limits, has the places
    /// of its own.
    #[test]
    fn kept_words_have_the_places_of_looked_up_ones() {
        let mut state = 9_u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % below
        };
        let languages = ["en", "en-GB", "nb", "nn"].map(|tag| HyphenLanguage::of(tag).unwrap());
        let patterns = build::languages();
        let pieces: Vec<_> = patterns.iter().flat_map(|(_, all)| all.keys()).collect();
        let words: Vec<String> = (0..2000)
            .map(|_| {
                let length = random(6) + 1;
                let pieces = (0..length).map(|_| pieces[random(pieces.len())].trim_matches('.'));
                pieces.collect::<String>() + ["", " ", ", "][random(3)]
            })
            .collect();
        let [mut found, mut expected] = [Vec::new(), Vec::new()];
        for _ in 0..40_000 {
            let limits = [None, Some(random(9) as u16), None];
            let hyphenation = Hyphenation::new(languages[random(4)], limits);
            let word = &words[random(words.len())];
            found.clear();
            expected.clear();
            hyphenation.find(word, &mut found);
            hyphenation.look_up(word, &mut expected);
            assert_eq!(found, expected, "{word}");
        }
    }

    /// They are all that the program gets bigger by.
    #[test]
    fn packed_patterns_are_small() {
        let packed = [&EN_US, &EN_GB, &NORWEGIAN, &NB, &NN];
        let size = |packed: &Packed| packed.entries.len() + packed.levels.len();
        let sizes = packed.map(size);
        assert!(sizes.iter().sum::<usize>() < 300_000, "{sizes:?}");
    }
}
