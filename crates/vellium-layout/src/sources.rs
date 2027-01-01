// SPDX-License-Identifier: MIT
//! The DOM text behind the characters of a paragraph's layout text, for range
//! and caret queries. Text goes into the layout mostly as it is, so what is
//! kept is where that changes and not each character.
use std::ops::Range;

use smallvec::SmallVec;
use vellium_types::{NodeId, fragment::TextRange};

/// The DOM text behind one character, which starts at `byte` of the layout
/// text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Source {
    pub byte: u32,
    pub range: TextRange,
}

/// Sources with the same distances from each to the next.
#[derive(Debug)]
struct Run {
    /// How many sources come before it.
    index: u32,
    first: Source,
    bytes: u8,
    units: u8,
}

impl Run {
    fn at(&self, place: u32) -> Source {
        let Source { byte, range } = self.first;
        let units = place * u32::from(self.units);
        Source {
            byte: byte + place * u32::from(self.bytes),
            range: TextRange {
                node: range.node,
                start_utf16: range.start_utf16 + units,
                end_utf16: range.end_utf16 + units,
            },
        }
    }

    /// Makes `next` the second source, if the distances to it can be kept.
    fn pair(&mut self, next: Source) -> bool {
        let Source { byte, range } = self.first;
        let distance = |from: u32, to: u32| u8::try_from(to.checked_sub(from)?).ok();
        let Some(bytes) = distance(byte, next.byte) else {
            return false;
        };
        let Some(units) = distance(range.start_utf16, next.range.start_utf16) else {
            return false;
        };
        (self.bytes, self.units) = (bytes, units);
        self.at(1) == next
    }
}

/// The sources of a paragraph, in the order of the text.
#[derive(Debug, Default)]
pub(crate) struct Sources {
    /// Most text is one.
    runs: SmallVec<[Run; 1]>,
    len: u32,
}

impl Sources {
    pub fn push(&mut self, source: Source) {
        let index = self.len;
        self.len += 1;
        if let Some(last) = self.runs.last_mut() {
            let place = index - last.index;
            if if place == 1 {
                last.pair(source)
            } else {
                last.at(place) == source
            } {
                return;
            }
        }
        self.runs.push(Run {
            index,
            first: source,
            bytes: 0,
            units: 0,
        });
    }

    /// Adds `count` sources from `first` on, each one byte and one unit after
    /// the one before.
    pub fn push_plain(&mut self, first: Source, count: u32) {
        let steps = Run {
            index: 0,
            first,
            bytes: 1,
            units: 1,
        };
        for place in 0..count {
            // Once there are two in a run, the others go the same way.
            let goes_on = place > 1
                && (self.runs.last()).is_some_and(|last| (last.bytes, last.units) == (1, 1));
            if goes_on {
                self.len += count - place;
                return;
            }
            self.push(steps.at(place));
        }
    }

    pub fn shrink_to_fit(&mut self) {
        self.runs.shrink_to_fit();
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where the sources of the run at `place` end.
    fn end(&self, place: usize) -> u32 {
        self.runs.get(place + 1).map_or(self.len, |next| next.index)
    }

    pub fn get(&self, index: usize) -> Option<Source> {
        let index = u32::try_from(index)
            .ok()
            .filter(|&index| index < self.len)?;
        let after = self.runs.partition_point(|run| run.index <= index);
        let run = &self.runs[after - 1];
        Some(run.at(index - run.index))
    }

    /// The first source at `byte` of the text or after it.
    pub fn at_or_after(&self, byte: usize) -> usize {
        let after = self
            .runs
            .partition_point(|run| (run.first.byte as usize) < byte);
        let Some(place) = after.checked_sub(1) else {
            return 0;
        };
        let run = &self.runs[place];
        let inside = byte - run.first.byte as usize;
        let count = (self.end(place) - run.index) as usize;
        let passed = match run.bytes {
            0 => 1,
            bytes => inside.div_ceil(usize::from(bytes)),
        };
        run.index as usize + passed.min(count)
    }

    /// Visits the sources of the characters that start in `bytes`.
    pub fn between(&self, bytes: Range<usize>, mut visit: impl FnMut(Source)) {
        let after = |run: &Run| (run.first.byte as usize) < bytes.start;
        let from = self.runs.partition_point(after).saturating_sub(1);
        for (place, run) in self.runs.iter().enumerate().skip(from) {
            let count = self.end(place) - run.index;
            let inside = bytes.start.saturating_sub(run.first.byte as usize);
            let first = match run.bytes {
                _ if inside == 0 => 0,
                0 => count,
                1 => inside as u32,
                bytes => inside.div_ceil(usize::from(bytes)) as u32,
            };
            for index in first..count {
                let source = run.at(index);
                if source.byte as usize >= bytes.end {
                    return;
                }
                visit(source);
            }
        }
    }

    /// Adds the DOM text behind `bytes`.
    pub fn push_ranges(&self, bytes: Range<usize>, ranges: &mut Vec<TextRange>) {
        let before = ranges.len();
        self.between(bytes, |Source { range, .. }| {
            if let Some(last) = ranges[before..].last_mut()
                && last.node == range.node
                && last.end_utf16 >= range.start_utf16
            {
                last.end_utf16 = last.end_utf16.max(range.end_utf16);
            } else {
                ranges.push(range);
            }
        });
    }

    /// The source of the character that starts at `byte`.
    pub fn at_byte(&self, byte: usize) -> Option<(usize, Source)> {
        let index = self.at_or_after(byte);
        let source = self.get(index)?;
        (source.byte as usize == byte).then_some((index, source))
    }

    pub fn range(&self, range: Range<usize>) -> impl DoubleEndedIterator<Item = Source> + '_ {
        let (start, end) = (range.start as u32, self.len.min(range.end as u32));
        let from = self.runs.partition_point(|run| run.index <= start);
        let from = from.saturating_sub(1);
        let to = self.runs.partition_point(|run| run.index < end).max(from);
        (from..to).flat_map(move |place| {
            let run = &self.runs[place];
            let inside = start.max(run.index)..end.min(self.end(place));
            inside.map(|index| run.at(index - run.index))
        })
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = Source> + '_ {
        self.range(0..self.len())
    }

    /// Where the sources in `range` stop to pass `test`, which none does after
    /// one that does not.
    pub fn partition(&self, range: Range<usize>, test: impl Fn(Source) -> bool) -> usize {
        let Range { mut start, mut end } = range;
        while start < end {
            let middle = start + (end - start) / 2;
            if self.get(middle).is_some_and(&test) {
                start = middle + 1;
            } else {
                end = middle;
            }
        }
        start
    }

    /// The nodes the text is from, with the sources of each. A node that others
    /// interrupt comes more than once.
    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, Range<u32>)> + '_ {
        let mut runs = self.runs.iter().peekable();
        std::iter::from_fn(move || {
            let first = runs.next()?;
            let node = first.first.range.node;
            while runs.next_if(|run| run.first.range.node == node).is_some() {}
            let end = runs.peek().map_or(self.len, |next| next.index);
            Some((node, first.index..end))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text of all widths, with collapsed and repeated characters, and marks
    /// without a source.
    fn sources(seed: u32) -> Vec<Source> {
        let mut state = seed.wrapping_mul(0x9e37_79b9) | 1;
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let (mut byte, mut unit, mut node) = (0, 0, 1);
        let mut list = Vec::new();
        let (mut width, mut units) = (1, 1);
        for _ in 0..random(60) {
            match random(12) {
                0 => (node, unit) = (node % 3 + 1, random(4)),
                1 => byte += 3,
                2 => unit += random(400),
                3 => (width, units) = [(1, 1), (2, 1), (3, 1), (4, 2), (1, 0)][random(5) as usize],
                _ => {}
            }
            list.push(Source {
                byte,
                range: TextRange {
                    node: NodeId::from_raw(node),
                    start_utf16: unit,
                    end_utf16: unit + units,
                },
            });
            byte += width;
            // A character can become more than one.
            if random(9) > 0 {
                unit += units;
            }
        }
        list
    }

    #[test]
    fn runs_answer_as_a_list_of_every_source() {
        for seed in 1..400 {
            let list = sources(seed);
            let mut runs = Sources::default();
            for &source in &list {
                runs.push(source);
            }
            let mut at_once = Sources::default();
            for steps in list.chunk_by(|a, b| {
                let range = TextRange {
                    start_utf16: a.range.start_utf16 + 1,
                    end_utf16: a.range.end_utf16 + 1,
                    ..a.range
                };
                b.byte == a.byte + 1 && b.range == range
            }) {
                at_once.push_plain(steps[0], steps.len() as u32);
            }
            assert_eq!(format!("{at_once:?}"), format!("{runs:?}"));
            assert_eq!(runs.len(), list.len());
            assert_eq!(runs.is_empty(), list.is_empty());
            assert_eq!(runs.iter().collect::<Vec<_>>(), list);
            assert_eq!(runs.get(list.len()), None);
            for index in 0..list.len() {
                assert_eq!(runs.get(index), Some(list[index]));
                let end = (index + 7).min(list.len());
                let back: Vec<_> = runs.range(index..end).rev().collect();
                assert!(back.iter().eq(list[index..end].iter().rev()));
                let test = |source: Source| source.byte < list[(index * 7) % list.len()].byte;
                assert_eq!(
                    runs.partition(index..end, test),
                    index + list[index..end].partition_point(|&source| test(source))
                );
            }
            for byte in 0..list.last().map_or(3, |last| last.byte as usize + 6) {
                let index = list.partition_point(|source| (source.byte as usize) < byte);
                assert_eq!(runs.at_or_after(byte), index);
                let source = list
                    .get(index)
                    .filter(|source| source.byte as usize == byte);
                assert_eq!(runs.at_byte(byte), source.map(|&source| (index, source)));
                for end in [byte, byte + 1, byte + 4, byte + 30] {
                    let mut between = Vec::new();
                    runs.between(byte..end, |source| between.push(source));
                    let inside = |source: &&Source| (source.byte as usize) < end;
                    assert!(between.iter().eq(list[index..].iter().take_while(inside)));
                }
            }
            let nodes: Vec<_> = list
                .chunk_by(|a, b| a.range.node == b.range.node)
                .map(|chunk| (chunk[0].range.node, chunk.len() as u32))
                .collect();
            let mut start = 0;
            for (node, range) in runs.nodes() {
                assert_eq!(range.start, start);
                start = range.end;
                let place = nodes.iter().scan(0, |at, &(node, len)| {
                    *at += len;
                    Some((node, *at))
                });
                assert!(
                    place
                        .into_iter()
                        .any(|(n, end)| (n, end) == (node, range.end))
                );
            }
            assert_eq!(start as usize, list.len());
            assert_eq!(runs.nodes().count(), nodes.len());
        }
    }

    #[test]
    fn plain_text_is_one_run() {
        let mut runs = Sources::default();
        for unit in 0..1000 {
            runs.push(Source {
                byte: unit,
                range: TextRange {
                    node: NodeId::from_raw(1),
                    start_utf16: unit,
                    end_utf16: unit + 1,
                },
            });
        }
        assert_eq!(runs.runs.len(), 1);
    }
}
