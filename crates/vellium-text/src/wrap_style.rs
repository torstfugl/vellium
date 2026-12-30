// SPDX-License-Identifier: MIT
//! `text-wrap-style` as in Chromium. Both `balance` and `pretty` choose the
//! breaks that leave the least space, by the sum of the squares of what each
//! line has left, and avoid a word alone on the last line.
use parley::{BreakReason, Brush, Layout, YieldData};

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
/// What a word alone on the last line costs. No other cost comes near it.
const LONE_WORD: f64 = 1e12;
/// Widths are sums that each round.
const ROUNDING: f32 = 0.01;

/// Text that lines cannot wrap in, or a line of such pieces.
#[derive(Clone, Copy, Debug)]
struct Piece {
    advance: f32,
    /// The part of it that is no longer there at the end of a line.
    hanging: f32,
    /// What the line that starts with it is indented by.
    indent: f32,
    reason: BreakReason,
}

/// Breaks the lines of a text. Without a limit they end only at forced breaks.
pub fn break_lines<B: Brush>(
    layout: &mut Layout<B>,
    limit: Option<f32>,
    style: WrapStyle,
    shown: usize,
) {
    layout.break_all_lines(limit);
    if let Some(limit) = limit
        && let Some(widths) = choose_widths(layout, LineWidths::all(limit), style, shown)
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
    layout.break_all_lines(Some(0.0));
    let words = words(pieces(layout));
    let paragraphs = lines.split_inclusive(is_forced);
    let mut widths = Vec::with_capacity(lines.len());
    let mut start = 0;
    for (lines, words) in paragraphs.zip(words.split_inclusive(is_forced)) {
        let chosen = improves(start, lines)
            .then(|| choose(words, lines, start, limits, style))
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
    layout.break_all_lines(Some(0.0));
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
            Piece {
                advance: metrics.advance,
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
            && line.indent + line.advance - line.hanging <= limits.of(start + index) + ROUNDING
    };
    let mut places = lines.iter().enumerate();
    match style {
        WrapStyle::Balance => (2..=MOST_BALANCED).contains(&lines.len()) && places.all(fits),
        WrapStyle::Pretty if lines.len() > 1 => {
            let last = lines[lines.len() - 1];
            let before_end = lines.len().saturating_sub(PRETTY_LINES);
            last.advance - last.hanging < limits.rest / 3.0 && places.skip(before_end).all(fits)
        }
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
    style: WrapStyle,
) -> Option<Vec<f32>> {
    let mut widths = Vec::with_capacity(lines.len() + 1);
    let mut first = 0;
    if style == WrapStyle::Pretty {
        let last = lines.last()?;
        if (last.advance - words.last()?.advance).abs() > ROUNDING {
            return None;
        }
        for line in &lines[..lines.len().saturating_sub(PRETTY_LINES)] {
            let mut advance = 0.0;
            while advance + ROUNDING < line.advance {
                advance += words.get(first)?.advance;
                first += 1;
            }
            widths.push(limits.of(at + widths.len()));
        }
    }
    let words = &words[first..];
    let mut starts = Vec::with_capacity(words.len() + 1);
    starts.push(0.0_f64);
    for word in words {
        starts.push(starts[starts.len() - 1] + f64::from(word.advance));
    }
    let width =
        |from: usize, to: usize| starts[to] - starts[from] - f64::from(words[to - 1].hanging);
    // The indent of the first line, and that of the others.
    let indents = [0, 1].map(|line| lines.get(line).map_or(0.0, |line| f64::from(line.indent)));
    let is_first = |start: usize| start + first == 0;
    let kept = widths.len();
    // For each word, the least cost of the lines before it, where the last of these
    // starts and how many there are.
    let mut best = vec![(f64::INFINITY, 0, 0); words.len() + 1];
    best[0] = (0.0, 0, kept);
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
            if is_last && end - start == 1 {
                cost += LONE_WORD;
            }
            // Of two that cost the same, the one with the longer last line.
            if cost <= best[end].0 * (1.0 + 1e-6) {
                best[end] = (cost, start, line + 1);
            }
        }
    }
    if !best[words.len()].0.is_finite() {
        return None;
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
