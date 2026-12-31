// SPDX-License-Identifier: MIT
//! Packs the hyphenation patterns in `hyphens/` for `src/hyphens.rs`, which says how
//! they are read.
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    path::Path,
};

/// The patterns of a language: the levels between the letters of each piece of a word.
/// A `.` is the start or the end of the word.
pub type Patterns = BTreeMap<String, Vec<u8>>;

/// The levels of a word that a file lists as a whole, which no pattern reaches.
const BREAK: u8 = 11;
const NO_BREAK: u8 = 10;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=hyphens");
    let out = env::var("OUT_DIR").expect("a build script");
    for (name, patterns) in languages() {
        let path = Path::new(&out).join(format!("{name}.hyphens"));
        fs::write(path, pack(&patterns)).expect("a packed file");
    }
}

/// The patterns that Chromium has.
pub fn languages() -> [(&'static str, Patterns); 5] {
    let with_words = |name| {
        let (mut patterns, words) = read(name);
        patterns.extend(words);
        patterns
    };
    [
        ("en-us", with_words("en-us")),
        ("en-gb", with_words("en-gb")),
        // Both kinds of Norwegian have these, each with words of its own. Chromium has
        // not the words in this file.
        ("no", read("no").0),
        ("nb", with_words("nb")),
        ("nn", with_words("nn")),
    ]
}

/// The patterns in a file and the words it lists with their hyphens.
fn read(name: &str) -> (Patterns, Patterns) {
    let text = fs::read_to_string(format!("hyphens/hyph-{name}.tex")).expect("a pattern file");
    // Chromium has the American patterns of TeX itself, without those added to them.
    let end = text.find("% hyphen.tex patterns end here");
    let own = &text[..end.unwrap_or(text.len())];
    let patterns = entries(own, "\\patterns")
        .iter()
        .map(|own| parse(own))
        .collect();
    let words = entries(&text, "\\hyphenation")
        .iter()
        .map(|own| whole(own))
        .collect();
    (patterns, words)
}

/// The entries in the braces after a TeX command.
fn entries(text: &str, command: &str) -> Vec<String> {
    let lines = text
        .lines()
        .map(|line| line.split('%').next().unwrap_or_default());
    let text = lines.collect::<Vec<_>>().join("\n");
    let Some((_, list)) = text.split_once(command) else {
        return Vec::new();
    };
    let list = list.trim_start().trim_start_matches('{');
    let list = list.split('}').next().unwrap_or_default();
    list.split_whitespace().map(str::to_owned).collect()
}

/// The letters and levels of a pattern such as `.ach4` or `1b2l`.
fn parse(pattern: &str) -> (String, Vec<u8>) {
    let mut letters = String::new();
    let mut levels = vec![0];
    for char in pattern.chars() {
        match char.to_digit(10) {
            Some(level) => *levels.last_mut().expect("a place") = level as u8,
            None => {
                letters.push(char);
                levels.push(0);
            }
        }
    }
    (letters, levels)
}

/// The same for a word that is written with its hyphens.
fn whole(word: &str) -> (String, Vec<u8>) {
    let mut letters = String::from(".");
    let mut levels = vec![0, NO_BREAK];
    for char in word.chars() {
        if char == '-' {
            *levels.last_mut().expect("a place") = BREAK;
        } else {
            letters.push(char);
            levels.push(NO_BREAK);
        }
    }
    letters.push('.');
    levels.push(0);
    (letters, levels)
}

#[derive(Default)]
struct Node {
    levels: Option<Vec<u8>>,
    children: BTreeMap<u8, Node>,
}

/// What follows a letter: the labels of the letters, their levels and what follows them.
type List = Vec<(u8, u16, u32)>;

#[derive(Default)]
struct Packer {
    /// Where each list of letters is, to have the same one once.
    lists: HashMap<List, u32>,
    entries: Vec<u8>,
    levels: Vec<u8>,
    places: HashMap<Vec<u8>, u16>,
}

fn pack(patterns: &Patterns) -> Vec<u8> {
    let mut letters: Vec<char> = patterns
        .keys()
        .flat_map(|letters| letters.chars())
        .collect();
    letters.push('.');
    letters.sort_unstable();
    letters.dedup();
    assert!(letters.len() < 128 && letters[0] == '.');
    let mut root = Node::default();
    for (piece, levels) in patterns {
        let mut node = &mut root;
        for char in piece.chars() {
            let label = letters.binary_search(&char).expect("a letter") as u8;
            node = node.children.entry(label).or_default();
        }
        node.levels = Some(levels.clone());
    }
    let mut packer = Packer {
        // An empty list and no levels are at 0.
        entries: vec![0; ENTRY],
        levels: vec![0],
        ..Packer::default()
    };
    let start = packer.add(&root);
    let mut packed = vec![letters.len() as u8];
    for letter in letters {
        packed.extend((letter as u16).to_le_bytes());
    }
    packed.extend((packer.entries.len() as u32).to_le_bytes());
    packed.extend(start.to_le_bytes());
    packed.extend(packer.entries);
    packed.extend(packer.levels);
    packed
}

/// The bytes of a letter in a list.
const ENTRY: usize = 5;

impl Packer {
    /// Adds what follows a node and gives its place.
    fn add(&mut self, node: &Node) -> u32 {
        if node.children.is_empty() {
            return 0;
        }
        let list: List = node
            .children
            .iter()
            .map(|(&label, child)| (label, self.place_levels(child), self.add(child)))
            .collect();
        if let Some(&place) = self.lists.get(&list) {
            return place;
        }
        let place = (self.entries.len() / ENTRY) as u32;
        assert!(place + (list.len() as u32) < 1 << 18);
        for (index, &(label, levels, next)) in list.iter().enumerate() {
            let last = u8::from(index + 1 == list.len()) << 7;
            assert!(levels < 1 << 14);
            self.entries.push(label | last);
            self.entries
                .extend((next | u32::from(levels) << 18).to_le_bytes());
        }
        self.lists.insert(list, place);
        place
    }

    /// The place of the levels of a pattern, which begin with how many there are and
    /// how far the first is before the end of the piece.
    fn place_levels(&mut self, node: &Node) -> u16 {
        let Some(levels) = &node.levels else { return 0 };
        let first = levels.iter().position(|&level| level != 0);
        let Some(first) = first else { return 0 };
        let last = levels.iter().rposition(|&level| level != 0).expect("one");
        let mut packed = vec![(last - first + 1) as u8, (levels.len() - 1 - first) as u8];
        packed.extend(&levels[first..=last]);
        if let Some(&place) = self.places.get(&packed) {
            return place;
        }
        let place = u16::try_from(self.levels.len()).expect("few levels");
        self.levels.extend(&packed);
        self.places.insert(packed, place);
        place
    }
}
