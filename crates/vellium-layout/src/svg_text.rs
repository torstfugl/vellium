// SPDX-License-Identifier: MIT

use kurbo::{Affine, BezPath, ParamCurve, ParamCurveArclen, PathSeg};
use parley::TextStyle;
use style::{
    computed_values::direction::T, properties::ComputedValues, values::computed::svg::TextAnchor,
};
use vellium_mirror::Document;
use vellium_text::{Fonts, TextBrush};
use vellium_types::{
    NodeId, Point, Rect,
    engine::{Direction, MeasureText, TextMetrics},
    fragment::PathCommand,
};

use crate::svg::{Reference, Sources};

/// Text in one element of an SVG text, where it is drawn. A text node has more
/// than one where its characters have places of their own.
pub(crate) struct Run {
    pub node: NodeId,
    pub rect: Rect,
    pub length: f64,
    /// The text node with the text, which is as it is drawn.
    pub source: NodeId,
    text: Vec<u16>,
    /// It is past an end of its path, so it does not show.
    is_off: bool,
    ascent: f32,
    descent: f32,
    /// How far `dominant-baseline` moves it down.
    shift: f32,
    /// Where its baseline starts.
    start: Point,
    /// From its own coordinates, in which it starts at zero, to those of the text
    /// element, unless it only moves.
    turned: Option<Affine>,
    /// Counts the places that `x` and `y` set. On a path none does.
    chunk: Option<usize>,
}

/// The runs of the text that an element is or is in.
pub(crate) fn runs(sources: Sources<'_>, target: NodeId) -> Vec<Run> {
    let document = sources.document;
    let mut ancestors = std::iter::successors(Some(target), |id| document.parent(*id));
    let Some(root) = ancestors.find(|&id| crate::svg::element_name(document, id) == Some("text"))
    else {
        return Vec::new();
    };
    let mut writer = Writer {
        sources,
        document,
        point: Point::default(),
        whitespace: Whitespace::default(),
        letters: 0,
        chunk: 0,
        count: 0,
        places: Vec::new(),
        runs: Vec::new(),
    };
    writer.letters = writer.letters_in(root);
    writer.visit(root);
    let mut runs = writer.runs;
    let mut start = 0;
    while start < runs.len() {
        let chunk = runs[start].chunk;
        let end = runs[start..]
            .iter()
            .position(|run| run.chunk != chunk)
            .map_or(runs.len(), |count| start + count);
        if chunk.is_some() {
            let first = &runs[start];
            let last = &runs[end - 1];
            let length = last.start.x + last.length as f32 - first.start.x;
            let shift = length * anchor(document, first.node);
            for run in &mut runs[start..end] {
                run.shift(-shift);
            }
        }
        start = end;
    }
    runs
}

impl Run {
    fn shift(&mut self, by: f32) {
        self.rect.origin.x += by;
        self.start.x += by;
        if let Some(turned) = &mut self.turned {
            *turned = turned.then_translate((f64::from(by), 0.0).into());
        }
    }
}

impl Run {
    /// What [`vellium_types::engine::Query::SvgCharacters`] says of each unit.
    pub fn characters(&self, fonts: &mut Fonts, document: &Document) -> Vec<[f32; 12]> {
        let Some(css) = document.computed_style(self.node) else {
            return Vec::new();
        };
        let style = vellium_text::style(self.node, &css);
        let spans = fonts.spans(request(&self.text, &style, &css, self.node), &css);
        let moved = Affine::translate((f64::from(self.start.x), f64::from(self.start.y)));
        let transform = self.turned.unwrap_or(moved);
        let [a, b, ..] = transform.as_coeffs();
        let (wider, natural) = (a.hypot(b) as f32, spans.iter().map(|span| span.advance));
        // As wide as the run says, which can have rounded.
        let natural: f32 = natural.sum();
        let by = if natural > 0.0 && wider > 0.0 {
            self.length as f32 / wider / natural
        } else {
            1.0
        };
        let each = spans.into_iter().map(|span| {
            let advance = span.advance * by * wider;
            if self.is_off {
                let mut nowhere = [0.0; 12];
                nowhere[9] = advance;
                return nowhere;
            }
            let (from, to) = (span.start * by, span.end * by);
            let place = |x: f32| transform * kurbo::Point::new(x.into(), (-self.shift).into());
            let (start, end) = (place(from), place(to));
            let own = Rect::new(
                from.min(to),
                -self.ascent,
                (to - from).abs(),
                self.ascent + self.descent,
            );
            let around = placed(own, self.start, self.turned);
            [
                start.x as f32,
                start.y as f32,
                end.x as f32,
                end.y as f32,
                around.origin.x,
                around.origin.y,
                around.size.width,
                around.size.height,
                b.atan2(a).to_degrees() as f32,
                advance,
                self.ascent - self.shift,
                self.descent + self.shift,
            ]
        });
        each.collect()
    }
}

/// The glyphs of a run.
pub(crate) fn draw(fonts: &mut Fonts, document: &Document, run: &Run) -> Vec<PathCommand> {
    let css = document.computed_style(run.node);
    let Some(css) = css.filter(|_| !run.is_off) else {
        return Vec::new();
    };
    let style = vellium_text::style(run.node, &css);
    let request = request(&run.text, &style, &css, run.node);
    let outline = fonts.draw(request, &css);
    let place = |point: Point| match run.turned {
        None => point.offset(run.start),
        Some(turned) => {
            let to = turned * kurbo::Point::new(point.x.into(), point.y.into());
            Point {
                x: to.x as f32,
                y: to.y as f32,
            }
        }
    };
    let placed = outline.into_iter();
    placed.map(|command| command.map(place)).collect()
}

fn request<'a>(
    text: &'a [u16],
    style: &TextStyle<'_, '_, TextBrush>,
    css: &ComputedValues,
    node: NodeId,
) -> MeasureText<'a> {
    MeasureText {
        font_css: "",
        text,
        direction: if *css.get_direction() == T::Rtl {
            Direction::Rtl
        } else {
            Direction::Ltr
        },
        letter_spacing: "",
        word_spacing: style.word_spacing,
        font_environment: Some(node),
    }
}

/// How far the baseline of the text goes below the place of the text.
fn baseline_shift(
    fonts: &mut Fonts,
    document: &Document,
    node: NodeId,
    css: &ComputedValues,
    metrics: &TextMetrics,
) -> f32 {
    let (ascent, descent) = (metrics.font_ascent as f32, metrics.font_descent as f32);
    match inherited(document, node, "dominant-baseline").as_deref() {
        Some("middle") => {
            let style = vellium_text::style(node, css);
            let x = fonts.measure(request(&[u16::from(b'x')], &style, css, node), css);
            x.actual_ascent as f32 / 2.0
        }
        Some("central") => (ascent - descent) / 2.0,
        Some("hanging") => ascent * 0.8,
        Some("mathematical") => ascent / 2.0,
        Some("text-before-edge" | "text-top") => ascent,
        Some("ideographic" | "text-after-edge" | "text-bottom") => -descent,
        _ => 0.0,
    }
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
    let Some(css) = document.computed_style(node) else {
        return 0.0;
    };
    let is_rtl = *css.get_direction() == T::Rtl;
    match css.get_inherited_svg().text_anchor {
        TextAnchor::Middle => 0.5,
        TextAnchor::End => f32::from(u8::from(!is_rtl)),
        TextAnchor::Start => f32::from(u8::from(is_rtl)),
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
    /// Something else comes before, so a space counts.
    counts: bool,
}

impl Whitespace {
    /// Makes one space of several, with the first of them. `letters` counts those
    /// that are still to come, as none stays at the end.
    fn prepare(&mut self, units: &[u16], preserve: bool, letters: &mut usize) -> Vec<u16> {
        let mut text = Vec::new();
        for &unit in units {
            if !preserve && is_space(unit) {
                if self.counts && *letters > 0 {
                    text.push(32);
                }
                self.counts = false;
            } else {
                self.counts = true;
                *letters -= 1;
                text.push(unit);
            }
        }
        text
    }
}

fn is_space(unit: u16) -> bool {
    matches!(unit, 9..=13 | 32)
}

fn preserves(style: &TextStyle<'_, '_, TextBrush>) -> bool {
    matches!(
        style.white_space_collapse,
        parley::WhiteSpaceCollapse::Preserve | parley::WhiteSpaceCollapse::BreakSpaces
    )
}

/// A length in an attribute, with what percentages are of. The axes of charts move
/// their labels by parts of an em.
pub(crate) fn length(value: &str, font_size: f32, all: f32) -> Option<f32> {
    let value = value.trim();
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    // The e of an exponent has a number after it.
    let scale = match &value[digits.len()..] {
        "" | "px" => 1.0,
        "em" => font_size,
        "ex" => font_size / 2.0,
        "pt" => 4.0 / 3.0,
        "%" => all / 100.0,
        _ => return None,
    };
    let number = digits.parse::<f32>().ok()?;
    number.is_finite().then_some(number * scale)
}

/// The places that an element gives the characters in it.
struct Places {
    /// The number of the first character.
    from: usize,
    x: Vec<f32>,
    y: Vec<f32>,
    dx: Vec<f32>,
    dy: Vec<f32>,
    /// In degrees. The last one is for all after it as well.
    rotate: Vec<f32>,
}

/// The place of one character, as far as it has one.
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    x: Option<f32>,
    y: Option<f32>,
    dx: f32,
    dy: f32,
    rotate: f32,
}

struct Writer<'a> {
    sources: Sources<'a>,
    document: &'a Document,
    point: Point,
    whitespace: Whitespace,
    /// How many units are still to come, but for spaces that collapse.
    letters: usize,
    chunk: usize,
    /// The characters so far.
    count: usize,
    places: Vec<Places>,
    runs: Vec<Run>,
}

/// A path that text goes along.
struct Line {
    segments: Vec<(PathSeg, f64)>,
    length: f64,
}

impl Line {
    fn new(path: &BezPath) -> Self {
        let segments = path.segments().map(|part| (part, part.arclen(1e-2)));
        let segments: Vec<_> = segments.collect();
        let length = segments.iter().map(|(_, length)| length).sum();
        Self { segments, length }
    }

    /// The point and the direction this far along, unless it ends before that.
    fn at(&self, mut distance: f64) -> Option<(kurbo::Point, f64)> {
        if !(0.0..=self.length).contains(&distance) {
            return None;
        }
        for (segment, length) in &self.segments {
            if distance <= *length && *length > 0.0 {
                let at = segment.inv_arclen(distance, 1e-2);
                let near = |at: f64| segment.eval(at.clamp(0.0, 1.0));
                let along = near(at + 1e-3) - near(at - 1e-3);
                return Some((segment.eval(at), along.atan2()));
            }
            distance -= length;
        }
        None
    }
}

/// Where each character of a text starts, with marks along with their letters.
fn starts(text: &[u16]) -> Vec<usize> {
    let joins =
        |unit: u16| matches!(unit, 0xDC00..=0xDFFF | 0x300..=0x36F | 0x200D | 0xFE00..=0xFE0F);
    (0..text.len())
        .filter(|&at| at == 0 || !joins(text[at]))
        .collect()
}

impl Writer<'_> {
    fn places(&self, node: NodeId, font_size: f32) -> Places {
        let document = self.document;
        let list = |name| -> Vec<f32> {
            let value = document.attribute_str(node, name).unwrap_or_default();
            value
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|part| !part.is_empty())
                .map_while(|part| length(part, font_size, 0.0))
                .collect()
        };
        Places {
            from: self.count,
            x: list("x"),
            y: list("y"),
            dx: list("dx"),
            dy: list("dy"),
            rotate: list("rotate"),
        }
    }

    /// The place that the innermost element that has one gives a character.
    fn place(&self, index: usize) -> Place {
        let find = |list: fn(&Places) -> &Vec<f32>| {
            let mut around = self.places.iter().rev();
            around.find_map(|places| list(places).get(index - places.from).copied())
        };
        let turned = self.places.iter().rev().find_map(|places| {
            let own = places.rotate.get(index - places.from);
            own.or(places.rotate.last()).copied()
        });
        Place {
            x: find(|places| &places.x),
            y: find(|places| &places.y),
            dx: find(|places| &places.dx).unwrap_or_default(),
            dy: find(|places| &places.dy).unwrap_or_default(),
            rotate: turned.unwrap_or_default(),
        }
    }

    /// The units in an element that `visit` finds, but for spaces that collapse.
    fn letters_in(&self, node: NodeId) -> usize {
        let document = self.document;
        let Some(css) = document
            .computed_style(node)
            .filter(|css| !css.get_display().is_none())
        else {
            return 0;
        };
        let preserve = preserves(&vellium_text::style(node, &css));
        let children = document.children(node).unwrap_or_default().iter();
        let each = children.map(|&child| match document.text(child) {
            Some(text) if preserve => text.len(),
            Some(text) => text.iter().filter(|&&unit| !is_space(unit)).count(),
            None => match crate::svg::element_name(document, child) {
                Some("tspan" | "a" | "textPath") => self.letters_in(child),
                _ => 0,
            },
        });
        each.sum()
    }

    fn visit(&mut self, node: NodeId) {
        let document = self.document;
        let Some(css) = document.computed_style(node) else {
            return;
        };
        if css.get_display().is_none() {
            return;
        }
        let font_size = css.get_font().font_size.used_size().px();
        self.places.push(self.places(node, font_size));
        let first = self.runs.len();
        for &child in document.children(node).unwrap_or_default() {
            if document.is_text(child) {
                self.write(node, child, &css);
            } else {
                match crate::svg::element_name(document, child) {
                    Some("tspan" | "a") => self.visit(child),
                    Some("textPath") => {
                        let from = self.runs.len();
                        self.visit(child);
                        self.follow(child, from, font_size);
                    }
                    _ => {}
                }
            }
        }
        self.places.pop();
        self.stretch(node, first, font_size);
    }

    /// Writes the text of a text node.
    fn write(&mut self, node: NodeId, source: NodeId, css: &ComputedValues) {
        let document = self.document;
        let style = vellium_text::style(node, css);
        let text = document.text(source).unwrap_or_default();
        let text = self
            .whitespace
            .prepare(text, preserves(&style), &mut self.letters);
        if text.is_empty() {
            return;
        }
        let is_placed = |places: &Places| {
            let lists = [&places.x, &places.y, &places.dx, &places.dy, &places.rotate];
            lists.iter().any(|list| !list.is_empty())
        };
        // Most text has no more than the place of its first character.
        let starts = if self.places.iter().any(is_placed) {
            starts(&text)
        } else {
            vec![0]
        };
        // On a path and stretched text each character goes on its own.
        let is_split = self.is_split(node);
        let starts = if is_split {
            self::starts(&text)
        } else {
            starts
        };
        let mut from = 0;
        let mut place = self.place(self.count);
        for index in 1..=starts.len() {
            let end = starts.get(index).copied().unwrap_or(text.len());
            let next = (index < starts.len()).then(|| self.place(self.count + index));
            let goes_on = next.is_some_and(|next| {
                !is_split
                    && (next.x, next.y, next.dx, next.dy) == (None, None, 0.0, 0.0)
                    && next.rotate == 0.0
                    && place.rotate == 0.0
            });
            if goes_on {
                continue;
            }
            self.chunk += usize::from(place.x.is_some() || place.y.is_some());
            self.point.x = place.x.unwrap_or(self.point.x) + place.dx;
            self.point.y = place.y.unwrap_or(self.point.y) + place.dy;
            let part = text[from..end].to_vec();
            let request = request(&part, &style, css, node);
            let metrics = self.sources.fonts.measure(request, css);
            // As far as it goes with the letters around it.
            let width = if from == 0 && end == text.len() {
                metrics.width
            } else {
                let fonts = &mut *self.sources.fonts;
                let mut upto = |end: usize| {
                    fonts
                        .measure(self::request(&text[..end], &style, css, node), css)
                        .width
                };
                upto(end) - if from == 0 { 0.0 } else { upto(from) }
            };
            // Chromium keeps the widths of single characters in parts of 1/64 px.
            let width = if is_split {
                (width * 64.0).ceil() / 64.0
            } else {
                width
            };
            let (ascent, descent) = (metrics.font_ascent as f32, metrics.font_descent as f32);
            let shift = baseline_shift(self.sources.fonts, document, node, css, &metrics);
            let start = Point {
                x: self.point.x,
                y: self.point.y + shift,
            };
            let own = Rect::new(0.0, -ascent, width as f32, ascent + descent);
            let turned = (place.rotate != 0.0).then(|| {
                Affine::translate((f64::from(start.x), f64::from(start.y)))
                    * Affine::rotate(f64::from(place.rotate).to_radians())
            });
            self.runs.push(Run {
                node,
                rect: placed(own, start, turned),
                length: width,
                source,
                text: part,
                is_off: false,
                ascent,
                descent,
                shift,
                start,
                turned,
                chunk: Some(self.chunk),
            });
            self.point.x += width as f32;
            from = end;
            place = next.unwrap_or_default();
        }
        self.count += starts.len();
    }

    fn is_split(&self, node: NodeId) -> bool {
        let document = self.document;
        std::iter::successors(Some(node), |&id| document.parent(id))
            .take_while(|&id| document.svg_element(id).is_some_and(|name| name != "svg"))
            .any(|id| {
                document.svg_element(id) == Some("textPath")
                    || document.attribute(id, "textLength").is_some()
            })
    }

    /// Makes the text from run `first` on as long as an element says it is.
    fn stretch(&mut self, node: NodeId, first: usize, font_size: f32) {
        let wanted = self.document.attribute_str(node, "textLength");
        let Some(wanted) = wanted.and_then(|value| length(value, font_size, 0.0)) else {
            return;
        };
        let runs = &mut self.runs[first..];
        let (Some(start), Some(last)) = (runs.first().map(|run| run.start.x), runs.last()) else {
            return;
        };
        let natural = last.start.x + last.length as f32 - start;
        let count = runs.len();
        if natural <= 0.0 || wanted < 0.0 {
            return;
        }
        if self.document.attribute_str(node, "lengthAdjust") == Some("spacingAndGlyphs") {
            let by = f64::from(wanted / natural);
            let around = Affine::translate((f64::from(start), 0.0));
            let wider = around * Affine::scale_non_uniform(by, 1.0) * around.inverse();
            for run in runs {
                let own = Affine::translate((f64::from(run.start.x), f64::from(run.start.y)));
                run.turned = Some(wider * run.turned.unwrap_or(own));
                run.start.x = start + (run.start.x - start) * by as f32;
                run.rect.origin.x = start + (run.rect.origin.x - start) * by as f32;
                run.rect.size.width *= by as f32;
                run.length *= by;
            }
        } else if count > 1 {
            let more = (wanted - natural) / (count - 1) as f32;
            for (index, run) in runs.iter_mut().enumerate() {
                run.shift(more * index as f32);
            }
        }
        self.point.x = start + wanted;
    }

    /// Puts the text from run `first` on along the path that a `textPath` names.
    fn follow(&mut self, node: NodeId, first: usize, font_size: f32) {
        let document = self.document;
        let href = document.href(node);
        let target = href
            .and_then(|href| href.trim().strip_prefix('#'))
            .and_then(|id| Reference::find(document, node, id).target);
        let path = target.and_then(|id| crate::svg::outline(self.sources.again(), id));
        let Some(path) = path else {
            // Without one the text does not show.
            self.runs.truncate(first);
            return;
        };
        let line = Line::new(&path);
        let said = target.and_then(|id| document.attribute_str(id, "pathLength"));
        let said = said.and_then(|said| said.trim().parse::<f64>().ok());
        let scale = said
            .filter(|said| *said > 0.0)
            .map_or(1.0, |said| line.length / said);
        let offset = document
            .attribute_str(node, "startOffset")
            .map_or(0.0, |value| {
                let all = line.length / scale;
                length(value, font_size, all as f32).map_or(0.0, f64::from) * scale
            });
        let runs = &mut self.runs[first..];
        let (Some(start), Some(last)) = (runs.first().map(|run| run.start.x), runs.last()) else {
            return;
        };
        let natural = f64::from(last.start.x + last.length as f32 - start);
        let offset = offset - natural * f64::from(anchor(document, node));
        for run in runs {
            // The middle of each letter is on the line, which turns it.
            let middle = f64::from(run.start.x - start) + run.length / 2.0;
            let above = f64::from(run.start.y);
            run.chunk = None;
            let Some((point, angle)) = line.at(offset + middle) else {
                run.is_off = true;
                run.rect = Rect::default();
                continue;
            };
            let turned = Affine::translate(point.to_vec2())
                * Affine::rotate(angle)
                * Affine::translate((-run.length / 2.0, above));
            let own = Rect::new(
                0.0,
                run.rect.origin.y - run.start.y,
                run.length as f32,
                run.rect.size.height,
            );
            run.rect = placed(own, run.start, Some(turned));
            run.turned = Some(turned);
        }
        self.point = Point::default();
    }
}

/// The box around one in the coordinates of a run.
fn placed(own: Rect, start: Point, turned: Option<Affine>) -> Rect {
    let Some(turned) = turned else {
        return Rect {
            origin: own.origin.offset(start),
            ..own
        };
    };
    let (x, y) = (f64::from(own.origin.x), f64::from(own.origin.y));
    let own = kurbo::Rect::new(x, y, f64::from(own.max_x()), f64::from(own.max_y()));
    let around = turned.transform_rect_bbox(own);
    Rect::new(
        around.x0 as f32,
        around.y0 as f32,
        around.width() as f32,
        around.height() as f32,
    )
}
