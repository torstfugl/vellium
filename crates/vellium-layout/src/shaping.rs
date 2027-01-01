// SPDX-License-Identifier: MIT
//! Shapes paragraphs. Many new ones are shaped on several threads before their
//! layout asks for them.
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use parley::{
    BaseDirection, FontContext, InlineBox, Layout as TextLayout, LayoutContext, VerticalAlign,
};
use rustc_hash::FxHashMap;
use style::properties::ComputedValues;
use vellium_text::{Fonts, Shapers, TextBrush, WordHyphens};
use vellium_types::NodeId;

use crate::{
    Css, Id,
    inline::{Extents, KEPT_STYLES, LineSpace, Setting, measure_text},
    sharing::{self, Queue, Share, Worker},
};

type RunStyle = parley::TextStyle<'static, 'static, TextBrush>;

/// The text styles made from computed styles, by the addresses of those.
#[derive(Debug, Default)]
pub(crate) struct RunStyles(FxHashMap<*const ComputedValues, Made>);

/// The computed style keeps its address while this is there.
#[derive(Debug)]
struct Made {
    _css: Css,
    style: Arc<RunStyle>,
    /// Whether the text decides on the web fonts, which `style` is without.
    by_text: bool,
    used: bool,
}

impl RunStyles {
    pub fn get(&mut self, css: &Css, text: &str, fonts: &mut Fonts) -> Arc<RunStyle> {
        let made = self.0.entry(&raw const **css).or_insert_with(|| {
            let mut style = vellium_text::style(NodeId::NONE, css);
            style.vertical_align = VerticalAlign::BASELINE;
            let by_text = fonts.chooses_by_text(&style);
            if !by_text {
                style = fonts.with_web_fonts(text, style);
            }
            Made {
                _css: css.clone(),
                style: Arc::new(style),
                by_text,
                used: true,
            }
        });
        made.used = true;
        if made.by_text {
            Arc::new(fonts.with_web_fonts(text, (*made.style).clone()))
        } else {
            Arc::clone(&made.style)
        }
    }

    pub fn finish_layout(&mut self) {
        if self.0.len() > KEPT_STYLES {
            self.0.retain(|_, made| std::mem::take(&mut made.used));
        }
    }
}

/// A part of a paragraph with one style.
#[derive(Clone, Debug)]
pub(crate) struct Span {
    pub range: Range<usize>,
    pub style: Arc<RunStyle>,
    pub brush: TextBrush,
    pub align: VerticalAlign,
}

impl Span {
    fn styled(&self, single_line: bool) -> parley::TextStyle<'_, '_, TextBrush> {
        let mut style = vellium_text::borrowed(&self.style);
        style.brush = self.brush;
        style.vertical_align = self.align;
        if single_line {
            style.text_wrap_mode = parley::TextWrapMode::NoWrap;
            style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
        }
        style
    }
}

impl PartialEq for Span {
    fn eq(&self, other: &Self) -> bool {
        self.range == other.range
            && self.brush == other.brush
            && self.align == other.align
            && (Arc::ptr_eq(&self.style, &other.style) || self.style == other.style)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShapingStyle {
    /// The style of the line strut, and of characters without a text segment,
    /// such as those of atomic inline boxes.
    pub root: Span,
    pub spans: Vec<Span>,
    pub direction: BaseDirection,
    /// Whether spaces and breaks are as in a field with a single line.
    pub single_line: bool,
    /// Where words can be hyphenated, if they can.
    pub hyphens: Option<Arc<WordHyphens>>,
}

/// What a paragraph is shaped from.
#[derive(Debug)]
pub(crate) struct Paragraph {
    pub text: Arc<String>,
    pub style: ShapingStyle,
    /// Where inline boxes with padding start and end.
    pub edges: Vec<(usize, bool)>,
    pub boxes: Vec<InlineBox>,
    /// The style and the setting to measure a plain text with, if its box will ask.
    pub measured_for: Option<(Css, Setting)>,
}

/// A paragraph that is shaped, and maybe measured.
pub(crate) struct ShapedText {
    pub layout: TextLayout<TextBrush>,
    pub extents: Option<Extents>,
}

impl Paragraph {
    /// Shapes the text for its own box and measures it where that is asked for.
    fn prepare(
        &self,
        layout: &mut LayoutContext<TextBrush>,
        fonts: &mut FontContext,
        room: &mut TextLayout<TextBrush>,
    ) -> ShapedText {
        let layout = self.shape(layout, fonts);
        let measured_for = self.measured_for.as_ref();
        let extents = measured_for.map(|(css, setting)| measure_text(&layout, room, css, setting));
        ShapedText { layout, extents }
    }

    pub fn shape(
        &self,
        layout: &mut LayoutContext<TextBrush>,
        fonts: &mut FontContext,
    ) -> TextLayout<TextBrush> {
        let ShapingStyle {
            root,
            spans,
            direction,
            single_line,
            hyphens,
        } = &self.style;
        let text = self.text.as_str();
        let styles = spans.iter().map(|span| (span.range.clone(), &*span.style));
        let breaks = vellium_text::LineBreaks::new(text, &self.edges, styles);
        let wraps = move |context: parley::LineBreakContext| breaks.at(context);
        let mut builder = layout.style_run_builder(fonts, text, 1.0, true);
        let default = builder.push_style(parley::TextStyle {
            // Letter spacing applies to text runs, not the boxes.
            letter_spacing: 0.0,
            ..root.styled(*single_line)
        });
        builder.set_base_direction(*direction);
        builder.set_line_break_override(Some(&wraps));
        let mut cursor = 0;
        for span in spans {
            if cursor < span.range.start {
                builder.push_style_run(default, cursor..span.range.start);
            }
            cursor = span.range.end;
            let style = builder.push_style(span.styled(*single_line));
            builder.push_style_run(style, span.range.clone());
        }
        if cursor < text.len() {
            builder.push_style_run(default, cursor..text.len());
        }
        for object in &self.boxes {
            builder.push_inline_box(object.clone());
        }
        let mut layout = builder.build(text);
        if let Some(hyphens) = hyphens {
            layout.set_hyphenator(Some(Arc::clone(hyphens) as _));
        }
        layout
    }
}

/// Small paragraphs by their text, to shape those with the same text and
/// styles once.
#[derive(Debug, Default)]
pub(crate) struct ShapingCache(HashMap<Arc<String>, KeptText>);

#[derive(Debug)]
struct KeptText {
    style: ShapingStyle,
    layout: Arc<TextLayout<TextBrush>>,
    /// How large it is in a paragraph with this style.
    extents: Option<(Css, Extents)>,
    /// Its last lines, with the style and the space that they are for.
    lines: Option<(Css, LineSpace, Arc<TextLayout<TextBrush>>)>,
    used: bool,
}

impl ShapingCache {
    pub fn get(
        &mut self,
        text: &String,
        style: &ShapingStyle,
    ) -> Option<Arc<TextLayout<TextBrush>>> {
        let shaped = self.0.get_mut(text)?;
        if shaped.style != *style {
            return None;
        }
        shaped.used = true;
        Some(Arc::clone(&shaped.layout))
    }

    pub fn insert(&mut self, paragraph: &Paragraph, layout: &Arc<TextLayout<TextBrush>>) {
        // Keep small reused paragraphs through the next layout, bounded
        // independently of the number of elements in the document.
        if self.0.len() < 2048 {
            let shaped = KeptText {
                style: paragraph.style.clone(),
                layout: Arc::clone(layout),
                extents: None,
                lines: None,
                used: true,
            };
            self.0.insert(Arc::clone(&paragraph.text), shaped);
        }
    }

    /// How large a text shaped as `layout` is in a paragraph with a style.
    pub fn extents(
        &self,
        text: &String,
        layout: &Arc<TextLayout<TextBrush>>,
        css: &Css,
    ) -> Option<Extents> {
        let shaped = self.0.get(text)?;
        let (known, extents) = shaped.extents.as_ref()?;
        let same = Arc::ptr_eq(&shaped.layout, layout) && style::servo_arc::Arc::ptr_eq(known, css);
        same.then_some(*extents)
    }

    pub fn keep_extents(
        &mut self,
        text: &String,
        layout: &Arc<TextLayout<TextBrush>>,
        css: &Css,
        extents: Extents,
    ) {
        if let Some(shaped) = self.0.get_mut(text)
            && Arc::ptr_eq(&shaped.layout, layout)
        {
            shaped.extents = Some((css.clone(), extents));
        }
    }

    /// The lines of a text shaped as `layout` that the last paragraph with this style
    /// had in such a space. Most columns of a table have some texts many times.
    pub fn lines(
        &self,
        text: &String,
        layout: &Arc<TextLayout<TextBrush>>,
        css: &Css,
        space: LineSpace,
    ) -> Option<Arc<TextLayout<TextBrush>>> {
        let shaped = self.0.get(text)?;
        let (style, known, lines) = shaped.lines.as_ref()?;
        let same = Arc::ptr_eq(&shaped.layout, layout)
            && style::servo_arc::Arc::ptr_eq(style, css)
            && *known == space;
        same.then(|| Arc::clone(lines))
    }

    pub fn keep_lines(
        &mut self,
        text: &String,
        layout: &Arc<TextLayout<TextBrush>>,
        css: &Css,
        space: LineSpace,
        lines: &Arc<TextLayout<TextBrush>>,
    ) {
        if let Some(shaped) = self.0.get_mut(text)
            && Arc::ptr_eq(&shaped.layout, layout)
        {
            shaped.lines = Some((css.clone(), space, Arc::clone(lines)));
        }
    }

    pub fn finish_layout(&mut self) {
        self.0.retain(|_, shaped| std::mem::take(&mut shaped.used));
    }
}

/// How much text goes to a worker at once while boxes are built.
const PART: usize = 12_000;

/// The number of a paragraph in [`Ahead`]. No two in the process are the same.
pub(crate) type Ticket = u64;

fn next_ticket() -> Ticket {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

type ShapedAhead = (Ticket, Paragraph, ShapedText);

/// What a worker shapes at once, and with what.
struct Part {
    paragraphs: Vec<(Ticket, Paragraph)>,
    shapers: Shapers,
}

/// Shapes the text of a long page on other threads while the document's thread
/// builds its boxes and lays out what is before it.
pub(crate) struct Ahead {
    pub part: usize,
    queue: Option<Queue<Part, Vec<ShapedAhead>>>,
    /// The boxes with text that came since the last part went out, and how
    /// much text that is.
    pub boxes: Vec<Id>,
    bytes: usize,
    first: Ticket,
    /// The small texts on their way. The same ones share a layout.
    pub texts: HashSet<Arc<String>>,
    shaped: ShapedByTicket,
}

impl Ahead {
    /// `part` is how much text goes to a worker at once, if not the usual.
    pub fn new(part: Option<usize>) -> Self {
        Self {
            part: part.unwrap_or(PART),
            queue: None,
            boxes: Vec::new(),
            bytes: 0,
            first: next_ticket(),
            texts: HashSet::new(),
            shaped: ShapedByTicket::default(),
        }
    }

    /// Adds a box with text. Tells whether there is enough for a part now.
    pub fn note(&mut self, id: Id, bytes: usize) -> bool {
        self.boxes.push(id);
        self.bytes += bytes;
        self.bytes >= self.part && Queue::<(), ()>::has_helpers()
    }

    /// Whether anything went to other threads.
    pub fn is_on(&self) -> bool {
        self.queue.is_some()
    }

    pub fn ticket(&self) -> Ticket {
        next_ticket()
    }

    /// Whether a ticket is not left from an earlier layout.
    pub fn is_from(&self, ticket: Ticket) -> bool {
        ticket > self.first
    }

    pub fn send(&mut self, paragraphs: Vec<(Ticket, Paragraph)>, fonts: &mut Fonts) {
        self.bytes = 0;
        if paragraphs.is_empty() {
            return;
        }
        let part = Part {
            paragraphs,
            // A web font can have come with the last paragraphs.
            shapers: fonts.shapers(),
        };
        let help = |worker: Worker<Part, _>| -> Box<dyn FnOnce() + Send> {
            Box::new(move || {
                worker.work(|part| {
                    let mut shaped = Vec::new();
                    part.shapers
                        .with(|layout, fonts| shaped = shape_part(part.paragraphs, layout, fonts));
                    shaped
                });
            })
        };
        self.queue.get_or_insert_with(Queue::new).push(part, help);
    }

    /// The shaped paragraph with this ticket, if it is there.
    pub fn take_ready(&mut self, ticket: Ticket) -> Option<(Paragraph, ShapedText)> {
        while let Some(part) = self.queue.as_mut().and_then(Queue::ready) {
            store(&mut self.shaped, part);
        }
        self.shaped.remove(&ticket)
    }

    /// The shaped paragraph with this ticket. Without one the caller has to
    /// shape it.
    pub fn take(&mut self, ticket: Ticket, fonts: &mut Fonts) -> Option<(Paragraph, ShapedText)> {
        let first = self.first;
        let queue = self.queue.as_mut().filter(|_| ticket > first)?;
        loop {
            while let Some(part) = queue.ready() {
                store(&mut self.shaped, part);
            }
            if let Some(shaped) = self.shaped.remove(&ticket) {
                return Some(shaped);
            }
            let part = match queue.take() {
                Some(part) => shape_part(part.paragraphs, &mut fonts.layout, &mut fonts.context),
                None => queue.wait()?,
            };
            store(&mut self.shaped, part);
        }
    }
}

type ShapedByTicket = FxHashMap<Ticket, (Paragraph, ShapedText)>;

fn store(shaped: &mut ShapedByTicket, part: Vec<ShapedAhead>) {
    shaped.extend(
        part.into_iter()
            .map(|(ticket, paragraph, layout)| (ticket, (paragraph, layout))),
    );
}

fn shape_part(
    paragraphs: Vec<(Ticket, Paragraph)>,
    layout: &mut LayoutContext<TextBrush>,
    fonts: &mut FontContext,
) -> Vec<ShapedAhead> {
    let mut room = TextLayout::new();
    let shape = |(ticket, paragraph): (Ticket, Paragraph)| {
        let shaped = paragraph.prepare(layout, fonts, &mut room);
        (ticket, paragraph, shaped)
    };
    paragraphs.into_iter().map(shape).collect()
}

/// The least bytes of text that are worth waking a thread for.
const SHARE: usize = 1500;

/// How many threads are worth waking for paragraphs with this much text.
pub(crate) fn helpers(paragraphs: usize, bytes: usize) -> usize {
    sharing::helpers(paragraphs, bytes, SHARE)
}

/// Shapes paragraphs on several threads. Those of a thread that takes too long
/// are missing.
pub(crate) fn shape_all(
    paragraphs: Vec<Paragraph>,
    fonts: &mut Fonts,
) -> (Arc<Vec<Paragraph>>, Vec<Option<ShapedText>>) {
    let bytes = paragraphs.iter().map(|one| one.text.len()).sum();
    let helpers = helpers(paragraphs.len(), bytes);
    let paragraphs = Arc::new(paragraphs);
    let shapers = (helpers > 0).then(|| fonts.shapers());
    let help = |share: Share<_>| -> Box<dyn FnOnce() + Send> {
        let shapers = shapers.clone();
        let paragraphs = Arc::clone(&paragraphs);
        Box::new(move || {
            if let Some(shapers) = shapers.filter(|_| !share.is_empty()) {
                let mut room = TextLayout::new();
                shapers.with(|layout, fonts| {
                    share.work(|index| paragraphs[index].prepare(layout, fonts, &mut room));
                });
            }
        })
    };
    let Fonts {
        layout, context, ..
    } = fonts;
    let mut room = TextLayout::new();
    let shaped = sharing::share(paragraphs.len(), helpers, help, |index| {
        paragraphs[index].prepare(layout, context, &mut room)
    });
    (paragraphs, shaped)
}
