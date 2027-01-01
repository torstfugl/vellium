// SPDX-License-Identifier: MIT
use std::{borrow::Cow, collections::BTreeMap, ops::Range, rc::Rc, sync::Arc};

use parley::{AlignmentOptions, InlineBox, InlineBoxKind, Layout as TextLayout, VerticalAlign};
use style::{
    computed_values::text_wrap_mode::T as TextWrapMode,
    values::{computed::TextTransform, generics::text::GenericTextIndent},
};
use taffy::prelude::TaffyAuto;
use taffy::{
    AvailableSpace, Baselines, BlockContext, BlockPlace, CoreStyle, Display, Layout,
    LayoutBlockContainer, LayoutInput, LayoutOutput, LayoutPartialTree, OofCandidates, Rect,
    ResolveOrZero, RunMode, Size,
};
use vellium_text::{
    EditText, Fonts, HyphenatedPart, TextBrush, TextPositions, WordHyphens, WrapStyle,
};
use vellium_types::{NodeId, fragment::TextRange};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{
    Css, Id, beside,
    fragments::Placed,
    fragments::glyphs::{LineItem, list_new},
    relative::{Mover, Relative},
    shaping::{self, Paragraph, RunStyles, ShapedText, ShapingCache, ShapingStyle, Span},
    sources::{Source, Sources},
    tree::{BoxTree, Content, Footing},
};

pub(crate) enum Token<'a> {
    Text {
        owner: NodeId,
        style_owner: NodeId,
        css: Css,
        units: Cow<'a, [u16]>,
        /// Where they start in the text node.
        from: u32,
        letter: Option<Letter>,
    },
    Break {
        owner: NodeId,
        css: Css,
    },
    Box {
        id: Id,
        /// The element, if it is a replaced one.
        replaced: Option<NodeId>,
        around: Option<AlignedIn>,
    },
    /// `mark` is a character with a direction to put on both sides of it.
    Edge {
        id: Id,
        start: bool,
        mark: Option<char>,
    },
    /// The other end of an inline box that has only one edge.
    NoEdge {
        start: bool,
    },
    /// An absolutely positioned box at its place among inline content.
    /// `block` says it was block-level before positioning, which puts its
    /// static position below the content ahead of it.
    Positioned {
        id: Id,
        block: bool,
    },
    /// The place of an inline box with nothing in it. `opened` says it is on
    /// the next line if the text wraps there, as an out-of-flow box is.
    Mark {
        id: Id,
        opened: bool,
    },
    /// A float at its place among inline content.
    Float(Id),
    Bidi(&'static str),
    /// The start of the inline box of an element.
    Open(NodeId),
    /// The end of an inline box. `wraps` says that text can wrap around it and
    /// not in it.
    Close {
        wraps: bool,
    },
    /// The start of an inline box that has no text of its own, but takes the
    /// height of a line.
    Strut(Id),
    /// How the inline boxes around what follows align it.
    Align(VerticalAlign),
    /// What follows is in a relative inline box, up to `EndRelative`.
    Relative(Mover),
    EndRelative,
}

impl Token<'_> {
    /// Whether this keeps a line open: text other than collapsible white
    /// space, an atomic inline or list marker, or the edge of a padded or
    /// bordered inline.
    pub(crate) fn is_content(&self) -> bool {
        match self {
            Self::Text { units, .. } => !collapses(units),
            Self::Box { .. } | Self::Edge { .. } => true,
            _ => false,
        }
    }

    /// Whether there is a line with this on it.
    pub(crate) fn makes_line(&self) -> bool {
        use style::computed_values::white_space_collapse::T as Collapse;
        match self {
            Self::Text { css, units, .. } => {
                let collapse = css.get_inherited_text().white_space_collapse;
                !collapses(units)
                    || !units.is_empty()
                        && match collapse {
                            Collapse::Collapse => false,
                            Collapse::PreserveBreaks => {
                                units.iter().any(|&unit| matches!(unit, 0x0a | 0x0d))
                            }
                            _ => true,
                        }
            }
            Self::Break { .. } => true,
            _ => self.is_content(),
        }
    }

    pub(crate) fn plain_box(id: Id) -> Self {
        Self::Box {
            id,
            replaced: None,
            around: None,
        }
    }

    /// Whether this leaves an inline box around it without a place on the line.
    pub(crate) fn takes_no_place(&self) -> bool {
        !self.is_content() && !matches!(self, Self::Break { .. } | Self::Mark { .. })
    }
}

/// What an inline box without text of its own needs on its line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    /// Whether nothing else is in the box.
    pub empty: bool,
    pub align: VerticalAlign,
    /// Whether its line has to be as high as the text it could have.
    pub is_strut: bool,
}

/// What the alignment of a box on a line depends on besides its own style,
/// which can change without another layout of the text.
#[derive(Clone, Debug)]
pub(crate) struct AlignedIn {
    /// The style of the element around it.
    pub css: Css,
    /// How the inline boxes around it align.
    pub outer: VerticalAlign,
}

/// An inline box in the middle or at an edge of the text around it, or at an
/// edge of the line. The line places it by all that is in it there.
#[derive(Clone, Debug)]
pub(crate) struct Grouped {
    pub id: u32,
    pub owner: NodeId,
    pub css: Css,
    pub around: AlignedIn,
}

/// Whether a line places something by its own height or by that of its content.
pub(crate) fn goes_by_height(align: VerticalAlign) -> bool {
    align.is_line_relative() || align.alignment != parley::AlignmentBaseline::Baseline
}

fn shift_of(align: VerticalAlign) -> f32 {
    match align.shift {
        parley::BaselineShift::Length(shift) => shift,
        _ => 0.0,
    }
}

/// Whether text is only white space that lines collapse, where they collapse
/// any. Unlike what tables skip between their parts, this has no form feed.
pub(crate) fn collapses(units: &[u16]) -> bool {
    units
        .iter()
        .all(|&unit| matches!(unit, 0x20 | 0x09 | 0x0a | 0x0d))
}

/// Whether lines remove the spaces at their ends that have this style.
pub(crate) fn collapses_spaces(css: &Css) -> bool {
    use style::computed_values::white_space_collapse::T as Collapse;
    matches!(
        css.get_inherited_text().white_space_collapse,
        Collapse::Collapse | Collapse::PreserveBreaks
    )
}

#[derive(Clone, Debug)]
struct Segment {
    range: Range<usize>,
    owner: NodeId,
    css: Css,
    align: VerticalAlign,
    letter: Option<Letter>,
}

/// Most paragraphs have one.
type Segments = SmallVec<[Segment; 1]>;

/// The first letter of a block, with the style of its `::first-letter`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Letter {
    /// The size of its font, where `initial-letter` gives it one.
    pub font_size: Option<f32>,
}

/// A collapsed space that is only there if something follows it.
struct Space {
    owner: NodeId,
    css: Css,
    source: TextRange,
    /// How the inline boxes align it that it is in, not those before what follows.
    align: VerticalAlign,
}

/// A box among the text.
#[derive(Debug)]
struct Object {
    index: usize,
    id: Id,
    kind: InlineBoxKind,
    around: Option<AlignedIn>,
    /// The relative inline box around it.
    relative: Option<usize>,
    /// Whether an inline box starts between the text or box before it and
    /// this one, if it is out of flow.
    opened: bool,
    /// For the place of an empty inline box and for a strut, whether it goes to
    /// the next line where the text wraps.
    opens: Option<parley::Opens>,
    /// For the edge of an inline box, whether the box starts there.
    edge: Option<bool>,
    /// Whether it is generated text that wraps with what is beside it as if it were not
    /// there: text that comes first, or last.
    joins: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct Inline {
    /// The text and its sources are shared with the paragraph's `Flow`.
    pub(crate) text: Arc<String>,
    segments: Rc<Segments>,
    pub(crate) sources: Arc<Sources>,
    objects: Vec<Object>,
    /// The positioned boxes among `objects` that were block-level.
    block_positioned: Vec<Id>,
    /// The relative inline boxes, outer ones first.
    pub(crate) relatives: Vec<Relative>,
    /// The line breaks after which a line starts below floats, by how many
    /// others are before them.
    clears: Box<[(usize, crate::css::stylo::Clear)]>,
    /// There if it has relative inline boxes or out-of-flow ones.
    lookup: Option<Box<Lookup>>,
    single_line: bool,
    is_control: bool,
    /// Whether some of the text hyphenates words.
    hyphenates: bool,
    /// Whether other content of its block comes before it, so that its first
    /// line is not the block's.
    pub(crate) continues: bool,
    /// Whether a block in one of its inline boxes ends it.
    pub(crate) goes_on: bool,
    /// Whether the box around it is as wide as its content, or asks for that.
    pub(crate) is_measured: bool,
    /// Where text can wrap though it cannot in the inline box that ends there.
    wraps_after: Vec<usize>,
    /// The inline boxes in it that its lines place by their content.
    pub(crate) groups: Vec<Grouped>,
    pub(crate) layout: Option<Arc<TextLayout<TextBrush>>>,
    unbroken: Option<Shaped>,
    /// What the lines in that are for, if they are for anything.
    space: Option<LineSpace>,
    /// Where the shaped text will be that another thread is at.
    ahead: Option<shaping::Ticket>,
    pub(crate) overflow_marker: Option<Box<OverflowMarker>>,
    /// The last line that `-webkit-line-clamp` shows of text that goes on, and
    /// its ellipsis.
    pub(crate) last_shown: Option<Box<(usize, OverflowMarker)>>,
    /// The height of all its lines, if `-webkit-line-clamp` does not show all.
    pub(crate) full_height: Option<f32>,
    /// How far the paragraph reaches without the boxes on its lines.
    pub(crate) plain_reach: Rect<f32>,
    /// The width that percentages in it resolve against.
    pub(crate) basis: Option<f32>,
    pub(crate) edit: Option<(EditText, bool)>,
    /// The fragments last made from this paragraph.
    pub(crate) placed: Vec<Placed>,
    /// Those of them that the box around the paragraph lists as children.
    pub(crate) tops: Box<[vellium_types::fragment::FragmentId]>,
    pub(crate) flow: Option<crate::text_flow::FlowId>,
    /// Whether something on its lines depends on more of the box around it than
    /// where the lines wrap.
    pub(crate) placed_by_width: bool,
    /// How what is added next aligns, and whether that is new.
    align: VerticalAlign,
    starts_segment: bool,
    /// The letter that is added next.
    letter: Option<Letter>,
}

/// Finds what is in a paragraph with relative inline boxes or out-of-flow ones.
#[derive(Debug, Default)]
struct Lookup {
    /// The elements with text in a relative inline box, with the innermost.
    in_relative: FxHashMap<NodeId, usize>,
    /// The relative inline boxes by their elements.
    owned: FxHashMap<NodeId, usize>,
    /// Where the boxes are in `objects`.
    places: FxHashMap<Id, usize>,
}

fn unsized_object(id: Id, kind: InlineBoxKind, index: usize) -> InlineBox {
    InlineBox {
        id: usize::from(id) as u64,
        kind,
        index,
        width: 0.0,
        height: 0.0,
        baseline: None,
        opens: parley::Opens::Never,
        vertical_align: VerticalAlign::BASELINE,
    }
}

/// What the lines of a paragraph go by besides its style and its width.
#[derive(Debug)]
pub(crate) struct Setting {
    continues: bool,
    tabs: bool,
}

impl Setting {
    /// Prepares a layout for its lines, and returns the indent of the first.
    pub fn apply(
        &self,
        layout: &mut TextLayout<TextBrush>,
        css: &Css,
        basis: Option<f32>,
    ) -> (f32, parley::IndentOptions) {
        let text_align = css.get_inherited_text().text_align;
        layout.set_alignment(
            vellium_text::text_align(text_align),
            AlignmentOptions {
                last_line_alignment: vellium_text::text_align_last(*css.get_text_align_last()),
                ..Default::default()
            },
        );
        let GenericTextIndent {
            length,
            hanging,
            each_line,
        } = css.get_inherited_text().text_indent.clone();
        let basis = style::values::computed::CSSPixelLength::new(basis.unwrap_or(0.0));
        let indent = length.resolve(basis).px();
        let options = parley::IndentOptions {
            hanging,
            each_line,
            continues: self.continues,
        };
        layout.set_text_indent(indent, options);
        layout.set_text_justify(vellium_text::text_justify(css));
        if self.tabs {
            let [word, letter] = vellium_text::spacing(css);
            layout.set_tab_spacing(word, letter);
        }
        (indent, options)
    }
}

/// Breaks a text that has no floats beside it into lines. `open` text can choose
/// its width up to the space there is, with room for the edges at its `end`.
/// Notes how wide its content is, if that matters, and returns the room for the
/// edges.
pub(crate) fn break_text(
    layout: &mut TextLayout<TextBrush>,
    space: AvailableSpace,
    (open, end): (bool, Option<(usize, f32)>),
    (wrap, hyphen_cost, most): (WrapStyle, f64, usize),
    content: &mut Option<parley::ContentWidths>,
) -> f32 {
    let mut room_for_edges = f32::NEG_INFINITY;
    let mut least = |layout: &mut TextLayout<TextBrush>, min: f32| {
        let Some((from, edges)) = end else { return min };
        room_for_edges = in_64ths(vellium_text::widest_word(layout, from) + edges);
        min.max(room_for_edges)
    };
    let mut content = || *content.insert(layout.calculate_content_widths());
    let limit = match space {
        AvailableSpace::Definite(value) => {
            let content = content();
            let value = if open {
                value.max(least(layout, content.min))
            } else {
                value
            };
            // A box made to fit this content gets its width back
            // through sums that each round. Chromium keeps
            // widths in 64ths of a pixel, where they are equal.
            let short = content.max - value;
            Some(if short > 0.0 && short < 1.0 / 64.0 {
                content.max
            } else if (content.min - value).abs() < 1.0 / 256.0 {
                in_64ths(value)
            } else {
                value.max(0.0)
            })
        }
        AvailableSpace::MinContent => {
            let min = content().min;
            Some(in_64ths(least(layout, min)))
        }
        AvailableSpace::MaxContent => None,
    };
    vellium_text::break_lines(layout, limit, wrap, hyphen_cost, most);
    room_for_edges
}

/// How large a text is, and how far down its first and its last baseline are.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Extent {
    size: Size<f32>,
    baselines: Baselines,
}

/// A text at its least and at its greatest width.
pub(crate) type Extents = [Extent; 2];

/// Measures a text without anything else in it at both widths. Its lines go into
/// `room`.
pub(crate) fn measure_text(
    layout: &TextLayout<TextBrush>,
    room: &mut TextLayout<TextBrush>,
    css: &Css,
    setting: &Setting,
) -> Extents {
    room.take_shaped(layout);
    setting.apply(room, css, None);
    let wrap = (WrapStyle::Fill, vellium_text::hyphen_cost(css), usize::MAX);
    let mut content = None;
    let mut measure = |space, content: &mut _| {
        break_text(room, space, (true, None), wrap, content);
        let baseline = |line: parley::Line<'_, TextBrush>| line.metrics().baseline;
        Extent {
            size: Size {
                width: Inline::width(room, f32::NEG_INFINITY),
                height: room.height(),
            },
            baselines: Baselines {
                first: room.lines().next().map(baseline),
                last: room.lines().next_back().map(baseline),
            },
        }
    };
    let least = measure(AvailableSpace::MinContent, &mut content);
    // Most short texts have no place to wrap at.
    if content.is_some_and(|content| content.min == content.max) {
        return [least; 2];
    }
    [least, measure(AvailableSpace::MaxContent, &mut None)]
}

/// A paragraph shaped around inline boxes of these sizes.
#[derive(Debug)]
pub(crate) struct Shaped {
    pub boxes: Vec<InlineBox>,
    pub layout: Arc<TextLayout<TextBrush>>,
    /// What came of it with the style of the paragraph, if it was asked for.
    pub extents: Option<Extents>,
}

impl Shaped {
    /// Another thread's layout of a paragraph, which others can have too if it
    /// `shares` them.
    fn shared(
        shapes: &mut ShapingCache,
        paragraph: &Paragraph,
        ShapedText { layout, extents }: ShapedText,
        shares: bool,
    ) -> Self {
        let layout = Arc::new(layout);
        if shares {
            shapes.insert(paragraph, &layout);
            if let Some((extents, (css, setting))) = extents.zip(paragraph.measured_for.as_ref())
                && !setting.continues
            {
                shapes.keep_extents(&paragraph.text, &layout, css, extents);
            }
        }
        Self {
            boxes: paragraph.boxes.clone(),
            layout,
            extents,
        }
    }

    /// Gives the boxes their sizes. Tells whether that was all to do, as the
    /// text around them stays as it is shaped.
    fn fit<'a>(&mut self, boxes: impl ExactSizeIterator<Item = &'a InlineBox> + Clone) -> bool {
        let mut places = self.boxes.iter().zip(boxes.clone());
        if self.boxes.len() != boxes.len()
            || !places.all(|(old, new)| (old.index, old.kind) == (new.index, new.kind))
        {
            return false;
        }
        for (place, (old, new)) in self.boxes.iter_mut().zip(boxes).enumerate() {
            if old != new {
                old.clone_from(new);
                Arc::make_mut(&mut self.layout).edit_inline_box(place, |object| {
                    object.clone_from(new);
                });
            }
        }
        true
    }
}

#[derive(Debug)]
pub(crate) struct OverflowMarker {
    pub width: f32,
    pub layout: TextLayout<TextBrush>,
}

/// The text that a line ends with where it cannot show all.
pub(crate) fn shape_marker(
    fonts: &mut vellium_text::Fonts,
    owner: NodeId,
    css: &Css,
    marker: &str,
) -> TextLayout<TextBrush> {
    let mut style = vellium_text::style(owner, css);
    style.vertical_align = VerticalAlign::BASELINE;
    let style = fonts.with_web_fonts(marker, style);
    let mut builder = fonts
        .layout
        .style_run_builder(&mut fonts.context, marker, 1.0, true);
    let style = builder.push_style(style);
    builder.push_style_run(style, ..);
    let mut layout = builder.build(marker);
    layout.break_all_lines(None);
    layout
}

/// Shaped text whose lines nobody else has, to break it into others.
pub(crate) fn unshared(layout: Arc<TextLayout<TextBrush>>) -> Arc<TextLayout<TextBrush>> {
    if Arc::strong_count(&layout) == 1 {
        return layout;
    }
    Arc::new(layout.unbroken())
}

/// Rounds up to what Chromium keeps widths in. The other words can take all of the
/// width that the widest word has this way.
pub(crate) fn in_64ths(width: f32) -> f32 {
    (width * 64.0 - 0.001).ceil() / 64.0
}

/// Whether a character is in ASCII and neither a control nor a space.
fn is_plain(unit: u16) -> bool {
    (0x21..0x7f).contains(&unit)
}

/// Whether a letter after `ch` is the first of its word. `before` is what this was for
/// `ch`.
fn starts_word(before: bool, ch: char) -> bool {
    match ch {
        _ if ch.is_ascii_alphanumeric() => false,
        // They can be in the middle of a word.
        '\'' | '\u{2019}' | '\u{b7}' | '_' | '\u{ad}' | '\u{300}'..='\u{36f}' => before,
        // Every one of these can be a word, as for Chromium.
        '\u{3041}'..='\u{30ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}' => true,
        _ => !ch.is_alphanumeric(),
    }
}

/// A line that ends with a marker.
pub(crate) struct MarkedLine {
    /// Where the marker starts.
    pub x: f32,
    /// The part of the line that has room beside it.
    room: [f32; 2],
}

impl MarkedLine {
    /// Whether a glyph or box, from where it starts and how wide it is, shows
    /// beside the marker.
    pub fn shows(&self, [x, width]: [f32; 2]) -> bool {
        x >= self.room[0] && x + width <= self.room[1]
    }
}

impl OverflowMarker {
    /// Puts the marker on a line right after the last that has room. `width` is
    /// that of the line without the spaces where it wraps.
    ///
    /// As in Chromium, a line that is not at the start of its box has as much
    /// room as one that is, so that the marker can stick out.
    pub fn on(&self, line: &parley::Line<'_, TextBrush>, width: f32, rtl: bool) -> MarkedLine {
        let metrics = line.metrics();
        let start = metrics.inline_min_coord + metrics.offset;
        let own = self.layout.width();
        // Where the line starts and ends, as far as it is in the box.
        let edge = if rtl {
            (start + metrics.hanging_advance + width).min(self.width)
        } else {
            start.max(0.0)
        };
        let room = if rtl {
            [edge - self.width + own, f32::INFINITY]
        } else {
            [f32::NEG_INFINITY, edge + self.width - own]
        };
        let mut marked = MarkedLine { x: edge, room };
        // The spaces at the end are not in the line.
        let limit = if rtl { edge - width } else { edge + width };
        let mut add = |place: [f32; 2]| {
            if marked.shows(place) {
                marked.x = if rtl {
                    marked.x.min(place[0]).max(limit)
                } else {
                    marked.x.max(place[0] + place[1]).min(limit)
                };
            }
        };
        for item in line.items() {
            match item {
                parley::PositionedLayoutItem::GlyphRun(run) => run
                    .positioned_glyphs()
                    .for_each(|glyph| add([glyph.x, glyph.advance])),
                parley::PositionedLayoutItem::InlineBox(item)
                    if item.kind == InlineBoxKind::InFlow =>
                {
                    add([item.x, item.width]);
                }
                parley::PositionedLayoutItem::InlineBox(_) => {}
            }
        }
        if rtl {
            marked.x -= own;
        }
        marked
    }
}

#[derive(Debug, Default)]
pub(crate) struct LineCache {
    /// The lines of the paragraphs that this update builds again, by their elements.
    entries: FxHashMap<NodeId, Vec<LineVariant>>,
    /// Whether the old lines are of other fonts.
    is_new: bool,
    shapes: ShapingCache,
    styles: RunStyles,
    /// The ascent and descent of the inline boxes with a style.
    pub(crate) struts: FxHashMap<*const style::properties::ComputedValues, Strut>,
    /// What texts are measured in, which makes room for that once.
    measure: Option<Arc<TextLayout<TextBrush>>>,
}

/// The most computed styles to keep something for from layout to layout. Past
/// that only those of the last layout stay.
pub(crate) const KEPT_STYLES: usize = 256;

/// The style keeps its address while this is there.
#[derive(Debug)]
pub(crate) struct Strut {
    pub _css: Css,
    pub extent: [f32; 2],
    /// How far a line with it reaches over and under the baseline.
    pub line: [f32; 2],
    pub x_height: f32,
    pub used: bool,
}

#[derive(Debug)]
pub(crate) struct LineVariant {
    text: Arc<String>,
    css: Css,
    segments: Rc<Segments>,
    /// The parts of the text that hyphenate words, which can be of other text nodes.
    hyphenated: Box<[HyphenatedPart]>,
    single_line: bool,
    continues: bool,
    /// The room that the lines are for, if they are for any.
    space: Option<LineSpace>,
    layout: Arc<TextLayout<TextBrush>>,
}

/// The room there is for lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineSpace {
    width: AvailableSpace,
    /// Whether the text can choose its width up to that.
    open: bool,
    basis: Option<f32>,
    /// How to choose where lines wrap, and the most lines to choose for.
    wrap: (WrapStyle, usize),
}

impl LineCache {
    /// For a document with other fonts than before.
    pub fn for_new_fonts() -> Self {
        Self {
            is_new: true,
            ..Self::default()
        }
    }

    /// Forgets what only one layout needs. Old lines go to `left`.
    pub fn finish_layout(&mut self, left: &mut Vec<LineVariant>) {
        left.extend(self.entries.drain().flat_map(|(_, lines)| lines));
        self.is_new = false;
        self.measure = None;
        if self.struts.len() > KEPT_STYLES {
            self.struts
                .retain(|_, strut| std::mem::take(&mut strut.used));
        }
        self.shapes.finish_layout();
        self.styles.finish_layout();
    }

    /// Shapes a paragraph around boxes of these sizes, unless another one had the same
    /// text and styles.
    fn shape(
        &mut self,
        inline: &Inline,
        around: (NodeId, &Css),
        boxes: Vec<InlineBox>,
        fonts: &mut Fonts,
        count: &mut u64,
    ) -> Arc<TextLayout<TextBrush>> {
        let paragraph = inline.paragraph(around, boxes, &mut self.styles, fonts);
        let shares = inline.shares_shaping();
        if shares && let Some(known) = self.shapes.get(&inline.text, &paragraph.style) {
            return known;
        }
        *count += 1;
        let Fonts {
            layout, context, ..
        } = fonts;
        let layout = Arc::new(paragraph.shape(layout, context));
        if shares {
            self.shapes.insert(&paragraph, &layout);
        }
        layout
    }

    /// Keeps the lines of a paragraph that is gone for one that takes its place with
    /// the same text and styles.
    pub fn keep(&mut self, owner: NodeId, inline: &Inline, css: &Css) {
        if self.is_new || !inline.keeps_lines(owner) {
            return;
        }
        let (layout, space) = match (&inline.unbroken, &inline.layout) {
            (Some(shaped), _) => (&shaped.layout, inline.space),
            (None, Some(layout)) => (layout, None),
            (None, None) => return,
        };
        self.entries.entry(owner).or_default().push(LineVariant {
            text: Arc::clone(&inline.text),
            css: css.clone(),
            segments: Rc::clone(&inline.segments),
            hyphenated: inline.hyphenated_parts(),
            single_line: inline.single_line,
            continues: inline.continues,
            space,
            layout: Arc::clone(layout),
        });
    }

    /// The lines that were kept of the same text and styles in this space, or in any
    /// without one. Others can be broken from the shaped text of those.
    fn kept(
        &self,
        owner: NodeId,
        inline: &Inline,
        css: &Css,
        space: Option<LineSpace>,
    ) -> Option<&Arc<TextLayout<TextBrush>>> {
        if self.entries.is_empty() || !inline.keeps_lines(owner) {
            return None;
        }
        let mut variants = self.entries.get(&owner)?.iter();
        let fits = |entry: &&LineVariant| space.is_none() || entry.space == space;
        let same = variants.find(|entry| fits(entry) && entry.is_of(inline, css))?;
        Some(&same.layout)
    }
}

impl LineVariant {
    /// Whether these are lines of the same text with the same styles.
    fn is_of(&self, inline: &Inline, css: &Css) -> bool {
        self.single_line == inline.single_line
            && self.continues == inline.continues
            && style::servo_arc::Arc::ptr_eq(&self.css, css)
            && self.text == inline.text
            && self.segments.len() == inline.segments.len()
            && self.segments.iter().zip(&*inline.segments).all(|(a, b)| {
                a.range == b.range
                    && a.owner == b.owner
                    && a.align == b.align
                    && a.letter == b.letter
                    && style::servo_arc::Arc::ptr_eq(&a.css, &b.css)
            })
            && (!inline.hyphenates || self.hyphenated == inline.hyphenated_parts())
    }
}

impl Inline {
    /// Takes all of the tokens.
    pub(crate) fn new(tokens: &mut Vec<Token<'_>>) -> Self {
        Self::build(tokens, false, false)
    }

    pub(crate) fn control(owner: NodeId, css: Css, units: Box<[u16]>, single_line: bool) -> Self {
        Self::build(
            &mut vec![Token::Text {
                owner,
                style_owner: owner,
                css,
                units: units.into_vec().into(),
                from: 0,
                letter: None,
            }],
            single_line,
            true,
        )
    }

    fn build(tokens: &mut Vec<Token<'_>>, single_line: bool, is_control: bool) -> Self {
        let (mut bytes, mut texts, mut edges) = (0, 0, 0);
        for token in &*tokens {
            match token {
                Token::Text { units, .. } => (bytes, texts) = (bytes + units.len(), texts + 1),
                Token::Edge { .. } => (bytes, edges) = (bytes + '\u{fffc}'.len_utf8(), edges + 1),
                _ => {}
            }
        }
        let mut result = Self {
            text: Arc::new(String::with_capacity(bytes)),
            segments: Rc::new(Segments::with_capacity(texts)),
            sources: Arc::default(),
            objects: Vec::with_capacity(edges),
            block_positioned: Vec::new(),
            relatives: Vec::new(),
            clears: Box::default(),
            lookup: None,
            single_line,
            is_control,
            hyphenates: false,
            continues: false,
            goes_on: false,
            is_measured: false,
            wraps_after: Vec::new(),
            groups: Vec::new(),
            layout: None,
            unbroken: None,
            space: None,
            ahead: None,
            overflow_marker: None,
            last_shown: None,
            full_height: None,
            plain_reach: Rect::ZERO,
            basis: None,
            edit: None,
            placed: Vec::new(),
            tops: Box::default(),
            flow: None,
            placed_by_width: false,
            align: VerticalAlign::BASELINE,
            starts_segment: false,
            letter: None,
        };
        let mut space = None;
        // Whether the line has nothing yet, or a collapsed space last, before
        // edges and bidi controls. Another such space goes then.
        let mut spaced = true;
        // Inline-level positioned boxes met since the pending space, which
        // move after it if it survives collapsing.
        let mut ahead_of_space = 0;
        let mut at_word_start = true;
        let mut relative = None;
        let mut clears = Vec::new();
        // How many inline boxes started after the last text or box and did not
        // end yet.
        let mut opened = 0_usize;
        // The empty inline boxes in those, which go to the next line with them.
        let mut waiting: Vec<usize> = Vec::new();
        let goes_on = tokens
            .iter()
            .any(|token| matches!(token, Token::Edge { .. } | Token::Bidi(_)))
            .then(|| Self::goes_on(tokens));
        for (place, token) in tokens.drain(..).enumerate() {
            match token {
                Token::Open(_) => opened += 1,
                Token::Close { wraps } => {
                    if wraps && !result.text.is_empty() && !result.text.ends_with([' ', '\t']) {
                        result.wraps_after.push(result.text.len());
                    }
                    opened = opened.saturating_sub(1);
                    if opened == 0 {
                        waiting.clear();
                    }
                }
                Token::Strut(id) => {
                    result.push_object(id, InlineBoxKind::OutOfFlow, relative);
                    let object = result.objects.last_mut().expect("the new object");
                    object.opens = Some(parley::Opens::Always);
                    if space.is_some() {
                        ahead_of_space += 1;
                    }
                }
                Token::Align(align) => {
                    result.align = align;
                    result.starts_segment = true;
                }
                Token::Relative(mover) => {
                    let index = result.relatives.len();
                    let owned = &mut result.lookup.get_or_insert_default().owned;
                    owned.entry(mover.owner).or_insert(index);
                    result.relatives.push(Relative::new(mover, relative));
                    relative = Some(index);
                }
                Token::EndRelative => {
                    relative = relative.and_then(|inner: usize| result.relatives[inner].around);
                }
                Token::Text {
                    owner,
                    style_owner,
                    css,
                    units,
                    from,
                    letter,
                } => {
                    if result.letter != letter {
                        result.letter = letter;
                        result.starts_segment = true;
                    }
                    if let Some(relative) = relative {
                        let lookup = result.lookup.get_or_insert_default();
                        lookup.in_relative.insert(style_owner, relative);
                    }
                    use style::computed_values::white_space_collapse::T as Collapse;
                    let collapse = if single_line {
                        Collapse::PreserveSpaces
                    } else {
                        css.get_inherited_text().white_space_collapse
                    };
                    let transform = css.get_inherited_text().text_transform;
                    let keeps_spaces =
                        !matches!(collapse, Collapse::Collapse | Collapse::PreserveBreaks);
                    let is_kept = |unit| is_plain(unit) || keeps_spaces && unit == u16::from(b' ');
                    let mut offset = 0;
                    loop {
                        let rest = &units[offset as usize..];
                        // Most text is long words of characters that stay as they are.
                        let count = match transform.is_empty() {
                            true => rest.iter().take_while(|&&unit| is_kept(unit)).count(),
                            false => 0,
                        };
                        if count > 2 {
                            if opened > 0 {
                                opened = 0;
                                result.open_with_room(&mut waiting);
                            }
                            spaced = false;
                            if let Some(space) = space.take() {
                                result.push_space(ahead_of_space, space);
                            }
                            let word = &rest[..count];
                            result.push_plain(word, style_owner, &css, owner, from + offset);
                            offset += count as u32;
                            at_word_start = (word.iter()).fold(at_word_start, |before, &unit| {
                                starts_word(before, char::from(unit as u8))
                            });
                            continue;
                        }
                        let Some(ch) = char::decode_utf16(rest.iter().copied()).next() else {
                            break;
                        };
                        let ch = ch.unwrap_or(char::REPLACEMENT_CHARACTER);
                        let start_utf16 = offset;
                        offset += ch.len_utf16() as u32;
                        let ch = if ch == '\r' {
                            if units.get(offset as usize) == Some(&u16::from(b'\n')) {
                                offset += 1;
                            }
                            '\n'
                        } else {
                            ch
                        };
                        let source = TextRange {
                            node: owner,
                            start_utf16: from + start_utf16,
                            end_utf16: from + offset,
                        };
                        let collapsible = match collapse {
                            Collapse::Collapse => matches!(ch, ' ' | '\t' | '\n'),
                            Collapse::PreserveBreaks => matches!(ch, ' ' | '\t'),
                            _ => false,
                        };
                        if collapsible {
                            if !spaced && space.is_none() {
                                space = Some(Space {
                                    owner: style_owner,
                                    css: css.clone(),
                                    source,
                                    align: result.align,
                                });
                                ahead_of_space = 0;
                                opened = 0;
                                waiting.clear();
                            }
                            at_word_start = true;
                            continue;
                        }
                        if opened > 0 {
                            opened = 0;
                            result.open_with_room(&mut waiting);
                        }
                        spaced = ch == '\n' && collapse != Collapse::PreserveSpaces;
                        if spaced {
                            space = None;
                        } else if let Some(space) = space.take() {
                            result.push_space(ahead_of_space, space);
                        }
                        let ch =
                            if collapse == Collapse::PreserveSpaces && matches!(ch, '\n' | '\t') {
                                ' '
                            } else {
                                ch
                            };
                        if transform.is_empty() {
                            result.push(ch.encode_utf8(&mut [0; 4]), style_owner, &css, source);
                            at_word_start = starts_word(at_word_start, ch);
                            continue;
                        }
                        let transformed: String = if transform.contains(TextTransform::UPPERCASE)
                            || (at_word_start && transform.contains(TextTransform::CAPITALIZE))
                        {
                            ch.to_uppercase().collect()
                        } else if transform.contains(TextTransform::LOWERCASE) {
                            ch.to_lowercase().collect()
                        } else {
                            ch.to_string()
                        };
                        result.push(&transformed, style_owner, &css, source);
                        at_word_start = starts_word(at_word_start, ch);
                    }
                }
                Token::Break { owner, css } => {
                    space = None;
                    spaced = true;
                    opened = 0;
                    waiting.clear();
                    if let Some(relative) = relative {
                        let lookup = result.lookup.get_or_insert_default();
                        lookup.in_relative.insert(owner, relative);
                    }
                    let clear = css.get_box().clear;
                    if clear != crate::css::stylo::Clear::None {
                        clears.push((result.text.matches('\n').count(), clear));
                    }
                    result.push(
                        "\n",
                        owner,
                        &css,
                        TextRange {
                            node: owner,
                            start_utf16: 0,
                            end_utf16: 0,
                        },
                    );
                    at_word_start = true;
                }
                Token::Bidi(control) => {
                    // The space before them is not in the part they are around.
                    if goes_on.as_ref().is_some_and(|goes_on| goes_on[place])
                        && let Some(space) = space.take()
                    {
                        result.push_space(ahead_of_space, space);
                        spaced = true;
                    }
                    result.text_mut().push_str(control);
                }
                Token::Positioned { id, block } => {
                    result.push_object(id, InlineBoxKind::OutOfFlow, relative);
                    result.objects.last_mut().expect("the new object").opened = opened > 0;
                    if block {
                        result.block_positioned.push(id);
                        ahead_of_space = 0;
                    } else if space.is_some() {
                        ahead_of_space += 1;
                    }
                }
                Token::Float(id) => {
                    result.push_object(id, InlineBoxKind::CustomOutOfFlow, relative);
                    if space.is_some() {
                        ahead_of_space += 1;
                    }
                }
                Token::Mark { id, opened: along } => {
                    result.push_object(id, InlineBoxKind::OutOfFlow, relative);
                    let object = result.objects.last_mut().expect("the new object");
                    if along {
                        object.opened = true;
                    } else {
                        object.opens = Some(parley::Opens::Never);
                        waiting.push(result.objects.len() - 1);
                    }
                    if space.is_some() {
                        ahead_of_space += 1;
                    }
                }
                Token::NoEdge { .. } => {}
                Token::Edge { id, start, mark } => {
                    // At the end of a line the space goes, and the edge does
                    // not keep it.
                    if goes_on.as_ref().is_some_and(|goes_on| goes_on[place])
                        && let Some(space) = space.take()
                    {
                        result.push_space(ahead_of_space, space);
                        spaced = true;
                    }
                    if space.is_none() {
                        ahead_of_space = 0;
                    }
                    if !start {
                        opened = 0;
                        waiting.clear();
                    }
                    result.text_mut().extend(mark);
                    result.push_object(id, InlineBoxKind::InFlow, relative);
                    result.objects.last_mut().expect("the new object").edge = Some(start);
                    result.text_mut().push('\u{fffc}');
                    result.text_mut().extend(mark);
                }
                Token::Box {
                    id,
                    replaced,
                    around,
                } => {
                    opened = 0;
                    result.open_with_room(&mut waiting);
                    spaced = false;
                    if let Some(space) = space.take() {
                        result.push_space(ahead_of_space, space);
                    }
                    // The containing block supplies the style of the object replacement character.
                    // Replaced DOM elements have boundary points on either side in their parent.
                    let index = result.text.len();
                    if let Some(node) = replaced {
                        result.sources_mut().push(Source {
                            byte: index as u32,
                            range: TextRange {
                                node,
                                start_utf16: 0,
                                end_utf16: 0,
                            },
                        });
                    }
                    result.push_object(id, InlineBoxKind::InFlow, relative);
                    result.objects.last_mut().expect("the new object").around = around;
                    result.text_mut().push('\u{fffc}');
                    at_word_start = true;
                }
            }
        }
        result.clears = clears.into();
        let out_of_flow = |object: &Object| object.kind != InlineBoxKind::InFlow;
        if result.sources.is_empty()
            && !result.text.is_empty()
            && result.objects.iter().all(out_of_flow)
        {
            // Bidi controls around nothing make no line.
            result.text_mut().clear();
            result.wraps_after.clear();
            for object in &mut result.objects {
                object.index = 0;
            }
        }
        if !result.relatives.is_empty() || result.objects.iter().any(out_of_flow) {
            let objects = result.objects.iter().enumerate();
            let places = objects.map(|(place, object)| (object.id, place)).collect();
            result.lookup.get_or_insert_default().places = places;
        }
        let is_flat = |object: &Object| object.edge.is_some();
        result.placed_by_width = !result.objects.iter().all(is_flat);
        result.text_mut().shrink_to_fit();
        result.sources_mut().shrink_to_fit();
        result.segments_mut().shrink_to_fit();
        result.objects.shrink_to_fit();
        result
    }

    /// For each token, whether text or a box follows on its line.
    fn goes_on(tokens: &[Token<'_>]) -> Vec<bool> {
        let mut follows = false;
        let mut goes_on = vec![false; tokens.len()];
        for (token, goes_on) in tokens.iter().zip(&mut goes_on).rev() {
            *goes_on = follows;
            match token {
                Token::Text { units, .. } => follows |= !collapses(units),
                Token::Box { .. } => follows = true,
                Token::Break { .. } => follows = false,
                _ => {}
            }
        }
        goes_on
    }

    fn text_mut(&mut self) -> &mut String {
        Arc::get_mut(&mut self.text).expect("text of a paragraph being built")
    }

    fn sources_mut(&mut self) -> &mut Sources {
        Arc::get_mut(&mut self.sources).expect("sources of a paragraph being built")
    }

    fn segments_mut(&mut self) -> &mut Segments {
        Rc::get_mut(&mut self.segments).expect("segments of a paragraph being built")
    }

    /// Has the empty inline boxes at these places go to the next line where the
    /// text wraps, if the space before them has room.
    fn open_with_room(&mut self, waiting: &mut Vec<usize>) {
        for place in waiting.drain(..) {
            self.objects[place].opens = Some(parley::Opens::WithRoom);
        }
    }

    fn push_object(&mut self, id: Id, kind: InlineBoxKind, relative: Option<usize>) {
        self.objects.push(Object {
            index: self.text.len(),
            id,
            kind,
            around: None,
            relative,
            opened: false,
            opens: None,
            edge: None,
            joins: None,
        });
    }

    /// Adds a collapsed space. The last `ahead` objects, positioned boxes
    /// that came after it in the document, move behind it.
    #[inline(always)]
    fn push_space(&mut self, ahead: usize, space: Space) {
        let from = self.objects.len() - ahead;
        let align = std::mem::replace(&mut self.align, space.align);
        self.push(" ", space.owner, &space.css, space.source);
        self.starts_segment |= align != space.align;
        self.align = align;
        for object in &mut self.objects[from..] {
            object.index = self.text.len();
        }
    }

    /// Where the last text starts and how wide the edges after it are, if these
    /// end the paragraph. As in Chromium, the least width has room for them
    /// beside each word of that text.
    fn edges_at_end(&self, boxes: &[InlineBox]) -> Option<(usize, f32)> {
        let last = self.segments.last()?;
        let is_end = |object: &&Object| object.edge == Some(false);
        let ends = self.objects.iter().rev().take_while(is_end).count();
        let (before, ends) = self.objects.split_at(self.objects.len() - ends);
        let start = before.last().map_or(0, |object| object.index);
        let in_text = |object: &Object| object.index < last.range.end;
        if ends.is_empty() || ends.iter().any(in_text) || start >= last.range.end {
            return None;
        }
        let widths = boxes[boxes.len().checked_sub(ends.len())?..].iter();
        Some((
            start.max(last.range.start),
            widths.map(|edge| edge.width).sum(),
        ))
    }

    /// Whether the line starting at byte `start` has text, an inline edge or
    /// an atomic inline ahead of byte `index`.
    fn has_content_before(&self, start: usize, index: usize) -> bool {
        let Some(before) = self.text.get(start..index) else {
            return false;
        };
        before.char_indices().any(|(offset, c)| match c {
            '\u{fffc}' => self.objects.iter().any(|object| {
                object.index == start + offset && object.kind == InlineBoxKind::InFlow
            }),
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => false,
            _ => true,
        })
    }

    fn push(&mut self, value: &str, owner: NodeId, css: &Css, source: TextRange) {
        let start = self.text.len();
        self.text_mut().push_str(value);
        let sources = self.sources_mut();
        for (offset, _) in value.char_indices() {
            sources.push(Source {
                byte: (start + offset) as u32,
                range: source,
            });
        }
        self.extend_segment(start, owner, css);
    }

    /// Adds characters of the text of `node`, from `offset` on, that take one byte
    /// each.
    fn push_plain(&mut self, units: &[u16], owner: NodeId, css: &Css, node: NodeId, offset: u32) {
        let start = self.text.len();
        let text = self.text_mut();
        text.extend(units.iter().map(|&unit| char::from(unit as u8)));
        let first = Source {
            byte: start as u32,
            range: TextRange {
                node,
                start_utf16: offset,
                end_utf16: offset + 1,
            },
        };
        self.sources_mut().push_plain(first, units.len() as u32);
        self.extend_segment(start, owner, css);
    }

    /// Gives the text from `start` on its style.
    fn extend_segment(&mut self, start: usize, owner: NodeId, css: &Css) {
        let end = self.text.len();
        if !self.starts_segment
            && let Some(last) = self.segments_mut().last_mut()
            && last.range.end == start
            && last.owner == owner
            && style::servo_arc::Arc::ptr_eq(&last.css, css)
        {
            last.range.end = end;
            return;
        }
        self.starts_segment = false;
        self.hyphenates |= vellium_text::hyphenation(css).is_some();
        let segment = Segment {
            range: start..end,
            owner,
            css: css.clone(),
            align: self.align,
            letter: self.letter,
        };
        self.segments_mut().push(segment);
    }

    /// Gives the text and the relative inline boxes the style that `style`
    /// has for their elements, which lays them out the same.
    pub(crate) fn restyle(&mut self, mut style: impl FnMut(NodeId, bool) -> Option<Css>) {
        for segment in Rc::make_mut(&mut self.segments) {
            if let Some(css) = style(segment.owner, segment.letter.is_some()) {
                segment.css = css;
            }
        }
        let mut styles = self.segments.iter().map(|segment| &segment.css);
        self.hyphenates = styles.any(|css| vellium_text::hyphenation(css).is_some());
        for Relative { mover, .. } in &mut self.relatives {
            if let Some(css) = style(mover.owner, false) {
                mover.css = css;
            }
        }
    }

    /// The parts of the text that hyphenate words. Each is of one text node.
    fn hyphenated_parts(&self) -> Box<[HyphenatedPart]> {
        if !self.hyphenates {
            return Box::default();
        }
        let nodes = self.sources.nodes().map(|(_, sources)| sources.start);
        let starts = nodes.filter_map(|first| self.sources.get(first as usize));
        let mut starts = starts.map(|source| source.byte as usize).peekable();
        let mut parts = Vec::new();
        for segment in &*self.segments {
            let Range { mut start, end } = segment.range;
            let hyphenation = vellium_text::hyphenation(&segment.css);
            while start < end {
                while starts.next_if(|&next| next <= start).is_some() {}
                let next = starts.peek().map_or(end, |&next| next.min(end));
                parts.extend(hyphenation.map(|hyphenation| HyphenatedPart {
                    range: start..next,
                    hyphenation,
                }));
                start = next;
            }
        }
        parts.into()
    }

    /// The element whose style the first part of the text has.
    pub(crate) fn first_owner(&self) -> Option<NodeId> {
        self.segments.first().map(|segment| segment.owner)
    }

    /// Whether a part of the text has the style of a `::first-letter`.
    pub(crate) fn has_letter(&self) -> bool {
        self.segments.iter().any(|segment| segment.letter.is_some())
    }

    /// Finds the boxes that `joins` says wrap with the text beside them.
    pub(crate) fn join_generated(&mut self, joins: impl Fn(Id) -> Option<bool>) {
        for object in &mut self.objects {
            if object.kind == InlineBoxKind::InFlow && object.edge.is_none() {
                object.joins = joins(object.id);
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.sources.is_empty() && self.objects.is_empty()
    }

    /// The layout text and its sources, with which queries map DOM text to
    /// the layout. Form control text maps to the control's value rather than
    /// to Text nodes, so it gives neither.
    pub(crate) fn shared_sources(&self) -> Option<(Arc<String>, Arc<Sources>)> {
        (!self.is_control && !self.sources.is_empty())
            .then(|| (Arc::clone(&self.text), Arc::clone(&self.sources)))
    }

    /// Where the white space of the text collapses, in a paragraph with this style.
    pub(crate) fn collapsible(&self, css: &Css) -> crate::text_flow::Collapsible {
        let own = collapses_spaces(css);
        let others = self
            .segments
            .iter()
            .filter(|segment| collapses_spaces(&segment.css) != own);
        crate::text_flow::Collapsible {
            own,
            others: others.map(|segment| segment.range.clone()).collect(),
        }
    }

    /// Whether a line can end with an ellipsis.
    pub(crate) fn has_marker(&self) -> bool {
        self.overflow_marker.is_some() || self.last_shown.is_some()
    }

    /// Whether a box is on the lines as if it was a character.
    fn has_atomic(&self) -> bool {
        let mut objects = self.objects.iter();
        objects.any(|object| object.kind == InlineBoxKind::InFlow && object.edge.is_none())
    }

    /// See [`beside::Lines::is_rigid`].
    fn is_rigid(&self) -> bool {
        use style::values::computed::{OverflowWrap, WordBreak};
        let keeps_words = |segment: &Segment| {
            let text = segment.css.get_inherited_text();
            text.overflow_wrap == OverflowWrap::Normal && text.word_break != WordBreak::BreakWord
        };
        !self.text.contains('\t') && self.segments.iter().all(keeps_words)
    }

    pub fn has_floats(&self) -> bool {
        let mut objects = self.objects.iter();
        objects.any(|object| object.kind == InlineBoxKind::CustomOutOfFlow)
    }

    /// Whether all floats in it are before the text and the other boxes.
    fn starts_with_floats(&self) -> bool {
        let mut objects = self.objects.iter();
        objects.all(|object| object.kind != InlineBoxKind::CustomOutOfFlow || object.index == 0)
    }

    /// Notes the widths of the spaces right before floats. As in Chromium, a
    /// space in a Text node of its own, right after another one, keeps its room.
    fn note_spaces(&self, layout: &mut TextLayout<TextBrush>, floats: &mut [beside::Float]) {
        let mut broken = false;
        let is_float = |object: &&Object| object.kind == InlineBoxKind::CustomOutOfFlow;
        for (float, object) in floats.iter_mut().zip(self.objects.iter().filter(is_float)) {
            let Some(before) = self.text[..object.index].strip_suffix(' ') else {
                continue;
            };
            let last = before.chars().next_back().map_or(0, char::len_utf8);
            let start = before.len() - last;
            let mut nodes = Vec::new();
            self.sources.push_ranges(start..object.index, &mut nodes);
            let owner = |byte| {
                let segment = self.segments.iter().find(|s| s.range.contains(&byte));
                segment.map(|segment| segment.owner)
            };
            if nodes.len() == 2 && owner(start) == owner(before.len()) {
                continue;
            }
            if !std::mem::replace(&mut broken, true) {
                layout.break_all_lines(None);
            }
            let space = parley::Cluster::from_byte_index(layout, before.len());
            float.space = space.map_or(0.0, |space| space.advance());
        }
    }

    /// The width of a line without the spaces that hang where it wraps.
    pub(crate) fn line_width(line: &parley::Line<'_, TextBrush>) -> f32 {
        let metrics = line.metrics();
        line.justified_advance() - metrics.hanging_advance
    }

    /// The width of the widest line, as Parley adds it up. An indent below
    /// `least_indent` is not taken from it.
    fn width(layout: &TextLayout<TextBrush>, least_indent: f32) -> f32 {
        let lines = layout.lines().map(|line| {
            let metrics = line.metrics();
            let end = metrics.inline_min_coord + metrics.advance + metrics.indent.max(least_indent);
            end - metrics.hanging_advance
        });
        lines.fold(0.0, f32::max)
    }

    /// The width of the widest line in the last layout, as a box with only this
    /// text scrolls it.
    pub(crate) fn text_width(&self) -> f32 {
        let layout = self.layout.as_ref();
        layout.map_or(0.0, |layout| Self::width(layout, 0.0))
    }

    pub(crate) fn line_count(&self, layout: &TextLayout<TextBrush>) -> usize {
        let count = layout.len();
        // A final preserved segment break ends its line. Only an editing
        // control needs an additional empty line to accommodate its caret.
        if !self.is_control
            && count > 1
            && self.text.ends_with('\n')
            && layout
                .get(count - 1)
                .is_some_and(|line| line.text_range().is_empty())
        {
            count - 1
        } else {
            count
        }
    }

    pub(crate) fn into_text(self) -> String {
        Arc::unwrap_or_clone(self.text)
    }

    pub(crate) fn text_positions(&self) -> Option<TextPositions> {
        self.edit.as_ref().map(|(edit, placeholder)| {
            TextPositions::new(
                edit.clone(),
                self.sources
                    .iter()
                    .map(|source| (source.range.start_utf16, source.byte as usize)),
                self.text.len(),
                *placeholder,
            )
        })
    }

    /// Whether its lines are kept between layouts. Those with boxes on them
    /// carry box ids of one tree.
    fn keeps_lines(&self, owner: NodeId) -> bool {
        self.objects.is_empty() && !self.text.is_empty() && owner != NodeId::NONE
    }

    /// What the text is shaped from around these boxes.
    fn paragraph(
        &self,
        (owner, css): (NodeId, &Css),
        boxes: Vec<InlineBox>,
        styles: &mut RunStyles,
        fonts: &mut Fonts,
    ) -> Paragraph {
        let reuse = self.shares_shaping();
        let segments = self.segments.iter().enumerate();
        let mut style_of = |segment: &Segment| {
            let style = styles.get(&segment.css, &self.text[segment.range.clone()], fonts);
            match segment.letter.and_then(|letter| letter.font_size) {
                Some(font_size) => Arc::new(parley::TextStyle {
                    font_size,
                    ..(*style).clone()
                }),
                None => style,
            }
        };
        let spans = segments.map(|(index, segment)| Span {
            style: style_of(segment),
            range: segment.range.clone(),
            // A shaped layout uses ordinal brushes. Emission maps them back to
            // this paragraph's node IDs.
            brush: TextBrush(match reuse {
                true => NodeId::from_raw(index as u32 + 1),
                false => segment.owner,
            }),
            align: segment.align,
        });
        let mut spans: Vec<_> = spans.collect();
        let root = Span {
            range: 0..self.text.len(),
            // The primary font sizes the line, the one that has a space.
            style: styles.get(css, " ", fonts),
            brush: TextBrush(if reuse { NodeId::NONE } else { owner }),
            align: VerticalAlign::BASELINE,
        };
        self.set_wraps_around(&mut spans, &root, css);
        let edges = self.objects.iter();
        let edges: Vec<_> = edges
            .filter_map(|object| Some((object.index, object.edge.or(object.joins)?)))
            .collect();
        let hyphens = self.hyphenates.then(|| {
            Arc::new(WordHyphens {
                text: Arc::clone(&self.text),
                parts: self.hyphenated_parts(),
                edges: edges.iter().map(|&(index, _)| index).collect(),
            })
        });
        Paragraph {
            text: Arc::clone(&self.text),
            style: ShapingStyle {
                root,
                spans,
                direction: vellium_text::base_direction(
                    *css.get_direction(),
                    *css.get_unicode_bidi(),
                ),
                single_line: self.single_line,
                hyphens,
            },
            edges,
            boxes,
            measured_for: None,
        }
    }

    /// How many pieces of text with a style of their own there are.
    pub(crate) fn text_runs(&self) -> usize {
        self.segments.len()
    }

    /// Whether this is the text of a form control or on a single line.
    pub(crate) fn is_field(&self) -> bool {
        self.is_control || self.single_line
    }

    pub(crate) fn setting(&self) -> Setting {
        Setting {
            continues: self.continues,
            tabs: self.text.contains('\t'),
        }
    }

    /// The shaped text for another thread, which nobody else has to keep if this
    /// paragraph gets it back.
    pub(crate) fn lend_shaped(&mut self) -> Option<Shaped> {
        let shaped = self.unbroken.as_ref()?;
        if Arc::strong_count(&shaped.layout) == 1 {
            return self.unbroken.take();
        }
        Some(Shaped {
            boxes: shaped.boxes.clone(),
            layout: Arc::clone(&shaped.layout),
            extents: None,
        })
    }

    /// The element around a box says whether the text wraps after it, and at the
    /// end of an inline box it is the element around that one.
    fn set_wraps_around(&self, spans: &mut Vec<Span>, root: &Span, css: &Css) {
        use parley::TextWrapMode::{NoWrap, Wrap};
        let wraps = |css: &Css| {
            css.get_inherited_text().text_wrap_mode
                == style::computed_values::text_wrap_mode::T::Wrap
        };
        let other = |style: &Arc<parley::TextStyle<'static, 'static, TextBrush>>| {
            let mut style = (**style).clone();
            style.text_wrap_mode = match style.text_wrap_mode {
                Wrap => NoWrap,
                NoWrap => Wrap,
            };
            Arc::new(style)
        };
        let count = spans.len();
        let mut root_style = None;
        for object in &self.objects {
            let Some(around) = &object.around else {
                continue;
            };
            let end = object.index + '\u{fffc}'.len_utf8();
            let wraps_after = wraps(&around.css) || self.wraps_after.binary_search(&end).is_ok();
            if wraps_after != wraps(css) {
                spans.push(Span {
                    range: object.index..end,
                    style: Arc::clone(root_style.get_or_insert_with(|| other(&root.style))),
                    ..root.clone()
                });
            }
        }
        for &end in &self.wraps_after {
            let last = self.text[..end]
                .chars()
                .next_back()
                .map_or(0, char::len_utf8);
            let index = spans[..count].partition_point(|span| span.range.end < end);
            if let Some(span) = spans[..count].get_mut(index)
                && span.range.end == end
                && span.style.text_wrap_mode == NoWrap
            {
                let mut after = span.clone();
                after.range.start = end - last;
                after.style = other(&span.style);
                span.range.end = after.range.start;
                spans.push(after);
            }
        }
        if spans.len() > count {
            spans.retain(|span| !span.range.is_empty());
            spans.sort_by_key(|span| span.range.start);
        }
    }

    /// Whether nothing else is in it, not even the edge of an inline box.
    pub(crate) fn has_only_text(&self) -> bool {
        self.objects.is_empty() && !self.text.is_empty()
    }

    /// Whether there is nothing in it but text that is as large at its least and its
    /// greatest width as [`measure_text`] says.
    fn is_plain(&self, css: &Css) -> bool {
        use style::values::specified::box_::DisplayInside;
        self.objects.is_empty()
            && self.groups.is_empty()
            && !(self.hyphenates || self.is_control || self.single_line)
            && !(self.text.is_empty() || self.text.ends_with('\n'))
            && css.get_display().inside() != DisplayInside::Flex
    }

    fn shares_shaping(&self) -> bool {
        !self.is_control
            && self.wraps_after.is_empty()
            && self.objects.is_empty()
            && !self.text.is_empty()
            && self.text.len() <= 256
    }

    pub(crate) fn style_owner(&self, brush: NodeId, container: NodeId) -> NodeId {
        if self.shares_shaping() {
            brush
                .raw()
                .checked_sub(1)
                .and_then(|index| self.segments.get(index as usize))
                .map_or(container, |segment| segment.owner)
        } else {
            brush
        }
    }

    /// The elements that the text is right in, in its order, with their styles.
    pub(crate) fn styles(&self) -> impl Iterator<Item = (NodeId, &Css)> {
        self.segments
            .iter()
            .map(|segment| (segment.owner, &segment.css))
    }

    pub(crate) fn style_at(&self, byte: usize) -> Option<&Css> {
        self.segment_at(byte).map(|segment| &segment.css)
    }

    /// Whether a byte of the text is in the first letter of a block.
    pub(crate) fn is_letter(&self, byte: usize) -> bool {
        self.segment_at(byte)
            .is_some_and(|segment| segment.letter.is_some())
    }

    fn segment_at(&self, byte: usize) -> Option<&Segment> {
        let index = self
            .segments
            .partition_point(|segment| segment.range.end <= byte);
        let segment = self.segments.get(index)?;
        segment.range.contains(&byte).then_some(segment)
    }

    pub(crate) fn boxes(&self) -> impl Iterator<Item = Id> + '_ {
        self.objects.iter().map(|object| object.id)
    }

    /// The innermost relative inline box around the text of an element.
    pub(crate) fn relative_of(&self, style_owner: NodeId) -> Option<usize> {
        let lookup = self.lookup.as_ref()?;
        lookup.in_relative.get(&style_owner).copied()
    }

    /// The innermost relative inline box around a box in the paragraph.
    pub(crate) fn relative_around(&self, id: Id) -> Option<usize> {
        self.objects[self.place(id)?].relative
    }

    /// The relative inline box of an element itself.
    pub(crate) fn relative_owned_by(&self, owner: NodeId) -> Option<usize> {
        self.lookup.as_ref()?.owned.get(&owner).copied()
    }

    /// Whether an out-of-flow box belongs to the line after `line`. Parley
    /// leaves one that is where the text wraps at the end of the line.
    /// Chromium wraps ahead of an inline box that starts there, with what is
    /// in it, and ahead of what follows a space with no room on the line.
    pub(crate) fn starts_next_line(&self, line: &parley::Line<'_, TextBrush>, id: Id) -> bool {
        let Some(place) = self.place(id) else {
            return false;
        };
        let Object {
            index,
            opened,
            opens,
            ..
        } = self.objects[place];
        let metrics = line.metrics();
        let room = metrics.inline_max_coord - metrics.inline_min_coord;
        let has_room = metrics.advance <= room + 0.01;
        line.break_reason() == parley::BreakReason::Regular
            && index == line.text_range().end
            && match opens {
                Some(parley::Opens::Never) => false,
                Some(parley::Opens::WithRoom) => has_room,
                Some(parley::Opens::Always) => true,
                None => opened || self.text[..index].ends_with(' ') && !has_room,
            }
    }

    /// Where a box is in the text of a paragraph with relative inline boxes.
    pub(crate) fn place_of(&self, id: Id) -> usize {
        self.place(id).map_or(0, |place| self.objects[place].index)
    }

    /// Where a box is in `objects`, if the paragraph looks that up.
    fn place(&self, id: Id) -> Option<usize> {
        self.lookup.as_ref()?.places.get(&id).copied()
    }

    /// The text and boxes from `bytes` that are in a relative inline box, with
    /// the innermost one, in the order of the text.
    pub(crate) fn moved(&self, bytes: Range<usize>) -> Vec<(Range<usize>, usize)> {
        if self.relatives.is_empty() {
            return Vec::new();
        }
        let first = self
            .segments
            .partition_point(|segment| segment.range.end <= bytes.start);
        let texts = self.segments[first..]
            .iter()
            .take_while(|segment| segment.range.start < bytes.end)
            .filter_map(|segment| {
                let range = segment.range.start.max(bytes.start)..segment.range.end.min(bytes.end);
                Some((range, self.relative_of(segment.owner)?))
            });
        let first = self
            .objects
            .partition_point(|object| object.index < bytes.start);
        let boxes = self.objects[first..]
            .iter()
            .take_while(|object| object.index < bytes.end)
            .filter(|object| object.kind == InlineBoxKind::InFlow)
            .filter_map(|object| {
                let end = object.index + '\u{fffc}'.len_utf8();
                Some((object.index..end, object.relative?))
            });
        let mut moved: Vec<_> = texts.chain(boxes).collect();
        moved.sort_unstable_by_key(|(range, _)| range.start);
        moved
    }
}

/// How far the boxes of a paragraph reach.
pub(crate) struct Reach {
    pub rect: Rect<f32>,
    /// What ends before the first or starts after the last of these is where
    /// the box around the paragraph cannot scroll to.
    pub limits: [f32; 2],
}

impl Reach {
    pub fn add(&mut self, rect: Rect<f32>) {
        if rect.right > self.limits[0] && rect.left < self.limits[1] {
            self.rect = self.rect.union(rect);
        }
    }
}

impl BoxTree<'_> {
    pub(crate) fn reach(&self, id: Id, basis: Option<f32>) -> Reach {
        let mut limits = [f32::NEG_INFINITY, f32::INFINITY];
        if let Some(parent) = self[id].parent {
            let style = &self[parent].style;
            if style.overflow.x.is_scroll_container() || style.overflow.y.is_scroll_container() {
                let resolve = |calc, basis| self.calcs.resolve(calc, basis);
                let padding = style.padding.resolve_or_zero(basis, resolve);
                if !style.direction.is_rtl() {
                    limits[0] = -padding.left;
                } else if let Some(width) = basis {
                    limits[1] = width + padding.right;
                }
            }
        }
        Reach {
            rect: Rect::ZERO,
            limits,
        }
    }

    pub(crate) fn inline_layout(
        &mut self,
        id: Id,
        input: LayoutInput,
        mut block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let style = self[id].style.clone();
        let calcs = Rc::clone(&self.calcs);
        let mut baselines = Baselines::NONE;
        let mut out_of_flow = OofCandidates::NONE;
        let mut reach = None;
        let mut output = taffy::compute_leaf_layout(
            input,
            &*style,
            Size::ZERO,
            |handle, basis| calcs.resolve(handle, basis),
            |_, available| {
                let result = self.format_lines(id, input, available, block.as_deref_mut());
                baselines = result.baselines;
                out_of_flow = result.out_of_flow;
                reach = result.reach;
                result.size
            },
        );
        output.baselines = baselines;
        output.oof_candidates = out_of_flow;
        if let Some(reach) = reach {
            let overflow = output.scrollable_overflow_rect;
            output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                overflow.rect().union(reach),
                overflow.is_reversed(),
            );
            if let Content::Inline(inline) = &mut self[id].content {
                inline.plain_reach = inline.plain_reach.union(overflow.rect());
            }
        }
        if let Some(block) = block {
            let mut bottom = output.size.height;
            // Floats are also beside the lines that a clamp does not count.
            if input.run_mode == RunMode::PerformLayout
                && let Content::Inline(inline) = &self[id].content
                && let Some(height) = inline.full_height
            {
                bottom = bottom.max(height);
            }
            block.note_extent(0.0, bottom);
        }
        output
    }

    /// How a box with this style aligns. Shifts add up, as those of a link in a
    /// `<sup>` do.
    pub fn aligned(&mut self, css: &Css, around: &AlignedIn) -> VerticalAlign {
        use parley::BaselineShift;
        let own = vellium_text::vertical_align(css);
        let font_size = around.css.get_font().font_size.used_size.0.px();
        // Chromium's lengths are in 64ths of a pixel.
        let in_64ths = |value: f32| (value * 64.0).trunc() / 64.0;
        let share = |parts: f32| in_64ths(font_size / parts) + 1.0;
        let shift = match own.shift {
            BaselineShift::Sub => -share(5.0),
            BaselineShift::Super => share(3.0),
            BaselineShift::Length(shift) => match vellium_text::raised_by_normal_line(css) {
                Some(part) => in_64ths(self.strut(css).line.iter().sum::<f32>() * part),
                None => shift,
            },
            line_edge => {
                return VerticalAlign {
                    shift: line_edge,
                    ..around.outer
                };
            }
        };
        VerticalAlign {
            alignment: own.alignment,
            shift: BaselineShift::Length(shift + shift_of(around.outer)),
            group: around.outer.group,
        }
    }

    /// What a line needs to place an inline box by its content.
    fn aligned_group(&mut self, id: u32, css: &Css, around: &AlignedIn) -> parley::AlignedGroup {
        let own = self.strut(css);
        let (line, text) = (own.line, own.extent);
        parley::AlignedGroup {
            id,
            align: self.aligned(css, around),
            line,
            text,
            lifted: shift_of(around.outer),
            around: self.text_around(&around.css),
        }
    }

    /// The ascent, the descent and the x-height of text with this style.
    fn text_around(&mut self, css: &Css) -> [f32; 3] {
        let around = self.strut(css);
        let [ascent, descent] = around.extent;
        [ascent, descent, around.x_height]
    }

    /// Where the baseline of an inline box without text of its own is on a line.
    pub fn marked_baseline(&self, id: Id, line: &parley::Line<'_, TextBrush>) -> f32 {
        let Content::InlineMark(mark) = &self[id].content else {
            return line.metrics().baseline;
        };
        line.group_baseline(mark.align.group) - shift_of(mark.align)
    }

    /// Whether a box on a line stands for a `::before` or `::after` that is inline.
    pub(crate) fn is_inline_generated(&self, id: Id) -> bool {
        use vellium_types::fragment::FragmentKind;
        let node = &self[id];
        matches!(node.kind, FragmentKind::Before | FragmentKind::After)
            && node.css.as_ref().is_some_and(crate::boxes::is_inline)
    }

    /// How much higher the line of text with this style is than the text, above and below.
    fn half_leading(&mut self, css: &Css) -> [f32; 2] {
        let strut = self.strut(css);
        [0, 1].map(|side| strut.line[side] - strut.extent[side])
    }

    /// Makes the box of inline generated content as high as its text and edges, whatever
    /// the height of its line is.
    pub(crate) fn fit_to_text(
        &mut self,
        id: Id,
        input: &LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        if self[id].children.is_empty() {
            return;
        }
        let css = self[id]
            .css
            .clone()
            .expect("the style of generated content");
        let [over, under] = self.half_leading(&css);
        let basis = input.parent_size.width;
        let style = &self[id].style;
        let resolve = |calc, basis| self.calcs.resolve(calc, basis);
        let border = style.border.resolve_or_zero(basis, resolve);
        let top = style.padding.top.resolve_or_zero(basis, resolve) + border.top;
        let inside = output.size.height - border.top - border.bottom;
        output.size.height = (output.size.height - over - under).max(0.0);
        let Baselines { first, last } = output.baselines;
        output.baselines = Baselines {
            first: first.map(|first| first - over),
            last: last.map(|last| last - over),
        };
        if input.run_mode != RunMode::PerformLayout {
            return;
        }
        self[id].baselines = output.baselines;
        let overflow = output.scrollable_overflow_rect;
        let reach = overflow.rect();
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            Rect {
                top: if reach.top < 0.0 {
                    (reach.top - over).min(0.0)
                } else {
                    0.0
                },
                bottom: if reach.bottom > inside {
                    (reach.bottom - over).max(0.0)
                } else {
                    (inside - over - under).max(0.0)
                },
                ..reach
            },
            overflow.is_reversed(),
        );
        for line in self[id].children.clone() {
            self[line].layout.location.y = top - over;
        }
    }

    /// What makes a line as high as an inline box without text of its own.
    fn strut_object(
        &mut self,
        id: Id,
        index: usize,
        opens: Option<parley::Opens>,
    ) -> Option<InlineBox> {
        let node = &self[id];
        let Content::InlineMark(mark) = &node.content else {
            return None;
        };
        let Mark {
            align,
            is_strut: true,
            ..
        } = **mark
        else {
            return None;
        };
        let css = node.css.clone()?;
        let [over, under] = self.strut(&css).line;
        let mut object = unsized_object(id, InlineBoxKind::OutOfFlow, index);
        object.height = over + under;
        // One with a box out of the flow in it goes along with that.
        object.opens = opens.unwrap_or(parley::Opens::Always);
        object.baseline = Some(over + shift_of(align));
        object.vertical_align.group = align.group;
        Some(object)
    }

    /// The place on the line of a box that no layout sizes: the edge of an
    /// inline box, or a box out of the flow.
    fn flat_object(
        &self,
        child: Id,
        kind: InlineBoxKind,
        index: usize,
        basis: Option<f32>,
    ) -> Option<(InlineBox, Layout)> {
        let mut object = unsized_object(child, kind, index);
        if kind == InlineBoxKind::OutOfFlow {
            return Some((object, Layout::new()));
        }
        let Content::InlineEdge(left) = self[child].content else {
            return None;
        };
        let style = &self[child].style;
        let resolve = |calc, basis| self.calcs.resolve(calc, basis);
        let margin = style.margin.resolve_or_zero(basis, resolve);
        let padding = style.padding.resolve_or_zero(basis, resolve);
        let border = style.border.resolve_or_zero(basis, resolve);
        object.width = if left {
            padding.left + border.left + margin.left
        } else {
            padding.right + border.right + margin.right
        };
        object.baseline = Some(0.0);
        let layout = Layout {
            padding,
            border,
            margin,
            ..Layout::new()
        };
        Some((object, layout))
    }

    /// Has other threads shape the text of a new paragraph, if there is much text
    /// of others before it.
    pub(crate) fn note_text(&mut self, id: Id) {
        let Content::Inline(inline) = &self.boxes[id].content else {
            return;
        };
        let bytes = inline.text.len();
        if let Some(ahead) = &mut self.ahead
            && ahead.note(id, bytes)
        {
            self.send_ahead();
        }
    }

    /// Hands the paragraphs noted since the last time to other threads.
    fn send_ahead(&mut self) {
        let Some(mut ahead) = self.ahead.take() else {
            return;
        };
        let mut part = Vec::with_capacity(ahead.boxes.len());
        for id in std::mem::take(&mut ahead.boxes) {
            // Another box can have taken the place of the noted one since.
            if let Some(paragraph) = self.unshaped(id, &mut ahead) {
                let ticket = ahead.ticket();
                part.push((ticket, paragraph));
                let Content::Inline(inline) = &mut self.boxes[id].content else {
                    unreachable!("a paragraph")
                };
                inline.ahead = Some(ticket);
            }
        }
        ahead.send(part, self.fonts);
        self.ahead = Some(ahead);
    }

    /// What to shape for a paragraph, unless it is shaped or about to be. That
    /// goes too for one with the text of an earlier one, whose layout it shares later
    /// on.
    fn unshaped(&mut self, id: Id, ahead: &mut shaping::Ahead) -> Option<Paragraph> {
        let node = self.boxes.get(id)?;
        let (Content::Inline(inline), Some(css)) = (&node.content, &node.css) else {
            return None;
        };
        if inline.unbroken.is_some()
            || inline.ahead.is_some_and(|ticket| ahead.is_from(ticket))
            || inline.text.is_empty()
            || self.lines.kept(node.owner, inline, css, None).is_some()
        {
            return None;
        }
        let place = |object: &Object| {
            let Object { index, kind, .. } = *object;
            let flat = self.flat_object(object.id, kind, index, None);
            // The size of any other box comes later.
            flat.map_or_else(
                || unsized_object(object.id, kind, index),
                |(object, _)| object,
            )
        };
        let boxes = inline.objects.iter().map(place).collect();
        let styles = &mut self.lines.styles;
        let mut paragraph = inline.paragraph((node.owner, css), boxes, styles, self.fonts);
        if inline.is_measured && inline.is_plain(css) {
            paragraph.measured_for = Some((css.clone(), inline.setting()));
        }
        let known = inline.shares_shaping()
            && (!ahead.texts.insert(Arc::clone(&inline.text))
                || (self.lines.shapes)
                    .get(&inline.text, &paragraph.style)
                    .is_some());
        (!known).then_some(paragraph)
    }

    /// Shapes the text of new paragraphs on several threads, if there is much
    /// of it. What depends on the width follows when their layout asks for it.
    pub(crate) fn shape_ahead(&mut self, fresh: &[Id]) {
        let Some(mut ahead) = self.ahead.take() else {
            return;
        };
        if ahead.is_on() {
            // The rest follows while this thread begins with the layout.
            ahead.boxes.extend_from_slice(fresh);
            self.ahead = Some(ahead);
            self.send_ahead();
            return;
        }
        let mut bytes = 0;
        let waits = |id: &&Id| match &self.boxes[**id].content {
            Content::Inline(inline) if inline.unbroken.is_none() => {
                bytes += inline.text.len();
                !inline.text.is_empty()
            }
            _ => false,
        };
        let waiting: Vec<_> = fresh.iter().filter(waits).copied().collect();
        if shaping::helpers(waiting.len(), bytes) == 0 {
            return;
        }
        let mut ids = Vec::with_capacity(waiting.len());
        let mut paragraphs = Vec::with_capacity(waiting.len());
        for id in waiting {
            if let Some(paragraph) = self.unshaped(id, &mut ahead) {
                ids.push(id);
                paragraphs.push(paragraph);
            }
        }
        let (paragraphs, shaped) = shaping::shape_all(paragraphs, self.fonts);
        for ((id, paragraph), layout) in ids.into_iter().zip(&*paragraphs).zip(shaped) {
            let (Some(layout), Content::Inline(inline)) = (layout, &mut self.boxes[id].content)
            else {
                continue;
            };
            inline.unbroken = Some(Shaped::shared(
                &mut self.lines.shapes,
                paragraph,
                layout,
                inline.shares_shaping(),
            ));
            self.counts.paragraphs_shaped += 1;
        }
    }

    /// Takes the shaped text that another thread made for the paragraph. Unless
    /// it may `wait`, this returns false if the thread is still at it.
    pub(crate) fn take_shaped(&mut self, inline: &mut Inline, wait: bool) -> bool {
        let ahead = self.ahead.as_mut();
        let Some((ticket, ahead)) = inline.ahead.zip(ahead) else {
            return true;
        };
        if !ahead.is_from(ticket) || inline.unbroken.is_some() {
            inline.ahead = None;
            return true;
        }
        let shaped = match wait {
            true => ahead.take(ticket, self.fonts),
            false => ahead.take_ready(ticket),
        };
        if let Some((paragraph, layout)) = shaped {
            self.counts.paragraphs_shaped += 1;
            inline.unbroken = Some(Shaped::shared(
                &mut self.lines.shapes,
                &paragraph,
                layout,
                inline.shares_shaping(),
            ));
        } else if !wait {
            return false;
        }
        inline.ahead = None;
        true
    }

    /// What a plain text answers to the question for its least or its greatest width.
    /// That for the other one mostly follows.
    fn extent(
        &mut self,
        id: Id,
        inline: &mut Inline,
        input: &LayoutInput,
        width: AvailableSpace,
    ) -> Option<Extent> {
        let node = &self.boxes[id];
        let css = node.css.as_ref().expect("inline formatting style");
        let which = match width {
            AvailableSpace::MinContent => 0,
            AvailableSpace::MaxContent => 1,
            AvailableSpace::Definite(_) => return None,
        };
        if input.run_mode != RunMode::ComputeSize
            || input.known_dimensions.width.is_some()
            || input.parent_size.width.is_some()
            || self.clamp.is_some()
            || !inline.is_plain(css)
        {
            return None;
        }
        let cache = &mut *self.lines;
        let mut shaped = inline.unbroken.take().unwrap_or_else(|| {
            inline.space = None;
            let layout = match cache.kept(node.owner, inline, css, None) {
                Some(kept) => Arc::clone(kept),
                None => {
                    let count = &mut self.counts.paragraphs_shaped;
                    cache.shape(inline, (node.owner, css), Vec::new(), self.fonts, count)
                }
            };
            Shaped {
                boxes: Vec::new(),
                layout,
                extents: None,
            }
        });
        let extents = match shaped.extents {
            Some(extents) => extents,
            None => {
                let setting = inline.setting();
                let shares = inline.shares_shaping() && !inline.continues;
                let shared =
                    shares.then(|| cache.shapes.extents(&inline.text, &shaped.layout, css));
                shared.flatten().unwrap_or_else(|| {
                    let room = Arc::make_mut(cache.measure.get_or_insert_default());
                    let extents = measure_text(&shaped.layout, room, css, &setting);
                    if shares {
                        let shapes = &mut cache.shapes;
                        shapes.keep_extents(&inline.text, &shaped.layout, css, extents);
                    }
                    extents
                })
            }
        };
        shaped.extents = Some(extents);
        inline.unbroken = Some(shaped);
        Some(extents[which])
    }

    fn format_lines(
        &mut self,
        id: Id,
        input: LayoutInput,
        available: Size<AvailableSpace>,
        mut around: Option<&mut BlockContext<'_>>,
    ) -> InlineOutput {
        let content = std::mem::replace(&mut self[id].content, Content::Container);
        let Content::Inline(mut inline) = content else {
            unreachable!("inline layout expected")
        };
        self.take_shaped(&mut inline, true);
        let has_floats = around
            .as_mut()
            .is_some_and(|around| around.has_active_floats(0.0));
        if !has_floats && let Some(extent) = self.extent(id, &mut inline, &input, available.width) {
            self[id].content = Content::Inline(inline);
            return InlineOutput {
                size: extent.size,
                baselines: extent.baselines,
                out_of_flow: OofCandidates::NONE,
                reach: None,
            };
        }
        let foreseen = self.foresight.as_mut();
        let foreseen = foreseen.and_then(|foresight| foresight.take(id));
        let css = self[id].css.clone().expect("inline formatting style");
        let owner = self[id].owner;
        let width = available.width.into_option();
        let basis = width.or(input.parent_size.width);
        let block = Size {
            width: basis,
            height: input.parent_size.height,
        };
        let mut objects = Vec::with_capacity(inline.objects.len());
        // Whether the text can choose its width, up to the space there is.
        let open = input.known_dimensions.width.is_none();
        let mut floats = Vec::new();
        // What the floats are as wide as with the least and the most room.
        let mut float_widths = Vec::new();
        // The lines in the boxes on a line do not count.
        let mut clamp = self.clamp.take();
        let mut groups: Vec<_> = inline
            .groups
            .iter()
            .map(|group| self.aligned_group(group.id, &group.css, &group.around))
            .collect();
        for object in &inline.objects {
            let &Object {
                index,
                id: child,
                kind,
                opens,
                ..
            } = object;
            if let Some(object) = self.strut_object(child, index, opens) {
                objects.push((object, Layout::new(), OofCandidates::NONE, 0.0));
                continue;
            }
            if let Some((object, layout)) = self.flat_object(child, kind, index, basis) {
                objects.push((object, layout, OofCandidates::NONE, 0.0));
                continue;
            }
            let style = self[child].style.clone();
            let resolve = |calc, basis| self.calcs.resolve(calc, basis);
            let mut margin = style.margin.resolve_or_zero(basis, resolve);
            if self.is_inline_generated(child) {
                // What is above and below the text of an inline box takes no room on its line.
                let edges = style.padding.resolve_or_zero(basis, resolve)
                    + style.border.resolve_or_zero(basis, resolve);
                (margin.top, margin.bottom) = (-edges.top, -edges.bottom);
                if !self[child].children.is_empty() {
                    let css = self[child]
                        .css
                        .clone()
                        .expect("the style of generated content");
                    let [over, under] = self.half_leading(&css);
                    margin.top += over;
                    margin.bottom += under;
                }
            }
            let available = Size {
                width: available
                    .width
                    .map_definite_value(|width| (width - margin.left - margin.right).max(0.0)),
                height: AvailableSpace::MaxContent,
            };
            let mut constraints = LayoutInput {
                run_mode: RunMode::ComputeSize,
                parent_size: block,
                available_space: available,
                ..LayoutInput::HIDDEN
            };
            if style.size.width == taffy::Dimension::AUTO
                && !style.is_compressible_replaced()
                && let AvailableSpace::Definite(width) = available.width
            {
                constraints.available_space.width = AvailableSpace::MinContent;
                let min = self.compute_child_layout(child, constraints).size.width;
                constraints.available_space.width = AvailableSpace::MaxContent;
                let max = self.compute_child_layout(child, constraints).size.width;
                constraints.known_dimensions.width = Some(width.min(max).max(min));
            }
            self.stretch_in_line(&style, margin, open, &mut constraints);
            use taffy::style::ExpandedDimension::{Auto, Length as Fixed};
            if !matches!(style.size.width.expand(), Fixed(_) | Auto)
                && !matches!(available.width, AvailableSpace::Definite(_))
            {
                // Its content counts here but not once the line has a width.
                // That layout replaces this one, and this size stays known.
                self.compute_child_layout(child, constraints);
            }
            // Only an inline block that scrolls stands on the line with its
            // bottom edge.
            let has_baseline = !matches!(
                self[child].content,
                Content::Container | Content::Replaced(_)
            ) || self[child].footing == Footing::Button
                || matches!(style.display, Display::Flex | Display::Grid)
                || !(style.overflow.x.is_scroll_container()
                    || style.overflow.y.is_scroll_container());
            // A size-only Taffy pass can omit an inline block's natural
            // baseline. Grid track sizing needs the same baseline used by
            // final layout, or it measures a taller line at the margin edge.
            constraints.run_mode = if has_baseline
                && matches!(
                    self[child].content,
                    Content::Container | Content::Table(_) | Content::Captioned
                ) {
                RunMode::PerformLayout
            } else {
                input.run_mode
            };
            constraints.available_space = available;
            let mut computed = self.compute_child_layout(child, constraints);
            if available.width == AvailableSpace::MinContent && style.is_compressible_replaced() {
                let resolve = |calc, basis| self.calcs.resolve(calc, basis);
                let edges = style.padding.resolve_or_zero(None, resolve)
                    + style.border.resolve_or_zero(None, resolve);
                if let Some(width) = style.compressed_width(edges.horizontal_axis_sum(), resolve) {
                    computed.size.width = width;
                }
            }
            // The other boxes were also asked for their least and greatest width.
            if constraints.run_mode != input.run_mode && crate::css::takes_part_of_width(&style) {
                self[child].cache.keep_measured();
            }
            if kind == InlineBoxKind::CustomOutOfFlow {
                let edges = margin.sum_axes();
                let widths = match (open, available.width) {
                    (true, AvailableSpace::Definite(_)) => {
                        [AvailableSpace::MinContent, AvailableSpace::MaxContent].map(|width| {
                            let question = LayoutInput {
                                run_mode: RunMode::ComputeSize,
                                known_dimensions: Size::NONE,
                                available_space: Size { width, ..available },
                                ..constraints
                            };
                            let size = self.compute_child_layout(child, question).size;
                            size.width + edges.width
                        })
                    }
                    _ => [computed.size.width + edges.width; 2],
                };
                let resolve = |calc, basis| self.calcs.resolve(calc, basis);
                float_widths.push(widths);
                floats.push(beside::Float {
                    id: usize::from(child) as u64,
                    size: computed.size + edges,
                    side: style.float.float_direction().expect("a float"),
                    space: 0.0,
                    clear: style.clear,
                    shape: self.float_shape(child, computed.size, margin, basis.unwrap_or(0.0)),
                });
                objects.push((
                    InlineBox {
                        id: usize::from(child) as u64,
                        kind,
                        index,
                        width: 0.0,
                        height: 0.0,
                        baseline: None,
                        vertical_align: parley::VerticalAlign::BASELINE,
                        opens: parley::Opens::Never,
                    },
                    Layout {
                        size: computed.size,
                        padding: style.padding.resolve_or_zero(basis, resolve),
                        border: style.border.resolve_or_zero(basis, resolve),
                        margin,
                        scrollable_overflow_rect: computed.scrollable_overflow_rect,
                        ..Layout::new()
                    },
                    computed.oof_candidates,
                    0.0,
                ));
                continue;
            }
            let mut baseline = self[child]
                .inline_block_baseline(computed.baselines)
                .filter(|_| has_baseline)
                .map(|baseline| baseline + margin.top);
            let height = (computed.size.height + margin.top + margin.bottom).max(0.0);
            let resolve = |calc, basis| self.calcs.resolve(calc, basis);
            match self[child].footing {
                Footing::Text | Footing::Group => {}
                Footing::Button => {
                    // One with an icon that is a block, for example.
                    let below = style.padding.bottom.resolve_or_zero(basis, resolve)
                        + style.border.bottom.resolve_or_zero(basis, resolve);
                    baseline = baseline.or(Some(margin.top + computed.size.height - below));
                }
                Footing::Border => baseline = Some(margin.top + computed.size.height),
                Footing::Margin => baseline = None,
            }
            let css = self[child].css.clone().expect("atomic inline style");
            let around = object.around.as_ref();
            let vertical_align = around.map_or(VerticalAlign::BASELINE, |around| {
                let align = self.aligned(&css, around);
                if align.is_line_relative() {
                    if around.outer == VerticalAlign::BASELINE {
                        return align;
                    }
                    // The boxes around it also move it.
                    let id = groups.last().map_or(0, |group| group.id) + 1;
                    groups.push(parley::AlignedGroup {
                        id,
                        align,
                        line: [f32::NEG_INFINITY; 2],
                        text: [f32::NEG_INFINITY; 2],
                        lifted: shift_of(around.outer),
                        around: [0.0; 3],
                    });
                    return VerticalAlign {
                        group: id,
                        ..VerticalAlign::BASELINE
                    };
                }
                // Raising a box is the same as lowering its baseline inside it.
                let over = baseline.unwrap_or(height);
                let place = parley::AlignedGroup {
                    id: 0,
                    align,
                    line: [0.0; 2],
                    text: [0.0; 2],
                    lifted: 0.0,
                    around: match goes_by_height(align) {
                        true => self.text_around(&around.css),
                        false => [0.0; 3],
                    },
                };
                baseline = Some(over + place.raised([over, height - over]));
                VerticalAlign {
                    group: align.group,
                    ..VerticalAlign::BASELINE
                }
            });
            let resolve = |calc, basis| self.calcs.resolve(calc, basis);
            objects.push((
                InlineBox {
                    id: usize::from(child) as u64,
                    kind: InlineBoxKind::InFlow,
                    index,
                    width: computed.size.width + margin.left + margin.right,
                    height,
                    baseline,
                    vertical_align,
                    opens: parley::Opens::Never,
                },
                Layout {
                    size: computed.size,
                    padding: style.padding.resolve_or_zero(basis, resolve),
                    border: style.border.resolve_or_zero(basis, resolve),
                    margin,
                    scrollable_overflow_rect: computed.scrollable_overflow_rect,
                    ..Layout::new()
                },
                computed.oof_candidates,
                0.0,
            ));
        }
        let wrap = match available.width {
            AvailableSpace::Definite(_) if !inline.single_line => vellium_text::wrap_style(&css),
            _ => WrapStyle::Fill,
        };
        let hyphen_cost = vellium_text::hyphen_cost(&css);
        // The lines that a box with a clamp shows of the text.
        let most = clamp
            .filter(|_| wrap != WrapStyle::Fill)
            .map_or(usize::MAX, |clamp| clamp.left().count as usize);
        let mut unbroken = inline.unbroken.take();
        let mut known_space = inline.space.take();
        if input.run_mode == RunMode::PerformLayout
            && self.placing
            && !open
            && let AvailableSpace::Definite(width) = available.width
        {
            self.foresee(id, width);
        }
        // Another thread can have found the lines already.
        let mut found = None;
        if let Some(foreseen) = foreseen {
            // The lines break without the boxes that they place by their content.
            let usable = !open
                && groups.is_empty()
                && most == usize::MAX
                && clamp.is_none()
                && available.width == AvailableSpace::Definite(foreseen.width)
                && basis == Some(foreseen.width)
                && (foreseen.boxes.iter()).eq(objects.iter().map(|object| &object.0));
            unbroken = Some(Shaped {
                boxes: foreseen.boxes,
                layout: Arc::clone(&foreseen.layout),
                extents: None,
            });
            known_space = None;
            found = usable.then_some((foreseen.layout, foreseen.items));
        }
        let mut boxes_around = None;
        let mut measured_from = None;
        let mut room_for_edges = f32::NEG_INFINITY;
        // Going through the text for these takes about as long as breaking lines.
        let mut content = None;
        let fonts = &mut self.fonts;
        let shaped = &mut self.counts.paragraphs_shaped;
        let mut alone = BlockContext::again(&BlockPlace::default());
        let around = match around {
            Some(around) => around,
            None => &mut alone,
        };
        let beside_floats = !floats.is_empty() || around.has_active_floats(0.0);
        let mut float_places = Vec::new();
        let mut line_ends = Vec::new();
        let mut float_width = None;
        let space = LineSpace {
            width: available.width,
            open,
            basis,
            wrap: (wrap, most),
        };
        if unbroken.is_none() {
            let lines = &self.lines;
            let same = lines.kept(owner, &inline, &css, Some(space));
            known_space = same.map(|_| space);
            let kept = same.or_else(|| lines.kept(owner, &inline, &css, None));
            unbroken = kept.map(|layout| Shaped {
                boxes: Vec::new(),
                layout: Arc::clone(layout),
                extents: None,
            });
        }
        // The least and the greatest width come from lines that nothing else needs.
        let measures = input.run_mode == RunMode::ComputeSize
            && !matches!(available.width, AvailableSpace::Definite(_))
            && !beside_floats;
        // Nothing else decides on the lines of text without boxes.
        let is_known = known_space == Some(space) && inline.objects.is_empty() && !beside_floats;
        let same = unbroken.as_ref().filter(|_| is_known);
        let same = same.map(|shaped| Arc::clone(&shaped.layout));
        let cache = &mut *self.lines;
        let build = || {
            if found.is_some() && !beside_floats {
                let shaped = unbroken.take().expect("the lines that were found");
                boxes_around = Some(shaped.boxes);
                return shaped.layout;
            }
            // Nothing but the text keeps them.
            found = None;
            let boxes = objects.iter().map(|object| &object.0);
            // Intrinsic widths and final layout use the same shaping.
            if !unbroken.as_mut().is_some_and(|shaped| shaped.fit(boxes)) {
                let boxes: Vec<_> = objects.iter().map(|object| object.0.clone()).collect();
                let layout = cache.shape(&inline, (owner, &css), boxes.clone(), fonts, shaped);
                unbroken = Some(Shaped {
                    boxes,
                    layout,
                    extents: None,
                });
            }
            let shaped = unbroken.take().expect("shaped text");
            // Others can have the same text in the same space.
            let shares = Arc::strong_count(&shaped.layout) > 1
                && inline.shares_shaping()
                && !(measures || beside_floats || inline.continues)
                && groups.is_empty();
            if shares
                && let shapes = &cache.shapes
                && let Some(lines) = shapes.lines(&inline.text, &shaped.layout, &css, space)
            {
                boxes_around = Some(shaped.boxes);
                return lines;
            }
            let shared = shares.then(|| Arc::clone(&shaped.layout));
            let mut lines = if measures {
                let mut room = cache.measure.take().unwrap_or_default();
                Arc::make_mut(&mut room).take_shaped(&shaped.layout);
                measured_from = Some(shaped.layout);
                room
            } else {
                unshared(shaped.layout)
            };
            let layout = Arc::make_mut(&mut lines);
            boxes_around = Some(shaped.boxes);
            if !groups.is_empty() {
                layout.set_aligned_groups(groups.into());
            }
            let (indent, options) = inline.setting().apply(layout, &css, basis);
            if beside_floats {
                let width = match (available.width, open) {
                    (AvailableSpace::Definite(width), false) => width,
                    (space, _) => {
                        let [min, max] = widths_with_floats(layout, &floats, &float_widths);
                        match space {
                            AvailableSpace::Definite(width) => width.min(max).max(min),
                            AvailableSpace::MinContent => min,
                            AvailableSpace::MaxContent => max,
                        }
                    }
                };
                inline.note_spaces(layout, &mut floats);
                around.set_width(width.max(0.0));
                float_width = open.then_some(width);
                let text_wrap_mode = css.get_inherited_text().text_wrap_mode;
                let rtl = *css.get_direction() == style::computed_values::direction::T::Rtl;
                let clears = inline.clears.iter();
                let clears: Vec<_> = clears
                    .map(|&(line, clear)| (line, crate::css::clear(clear, rtl)))
                    .collect();
                let text = beside::Lines {
                    indent: beside::Indent {
                        amount: indent,
                        hanging: options.hanging,
                        each_line: options.each_line,
                        continues: options.continues,
                    },
                    drops: text_wrap_mode == TextWrapMode::Wrap
                        && (!inline.segments.is_empty() || inline.has_atomic()),
                    clears: &clears,
                    from_right: rtl.then_some(width.max(0.0)),
                    is_rigid: inline.is_rigid(),
                    widths: &[],
                };
                let before = around.mark_floats();
                (float_places, line_ends) = beside::break_lines(layout, text, around, &floats);
                if wrap != WrapStyle::Fill
                    && !inline.has_atomic()
                    && inline.starts_with_floats()
                    && let Some(limits) = beside::line_widths(layout, around)
                    && let Some(widths) =
                        vellium_text::choose_widths(layout, limits, wrap, hyphen_cost, most)
                {
                    around.undo_floats(&before);
                    let widths = &widths;
                    let text = beside::Lines { widths, ..text };
                    (float_places, line_ends) = beside::break_lines(layout, text, around, &floats);
                }
                return lines;
            }
            let end = inline.edges_at_end(boxes_around.as_deref().unwrap_or_default());
            room_for_edges = break_text(
                layout,
                available.width,
                (open, end),
                (wrap, hyphen_cost, most),
                &mut content,
            );
            if let Some(shaped) = shared {
                let shapes = &mut cache.shapes;
                shapes.keep_lines(&inline.text, &shaped, &css, space, &lines);
            }
            lines
        };
        let layout = same.unwrap_or_else(build);
        inline.space = match (boxes_around.is_some(), &measured_from) {
            (true, None) => (!beside_floats).then_some(space),
            _ => known_space,
        };
        inline.unbroken = match boxes_around {
            Some(boxes) => Some(Shaped {
                boxes,
                layout: measured_from.unwrap_or_else(|| Arc::clone(&layout)),
                extents: None,
            }),
            None => unbroken,
        };
        let found = found.filter(|(found, _)| Arc::ptr_eq(found, &layout));
        let line_count = inline.line_count(&layout);
        // Without text or boxes in the flow there is no line.
        let blank = inline.text.is_empty();
        let shown = clamp
            .as_mut()
            .and_then(|clamp| clamp.use_lines(if blank { 0 } else { line_count }));
        let last = shown.unwrap_or(line_count).checked_sub(1);
        let last = last.and_then(|i| layout.get(i));
        // The block after it comes after all of its lines.
        let goes_on = shown.is_some() && inline.goes_on;
        if goes_on
            && let Some(clamp) = &mut clamp
            && let Some(last) = &last
        {
            clamp.note_height(last.metrics().block_max_coord);
        }
        self.clamp = clamp;
        let baselines = Baselines {
            first: layout
                .get(0)
                .filter(|_| !blank)
                .map(|line| line.metrics().baseline),
            last: last
                .as_ref()
                .filter(|_| !blank)
                .map(|line| line.metrics().baseline),
        };
        let mut out_of_flow = OofCandidates::NONE;
        let mut reach = None;
        if input.run_mode == RunMode::PerformLayout {
            let rtl = self[id].style.direction.is_rtl();
            for index in 0..inline.relatives.len() {
                let relative = &inline.relatives[index];
                let around = relative
                    .around
                    .map(|around| inline.relatives[around].offset);
                inline.relatives[index].offset = around
                    .unwrap_or_default()
                    .offset(relative.mover.offset(block, rtl, &self.calcs));
            }
            let mut boxes_reach = self.reach(id, basis);
            let mut in_relatives = BTreeMap::<usize, Vec<_>>::new();
            let mut layouts: FxHashMap<_, _> = objects
                .into_iter()
                .zip(&inline.objects)
                .map(|((object, layout, candidates, correction), source)| {
                    (object.id, (layout, candidates, correction, source))
                })
                .collect();
            let mut known = found.as_ref().map(|(_, items)| items.iter());
            for (line_index, line) in layout.lines().enumerate() {
                let metrics = line.metrics();
                let end = metrics.inline_min_coord + metrics.offset + line.justified_advance();
                let start = end - Inline::line_width(&line);
                if layout.is_rtl() && start < 0.0 {
                    // Text from the right sticks out on the left.
                    boxes_reach.add(Rect {
                        left: start,
                        right: start + 1.0,
                        top: metrics.block_min_coord,
                        bottom: metrics.block_max_coord,
                    });
                }
                // Without boxes there is only text to look at, which reaches no
                // further than what it takes of the line.
                if inline.objects.is_empty()
                    && metrics.content_block_max_coord <= metrics.block_max_coord
                {
                    if let Some(known) = &mut known {
                        known.find(|item| matches!(item, LineItem::End));
                    }
                    continue;
                }
                let mut items = known.is_none().then(|| line.items());
                let mut next = || match (&mut known, &mut items) {
                    (Some(known), _) => known.next()?.on(&line),
                    (None, items) => items.as_mut()?.next(),
                };
                while let Some(positioned) = next() {
                    let item = match positioned {
                        parley::PositionedLayoutItem::InlineBox(item) => item,
                        parley::PositionedLayoutItem::GlyphRun(run) => {
                            // Text can be higher than its line, and scrolls
                            // that far.
                            let bottom = run.baseline() + run.span_metrics().descent;
                            if bottom > line.metrics().block_max_coord {
                                boxes_reach.add(Rect {
                                    left: run.offset(),
                                    // Not its width, with the space at the end.
                                    right: run.offset() + run.advance().min(1.0),
                                    top: line.metrics().block_min_coord,
                                    bottom,
                                });
                            }
                            continue;
                        }
                    };
                    if item.kind == InlineBoxKind::CustomOutOfFlow {
                        let child = Id::from(item.id as usize);
                        let (mut layout, mut candidates, _, source) =
                            layouts.remove(&item.id).expect("a float placed once");
                        let place = floats.iter().position(|float| float.id == item.id);
                        let place = float_places[place.expect("a float")];
                        let own =
                            crate::relative_offset(&self[child].style, block, rtl, &self.calcs);
                        let offset = source
                            .relative
                            .map(|relative| inline.relatives[relative].offset)
                            .unwrap_or_default();
                        layout.location = taffy::Point {
                            x: place.x + layout.margin.left + own.x + offset.x,
                            y: place.y + layout.margin.top + own.y + offset.y,
                        };
                        self[child].layout = layout;
                        if let Some(reach) = crate::stacks::overflow_contribution(&self[child]) {
                            boxes_reach.add(Rect {
                                left: layout.location.x + reach.left,
                                right: layout.location.x + reach.right,
                                top: layout.location.y + reach.top,
                                bottom: layout.location.y + reach.bottom,
                            });
                        }
                        candidates.translate(layout.location);
                        match source.relative {
                            Some(relative) if !candidates.is_empty() => {
                                let waiting = in_relatives.entry(relative).or_default();
                                waiting.extend(candidates.iter().copied());
                            }
                            _ => out_of_flow.append(&mut candidates),
                        }
                        continue;
                    }
                    if item.kind == InlineBoxKind::OutOfFlow {
                        use taffy::{AlignItems, AxisStaticPosition, Line, OofCandidate};
                        let child = Id::from(item.id as usize);
                        if let Content::InlineMark(mark) = &self[child].content {
                            // Chromium scrolls to a box with something in it.
                            if !mark.empty
                                && line.metrics().line_height > 0.0
                                && let Some(own) = self[child].css.clone()
                            {
                                let baseline = self.marked_baseline(child, &line);
                                let [ascent, descent] = self.strut(&own).extent;
                                let [above, below] =
                                    crate::paint::vertical_edges(&own, basis.unwrap_or(0.0));
                                boxes_reach.add(Rect {
                                    left: item.x,
                                    right: item.x,
                                    top: baseline - ascent - above,
                                    bottom: baseline + descent + below,
                                });
                            }
                            continue;
                        }
                        let style = &self[child].style;
                        let position = style.position;
                        // A box is aligned at its place in the line and by the height
                        // of that. As in Chromium, it is so in the direction of the line
                        // and not by what the block says for its items.
                        let direction = self[id].style.direction;
                        let [justify, align] = [style.justify_self, style.align_self].map(|own| {
                            let own = own.unwrap_or(AlignItems::NORMAL);
                            own.resolve_self_relative(direction, direction, true)
                        });
                        let mut x = item.x;
                        let mut height = line.metrics().line_height;
                        let mut y = line.metrics().block_min_coord;
                        let source = layouts[&item.id].3;
                        let (index, relative) = (source.index, source.relative);
                        // A box that was block-level starts at the line's
                        // start edge, below any content ahead of it, without
                        // breaking the text around it.
                        if inline.block_positioned.contains(&child) {
                            x = if layout.is_rtl() {
                                width.unwrap_or(layout.width())
                            } else {
                                0.0
                            };
                            if inline.has_content_before(line.text_range().start, index) {
                                y = line.metrics().block_max_coord;
                            }
                        } else {
                            let next = layout
                                .get(line_index + 1)
                                .filter(|_| inline.starts_next_line(&line, child));
                            let own = next.as_ref().unwrap_or(&line);
                            let metrics = own.metrics();
                            let start = metrics.inline_min_coord + metrics.offset;
                            if next.is_some() {
                                x = start
                                    + if layout.is_rtl() {
                                        own.justified_advance()
                                    } else {
                                        0.0
                                    };
                                y = metrics.block_min_coord;
                                height = metrics.line_height;
                            } else if !layout.is_rtl()
                                && line.break_reason() == parley::BreakReason::Regular
                            {
                                // The space where the line wraps is not on it.
                                x = x
                                    .min(start + own.justified_advance() - metrics.hanging_advance);
                            }
                        }
                        if let Some(relative) = relative {
                            let offset = inline.relatives[relative].offset;
                            x += offset.x;
                            y += offset.y;
                        }
                        let candidate = OofCandidate {
                            node: child,
                            order: 0,
                            position,
                            static_position: taffy::Point {
                                x: AxisStaticPosition::from_alignment(
                                    justify,
                                    Line { start: x, end: x },
                                    layout.is_rtl(),
                                ),
                                y: AxisStaticPosition::from_alignment(
                                    align,
                                    Line {
                                        start: y,
                                        end: y + height,
                                    },
                                    false,
                                ),
                            },
                        };
                        match relative {
                            Some(relative) => {
                                in_relatives.entry(relative).or_default().push(candidate);
                            }
                            None => out_of_flow.push(candidate),
                        }
                        continue;
                    }
                    let child = Id::from(item.id as usize);
                    let (mut layout, mut candidates, correction, source) =
                        layouts.remove(&item.id).expect("inline object placed once");
                    layout.location.x = item.x + layout.margin.left;
                    layout.location.y = item.y + layout.margin.top + correction;
                    if matches!(self[child].content, Content::InlineEdge(_)) {
                        // It has the style of its inline box, which moves as
                        // a whole.
                        let edges = [
                            layout.padding.top + layout.border.top,
                            layout.padding.bottom + layout.border.bottom,
                        ];
                        self[child].layout = layout;
                        if edges != [0.0; 2] {
                            let css = self[child].css.clone().expect("an inline box's style");
                            let [ascent, descent] = self.strut(&css).extent;
                            let offset = source
                                .relative
                                .map(|relative| inline.relatives[relative].offset)
                                .unwrap_or_default();
                            let baseline = item.y + offset.y;
                            boxes_reach.add(Rect {
                                left: item.x + offset.x,
                                right: item.x + offset.x + item.width,
                                top: baseline - ascent - edges[0],
                                bottom: baseline + descent + edges[1],
                            });
                        }
                        continue;
                    }
                    // Relative positioning moves an atomic inline after the
                    // line is laid out, as it moves a block.
                    let own = crate::relative_offset(&self[child].style, block, rtl, &self.calcs);
                    let offset = source
                        .relative
                        .map(|relative| inline.relatives[relative].offset)
                        .unwrap_or_default();
                    layout.location.x += own.x + offset.x;
                    layout.location.y += own.y + offset.y;
                    self[child].layout = layout;
                    if let Some(reach) = crate::stacks::overflow_contribution(&self[child]) {
                        boxes_reach.add(Rect {
                            left: layout.location.x + reach.left,
                            right: layout.location.x + reach.right,
                            top: layout.location.y + reach.top,
                            bottom: layout.location.y + reach.bottom,
                        });
                    }
                    candidates.translate(layout.location);
                    let Some(relative) = source.relative else {
                        out_of_flow.append(&mut candidates);
                        continue;
                    };
                    if !candidates.is_empty() {
                        let waiting = in_relatives.entry(relative).or_default();
                        waiting.extend(candidates.iter().copied());
                    }
                }
            }
            if !inline.relatives.is_empty() {
                let [moved, placed] = self.place_in_relatives(
                    id,
                    &mut inline,
                    &layout,
                    in_relatives,
                    &mut out_of_flow,
                    basis,
                );
                boxes_reach.rect = boxes_reach.rect.union(moved).union(placed);
                inline.plain_reach = moved;
            } else {
                inline.plain_reach = Rect::ZERO;
            }
            let all = line_count.checked_sub(1).and_then(|i| layout.get(i));
            let height = all.map_or(0.0, |line| line.metrics().block_max_coord);
            inline.full_height = shown.map(|_| height);
            if shown.is_some() {
                // What is not shown can be scrolled to.
                inline.plain_reach.bottom = inline.plain_reach.bottom.max(height);
                boxes_reach.rect = boxes_reach.rect.union(inline.plain_reach);
            }
            inline.basis = basis;
            reach = Some(boxes_reach.rect);
        }
        let mut measured_width = Inline::width(&layout, f32::NEG_INFINITY).max(room_for_edges);
        if matches!(available.width, AvailableSpace::Definite(width) if measured_width > width) {
            // How far a box scrolls to text that sticks out of it.
            measured_width = in_64ths(measured_width);
        }
        if inline.hyphenates && open {
            // The rest of a word can be too wide for its line, as it is hyphenated in
            // other places than the whole word, and a word can be narrower than its start
            // with a hyphen. The box goes by the measured widths.
            let content = *content.get_or_insert_with(|| layout.calculate_content_widths());
            let least = in_64ths(content.min).max(room_for_edges);
            let most = match available.width {
                AvailableSpace::Definite(width) => width.max(least),
                AvailableSpace::MinContent => least,
                AvailableSpace::MaxContent => f32::INFINITY,
            };
            if available.width == AvailableSpace::MinContent && least - measured_width > 1.0 / 32.0
            {
                measured_width = least;
            } else if measured_width > most
                && layout.lines().any(|line| line.hyphen_advance().is_some())
            {
                measured_width = most;
            }
        }
        if let Some(width) = float_width {
            measured_width = width;
        } else if open
            && let AvailableSpace::Definite(available) = available.width
            && content
                .unwrap_or_else(|| layout.calculate_content_widths())
                .max
                > available
        {
            // Text that wraps takes all the width it could have, however
            // short its lines are.
            measured_width = measured_width.max(available);
        }
        if available.width == AvailableSpace::MaxContent
            && css.get_display().inside() == style::values::specified::box_::DisplayInside::Flex
            && measured_width > 0.0
        {
            // Round an anonymous flex item's preferred width outward. Flex
            // sizing adds and subtracts gaps, siblings and edges before the
            // line breaker sees that width again.
            measured_width = measured_width.next_up().next_up();
        }
        let size = Size {
            width: measured_width,
            height: if beside_floats {
                // Lines start on whole pixels, but floats can end between them.
                let shown = shown.filter(|_| !goes_on).unwrap_or(line_count);
                shown.checked_sub(1).map_or(0.0, |last| line_ends[last])
            } else if (shown.is_none() || goes_on) && line_count == layout.len() {
                layout.height()
            } else {
                // The places of the lines are whole pixels, and their heights are not.
                let shown = shown.unwrap_or(line_count);
                let heights = layout.lines().take(shown);
                heights
                    .map(|line| f64::from(line.metrics().line_height))
                    .sum::<f64>() as f32
            },
        };
        if input.run_mode == RunMode::PerformLayout {
            use style::values::specified::{box_::Overflow, text::TextOverflowSide};
            inline.overflow_marker = None;
            inline.last_shown = None;
            if *css.get_overflow_x() != Overflow::Visible
                && let Some(width) = width
                && layout.lines().any(|line| Inline::line_width(&line) > width)
            {
                let overflow = css.get_text_overflow();
                let end = if !overflow.sides_are_logical && layout.is_rtl() {
                    &overflow.first
                } else {
                    &overflow.second
                };
                let marker = match end {
                    TextOverflowSide::Clip => "",
                    TextOverflowSide::Ellipsis => "…",
                    TextOverflowSide::String(value) => value.as_str(),
                };
                if !marker.is_empty() {
                    inline.overflow_marker = Some(Box::new(OverflowMarker {
                        width,
                        layout: shape_marker(self.fonts, owner, &css, marker),
                    }));
                }
            }
            // The final lines can be broken again, so they also keep the shaping.
            if let Some(shaped) = &mut inline.unbroken {
                shaped.layout = Arc::clone(&layout);
            }
            let old = inline.layout.replace(layout);
            if let Some((old, lists)) = old.zip(self.lists.as_mut())
                && inline
                    .layout
                    .as_ref()
                    .is_some_and(|new| !Arc::ptr_eq(new, &old))
            {
                lists.forget(&old, &inline.sources);
            }
            // They come later where workers still look for lines, or never if the
            // fragments can wait.
            if self.placing
                && self.foresight.is_none()
                && !self.can_wait(id)
                && let Some(ahead) = self.ahead.as_ref().filter(|ahead| ahead.is_on())
                && let Some(lists) = &mut self.lists
            {
                list_new(lists, &inline, ahead.part);
            }
        } else if measures {
            self.lines.measure = Some(layout);
        }
        self[id].content = Content::Inline(inline);
        InlineOutput {
            size,
            baselines,
            out_of_flow,
            reach,
        }
    }
}

/// The least and the greatest width of a paragraph with floats in it. Those on a
/// line without breaks are beside each other and the text.
fn widths_with_floats(
    layout: &mut TextLayout<TextBrush>,
    floats: &[beside::Float],
    widths: &[[f32; 2]],
) -> [f32; 2] {
    let min = layout.calculate_content_widths().min;
    let min = widths.iter().fold(min, |min, float| min.max(float[0]));
    layout.break_all_lines(None);
    let mut max = min;
    for line in layout.lines() {
        let metrics = line.metrics();
        let text = metrics.indent + metrics.advance - metrics.hanging_advance;
        let mut beside = 0.0;
        let mut last = None;
        for item in line.items() {
            let parley::PositionedLayoutItem::InlineBox(item) = item else {
                continue;
            };
            let Some(index) = floats.iter().position(|float| float.id == item.id) else {
                continue;
            };
            let clears = match last {
                Some(taffy::FloatDirection::Left) => taffy::Clear::Left,
                Some(taffy::FloatDirection::Right) => taffy::Clear::Right,
                None => taffy::Clear::None,
            };
            let clear = floats[index].clear;
            if last.is_some() && (clear == clears || clear == taffy::Clear::Both) {
                max = max.max(text + beside);
                beside = 0.0;
            }
            beside += widths[index][1].max(0.0);
            last = Some(floats[index].side);
        }
        max = max.max(text + beside);
    }
    [min, max]
}

struct InlineOutput {
    size: Size<f32>,
    baselines: Baselines,
    out_of_flow: OofCandidates,
    /// How far what relative inline boxes move or place reaches.
    reach: Option<Rect<f32>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_only_matching_lines_from_the_previous_layout() {
        let mut cache = LineCache::default();
        let owner = NodeId::from_raw(1);
        let style = |size| {
            let mut font = style::properties::style_structs::Font::initial_values();
            font.set_line_height(style::values::computed::LineHeight::Number(
                style::values::generics::NonNegative(size),
            ));
            style::properties::ComputedValues::initial_values_with_font_override(font)
        };
        let css = style(1.0);
        let changed = style(2.0);
        let text = |value: &str, css: &Css| {
            Inline::control(owner, css.clone(), value.encode_utf16().collect(), true)
        };
        let width = AvailableSpace::Definite(60.0);
        let space = |width, basis| {
            Some(LineSpace {
                width,
                open: true,
                basis,
                wrap: (WrapStyle::Fill, 0),
            })
        };
        let layout = Arc::new(TextLayout::new());
        let mut initial = text("Row 15", &css);
        initial.unbroken = Some(Shaped {
            boxes: Vec::new(),
            layout: Arc::clone(&layout),
            extents: None,
        });
        initial.space = space(width, None);
        cache.keep(owner, &initial, &css);

        let same = text("Row 15", &css);
        let kept = cache.kept(owner, &same, &css, space(width, None)).unwrap();
        assert!(Arc::ptr_eq(kept, &layout));
        for (inline, width, basis) in [
            (text("Row 16", &css), width, None),
            (text("Row 15", &changed), width, None),
            (text("Row 15", &css), AvailableSpace::Definite(50.0), None),
            (text("Row 15", &css), width, Some(120.0)),
        ] {
            let kept = cache.kept(owner, &inline, &css, space(width, basis));
            assert!(kept.is_none());
        }
        let mut left = Vec::new();
        cache.finish_layout(&mut left);
        assert!(cache.entries.is_empty());
        assert!(Arc::ptr_eq(&left[0].layout, &layout));
    }
}
