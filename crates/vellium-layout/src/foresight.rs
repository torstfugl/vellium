// SPDX-License-Identifier: MIT
//! Breaks the lines of a long page on other threads before their boxes are laid
//! out. How wide those will be is a guess: as wide as the last one with the same
//! styles on the way to it. A layout takes the lines only if that was right.
use std::sync::Arc;

use parley::{InlineBox, Layout as TextLayout};
use rustc_hash::{FxHashMap, FxHashSet};
use taffy::AvailableSpace;
use vellium_text::TextBrush;

use crate::{
    Css, Id,
    fragments::glyphs::{LineItem, items_of},
    inline::{Setting, Shaped, break_text, unshared},
    sharing::{Queue, Worker},
    tree::{BoxTree, Content},
};

/// The least text in a page that is worth it.
pub(crate) const LEAST: usize = 30_000;

/// A shorter text has its lines sooner than another thread could hand them over.
const SHORT: usize = 80;

/// How much text goes to a worker at once, and how much is on its way.
const PART: usize = 6_000;
const WINDOW: usize = 12 * PART;

/// After this many wrong guesses the boxes with the same styles differ.
const WRONG: u32 = 8;

/// A paragraph to break into lines.
struct Paragraph {
    id: Id,
    shaped: Shaped,
    css: Css,
    setting: Setting,
    bytes: usize,
    width: f32,
}

/// The lines of a paragraph at a width that was a guess.
pub(crate) struct Foreseen {
    id: Id,
    pub width: f32,
    /// What the text was shaped around.
    pub boxes: Vec<InlineBox>,
    pub layout: Arc<TextLayout<TextBrush>>,
    /// What is on the lines.
    pub items: Vec<LineItem>,
    bytes: usize,
}

fn break_ahead(part: Vec<Paragraph>) -> Vec<Foreseen> {
    let lines = |paragraph: Paragraph| {
        let Paragraph { css, width, .. } = paragraph;
        let Shaped { boxes, layout, .. } = paragraph.shaped;
        let mut lines = unshared(layout);
        let layout = Arc::make_mut(&mut lines);
        paragraph.setting.apply(layout, &css, Some(width));
        let hyphen_cost = vellium_text::hyphen_cost(&css);
        let wrap = (vellium_text::wrap_style(&css), hyphen_cost, usize::MAX);
        let space = AvailableSpace::Definite(width);
        break_text(layout, space, (false, None), wrap, &mut None);
        Foreseen {
            id: paragraph.id,
            width,
            boxes,
            items: items_of(layout),
            layout: lines,
            bytes: paragraph.bytes,
        }
    };
    part.into_iter().map(lines).collect()
}

/// The paragraphs with the same styles on the way from the root, in their order.
#[derive(Default)]
struct Alike {
    ids: Vec<Id>,
    /// The first that no worker has yet.
    next: usize,
    width: Option<f32>,
    wrong: u32,
}

#[derive(Default)]
pub(crate) struct Foresight {
    alike: Vec<Alike>,
    /// The group of each paragraph and its place there.
    places: FxHashMap<Id, (usize, usize)>,
    /// The paragraphs that workers have.
    out: FxHashSet<Id>,
    out_bytes: usize,
    ready: FxHashMap<Id, Foreseen>,
    queue: Option<Queue<Vec<Paragraph>, Vec<Foreseen>>>,
}

impl Foresight {
    /// `None` if there are less than `least` bytes of text below `root`.
    pub fn new(tree: &BoxTree<'_>, root: Id, least: usize) -> Option<Self> {
        if !Queue::<(), ()>::has_helpers() {
            return None;
        }
        let mut foresight = Self::default();
        let mut groups = FxHashMap::default();
        let mut bytes = 0;
        // Styles are told apart by their addresses, in a chain of numbers that
        // each stand for a style in another one.
        let mut chains = FxHashMap::default();
        let mut pending = vec![(root, 0_usize)];
        while let Some((id, around)) = pending.pop() {
            let node = &tree[id];
            if let Content::Inline(inline) = &node.content {
                if inline.text.len() >= SHORT && !inline.is_field() {
                    bytes += inline.text.len();
                    let count = groups.len();
                    let group = *groups.entry(around).or_insert(count);
                    if group == count {
                        foresight.alike.push(Alike::default());
                    }
                    let ids = &mut foresight.alike[group].ids;
                    foresight.places.insert(id, (group, ids.len()));
                    ids.push(id);
                }
                continue;
            }
            let css = node.css.as_ref().map(|css| &raw const **css);
            let count = chains.len() + 1;
            let chain = *chains.entry((around, css)).or_insert(count);
            pending.extend(node.children.iter().rev().map(|&child| (child, chain)));
        }
        (bytes >= least).then_some(foresight)
    }

    /// Starts again, for a layout in which boxes can have other widths.
    pub fn restart(&mut self) {
        for alike in &mut self.alike {
            alike.next = 0;
            alike.width = None;
            alike.wrong = 0;
        }
        self.out.clear();
        self.out_bytes = 0;
        self.ready.clear();
        self.queue = None;
    }

    fn receive(&mut self, part: Vec<Foreseen>) {
        for lines in part {
            self.out.remove(&lines.id);
            self.out_bytes = self.out_bytes.saturating_sub(lines.bytes);
            self.ready.insert(lines.id, lines);
        }
    }

    /// The lines of a paragraph, if a worker got it.
    pub fn take(&mut self, id: Id) -> Option<Foreseen> {
        loop {
            while let Some(part) = self.queue.as_mut().and_then(Queue::ready) {
                self.receive(part);
            }
            if let Some(lines) = self.ready.remove(&id) {
                return Some(lines);
            }
            if !self.out.contains(&id) {
                return None;
            }
            let queue = self.queue.as_mut()?;
            let part = match queue.take() {
                Some(part) => break_ahead(part),
                None => queue.wait()?,
            };
            self.receive(part);
        }
    }

    fn send(&mut self, part: Vec<Paragraph>) {
        for paragraph in &part {
            self.out.insert(paragraph.id);
            self.out_bytes += paragraph.bytes;
        }
        let help = |worker: Worker<Vec<Paragraph>, _>| -> Box<dyn FnOnce() + Send> {
            Box::new(move || worker.work(break_ahead))
        };
        self.queue.get_or_insert_with(Queue::new).push(part, help);
    }
}

impl BoxTree<'_> {
    /// Takes note of how wide a paragraph is, and has the lines of the next ones
    /// like it broken at that width.
    pub(crate) fn foresee(&mut self, id: Id, width: f32) {
        let Some(mut foresight) = self.foresight.take() else {
            return;
        };
        if let Some(&(group, place)) = foresight.places.get(&id) {
            let alike = &mut foresight.alike[group];
            if alike.width != Some(width) {
                alike.wrong += u32::from(alike.width.is_some());
                alike.width = Some(width);
                alike.next = 0;
            }
            alike.next = alike.next.max(place + 1);
            if alike.wrong <= WRONG {
                self.send_next(&mut foresight, group, width);
            }
        }
        self.foresight = Some(foresight);
    }

    fn send_next(&mut self, foresight: &mut Foresight, group: usize, width: f32) {
        // Threads that stay awake need not be woken for each part.
        if foresight.out_bytes > WINDOW / 2 {
            return;
        }
        while foresight.out_bytes < WINDOW {
            let alike = &mut foresight.alike[group];
            let mut part = Vec::new();
            let mut size = 0;
            let mut next = alike.next;
            while size < PART
                && let Some(&id) = alike.ids.get(next)
                && let Some(found) = self.shaped_ahead(id)
            {
                next += 1;
                if let Some((shaped, css)) = found
                    && let Content::Inline(inline) = &self[id].content
                {
                    size += inline.text.len();
                    part.push(Paragraph {
                        id,
                        shaped,
                        css,
                        setting: inline.setting(),
                        bytes: inline.text.len(),
                        width,
                    });
                }
            }
            alike.next = next;
            if part.is_empty() {
                return;
            }
            foresight.send(part);
        }
    }

    /// The shaped text of a paragraph that still has to be laid out, if it is
    /// known. `None` if another thread is still at it.
    fn shaped_ahead(&mut self, id: Id) -> Option<Option<(Shaped, Css)>> {
        let content = std::mem::replace(&mut self[id].content, Content::Container);
        let Content::Inline(mut inline) = content else {
            self[id].content = content;
            return Some(None);
        };
        let is_there = self.take_shaped(&mut inline, false);
        // Only the layout knows the places of floats, and the lines beside them.
        let can_break = inline.groups.is_empty() && !inline.has_floats();
        let shaped = can_break.then(|| inline.lend_shaped()).flatten();
        let shaped = shaped.zip(self[id].css.clone());
        self[id].content = Content::Inline(inline);
        is_there.then_some(shaped)
    }
}
