// SPDX-License-Identifier: MIT
//! On which side of an inline box each of its edges goes in text of both
//! directions. The characters that stand for the edges have no direction, so
//! they need marks beside them that keep them next to what is in the box.
use std::ops::Range;

use parley::BaseDirection;
use parley_engine::{Analysis, AnalysisDataSources, AnalysisOptions, Analyzer};

use crate::line_breaks::OBJECT;

/// An inline box, as bytes in the text without any edges. An end of a box
/// that is in another paragraph is `None`.
#[derive(Clone, Copy, Debug)]
pub struct EdgedBox {
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub rtl: bool,
}

/// Where the edges of a box go.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeSides {
    /// Whether the left edge comes first in the text.
    pub left_first: bool,
    /// The mark on both sides of the first edge and of the last one.
    pub marks: [Option<char>; 2],
}

const LEFT_TO_RIGHT: char = '\u{200e}';
const RIGHT_TO_LEFT: char = '\u{200f}';

/// Parts that would be deeper than this keep the level around them.
const DEEPEST: u8 = 125;

fn levels(text: &str, base_direction: BaseDirection) -> (Vec<u8>, u8) {
    let mut analysis = Analysis::new();
    Analyzer::new().analyze(
        text,
        &AnalysisOptions {
            base_direction,
            ..Default::default()
        },
        &mut analysis,
        &AnalysisDataSources::default(),
    );
    let base = analysis.paragraph_level().to_u8();
    let mut levels: Vec<_> = analysis.bidi_levels().iter().map(|l| l.to_u8()).collect();
    levels.resize(text.chars().count(), base);
    (levels, base)
}

/// Finds the sides of the edges of `boxes`, outer ones first.
///
/// A box starts on the side that its own direction says, where the text lets
/// it. In a run of text in the other direction the box goes along with the run.
pub fn edge_sides(text: &str, base: BaseDirection, boxes: &[EdgedBox]) -> Vec<EdgeSides> {
    let paragraph = Paragraph::new(text, base);
    let sides: Vec<_> = boxes.iter().map(|&edged| paragraph.sides(edged)).collect();
    if paragraph.keeps_order(base, boxes, &sides) {
        return sides;
    }
    let plain = |edged: &EdgedBox| EdgeSides {
        left_first: !edged.rtl,
        marks: [None; 2],
    };
    boxes.iter().map(plain).collect()
}

struct Paragraph {
    chars: Vec<(usize, char)>,
    levels: Vec<u8>,
    /// The level of the isolate or embedding around each place between two
    /// characters.
    bases: Vec<u8>,
}

/// Whether this starts a part with a direction of its own, and which.
fn opens(char: char) -> Option<Option<bool>> {
    match char {
        '\u{2066}' | '\u{202a}' | '\u{202d}' => Some(Some(false)),
        '\u{2067}' | '\u{202b}' | '\u{202e}' => Some(Some(true)),
        '\u{2068}' => Some(None),
        _ => None,
    }
}

fn closes(char: char) -> bool {
    matches!(char, '\u{2069}' | '\u{202c}')
}

impl Paragraph {
    fn new(text: &str, base: BaseDirection) -> Self {
        let chars: Vec<_> = text.char_indices().collect();
        let (levels, base) = levels(text, base);
        let mut stack = vec![base];
        let mut bases = vec![base];
        for (index, &(_, char)) in chars.iter().enumerate() {
            let around = stack[stack.len() - 1];
            if let Some(rtl) = opens(char) {
                // The first letter decides for the isolate that has no direction.
                let rtl = rtl.unwrap_or_else(|| {
                    let inside = levels[index + 1..].iter().zip(&chars[index + 1..]);
                    let mut inside = inside.take_while(|(_, (_, char))| !closes(*char));
                    inside.any(|(&level, _)| level == (around + 1) | 1)
                });
                let level = if rtl {
                    (around + 1) | 1
                } else {
                    (around + 2) & !1
                };
                stack.push(if level > DEEPEST { around } else { level });
            } else if closes(char) && stack.len() > 1 {
                stack.pop();
            }
            bases.push(stack[stack.len() - 1]);
        }
        Self {
            chars,
            levels,
            bases,
        }
    }

    /// The index of the character at a byte.
    fn index(&self, byte: usize) -> usize {
        self.chars.partition_point(|&(at, _)| at < byte)
    }

    /// The levels before and after a place.
    fn beside(&self, place: usize) -> [u8; 2] {
        let base = self.bases[place];
        let before = place.checked_sub(1).map_or(base, |index| {
            let char = self.chars[index].1;
            match opens(char).is_some() || char == '\n' {
                true => base,
                false => self.levels[index],
            }
        });
        let after =
            self.chars
                .get(place)
                .map_or(base, |&(_, char)| match closes(char) || char == '\n' {
                    true => base,
                    false => self.levels[place],
                });
        [before, after]
    }

    fn sides(&self, edged: EdgedBox) -> EdgeSides {
        let places = [edged.start, edged.end].map(|byte| byte.map(|byte| self.index(byte)));
        let inside: Range<usize> = places[0].unwrap_or(0)
            ..places[1]
                .unwrap_or(self.chars.len())
                .max(places[0].unwrap_or(0));
        let control = |&index: &usize| {
            let char = self.chars[index].1;
            matches!(char, '\u{202a}'..='\u{202e}')
        };
        let lowest = inside
            .filter(|index| !control(index))
            .map(|index| self.levels[index])
            .min();
        if let ([Some(place), Some(_)], None) = (places, lowest) {
            // With nothing in it, it goes along with what comes after it.
            let [_, level] = self.beside(place);
            return EdgeSides {
                left_first: level % 2 == 0,
                marks: [mark(Some(level)); 2],
            };
        }
        let ranges = places.map(|place| {
            place.map(|place| {
                let [before, after] = self.beside(place);
                [before.min(after), before.max(after)]
            })
        });
        // An edge can only take a level between those beside it, or it would
        // split a run of text.
        let own = |range: Option<[u8; 2]>| {
            range.map(|[low, high]| {
                let level = low + u8::from((low % 2 == 1) != edged.rtl);
                (level <= high && lowest.is_none_or(|lowest| level <= lowest)).then_some(level)
            })
        };
        let level = match ranges.map(own) {
            [Some(None), _] | [_, Some(None)] => {
                let first = ranges.into_iter().flatten().next().map(|[low, _]| low);
                let run = lowest.or(first).unwrap_or(0);
                let level = |range: Option<[u8; 2]>| range.map(|[low, high]| run.clamp(low, high));
                return EdgeSides {
                    left_first: run % 2 == 0,
                    marks: ranges.map(level).map(mark),
                };
            }
            levels => levels.map(Option::flatten),
        };
        EdgeSides {
            left_first: !edged.rtl,
            marks: level.map(mark),
        }
    }

    /// Whether all characters stay where they are with the edges and marks.
    fn keeps_order(&self, base: BaseDirection, boxes: &[EdgedBox], sides: &[EdgeSides]) -> bool {
        let mut added = vec![Vec::new(); self.chars.len() + 1];
        for (edged, sides) in boxes.iter().zip(sides) {
            for (byte, mark) in [edged.start, edged.end].into_iter().zip(sides.marks) {
                if let (Some(byte), Some(mark)) = (byte, mark) {
                    added[self.index(byte)].extend([mark, OBJECT, mark]);
                }
            }
        }
        let mut text = String::new();
        let mut kept = Vec::new();
        for (index, added) in added.into_iter().enumerate() {
            kept.extend(added.iter().map(|_| None));
            text.extend(added);
            if let Some(&(_, char)) = self.chars.get(index) {
                text.push(char);
                kept.push(Some(self.levels[index]));
            }
        }
        let (levels, _) = levels(&text, base);
        let mut pairs = kept.iter().zip(&levels);
        pairs.all(|(old, new)| old.is_none_or(|old| old == *new))
    }
}

fn mark(level: Option<u8>) -> Option<char> {
    level.map(|level| match level % 2 {
        0 => LEFT_TO_RIGHT,
        _ => RIGHT_TO_LEFT,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(` and `)` are the ends of a box.
    fn sides(text: &str, base: BaseDirection, rtl: bool) -> (bool, String) {
        let at = |char| text.find(char);
        let edged = EdgedBox {
            start: at('('),
            end: at(')').map(|at| at - usize::from(text[..at].contains('('))),
            rtl,
        };
        let plain = text.replace(['(', ')'], "");
        let [sides] = edge_sides(&plain, base, &[edged])[..] else {
            panic!("one box")
        };
        let names = sides.marks.iter().flatten();
        let names = names.map(|&mark| if mark == LEFT_TO_RIGHT { 'l' } else { 'r' });
        (sides.left_first, names.collect())
    }

    #[test]
    fn edges_go_along_with_the_text_in_the_box() {
        use BaseDirection::{Ltr, Rtl};
        for (text, base, rtl, expected) in [
            // The text around it goes from the left, so the box does too.
            ("every (note)", Rtl, true, (true, "ll")),
            ("every (note) end", Rtl, true, (true, "ll")),
            // At the start of a line it has its own direction.
            ("(note)", Rtl, true, (false, "rr")),
            ("(note שלום b)", Rtl, true, (false, "rr")),
            ("שלום (עולם)", Rtl, true, (false, "rr")),
            ("a (שלום) b", Ltr, false, (true, "ll")),
            ("שלום (עולם) שלום", Ltr, false, (false, "rr")),
            ("a()b", Rtl, true, (true, "ll")),
            ("()b", Rtl, true, (true, "ll")),
            ("a()", Rtl, true, (false, "rr")),
            ("()", Ltr, true, (true, "ll")),
            ("note)", Rtl, true, (false, "r")),
            (
                "every \u{2066}(note שלום)\u{2069} b",
                Rtl,
                false,
                (true, "ll"),
            ),
        ] {
            let (left_first, marks) = expected;
            assert_eq!(sides(text, base, rtl), (left_first, marks.into()), "{text}");
        }
    }

    #[test]
    fn a_box_in_very_deep_parts_has_sides() {
        for open in ['\u{2066}', '\u{2067}', '\u{202b}'] {
            let text = String::from(open).repeat(300) + "(note)";
            let (left_first, marks) = sides(&text, BaseDirection::Ltr, false);
            assert_eq!((left_first, marks.as_str()), (true, "ll"));
        }
    }
}
