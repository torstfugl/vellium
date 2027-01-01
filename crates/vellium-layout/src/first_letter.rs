// SPDX-License-Identifier: MIT
//! `::first-letter`, and `initial-letter` on it. The letter is a part of the text
//! of its paragraph with a style of its own. One that floats, or that
//! `initial-letter` makes as high as some lines, is a box beside those lines,
//! with that part of the text node in it.
//!
//! As the box around a paragraph makes the letter, only text right in a block or
//! in its inline boxes has one, and not that of a block in it.
use std::rc::Rc;

use style::selector_parser::PseudoElement;
use taffy::{
    BoxSizing, Dimension, Display, LengthPercentageAuto, MaybeResolve, ResolveOrZero, Size,
};
use unicode_segmentation::UnicodeSegmentation;
use vellium_types::{
    NodeId,
    engine::{Direction, MeasureText},
    fragment::FragmentKind,
};

use crate::{
    Css, Id,
    boxes::Builder,
    inline::{Letter, Token, collapses, collapses_spaces},
    tree::Content,
};

/// Where the first letter is in a text, with the punctuation around it.
fn first_letter(units: &[u16]) -> Option<[usize; 2]> {
    let text = String::from_utf16_lossy(units);
    let start = text.len() - text.trim_start().len();
    let mut graphemes = text[start..].graphemes(true).peekable();
    let mut end = start;
    while let Some(sign) = graphemes.next_if(|sign| is_punctuation(sign)) {
        end += sign.len();
    }
    let letter = graphemes.next()?;
    if letter.trim().is_empty() {
        return None;
    }
    end += letter.len();
    while let Some(sign) = graphemes.next_if(|sign| is_punctuation(sign)) {
        end += sign.len();
    }
    Some([start, end].map(|byte| text[..byte].encode_utf16().count()))
}

fn is_punctuation(grapheme: &str) -> bool {
    grapheme.chars().next().is_some_and(|sign| match sign {
        '$' | '+' | '<' | '=' | '>' | '^' | '`' | '|' | '~' => false,
        '¡' | '§' | '«' | '¶' | '·' | '»' | '¿' => true,
        '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}' => !matches!(sign, '⁄' | '⁒'),
        '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}' | '\u{3014}'..='\u{301f}' => true,
        '\u{ff01}'..='\u{ff0f}' | '\u{ff1a}' | '\u{ff1b}' | '\u{ff1f}' | '\u{ff20}' => {
            !matches!(sign, '＄' | '＋')
        }
        sign => sign.is_ascii_punctuation(),
    })
}

impl<'a> Builder<'a, '_> {
    /// Gives the first letter in the first line of a block its own style.
    pub(crate) fn part_first_letter(
        &mut self,
        parent: Id,
        owner: NodeId,
        tokens: &mut Vec<Token<'a>>,
    ) {
        let node = &self.tree[parent];
        if node.kind != FragmentKind::Box
            || node.anonymous
            || !matches!(node.content, Content::Container)
            || !matches!(node.style.display, Display::Block | Display::FlowRoot)
        {
            return;
        }
        if self
            .document
            .pseudo_style(owner, PseudoElement::FirstLetter)
            .is_none()
        {
            return;
        }
        let is_in_flow = |&child: &Id| {
            let style = &self.tree[child].style;
            !style.position.is_out_of_flow()
                && !style.float.is_floated()
                && self.tree[child].kind != FragmentKind::Marker
        };
        if self.tree[parent].children.iter().any(is_in_flow) {
            return;
        }
        // Markers are not in the text.
        let is_first = |token: &Token<'_>| match token {
            Token::Text { units, .. } => !collapses(units),
            Token::Box { id, .. } => self.tree[*id].kind != FragmentKind::Marker,
            Token::Break { .. } => true,
            _ => false,
        };
        let Some(place) = tokens.iter().position(is_first) else {
            return;
        };
        let Token::Text {
            owner: text,
            style_owner,
            css: around,
            units,
            from,
            ..
        } = &tokens[place]
        else {
            return;
        };
        let Some([start, end]) = first_letter(units) else {
            return;
        };
        let style = self
            .cascade
            .first_letter_style(self.document, owner, *style_owner);
        let Some(css) = style else { return };
        // Spaces that stay are a part of the letter.
        let start = if collapses_spaces(around) { start } else { 0 };
        let part = |css: &Css, range: std::ops::Range<usize>, letter| Token::Text {
            owner: *text,
            style_owner: *style_owner,
            css: css.clone(),
            from: from + range.start as u32,
            units: units[range].to_vec().into(),
            letter,
        };
        let before = (start > 0).then(|| part(around, 0..start, None));
        let after = (end < units.len()).then(|| part(around, end..units.len(), None));
        let [size, sink] = {
            let initial = css.get_text().initial_letter;
            [initial.size, initial.sink as f32]
        };
        let letter = part(&css, start..end, Some(Letter { font_size: None }));
        let mut parts = Vec::with_capacity(4);
        parts.extend(before);
        if size > 0.0 {
            let sink = if sink > 0.0 { sink } else { size.floor() };
            let letter = units[start..end].to_vec();
            let is_alone = after.is_none();
            let size = [size, sink];
            parts.extend(self.initial_letter(
                parent,
                owner,
                &css,
                letter,
                is_alone,
                size,
                |given| part(&css, start..end, Some(given)),
            ));
        } else if css.get_box().float.is_floating() {
            let id = self.generated_box(owner, FragmentKind::FirstLetter, &css, vec![letter]);
            self.float_in(id, parent, true);
            parts.push(Token::Float(id));
        } else {
            // Only the sides move what is on the line.
            let edges = crate::paint::has_inline_box(&css).then(|| {
                let mut style = Rc::get_mut(&mut self.tree.calcs)
                    .expect("styles are projected before layout")
                    .style(&css);
                let none = taffy::LengthPercentage::length(0.0);
                (style.padding.top, style.padding.bottom) = (none, none);
                (style.border.top, style.border.bottom) = (none, none);
                (style.margin.top, style.margin.bottom) = (none.into(), none.into());
                style
            });
            if let Some(edges) = &edges {
                self.inline_edge(owner, &css, edges, true, &mut parts);
            }
            parts.push(letter);
            if let Some(edges) = &edges {
                self.inline_edge(owner, &css, edges, false, &mut parts);
            }
        }
        parts.extend(after);
        tokens.splice(place..=place, parts);
    }

    /// The box of a letter as high as `size` lines, of which `sink` are beside it.
    /// Its lower end is on the last of those lines.
    #[allow(clippy::too_many_arguments)]
    fn initial_letter(
        &mut self,
        parent: Id,
        owner: NodeId,
        css: &Css,
        letter: Vec<u16>,
        is_alone: bool,
        [size, sink]: [f32; 2],
        text: impl FnOnce(Letter) -> Token<'a>,
    ) -> Vec<Token<'a>> {
        let around = self.tree[parent].css.clone().expect("a styled block");
        let [over, under] = self.tree.strut(&around).line;
        let line = over + under;
        let mut ink = |css: &Css, text: &[u16]| {
            let request = MeasureText {
                font_css: "",
                text,
                direction: Direction::Ltr,
                letter_spacing: "",
                word_spacing: 0.0,
                font_environment: Some(owner),
            };
            self.tree.fonts.measure(request, css)
        };
        let capital = [u16::from(b'H')];
        let height = (size - 1.0) * line + ink(&around, &capital).actual_ascent as f32;
        let scale = height / ink(css, &capital).actual_ascent.max(1e-3) as f32;
        let own = ink(css, &letter);
        // As in Chromium, the box is what the glyphs cover, in whole pixels.
        let [left, right] = [
            (-own.actual_left as f32 * scale + 0.01).floor(),
            (own.actual_right as f32 * scale - 0.01).ceil(),
        ];
        let [above, below] = [own.actual_ascent, own.actual_descent]
            .map(|extent| (extent as f32 * scale - 0.01).ceil());
        let font_size = css.get_font().font_size.used_size.0.px() * scale;
        let given = Letter {
            font_size: Some(font_size),
        };
        let id = self.generated_box(owner, FragmentKind::FirstLetter, css, vec![text(given)]);
        let [own_over, _] = self.tree.line_of(css, Some(font_size)).line;
        // Where the baseline is under the top of the first line.
        let baseline = (size - 1.0) * line + over;
        let rtl = around.get_direction() == &style::computed_values::direction::T::Rtl;
        if let Some(&line) = self.tree[id].children.first() {
            let style = Rc::make_mut(&mut self.tree[line].style);
            let after = own.width as f32 * scale - right;
            style.margin.left = LengthPercentageAuto::length(-left);
            style.margin.right = LengthPercentageAuto::length(-after);
            style.margin.top = LengthPercentageAuto::length(above - own_over);
        }
        let calcs = Rc::clone(&self.tree.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let indent = around.get_inherited_text().text_indent.length.to_length();
        let indent = indent.map_or(0.0, |indent| indent.px());
        let style = Rc::make_mut(&mut self.tree[id].style);
        let margin = style.margin.resolve_or_zero(None, resolve);
        let edges = [style.padding.top, style.border.top];
        let inside: f32 = edges
            .map(|edge| edge.maybe_resolve(None, resolve).unwrap_or(0.0))
            .iter()
            .sum();
        drop(calcs);
        style.box_sizing = BoxSizing::ContentBox;
        style.size = Size {
            width: Dimension::length((right - left).max(0.0)),
            height: Dimension::length((above + below).max(0.0)),
        };
        style.margin.top = LengthPercentageAuto::length(margin.top + baseline - above - inside);
        // The indent of the first line is before the letter.
        if rtl {
            style.margin.right = LengthPercentageAuto::length(margin.right + indent);
        } else {
            style.margin.left = LengthPercentageAuto::length(margin.left + indent);
        }
        let extra = (sink - size).max(0.0) * line;
        style.margin.bottom = LengthPercentageAuto::length(margin.bottom + extra);
        style.float = match crate::css::float(css.get_box().float, rtl) {
            taffy::Float::None if rtl => taffy::Float::Right,
            taffy::Float::None => taffy::Float::Left,
            float => float,
        };
        // Only the glyphs count for what scrolls, and not the line around them.
        style.overflow = taffy::Point {
            x: taffy::Overflow::Clip,
            y: taffy::Overflow::Clip,
        };
        self.tree[id].escapes = crate::stacks::escapes(self.tree, id);
        let mut tokens = vec![Token::Float(id)];
        let raise = (size - sink).max(0.0) * line;
        if raise > 0.0 || is_alone {
            // The first line goes down by what of the letter is above it, and is
            // there without other text.
            let strut = self.generated_box(owner, FragmentKind::FirstLetter, css, Vec::new());
            let node = &mut self.tree[strut];
            node.anonymous = true;
            node.style = Rc::new(taffy::Style {
                display: Display::Block,
                size: Size {
                    width: Dimension::length(0.0),
                    height: Dimension::length(raise + over),
                },
                ..Default::default()
            });
            tokens.push(Token::plain_box(strut));
        }
        tokens
    }
}

#[cfg(test)]
mod tests {
    use super::first_letter;

    #[test]
    fn a_letter_takes_the_punctuation_around_it() {
        for (text, letter) in [
            ("Hello", Some("H")),
            ("  Hello", Some("H")),
            ("\"Hello", Some("\"H")),
            ("«H»ello", Some("«H»")),
            ("H.ello", Some("H.")),
            ("e\u{301}t", Some("e\u{301}")),
            ("👩‍👧 family", Some("👩‍👧")),
            ("1st", Some("1")),
            ("$5", Some("$")),
            ("...", None),
            ("- a", None),
            ("  ", None),
        ] {
            let units: Vec<_> = text.encode_utf16().collect();
            let found = first_letter(&units)
                .map(|[start, end]| String::from_utf16_lossy(&units[start..end]));
            assert_eq!(found.as_deref(), letter, "{text:?}");
        }
    }
}
