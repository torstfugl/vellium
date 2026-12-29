// SPDX-License-Identifier: MIT
//! The glyphs of lines, with the text behind each. Those of many paragraphs are
//! listed on several threads before their fragments are made.
use std::{collections::hash_map::Entry, ops::Range, sync::Arc};

use parley::{Glyph, Layout as TextLayout, PositionedLayoutItem, layout::GlyphRun};
use rustc_hash::FxHashMap;
use vellium_text::TextBrush;
use vellium_types::{
    Point,
    fragment::{PositionedGlyph, TextRange},
};

use super::{Output, lines::only_widened};
use crate::{
    Id,
    sharing::{self, Share},
    sources::Sources,
    tree::{BoxTree, Content},
};

/// The least bytes of text whose glyphs are worth a thread of their own.
const SHARE: usize = 2000;

/// The glyphs of a part of a line with one style, from where the paragraph
/// starts.
pub(super) struct RunGlyphs {
    pub glyphs: Box<[PositionedGlyph]>,
    pub selected: Box<[PositionedGlyph]>,
    pub ranges: Box<[TextRange]>,
    pub first_byte: Option<usize>,
}

/// What to do with a glyph.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shown {
    Plain,
    Selected,
    /// There is no room for it on the line.
    Not,
}

/// Lists the glyphs of the runs on lines, in their order.
#[derive(Default)]
pub(super) struct Lister {
    /// The run on a line that `sources` is of, and how many of its glyphs are
    /// listed.
    run: Option<[usize; 2]>,
    listed: usize,
    /// The text behind each glyph of the run.
    sources: Vec<Range<usize>>,
    glyphs: Vec<PositionedGlyph>,
    selected: Vec<PositionedGlyph>,
    ranges: Vec<TextRange>,
}

impl Lister {
    pub fn list(
        &mut self,
        line: usize,
        item: &GlyphRun<'_, TextBrush>,
        dom: &Sources,
        show: impl Fn(&Glyph, Option<&Range<usize>>) -> Shown,
    ) -> RunGlyphs {
        let run = item.run();
        let place = [line, run.index()];
        if self.run.replace(place) != Some(place) {
            self.listed = 0;
            self.sources.clear();
            for cluster in run.visual_clusters() {
                let source = cluster.text_range();
                let glyphs = cluster.glyphs().map(|_| source.clone());
                self.sources.extend(glyphs);
            }
        }
        self.glyphs.clear();
        self.selected.clear();
        self.ranges.clear();
        let sources = self.sources.get(self.listed..).unwrap_or_default();
        let mut previous = None;
        let mut cluster = 0;
        let mut count = 0;
        for (index, glyph) in item.positioned_glyphs().enumerate() {
            count += 1;
            let source = sources.get(index);
            if let Some(bytes) = source
                && previous != source
            {
                previous = source;
                cluster = self.ranges.len() as u32;
                dom.push_ranges(bytes.clone(), &mut self.ranges);
            }
            let glyphs = match show(&glyph, source) {
                Shown::Plain => &mut self.glyphs,
                Shown::Selected => &mut self.selected,
                Shown::Not => continue,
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
        }
        self.listed += count;
        RunGlyphs {
            glyphs: self.glyphs.as_slice().into(),
            selected: self.selected.as_slice().into(),
            ranges: self.ranges.as_slice().into(),
            first_byte: sources.first().map(|range| range.start),
        }
    }
}

/// Some painted lines of a paragraph.
struct Lines {
    layout: Arc<TextLayout<TextBrush>>,
    sources: Arc<Sources>,
    range: Range<usize>,
}

impl Lines {
    fn list(&self, lister: &mut Lister) -> Vec<RunGlyphs> {
        let lines = self.range.clone();
        let lines = lines.filter_map(|index| Some((index, self.layout.get(index)?)));
        let items = lines.flat_map(|(index, line)| line.items().map(move |item| (index, item)));
        lister.run = None;
        items
            .filter_map(|(line, item)| match item {
                PositionedLayoutItem::GlyphRun(item) => {
                    Some(lister.list(line, &item, &self.sources, |_, _| Shown::Plain))
                }
                PositionedLayoutItem::InlineBox(_) => None,
            })
            .collect()
    }
}

/// The glyphs of the paragraphs whose fragments the next emission makes again,
/// if there are many.
pub(super) type Listed = FxHashMap<Id, Vec<RunGlyphs>>;

pub(super) fn list_ahead(tree: &BoxTree<'_>, out: &Output, root: Id) -> Listed {
    let mut ids = Vec::new();
    let mut size = 0;
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        let Some(node) = tree.boxes.get(id) else {
            continue;
        };
        pending.extend_from_slice(&node.emission.below);
        // Of the others, some glyphs are painted in another way or not at all.
        if node.emission.stale
            && let Content::Inline(inline) = &node.content
            && inline.edit.is_none()
            && inline.overflow_marker.is_none()
            && (node.emission.outdated || !only_widened(inline, out))
        {
            ids.push(id);
            size += inline.text.len();
        }
    }
    // The lines of a long paragraph can be shared too.
    let helpers = sharing::helpers(size / SHARE, size, SHARE);
    if helpers == 0 {
        return Listed::default();
    }
    let mut parts = Vec::with_capacity(ids.len());
    for id in ids {
        let Content::Inline(inline) = &tree[id].content else {
            continue;
        };
        let Some(layout) = &inline.layout else {
            continue;
        };
        let count = inline.line_count(layout);
        let each = count.div_ceil(inline.text.len().div_ceil(SHARE).max(1));
        for start in (0..count).step_by(each.max(1)) {
            let lines = Lines {
                layout: Arc::clone(layout),
                sources: Arc::clone(&inline.sources),
                range: start..(start + each).min(count),
            };
            parts.push((id, lines));
        }
    }
    let parts = Arc::new(parts);
    let help = |share: Share<_>| -> Box<dyn FnOnce() + Send> {
        let parts = Arc::clone(&parts);
        Box::new(move || {
            let mut lister = Lister::default();
            share.work(|index| parts[index].1.list(&mut lister));
        })
    };
    let mut lister = Lister::default();
    let done = sharing::share(parts.len(), helpers, help, |index| {
        parts[index].1.list(&mut lister)
    });
    let mut listed = Listed::default();
    let mut missing = Vec::new();
    for ((id, _), glyphs) in parts.iter().zip(done) {
        match glyphs {
            Some(mut glyphs) => match listed.entry(*id) {
                Entry::Vacant(first) => {
                    first.insert(glyphs);
                }
                Entry::Occupied(before) => before.into_mut().append(&mut glyphs),
            },
            None => missing.push(*id),
        }
    }
    // The emission lists all of a paragraph or nothing.
    for id in missing {
        listed.remove(&id);
    }
    listed
}
