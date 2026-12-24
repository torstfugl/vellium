// SPDX-License-Identifier: MIT
//! Where lines can wrap around the edges of inline boxes.
use std::{collections::HashMap, ops::Range};

use parley::{Brush, TextStyle, WhiteSpaceCollapse};
use parley_engine::{Analysis, AnalysisDataSources, AnalysisOptions, Analyzer, LineBreakConfig};

/// The character of a box in the text of a paragraph.
pub(crate) const OBJECT: char = '\u{fffc}';
/// A combining mark as long as `OBJECT`. Lines wrap around one as if it was
/// not there.
const MARK: &str = "\u{20d0}";

/// Whether a line can wrap at each byte offset next to an edge of an inline
/// box. Like Chromium, this looks at the text without the edges, and wraps
/// after the ones that end a box and ahead of the ones that start one.
///
/// `edges` has the offset of each edge in the text and whether it starts a
/// box. `spans` has the styles of the text, in order.
pub fn wraps_at_edges<B: Brush>(
    text: &str,
    edges: &[(usize, bool)],
    spans: &[(Range<usize>, TextStyle<'_, '_, B>)],
) -> HashMap<usize, bool> {
    let mut wraps = HashMap::new();
    if edges.is_empty() {
        return wraps;
    }
    let mut plain = text.to_owned();
    for &(at, _) in edges {
        plain.replace_range(at..at + OBJECT.len_utf8(), MARK);
    }
    let config = |style: &TextStyle<'_, '_, B>| LineBreakConfig {
        word_break: style.word_break,
        line_break: style.line_break,
        language: style.locale,
    };
    let configs: Vec<_> = spans
        .iter()
        .map(|(range, style)| (range.clone(), config(style)))
        .collect();
    let break_spaces: Vec<_> = spans
        .iter()
        .filter(|(_, style)| style.white_space_collapse == WhiteSpaceCollapse::BreakSpaces)
        .map(|(range, _)| range.clone())
        .collect();
    let mut analysis = Analysis::new();
    Analyzer::new().analyze(
        &plain,
        &AnalysisOptions {
            line_break: &configs,
            break_spaces: &break_spaces,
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
    wraps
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
        let wraps = wraps_at_edges(&plain, &edges, &[(0..plain.len(), style)]);
        let mut wraps: Vec<_> = wraps.into_iter().filter(|wrap| wrap.1).collect();
        wraps.sort_unstable();
        wraps.into_iter().map(|(at, _)| at).collect()
    }

    #[test]
    fn lines_wrap_outside_the_edges() {
        for (text, expected) in [
            ("a (b) c", vec![2]),
            ("a(b)c", vec![]),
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
