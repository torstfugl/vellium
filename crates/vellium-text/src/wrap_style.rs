// SPDX-License-Identifier: MIT
//! `text-wrap-style` as in Chromium. Both `balance` and `pretty` choose the
//! breaks that leave the least space, by the sum of the squares of what each
//! line has left, and avoid a word alone on the last line.
use parley::{BreakReason, Brush, Layout, YieldData};
use style::{properties::ComputedValues, values::specified::TextAlignKeyword};

/// How to choose between the places where lines can wrap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WrapStyle {
    /// Fills each line before the next one.
    Fill,
    /// Makes all lines about as long, if there are few.
    Balance,
    /// Gives a last line with a single short word more text.
    Pretty,
}

/// How wide each line of a text can be. A float can take some of the room of the
/// first ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineWidths {
    pub first: f32,
    /// How many lines are as wide as `first`.
    pub count: usize,
    pub rest: f32,
}

impl LineWidths {
    pub fn all(width: f32) -> Self {
        Self {
            first: width,
            count: 0,
            rest: width,
        }
    }

    pub fn of(&self, line: usize) -> f32 {
        if line < self.count {
            self.first
        } else {
            self.rest
        }
    }
}

/// Chromium balances no more lines than this.
const MOST_BALANCED: usize = 6;
/// The lines at the end that `pretty` breaks again.
const PRETTY_LINES: usize = 4;
/// What a hyphen costs in balanced lines, for each pixel of the font size and of the width
/// of the lines, and that in justified text.
const HYPHEN: f64 = 2.0;
const JUSTIFIED_HYPHEN: f64 = 0.5;
/// What hyphens and lines cost in `pretty` ones, in hyphens of balanced lines.
const PRETTY_HYPHEN: f64 = 3.0;
const PRETTY_LINE: f64 = 8.0;
/// Widths are sums that each round.
const ROUNDING: f32 = 0.01;

/// Text that lines cannot wrap in, or a line of such pieces.
#[derive(Clone, Copy, Debug)]
struct Piece {
    /// How wide it is without a hyphen.
    advance: f32,
    /// How wide the hyphen is that it has at the end of a line.
    hyphen: Option<f32>,
    /// Whether that is a soft hyphen, which is in the text.
    is_soft: bool,
    /// The part of it that is no longer there at the end of a line.
    hanging: f32,
    /// What the line that starts with it is indented by.
    indent: f32,
    reason: BreakReason,
}

impl Piece {
    /// How wide it is as a line.
    fn width(&self) -> f32 {
        self.advance - self.hanging + self.hyphen.unwrap_or(0.0)
    }
}

/// What a hyphen costs in lines of `style`, for each pixel of their width.
pub fn hyphen_cost(style: &ComputedValues) -> f64 {
    let cost = match style.get_inherited_text().text_align {
        TextAlignKeyword::Justify => JUSTIFIED_HYPHEN,
        _ => HYPHEN,
    };
    cost * f64::from(style.get_font().font_size.used_size.0.px())
}

/// Breaks the lines of a text. Without a limit they end only at forced breaks.
pub fn break_lines<B: Brush>(
    layout: &mut Layout<B>,
    limit: Option<f32>,
    style: WrapStyle,
    hyphen_cost: f64,
    shown: usize,
) {
    layout.break_all_lines(limit);
    if let Some(limit) = limit
        && let Some(widths) =
            choose_widths(layout, LineWidths::all(limit), style, hyphen_cost, shown)
    {
        break_at(layout, &widths, limit);
    }
}

/// How wide the lines of a text can get to break at better places than where
/// they are full, as `layout` has them. If there are such places its lines have to
/// be broken again.
///
/// Chromium fills all lines of a text with more than the `shown` ones.
pub fn choose_widths<B: Brush>(
    layout: &mut Layout<B>,
    limits: LineWidths,
    style: WrapStyle,
    hyphen_cost: f64,
    shown: usize,
) -> Option<Vec<f32>> {
    if style == WrapStyle::Fill || !(2..=shown).contains(&layout.len()) {
        return None;
    }
    // Forced breaks part the text into paragraphs of their own.
    let is_forced = |piece: &Piece| piece.reason == BreakReason::Explicit;
    let lines = pieces(layout);
    // Chromium balances only the first of them.
    let improves = |start: usize, lines: &[Piece]| {
        (start == 0 || style == WrapStyle::Pretty) && can_improve(lines, start, limits, style)
    };
    let mut start = 0;
    if !lines.split_inclusive(is_forced).any(|lines| {
        start += lines.len();
        improves(start - lines.len(), lines)
    }) {
        return None;
    }
    layout.break_at_all_opportunities();
    let words = words(pieces(layout));
    let paragraphs = lines.split_inclusive(is_forced);
    let mut widths = Vec::with_capacity(lines.len());
    let mut start = 0;
    for (lines, words) in paragraphs.zip(words.split_inclusive(is_forced)) {
        let chosen = improves(start, lines)
            .then(|| choose(words, lines, start, limits, (style, hyphen_cost)))
            .flatten();
        start += lines.len();
        match chosen {
            Some(chosen) => widths.extend(chosen),
            None => widths.extend((start - lines.len()..start).map(|line| limits.of(line))),
        }
    }
    Some(widths)
}

/// How wide the words are that start at the byte `from` or after it, but for the
/// last one. Breaks the lines at all of them.
pub fn widest_word<B: Brush>(layout: &mut Layout<B>, from: usize) -> f32 {
    layout.break_at_all_opportunities();
    let mut widest: f32 = 0.0;
    let mut width = 0.0;
    for line in layout.lines().take(layout.len().saturating_sub(1)) {
        if line.text_range().start < from {
            continue;
        }
        let metrics = line.metrics();
        width += metrics.advance;
        // One that only broke for want of room goes on.
        if line.break_reason() != BreakReason::Emergency {
            widest = widest.max(width - metrics.hanging_advance);
            width = 0.0;
        }
    }
    widest
}

/// The lines as they are broken now.
fn pieces<B: Brush>(layout: &Layout<B>) -> Vec<Piece> {
    layout
        .lines()
        .map(|line| {
            let metrics = line.metrics();
            let hyphen = line.hyphen_advance();
            Piece {
                advance: metrics.advance - hyphen.unwrap_or(0.0),
                hyphen,
                is_soft: hyphen.is_some() && line.runs().all(|run| run.hyphen_advance().is_none()),
                hanging: metrics.hanging_advance,
                indent: metrics.indent,
                reason: line.break_reason(),
            }
        })
        .collect()
}

/// Puts words together that only broke for want of room.
fn words(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut words: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match words.last_mut() {
            Some(last) if last.reason == BreakReason::Emergency => {
                last.advance += piece.advance;
                last.hanging = piece.hanging;
                last.hyphen = piece.hyphen;
                last.is_soft = piece.is_soft;
                last.reason = piece.reason;
            }
            _ => words.push(piece),
        }
    }
    words
}

/// Whether other breaks can be better for the lines of a paragraph, the first of
/// which is line `start` of the text.
fn can_improve(lines: &[Piece], start: usize, limits: LineWidths, style: WrapStyle) -> bool {
    // With a word that is too long all stay as they are.
    let fits = |(index, line): (usize, &Piece)| {
        line.reason != BreakReason::Emergency
            && line.indent + line.width() <= limits.of(start + index) + ROUNDING
    };
    let mut places = lines.iter().enumerate();
    match style {
        WrapStyle::Balance => (2..=MOST_BALANCED).contains(&lines.len()) && places.all(fits),
        WrapStyle::Pretty if lines.len() > 1 => {
            let last = lines[lines.len() - 1];
            let before_end = lines.len().saturating_sub(PRETTY_LINES);
            let is_short = last.advance - last.hanging < limits.rest / 3.0;
            (is_short || hyphenates_twice(lines)) && places.skip(before_end).all(fits)
        }
        _ => false,
    }
}

/// Whether the two lines before the last one both end with a hyphen.
fn hyphenates_twice(lines: &[Piece]) -> bool {
    match lines {
        [.., a, b, _] => a.hyphen.is_some() && b.hyphen.is_some(),
        _ => false,
    }
}

/// How wide the lines of a paragraph can get to break at better places.
/// `words` has all pieces of its text, and `lines` how they fill the lines from
/// line `at` of the text on.
fn choose(
    words: &[Piece],
    lines: &[Piece],
    at: usize,
    limits: LineWidths,
    (style, hyphen_cost): (WrapStyle, f64),
) -> Option<Vec<f32>> {
    let hyphenates = words.iter().any(|word| word.hyphen.is_some());
    let mut widths = Vec::with_capacity(lines.len() + 1);
    let mut first = 0;
    if style == WrapStyle::Pretty {
        let last = lines.last()?;
        // A soft hyphen parts words here.
        let before = words[..words.len() - 1].iter().rev();
        let joined = before.take_while(|word| word.hyphen.is_some() && !word.is_soft);
        let word = words.last()?.advance + joined.map(|word| word.advance).sum::<f32>();
        if !hyphenates_twice(lines) && last.advance > word + ROUNDING {
            return None;
        }
        for line in &lines[..lines.len().saturating_sub(PRETTY_LINES)] {
            let mut advance = 0.0;
            while advance + ROUNDING < line.advance {
                advance += words.get(first)?.advance;
                first += 1;
            }
            // The other places of the rest of a word are none of the whole one.
            if hyphenates && advance > line.advance + ROUNDING {
                return None;
            }
            widths.push(match hyphenates {
                true => line.indent + line.width() + ROUNDING,
                false => limits.of(at + widths.len()),
            });
        }
    }
    let words = &words[first..];
    let mut starts = Vec::with_capacity(words.len() + 1);
    starts.push(0.0_f64);
    for word in words {
        starts.push(starts[starts.len() - 1] + f64::from(word.advance));
    }
    let width = |from: usize, to: usize| {
        let last = &words[to - 1];
        starts[to] - starts[from] + f64::from(last.width() - last.advance)
    };
    // The indent of the first line, and that of the others.
    let indents = [0, 1].map(|line| lines.get(line).map_or(0.0, |line| f64::from(line.indent)));
    let is_first = |start: usize| start + first == 0;
    let kept = widths.len();
    // For each word, the least cost of the lines before it, where the last of these
    // starts and how many there are.
    let mut best = vec![(f64::INFINITY, 0, 0); words.len() + 1];
    best[0] = (0.0, 0, kept);
    let hyphen_cost = hyphen_cost * f64::from(limits.of(at));
    let (hyphen_cost, line_cost) = match style {
        WrapStyle::Pretty if hyphenates => (PRETTY_HYPHEN * hyphen_cost, PRETTY_LINE * hyphen_cost),
        _ => (hyphen_cost, 0.0),
    };
    // A word alone on the last line, if there are other places.
    let mut lone = None;
    for end in 1..=words.len() {
        for start in (0..end).rev() {
            let (mut cost, _, line) = best[start];
            let limit = f64::from(limits.of(at + line));
            let room = limit - width(start, end);
            if room - indents[usize::from(!is_first(start))] < -f64::from(ROUNDING) {
                // Without floats no longer line has more room.
                if limits.count == 0 {
                    break;
                }
                continue;
            }
            let is_last = end == words.len();
            if !is_last || style == WrapStyle::Balance {
                // As in Chromium, only the indent of the first line counts.
                let left = room - if is_first(start) { indents[0] } else { 0.0 };
                cost += left * left;
            }
            if !is_last && words[end - 1].hyphen.is_some() {
                cost += hyphen_cost;
            }
            cost += line_cost;
            if is_last
                && words[start..end - 1]
                    .iter()
                    .all(|word| word.hyphen.is_some())
            {
                if lone.is_none_or(|(least, _, _)| cost < least) {
                    lone = Some((cost, start, line + 1));
                }
                continue;
            }
            // Of two that cost the same, the one with the longer last line.
            if cost <= best[end].0 * (1.0 + 1e-6) {
                best[end] = (cost, start, line + 1);
            }
        }
    }
    if !best[words.len()].0.is_finite() {
        best[words.len()] = lone?;
    }
    let mut end = words.len();
    while end > 0 {
        let (_, start, lines) = best[end];
        let indent = indents[usize::from(!is_first(start))];
        widths.push(match end == words.len() {
            true => limits.of(at + lines - 1),
            false => (indent + width(start, end)) as f32 + ROUNDING,
        });
        end = start;
    }
    widths[kept..].reverse();
    Some(widths)
}

/// Breaks lines of at most these widths, and gives all of them the whole space.
fn break_at<B: Brush>(layout: &mut Layout<B>, widths: &[f32], limit: f32) {
    let mut lines = layout.break_lines();
    lines.hyphenate_whole_words();
    lines.state_mut().set_layout_max_advance(limit);
    for width in widths.iter().copied().chain(std::iter::repeat(limit)) {
        lines.state_mut().set_line_max_advance(width.min(limit));
        match lines.break_next() {
            Some(YieldData::LineBreak(_)) => lines.set_prior_line_width(limit),
            Some(_) => unreachable!("lines have any height, and boxes no places of their own"),
            None => break,
        }
    }
    lines.finish();
}
