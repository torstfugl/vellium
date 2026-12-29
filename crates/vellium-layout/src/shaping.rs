// SPDX-License-Identifier: MIT
//! Shapes paragraphs. Many new ones are shaped on several threads before their
//! layout asks for them.
use std::{collections::HashMap, ops::Range, sync::Arc};

use parley::{
    BaseDirection, FontContext, InlineBox, Layout as TextLayout, LayoutContext, VerticalAlign,
};
use rustc_hash::FxHashMap;
use style::properties::ComputedValues;
use vellium_text::{Fonts, TextBrush};
use vellium_types::NodeId;

use crate::{
    Css,
    inline::KEPT_STYLES,
    sharing::{self, Share},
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
}

/// What a paragraph is shaped from.
#[derive(Debug)]
pub(crate) struct Paragraph {
    pub text: Arc<String>,
    pub style: ShapingStyle,
    /// Where inline boxes with padding start and end.
    pub edges: Vec<(usize, bool)>,
    pub boxes: Vec<InlineBox>,
}

impl Paragraph {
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
        } = &self.style;
        let text = self.text.as_str();
        let spans = || {
            let spans = spans.iter();
            spans.map(|span| (span.range.clone(), span.styled(*single_line)))
        };
        let wraps = vellium_text::wraps_at_edges(text, &self.edges, spans());
        let wrap = move |context: parley::LineBreakContext| wraps.get(context.byte);
        let mut builder = layout.style_run_builder(fonts, text, 1.0, true);
        let default = builder.push_style(parley::TextStyle {
            // Letter spacing applies to text runs, not the boxes.
            letter_spacing: 0.0,
            ..root.styled(*single_line)
        });
        builder.set_base_direction(*direction);
        if !self.edges.is_empty() {
            builder.set_line_break_override(Some(&wrap));
        }
        let mut cursor = 0;
        for (range, style) in spans() {
            if cursor < range.start {
                builder.push_style_run(default, cursor..range.start);
            }
            cursor = range.end;
            let style = builder.push_style(style);
            builder.push_style_run(style, range);
        }
        if cursor < text.len() {
            builder.push_style_run(default, cursor..text.len());
        }
        for object in &self.boxes {
            builder.push_inline_box(object.clone());
        }
        builder.build(text)
    }
}

/// Small paragraphs by their text, to shape those with the same text and
/// styles once.
#[derive(Debug, Default)]
pub(crate) struct ShapingCache(HashMap<Arc<String>, ShapedText>);

#[derive(Debug)]
struct ShapedText {
    style: ShapingStyle,
    layout: Arc<TextLayout<TextBrush>>,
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
            let shaped = ShapedText {
                style: paragraph.style.clone(),
                layout: Arc::clone(layout),
                used: true,
            };
            self.0.insert(Arc::clone(&paragraph.text), shaped);
        }
    }

    pub fn finish_layout(&mut self) {
        self.0.retain(|_, shaped| std::mem::take(&mut shaped.used));
    }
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
) -> (Arc<Vec<Paragraph>>, Vec<Option<TextLayout<TextBrush>>>) {
    let bytes = paragraphs.iter().map(|one| one.text.len()).sum();
    let helpers = helpers(paragraphs.len(), bytes);
    let paragraphs = Arc::new(paragraphs);
    let shapers = (helpers > 0).then(|| fonts.shapers());
    let help = |share: Share<_>| -> Box<dyn FnOnce() + Send> {
        let shapers = shapers.clone();
        let paragraphs = Arc::clone(&paragraphs);
        Box::new(move || {
            if let Some(shapers) = shapers.filter(|_| !share.is_empty()) {
                shapers.with(|layout, fonts| {
                    share.work(|index| paragraphs[index].shape(layout, fonts));
                });
            }
        })
    };
    let Fonts {
        layout, context, ..
    } = fonts;
    let shaped = sharing::share(paragraphs.len(), helpers, help, |index| {
        paragraphs[index].shape(layout, context)
    });
    (paragraphs, shaped)
}
