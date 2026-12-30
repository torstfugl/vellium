// SPDX-License-Identifier: MIT

use style::computed_values::direction::T;
use vellium_mirror::Document;
use vellium_text::Fonts;
use vellium_types::{
    NodeId, Point, Rect,
    engine::{Direction, MeasureText},
};

/// Text in one element of an SVG text, where it is drawn.
pub(crate) struct Run {
    pub node: NodeId,
    pub rect: Rect,
    pub length: f64,
    /// Counts the places that `x` and `y` set.
    chunk: usize,
}

/// The runs of the text that an element is or is in.
pub(crate) fn runs(fonts: &mut Fonts, document: &Document, target: NodeId) -> Vec<Run> {
    let mut ancestors = std::iter::successors(Some(target), |id| document.parent(*id));
    let Some(root) =
        ancestors.find(|&id| crate::svg::element_name(document, id).as_deref() == Some("text"))
    else {
        return Vec::new();
    };
    let mut writer = Writer {
        fonts,
        document,
        point: Point::default(),
        whitespace: Whitespace::default(),
        chunk: 0,
        runs: Vec::new(),
    };
    writer.visit(root);
    let mut runs = writer.runs;
    let mut start = 0;
    while start < runs.len() {
        let chunk = runs[start].chunk;
        let end = runs[start..]
            .iter()
            .position(|run| run.chunk != chunk)
            .map_or(runs.len(), |count| start + count);
        let length: f64 = runs[start..end].iter().map(|run| run.length).sum();
        let shift = length as f32 * anchor(document, runs[start].node);
        for run in &mut runs[start..end] {
            run.rect.origin.x -= shift;
        }
        start = end;
    }
    runs
}

/// The runs in an element.
pub(crate) fn within<'a>(
    document: &'a Document,
    runs: &'a [Run],
    target: NodeId,
) -> impl Iterator<Item = &'a Run> {
    runs.iter().filter(move |run| {
        std::iter::successors(Some(run.node), |id| document.parent(*id)).any(|id| id == target)
    })
}

/// How much of a chunk goes before its place.
fn anchor(document: &Document, node: NodeId) -> f32 {
    let is_rtl = document
        .computed_style(node)
        .is_some_and(|css| *css.get_direction() == T::Rtl);
    match (inherited(document, node, "text-anchor").as_deref(), is_rtl) {
        (Some("middle"), _) => 0.5,
        (Some("end"), false) => 1.0,
        (Some("end"), true) => 0.0,
        (_, is_rtl) => f32::from(u8::from(is_rtl)),
    }
}

/// A property of SVG text that styles do not have, from the attributes of the
/// elements around it.
fn inherited(document: &Document, node: NodeId, property: &str) -> Option<String> {
    let read = |id, name| document.attribute(id, name).map(String::from_utf16_lossy);
    std::iter::successors(Some(node), |id| document.parent(*id)).find_map(|id| {
        let styled = read(id, "style").and_then(|style| {
            style.split(';').rev().find_map(|declaration| {
                let (name, value) = declaration.split_once(':')?;
                (name.trim() == property).then(|| value.trim().to_owned())
            })
        });
        styled
            .or_else(|| read(id, property).map(|value| value.trim().to_owned()))
            .filter(|value| value != "inherit")
    })
}

#[derive(Default)]
struct Whitespace {
    seen_text: bool,
    pending_space: bool,
}

impl Whitespace {
    fn prepare(&mut self, units: &[u16], preserve: bool) -> Vec<u16> {
        let mut text = Vec::new();
        for &unit in units {
            if matches!(unit, 9..=13 | 32) && !preserve {
                self.pending_space = self.seen_text;
            } else {
                if self.pending_space {
                    text.push(32);
                    self.pending_space = false;
                }
                self.seen_text = true;
                text.push(unit);
            }
        }
        text
    }
}

/// The axes of charts move their labels by parts of an em.
fn length(value: &str, font_size: f32) -> Option<f32> {
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    // The e of an exponent has a number after it.
    let scale = match &value[digits.len()..] {
        "" | "px" => 1.0,
        "em" => font_size,
        "ex" => font_size / 2.0,
        "pt" => 4.0 / 3.0,
        _ => return None,
    };
    let number = digits.parse::<f32>().ok()?;
    number.is_finite().then_some(number * scale)
}

struct Writer<'a> {
    fonts: &'a mut Fonts,
    document: &'a Document,
    point: Point,
    whitespace: Whitespace,
    chunk: usize,
    runs: Vec<Run>,
}

impl Writer<'_> {
    fn visit(&mut self, node: NodeId) {
        let document = self.document;
        let Some(css) = document.computed_style(node) else {
            return;
        };
        if css.get_display().is_none() {
            return;
        }
        let font_size = css.get_font().font_size.used_size().px();
        let attr = |key| {
            let value = String::from_utf16_lossy(document.attribute(node, key)?);
            value
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .find(|s| !s.is_empty())
                .and_then(|value| length(value, font_size))
        };
        let (x, y) = (attr("x"), attr("y"));
        self.chunk += usize::from(x.is_some() || y.is_some());
        self.point.x = x.unwrap_or(self.point.x) + attr("dx").unwrap_or_default();
        self.point.y = y.unwrap_or(self.point.y) + attr("dy").unwrap_or_default();
        let text_style = vellium_text::style(node, &css);
        let direction = if *css.get_direction() == T::Rtl {
            Direction::Rtl
        } else {
            Direction::Ltr
        };
        for &child in document.children(node).unwrap_or_default() {
            if document.is_text(child) {
                let preserve = matches!(
                    text_style.white_space_collapse,
                    parley::WhiteSpaceCollapse::Preserve | parley::WhiteSpaceCollapse::BreakSpaces
                );
                let text = document.text(child).unwrap_or_default();
                let text = self.whitespace.prepare(text, preserve);
                if text.is_empty() {
                    continue;
                }
                let metrics = self.fonts.measure(
                    MeasureText {
                        font_css: "",
                        text: &text,
                        direction,
                        letter_spacing: "",
                        word_spacing: text_style.word_spacing,
                        font_environment: Some(node),
                    },
                    &css,
                );
                let width = metrics.width as f32;
                let ascent = metrics.font_ascent as f32;
                let descent = metrics.font_descent as f32;
                self.runs.push(Run {
                    node,
                    rect: Rect::new(self.point.x, self.point.y - ascent, width, ascent + descent),
                    length: metrics.width,
                    chunk: self.chunk,
                });
                self.point.x += width;
            } else if matches!(
                crate::svg::element_name(document, child).as_deref(),
                Some("tspan" | "textPath" | "a")
            ) {
                self.visit(child);
            }
        }
    }
}
