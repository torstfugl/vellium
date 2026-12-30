// SPDX-License-Identifier: MIT
//! Where lines can wrap: in ASCII as in Chromium, and around the edges of inline
//! boxes.
use std::ops::Range;

use parley::{Brush, LineBreak, LineBreakContext, TextStyle, WhiteSpaceCollapse, WordBreak};
use parley_engine::{
    Analysis, AnalysisDataSources, AnalysisOptions, Analyzer, LineBreakConfig,
    break_overrides::CHROMIUM_LINE_BREAK_OVERRIDE,
};

/// The character of a box in the text of a paragraph.
pub(crate) const OBJECT: char = '\u{fffc}';
/// A combining mark as long as `OBJECT`. Lines wrap around one as if it was
/// not there.
const MARK: char = '\u{20d0}';

/// Whether a line can wrap at some byte offsets, in their order.
#[derive(Clone, Debug, Default, PartialEq)]
struct Wraps(Vec<(usize, bool)>);

impl Wraps {
    fn get(&self, byte: usize) -> Option<bool> {
        let (first, last) = (self.0.first()?.0, self.0.last()?.0);
        if !(first..=last).contains(&byte) {
            return None;
        }
        let place = self.0.binary_search_by_key(&byte, |wrap| wrap.0).ok()?;
        Some(self.0[place].1)
    }
}

/// Where lines can wrap that the rules built in do not say.
#[derive(Clone, Debug)]
pub struct LineBreaks {
    edges: Wraps,
    /// Where lines can wrap beside a quotation mark.
    quotes: Vec<usize>,
    anywhere: Vec<Range<usize>>,
    /// Where soft hyphens do nothing.
    unhyphenated: Vec<Range<usize>>,
}

impl LineBreaks {
    /// `edges` has the offset of each edge of an inline box in the text and
    /// whether it starts a box. `spans` has the styles of the text, in order.
    pub fn new<'a, B: Brush + 'a>(
        text: &str,
        edges: &[(usize, bool)],
        spans: impl Iterator<Item = (Range<usize>, &'a TextStyle<'static, 'static, B>)>,
    ) -> Self {
        let mut breaks = Self {
            edges: Wraps::default(),
            quotes: wraps_at_quotes(text),
            anywhere: Vec::new(),
            unhyphenated: Vec::new(),
        };
        let mut styles = Vec::new();
        for (range, style) in spans {
            if style.word_break == WordBreak::BreakAll || style.line_break == LineBreak::Anywhere {
                breaks.anywhere.push(breaks_after(text, &range));
            }
            if !style.soft_hyphens {
                breaks.unhyphenated.push(range.clone());
            }
            if !edges.is_empty() {
                styles.push((range, style));
            }
        }
        if !edges.is_empty() {
            breaks.edges = wraps_beside_words(text, edges, &styles)
                .unwrap_or_else(|| wraps_at_edges(text, edges, styles, &breaks));
        }
        breaks
    }

    /// Whether lines can wrap at an offset, unless that is up to Unicode.
    pub fn at(&self, context: LineBreakContext) -> Option<bool> {
        self.edges
            .get(context.byte)
            .or_else(|| self.in_text(context))
    }

    fn in_text(&self, context: LineBreakContext) -> Option<bool> {
        if context.before == '\u{ad}' {
            let at = context.byte - 1;
            let holds = |range: &Range<usize>| range.contains(&at);
            let hyphenates = !self.unhyphenated.iter().any(holds);
            return (!hyphenates || context.after.is_alphabetic()).then_some(hyphenates);
        }
        if self.quotes.binary_search(&context.byte).is_ok() {
            return Some(true);
        }
        self.in_ascii(context)
    }

    /// Chromium has a table for ASCII, such as for the parts of an address.
    /// `break-all` and `anywhere` only add to it.
    fn in_ascii(&self, context: LineBreakContext) -> Option<bool> {
        CHROMIUM_LINE_BREAK_OVERRIDE(context).filter(|&wraps| {
            wraps
                || self
                    .anywhere
                    .iter()
                    .all(|range| !range.contains(&context.byte))
        })
    }
}

/// Where the breaks are that go by the style of the text in `range`. As in
/// Chromium, that is the text before a break, whatever edges are between.
fn breaks_after(text: &str, range: &Range<usize>) -> Range<usize> {
    let next = |at: usize| {
        let mut chars = text[at..].char_indices();
        let after = chars.find(|&(_, char)| char != MARK && char != OBJECT);
        after.map_or(text.len(), |(offset, char)| at + offset + char.len_utf8())
    };
    let start = if range.start == 0 {
        0
    } else {
        next(range.start)
    };
    start..next(range.end)
}

/// Whether a line can wrap at each byte offset next to an edge of an inline
/// box. Like Chromium, this looks at the text without the edges, and wraps
/// after the ones that end a box and ahead of the ones that start one.
fn wraps_at_edges<B: Brush>(
    text: &str,
    edges: &[(usize, bool)],
    spans: Vec<(Range<usize>, &TextStyle<'_, '_, B>)>,
    breaks: &LineBreaks,
) -> Wraps {
    let mut wraps = Vec::new();
    let mut plain = text.to_owned();
    for &(at, _) in edges {
        plain.replace_range(at..at + OBJECT.len_utf8(), MARK.encode_utf8(&mut [0; 4]));
    }
    let config = |style: &TextStyle<'_, '_, B>| LineBreakConfig {
        word_break: style.word_break,
        line_break: style.line_break,
        language: style.locale,
    };
    let mut configs = Vec::new();
    let mut break_spaces = Vec::new();
    for (range, style) in spans {
        if style.white_space_collapse == WhiteSpaceCollapse::BreakSpaces {
            break_spaces.push(range.clone());
        }
        let range = breaks_after(&plain, &range);
        if !range.is_empty() {
            configs.push((range, config(style)));
        }
    }
    let (breaks, around) = (breaks.clone(), plain.clone());
    let in_text = move |mut context: LineBreakContext| {
        if context.before == MARK {
            let mut before = around[..context.byte]
                .char_indices()
                .rev()
                .filter(|&(_, char)| char != MARK);
            let (at, char) = before.next()?;
            context.byte = at + char.len_utf8();
            context.before = char;
            context.before_before = before.next().map(|(_, char)| char);
        }
        breaks.in_text(context)
    };
    let mut analysis = Analysis::new();
    Analyzer::new().analyze(
        &plain,
        &AnalysisOptions {
            line_break: &configs,
            break_spaces: &break_spaces,
            line_break_override: Some(&in_text),
            ..Default::default()
        },
        &mut analysis,
        &AnalysisDataSources::default(),
    );
    let mut before = None;
    // The offsets since the last character that is not an edge or a bidi
    // control, whether one of them is an edge, whether lines can wrap at one,
    // and the first that is not at the end of a box.
    let mut gap = Vec::new();
    let mut has_edge = false;
    let mut can_wrap = false;
    let mut place = None;
    let mut edges = edges.iter().peekable();
    for ((at, char), info) in text.char_indices().zip(analysis.char_info()) {
        // The mark ahead of an edge that ends a box goes with it.
        let ends_next = matches!(char, '\u{200e}' | '\u{200f}')
            && edges
                .peek()
                .is_some_and(|&&(edge, starts)| edge == at + char.len_utf8() && !starts);
        let edge = edges.next_if(|edge| edge.0 == at);
        gap.push(at);
        can_wrap |= info.is_soft_wrap_opportunity();
        let ends = match edge {
            Some(&(_, starts)) => !starts,
            None => ends_next || matches!(char, '\u{202c}' | '\u{2069}'),
        };
        if !ends {
            place.get_or_insert(at);
        }
        has_edge |= edge.is_some();
        if edge.is_some() || is_control(char) {
            continue;
        }
        if has_edge {
            let can_wrap = before.is_some_and(|before| {
                char != '\n' && (can_wrap || before == OBJECT || char == OBJECT)
            });
            wraps.extend(gap.iter().map(|&at| (at, can_wrap && Some(at) == place)));
        }
        before = Some(char);
        gap.clear();
        (has_edge, can_wrap, place) = (false, false, None);
    }
    if has_edge {
        wraps.extend(gap.into_iter().map(|at| (at, false)));
    }
    Wraps(wraps)
}

/// [`wraps_at_edges`] where all edges are between words of plain letters and
/// digits, with a space on one side at most, which needs no analysis of the
/// text.
fn wraps_beside_words<B: Brush>(
    text: &str,
    edges: &[(usize, bool)],
    spans: &[(Range<usize>, &TextStyle<'_, '_, B>)],
) -> Option<Wraps> {
    let usual = |(_, style): &(_, &TextStyle<'_, '_, B>)| {
        style.word_break == WordBreak::Normal
            && style.line_break != LineBreak::Anywhere
            && style.white_space_collapse != WhiteSpaceCollapse::BreakSpaces
    };
    if !spans.iter().all(usual) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut wraps = Vec::with_capacity(edges.len() + 4);
    let mut edges = edges.iter().copied().peekable();
    while let Some((start, starts)) = edges.next() {
        // The edges beside each other, and the first that starts a box.
        let mut end = start + OBJECT.len_utf8();
        let mut place = starts.then_some(start);
        while let Some((at, starts)) = edges.next_if(|edge| edge.0 == end) {
            end = at + OBJECT.len_utf8();
            place = place.or(starts.then_some(at));
        }
        let word = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_alphanumeric);
        let space = bytes[..start].last() == Some(&b' ');
        let before = start.checked_sub(1 + usize::from(space))?;
        // A line does not wrap ahead of a space.
        let goes_on = !space && bytes.get(end) == Some(&b' ');
        if !word(before) || !word(end) && !goes_on {
            return None;
        }
        let place = place.unwrap_or(end);
        let gap = (start..end).step_by(OBJECT.len_utf8()).chain([end]);
        wraps.extend(gap.map(|at| (at, space && at == place)));
    }
    Some(Wraps(wraps))
}

/// Between East Asian text, lines wrap before a quotation mark that starts a quote
/// and after one that ends it (UAX #14, LB19 and LB19a).
fn wraps_at_quotes(text: &str) -> Vec<usize> {
    let mut wraps = Vec::new();
    // All of them begin with this byte.
    if !text.as_bytes().contains(&0xe2) {
        return wraps;
    }
    let mut before = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, char)) = chars.next() {
        if is_quote(char)
            && before.is_some_and(is_east_asian)
            && let Some(&(next, after)) = chars.peek()
            && is_east_asian(after)
        {
            let starts = matches!(char, '\u{2018}' | '\u{201c}');
            let sticks = match starts {
                true => before.is_some_and(is_opening),
                false => is_closing(after),
            };
            if !sticks {
                wraps.push(if starts { at } else { next });
            }
        }
        before = Some(char);
    }
    wraps
}

fn is_quote(char: char) -> bool {
    matches!(char, '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}')
}

/// Whether a character is as wide as an ideograph.
fn is_east_asian(char: char) -> bool {
    matches!(
        char,
        '\u{1100}'..='\u{115f}'
            | '\u{2e80}'..='\u{303e}'
            | '\u{3041}'..='\u{a4cf}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{f900}'..='\u{faff}'
            | '\u{fe30}'..='\u{fe6f}'
            | '\u{ff01}'..='\u{ffdc}'
            | '\u{20000}'..='\u{3fffd}'
    )
}

/// Whether an East Asian character keeps what follows on its line.
fn is_opening(char: char) -> bool {
    "\u{3008}\u{300a}\u{300c}\u{300e}\u{3010}\u{3014}\u{3016}\u{3018}\u{301a}\u{301d}\u{ff08}\u{ff3b}\u{ff5b}\u{ff5f}\u{ff62}"
        .contains(char)
}

/// Whether an East Asian character stays on the line of what is before it.
fn is_closing(char: char) -> bool {
    !is_opening(char)
        && matches!(
            char,
            '\u{3001}'..='\u{3003}'
                | '\u{3005}'
                | '\u{3008}'..='\u{3011}'
                | '\u{3014}'..='\u{301f}'
                | '\u{303b}'
                | '\u{309b}'..='\u{309e}'
                | '\u{30a0}'
                | '\u{30fb}' | '\u{30fd}' | '\u{30fe}'
                | '\u{ff01}'
                | '\u{ff08}' | '\u{ff09}' | '\u{ff0c}' | '\u{ff0e}'
                | '\u{ff1a}' | '\u{ff1b}' | '\u{ff1f}'
                | '\u{ff3b}' | '\u{ff3d}' | '\u{ff5b}' | '\u{ff5d}'
                | '\u{ff5f}'..='\u{ff65}'
        )
}

/// Whether this only sets the direction of the text around it.
fn is_control(char: char) -> bool {
    matches!(
        char,
        '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The offsets where a line can wrap. `(` and `)` are the edges.
    fn wraps(text: &str) -> Vec<usize> {
        let mut edges = Vec::new();
        let mut plain = String::new();
        for char in text.chars() {
            match char {
                '(' | ')' => {
                    edges.push((plain.len(), char == '('));
                    plain.push(OBJECT);
                }
                char => plain.push(char),
            }
        }
        let style = TextStyle::<[u8; 4]>::default();
        let spans = std::iter::once((0..plain.len(), &style));
        let wraps = LineBreaks::new(&plain, &edges, spans).edges.0;
        let wraps = wraps.into_iter().filter(|wrap| wrap.1);
        wraps.map(|(at, _)| at).collect()
    }

    /// Between plain words the analysis finds nothing else.
    #[test]
    fn edges_beside_words_need_no_analysis() {
        let mut state = 7_u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % below
        };
        let mut plain = 0;
        for _ in 0..20_000 {
            let mut text = String::new();
            let mut edges = Vec::new();
            for _ in 0..random(12) + 1 {
                match random(9) {
                    0..=2 => {
                        edges.push((text.len(), random(2) == 0));
                        text.push(OBJECT);
                    }
                    3 | 4 => text.push(' '),
                    5 if random(3) == 0 => {
                        text.push(['-', '.', '(', '漢', '"'][random(5) as usize])
                    }
                    _ => text.push(['a', 'Z', '7'][random(3) as usize]),
                }
            }
            let style = TextStyle::<[u8; 4]> {
                line_break: [LineBreak::Strict, LineBreak::Loose][random(2) as usize],
                word_break: [WordBreak::Normal, WordBreak::BreakAll][random(2) as usize],
                ..TextStyle::default()
            };
            let spans = vec![(0..text.len(), &style)];
            if let Some(wraps) = wraps_beside_words(&text, &edges, &spans) {
                plain += usize::from(!edges.is_empty());
                let breaks = LineBreaks::new::<[u8; 4]>(&text, &[], std::iter::empty());
                let analyzed = wraps_at_edges(&text, &edges, spans, &breaks);
                assert_eq!(wraps, analyzed, "{text:?} {edges:?}");
            }
        }
        assert!(plain > 500, "{plain}");
    }

    #[test]
    fn lines_wrap_outside_the_edges() {
        for (text, expected) in [
            ("a (b) c", vec![2]),
            ("a(b)c", vec![]),
            ("a\u{ad}(b)", vec![3]),
            ("(a\u{ad})b", vec![9]),
            ("a-(b)", vec![2]),
            ("(a) (b)", vec![8]),
            ("漢(字)漢", vec![3, 12]),
            ("漢()字", vec![3]),
            ("漢(字)(漢)", vec![3, 12]),
            // A space at the end of a box stays with it.
            ("(a )b", vec![8]),
            // The object is an atomic box here.
            ("a(\u{fffc})b", vec![1, 10]),
            ("a\n(b)\nc", vec![]),
            ("a \u{2067}(b)\u{2069} c", vec![2]),
            ("(漢\u{200e})\u{200e}字", vec![12]),
        ] {
            assert_eq!(wraps(text), expected, "{text}");
        }
    }
}
