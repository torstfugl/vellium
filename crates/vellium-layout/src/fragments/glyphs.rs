// SPDX-License-Identifier: MIT
//! The glyphs of lines, with the text behind each. Those of many paragraphs are
//! listed on several threads while others are laid out or get their fragments.
use std::{ops::Range, sync::Arc};

use parley::{
    Glyph, Layout as TextLayout, PositionedInlineBox, PositionedLayoutItem,
    layout::{GlyphRun, GlyphRunPlace},
};
use rustc_hash::FxHashMap;
use vellium_text::TextBrush;
use vellium_types::{
    Point,
    fragment::{PositionedGlyph, SourceRanges, TextRange},
};

use super::{Output, lines::only_widened};
use crate::{
    Id,
    inline::Inline,
    sharing::{self, Queue, Worker},
    sources::Sources,
    tree::{BoxTree, Content},
};

/// The least bytes of text whose glyphs are worth a thread of their own.
const SHARE: usize = 2000;

/// The most text that a thread lists at once.
const PART: usize = 12_000;

/// The glyphs of a part of a line with one style, from where the paragraph
/// starts.
pub(crate) struct RunGlyphs {
    pub glyphs: Box<[PositionedGlyph]>,
    pub selected: Box<[PositionedGlyph]>,
    pub ranges: SourceRanges,
    pub first_byte: Option<usize>,
}

/// What to do with a glyph.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Shown {
    Plain,
    Selected,
    /// There is no room for it on the line.
    Not,
}

/// Lists the glyphs of runs, with room that is used again.
#[derive(Default)]
pub(crate) struct Lister {
    glyphs: Vec<PositionedGlyph>,
    selected: Vec<PositionedGlyph>,
    ranges: Vec<TextRange>,
}

impl Lister {
    pub fn list(
        &mut self,
        item: &GlyphRun<'_, TextBrush>,
        dom: &Sources,
        show: impl Fn(&Glyph, &Range<usize>) -> Shown,
    ) -> RunGlyphs {
        self.glyphs.clear();
        self.selected.clear();
        self.ranges.clear();
        let mut first_byte = None;
        let mut previous = 0..0;
        let mut cluster = 0;
        item.visit_glyphs(|glyph, source| {
            if first_byte.is_none() || previous != source {
                first_byte.get_or_insert(source.start);
                previous = source.clone();
                cluster = self.ranges.len() as u32;
                dom.push_ranges(source.clone(), &mut self.ranges);
            }
            let glyphs = match show(&glyph, &source) {
                Shown::Plain => &mut self.glyphs,
                Shown::Selected => &mut self.selected,
                Shown::Not => return,
            };
            if (cluster as usize) < self.ranges.len() {
                glyphs.push(PositionedGlyph {
                    glyph_id: glyph.id,
                    position: Point {
                        x: glyph.x,
                        y: glyph.y,
                    },
                    cluster,
                });
            }
        });
        RunGlyphs {
            glyphs: self.glyphs.as_slice().into(),
            selected: self.selected.as_slice().into(),
            ranges: self.ranges.as_slice().into(),
            first_byte,
        }
    }
}

/// What is on a line, in its order.
pub(crate) enum Listed {
    Text(GlyphRunPlace, RunGlyphs),
    Box(PositionedInlineBox),
    /// The line ends here.
    End,
}

/// The same without the glyphs.
pub(crate) enum LineItem {
    Text(GlyphRunPlace),
    Box(PositionedInlineBox),
    End,
}

/// What is on each line of a paragraph.
pub(crate) fn items_of(layout: &TextLayout<TextBrush>) -> Vec<LineItem> {
    let mut items = Vec::new();
    for line in layout.lines() {
        items.extend(line.items().map(|item| match item {
            PositionedLayoutItem::GlyphRun(item) => LineItem::Text(item.place()),
            PositionedLayoutItem::InlineBox(item) => LineItem::Box(item),
        }));
        items.push(LineItem::End);
    }
    items
}

impl LineItem {
    /// The item back on its `line`.
    pub fn on<'a>(
        &self,
        line: &parley::Line<'a, TextBrush>,
    ) -> Option<PositionedLayoutItem<'a, TextBrush>> {
        match self {
            Self::Text(place) => line.glyph_run(place).map(PositionedLayoutItem::GlyphRun),
            Self::Box(item) => Some(PositionedLayoutItem::InlineBox(item.clone())),
            Self::End => None,
        }
    }
}

/// Some lines of a paragraph.
struct Lines {
    layout: Arc<TextLayout<TextBrush>>,
    sources: Arc<Sources>,
    range: Range<usize>,
}

impl Lines {
    fn list(&self, lister: &mut Lister) -> Vec<Listed> {
        let mut listed = Vec::new();
        for line in self
            .range
            .clone()
            .filter_map(|index| self.layout.get(index))
        {
            listed.extend(line.items().map(|item| match item {
                PositionedLayoutItem::GlyphRun(item) => {
                    let glyphs = lister.list(&item, &self.sources, |_, _| Shown::Plain);
                    Listed::Text(item.place(), glyphs)
                }
                PositionedLayoutItem::InlineBox(item) => Listed::Box(item),
            }));
            listed.push(Listed::End);
        }
        listed
    }
}

/// The lines that a thread lists at once.
type Part = Vec<Lines>;
type Done = Vec<(Lines, Vec<Listed>)>;

fn list(part: Part, lister: &mut Lister) -> Done {
    let list = |lines: Lines| {
        let listed = lines.list(lister);
        (lines, listed)
    };
    part.into_iter().map(list).collect()
}

/// Lists the lines of paragraphs on other threads, while the document's thread
/// lays out or makes the fragments of what is before them.
#[derive(Default)]
pub(crate) struct Lists {
    queue: Option<Queue<Part, Done>>,
    /// The lines that no thread has yet, and how much text is on them.
    part: Part,
    bytes: usize,
    /// The pieces of each paragraph on their way.
    waiting: FxHashMap<Key, Pieces>,
    lister: Lister,
}

/// The addresses of the layout of a paragraph and of its sources. What is about
/// them keeps both, so nothing else gets these. Two paragraphs in one block can
/// have the same text and then share a layout.
type Key = (*const TextLayout<TextBrush>, *const Sources);

fn key(layout: &Arc<TextLayout<TextBrush>>, sources: &Arc<Sources>) -> Key {
    (Arc::as_ptr(layout), Arc::as_ptr(sources))
}

#[derive(Default)]
struct Pieces {
    missing: usize,
    done: Vec<(Lines, Vec<Listed>)>,
}

impl Lists {
    /// Forgets the lines of a layout that has made room for another.
    pub fn forget(&mut self, layout: &Arc<TextLayout<TextBrush>>, sources: &Arc<Sources>) {
        self.waiting.remove(&key(layout, sources));
    }

    /// Adds a paragraph. A thread gets about `each` bytes of text at once.
    pub fn add(
        &mut self,
        layout: &Arc<TextLayout<TextBrush>>,
        sources: &Arc<Sources>,
        bytes: usize,
        each: usize,
    ) {
        let key = key(layout, sources);
        if self.waiting.contains_key(&key) {
            return;
        }
        // The lines of a long paragraph can be shared too.
        let step = layout.len().div_ceil(bytes.div_ceil(each).max(1)).max(1);
        let mut pieces = Pieces::default();
        for start in (0..layout.len()).step_by(step) {
            let end = (start + step).min(layout.len());
            self.part.push(Lines {
                layout: Arc::clone(layout),
                sources: Arc::clone(sources),
                range: start..end,
            });
            pieces.missing += 1;
            self.bytes += bytes * (end - start) / layout.len();
            if self.bytes >= each {
                self.send();
            }
        }
        self.waiting.insert(key, pieces);
    }

    pub fn send(&mut self) {
        self.bytes = 0;
        if self.part.is_empty() {
            return;
        }
        let help = |worker: Worker<Part, Done>| -> Box<dyn FnOnce() + Send> {
            Box::new(move || {
                let mut lister = Lister::default();
                worker.work(|part| list(part, &mut lister));
            })
        };
        self.queue
            .get_or_insert_with(Queue::new)
            .push(std::mem::take(&mut self.part), help);
    }

    /// All lines of a paragraph, if it was added and no thread is stuck with it.
    pub fn take(
        &mut self,
        layout: &Arc<TextLayout<TextBrush>>,
        sources: &Arc<Sources>,
    ) -> Option<Vec<Listed>> {
        let wanted = key(layout, sources);
        while self.waiting.get(&wanted)?.missing > 0 {
            let queue = self.queue.as_mut()?;
            let done = match queue.ready() {
                Some(done) => done,
                None => match queue.take() {
                    Some(part) => list(part, &mut self.lister),
                    None => queue.wait()?,
                },
            };
            for (lines, listed) in done {
                // A paragraph that got other lines and then these again has the
                // same pieces twice.
                let start = lines.range.start;
                if let Some(pieces) = self.waiting.get_mut(&key(&lines.layout, &lines.sources))
                    && (pieces.done.iter()).all(|(lines, _)| lines.range.start != start)
                {
                    pieces.missing -= 1;
                    pieces.done.push((lines, listed));
                }
            }
        }
        let mut done = self.waiting.remove(&wanted)?.done;
        done.sort_unstable_by_key(|(lines, _)| lines.range.start);
        done.into_iter()
            .map(|(_, listed)| listed)
            .reduce(|mut all, mut listed| {
                all.append(&mut listed);
                all
            })
    }
}

/// Whether the glyphs of a paragraph are all painted in the same way.
fn is_plain(inline: &Inline) -> bool {
    inline.edit.is_none() && !inline.has_marker()
}

/// Lists the lines of a new paragraph of a long page right after its layout.
pub(crate) fn list_new(lists: &mut Lists, inline: &Inline, part: usize) {
    if is_plain(inline)
        && inline.flow.is_none()
        && let Some(layout) = &inline.layout
    {
        lists.add(layout, &inline.sources, inline.text.len(), part);
    }
}

/// Has the lines listed of the paragraphs whose fragments the next emission
/// makes again, if there are many.
pub(super) fn list_ahead(tree: &mut BoxTree<'_>, out: &Output, root: Id) {
    let Some(mut lists) = tree.lists.take() else {
        return;
    };
    let mut ids = Vec::new();
    let mut size = 0;
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        let Some(node) = tree.boxes.get(id) else {
            continue;
        };
        if node.emission.late {
            continue;
        }
        // The first ones are made first.
        pending.extend(tree.to_visit(id).rev());
        // Of the others, some glyphs are painted in another way or not at all.
        if node.emission.stale
            && let Content::Inline(inline) = &node.content
            && is_plain(inline)
            && (node.emission.outdated || !only_widened(inline, out))
        {
            ids.push(id);
            size += inline.text.len();
        }
    }
    let helpers = sharing::helpers(size / SHARE, size, SHARE);
    if helpers > 0 {
        let each = (size / 64).clamp(SHARE, PART);
        for id in ids {
            if let Content::Inline(inline) = &tree[id].content
                && let Some(layout) = &inline.layout
            {
                lists.add(layout, &inline.sources, inline.text.len(), each);
            }
        }
    }
    lists.send();
    tree.lists = Some(lists);
}
