// SPDX-License-Identifier: MIT
//! `-webkit-line-clamp` as in Chromium. The lines count through all blocks in
//! the box that share its block formatting context. The box and the blocks
//! around the last line that counts end with it, and what comes after it is
//! laid out but adds no height.
//!
//! How many lines a box in there may still have is a part of what its parent
//! asks it, and how many it leaves is a part of its answer, so that the kept
//! answers stay right.
use rustc_hash::FxHashSet;
use taffy::{BlockContext, Display, LayoutInput, LayoutOutput, RequestedAxis, RunMode};

use crate::{
    Css, Id,
    css::stylo::DisplayInside,
    inline::{OverflowMarker, shape_marker},
    reach::scrolls,
    tree::{BoxNode, BoxTree, Content},
};

/// The lines that a box may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lines {
    /// None are left after the last one that counts.
    pub count: u32,
    /// Whether something comes after the last line that counts, so that boxes
    /// also end with it where they have no more lines themselves.
    pub followed: bool,
}

/// What a box did with its lines.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Used {
    pub left: u32,
    /// Whether the box ends early, with the last line that counts or, after
    /// that one, with its own first line or box.
    pub ends: bool,
    /// Whether it has more after the last line that counts.
    pub more: bool,
    /// Whether it had to be told that there is more.
    overrun: bool,
    /// Whether it has neither lines nor boxes.
    empty: bool,
    /// How much of the height counts, if it ends early: of a segment, or of text
    /// that goes on after a block in it. What comes after starts below all of it.
    height: Option<f32>,
}

/// The lines used so far in the box being laid out.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clamp {
    given: Lines,
    used: Used,
    /// The child that the box ends with.
    pub end: Option<Id>,
    /// Whether that child has lines that count and ends early too.
    ends_inside: bool,
    /// How much of the height of that child counts, if that is not all of it.
    end_height: Option<f32>,
    /// The last child, and what there was before it, as a parent can measure a
    /// child before it lays it out.
    last: Option<(Id, Used, Option<Id>)>,
}

impl Clamp {
    pub fn new(given: Lines) -> Self {
        Self {
            given,
            used: Used {
                left: given.count,
                ..Used::default()
            },
            end: None,
            ends_inside: false,
            end_height: None,
            last: None,
        }
    }

    pub fn left(&self) -> Lines {
        Lines {
            count: self.used.left,
            ..self.given
        }
    }

    /// The lines left for a child, also if it was measured before.
    fn left_for(&self, id: Id) -> Lines {
        match self.last {
            Some((last, before, _)) if last == id => Lines {
                count: before.left,
                ..self.given
            },
            _ => self.left(),
        }
    }

    pub fn used(&self) -> Used {
        self.used
    }

    pub fn end_height(&self) -> Option<f32> {
        self.end_height
    }

    /// Notes how much of the height of a segment or paragraph counts.
    pub fn note_height(&mut self, height: f32) {
        self.used.height = Some(height);
    }

    /// Goes past a child in the flow. One with lines of its own used none.
    fn pass(&mut self, id: Id, used: Option<Used>) {
        match self.last {
            Some((last, before, end)) if last == id => (self.used, self.end) = (before, end),
            _ => self.last = Some((id, self.used, self.end)),
        }
        if used.is_some_and(|used| used.empty) {
            return;
        }
        if self.end.is_some() {
            self.used.more = true;
            return;
        }
        self.used.overrun |= self.used.left == 0 && self.given.count > 0;
        // After the last line that counts, a box ends with the first thing in it.
        let is_after = self.given.count == 0;
        let Some(used) = used.or(is_after.then(Used::default)) else {
            return;
        };
        self.used.left = used.left;
        self.used.overrun |= used.overrun;
        if used.ends || is_after {
            self.end = Some(id);
            self.ends_inside = used.ends;
            self.end_height = used.height;
            self.used.ends = true;
            self.used.more |= used.more;
        }
    }

    /// Uses the lines of a paragraph. Returns how many of them count if it
    /// ends with the last of these.
    pub fn use_lines(&mut self, lines: usize) -> Option<usize> {
        let Lines { count, followed } = self.given;
        let lines = u32::try_from(lines).unwrap_or(u32::MAX);
        let more = lines > count;
        self.used = Used {
            left: count.saturating_sub(lines),
            ends: more || followed && lines == count && lines > 0,
            more,
            overrun: false,
            empty: lines == 0,
            height: None,
        };
        self.used.ends.then_some(count.max(1) as usize)
    }
}

/// How many lines a box with this style shows.
pub(crate) fn lines_shown(css: &Css) -> Option<u32> {
    let style = css.get_box();
    let clamps = style.original_display.inside() == DisplayInside::WebkitBox
        && css.get_display().inside() == DisplayInside::FlowRoot;
    let lines = style
        ._webkit_line_clamp
        .max_lines
        .lines_value()
        .filter(|_| clamps)?;
    u32::try_from(lines.0).ok()
}

/// Whether the lines in a box count for the box around it.
fn joins(node: &BoxNode) -> bool {
    let style = &node.style;
    !style.position.is_out_of_flow()
        && !style.float.is_floated()
        && match node.content {
            Content::Inline(_) | Content::Segment(_) => true,
            Content::Container => {
                style.display == Display::Block
                    && !scrolls(style)
                    && !style.contain.establishes_independent_formatting_context()
                    && node.clamps.is_none()
            }
            _ => false,
        }
}

/// Whether the answer depends on lines.
fn asks_height(input: &LayoutInput) -> bool {
    input.run_mode != RunMode::PerformHiddenLayout && input.axis != RequestedAxis::Horizontal
}

impl BoxTree<'_> {
    /// The lines that the box around `id` leaves for it, if they count there.
    pub fn lines_for(&self, id: Id, input: &LayoutInput) -> Option<Lines> {
        let clamp = self.clamp.as_ref()?;
        (asks_height(input) && joins(&self[id])).then(|| clamp.left_for(id))
    }

    /// Goes on in the box around `id` after its layout.
    pub fn pass_lines(&mut self, id: Id, input: &LayoutInput, used: Option<Used>) {
        if self.clamp.is_none()
            || !asks_height(input)
            || self[id].style.position.is_out_of_flow()
            || self[id].style.float.is_floated()
            || self[id].style.display == Display::None
        {
            return;
        }
        if let Some(clamp) = &mut self.clamp {
            clamp.pass(id, used);
        }
    }

    /// The lines of a box that shows `count` of them.
    pub fn lines_of(&self, id: Id, count: u32) -> Lines {
        let followed = self[id].clamp_followed;
        Lines { count, followed }
    }

    /// Lays out a box that shows only so many lines.
    pub fn compute_clamped(
        &mut self,
        id: Id,
        input: LayoutInput,
        mut block: Option<&mut BlockContext<'_>>,
        count: u32,
    ) -> LayoutOutput {
        self.clamp = Some(Clamp::new(self.lines_of(id, count)));
        let mut output = self.compute_uncached(id, input, block.as_deref_mut());
        let is_wrong = |Clamp { given, used, .. }| match given.followed {
            true => used.ends && !used.more,
            false => used.overrun,
        };
        // Measuring the box for its height or its ratio can have found that out before.
        let known = self.lines_of(id, count);
        let clamp = self.clamp;
        let is_known = clamp.is_some_and(|clamp| clamp.given != known);
        if is_known || clamp.is_some_and(is_wrong) {
            let mut lines = known;
            if !is_known {
                lines.followed = !lines.followed;
                self[id].clamp_followed = lines.followed;
            }
            self.clamp = Some(Clamp::new(lines));
            if let Some(block) = &mut block {
                block.restart();
            }
            output = self.compute_uncached(id, input, block);
        }
        if input.run_mode == RunMode::PerformLayout {
            let more = self.note_end(id);
            self.clamped.push((id, more));
        }
        self.clamp = None;
        output
    }

    /// Notes which child a box ends with. Returns whether there is more.
    pub fn note_end(&mut self, id: Id) -> bool {
        let clamp = self.clamp.as_ref();
        // Any other child can be built again without another layout for this box.
        let end = clamp.filter(|clamp| clamp.ends_inside);
        let end = end.and_then(|clamp| clamp.end);
        let more = clamp.is_some_and(|clamp| clamp.used.more);
        if self[id].last_shown != end {
            self[id].last_shown = end;
        }
        more
    }

    /// Puts the ellipses on the last lines shown. Only once all is laid out does
    /// each box know which child it ends with.
    pub fn mark_last_lines(&mut self) {
        let mut seen = FxHashSet::default();
        for (id, more) in std::mem::take(&mut self.clamped).into_iter().rev() {
            if self.boxes.get(id).is_some() && seen.insert(id) {
                self.mark_last_line(id, more);
            }
        }
    }

    /// Puts an ellipsis on the last line shown, if there is more after it.
    fn mark_last_line(&mut self, id: Id, more: bool) {
        let mut last = id;
        while let Some(end) = self[last].last_shown {
            last = end;
        }
        let node = &self[last];
        let Content::Inline(inline) = &node.content else {
            return;
        };
        let lines = node
            .cache
            .full
            .as_ref()
            .and_then(|full| full.question.lines);
        let mark = lines.filter(|_| more).map(|lines| {
            let line = lines.count.saturating_sub(1) as usize;
            (line, node.layout.size.width)
        });
        let old = inline.last_shown.as_deref();
        if old.map(|(line, marker)| (*line, marker.width)) == mark {
            return;
        }
        let (owner, css) = (node.owner, node.css.clone());
        let mark = mark.zip(css).map(|((line, width), css)| {
            let layout = shape_marker(self.fonts, owner, &css, "…");
            Box::new((line, OverflowMarker { width, layout }))
        });
        if let Content::Inline(inline) = &mut self[last].content {
            inline.last_shown = mark;
        }
        self.boxes.mark_stale(last);
    }

    /// The box that shows only so many lines around one whose lines count.
    pub fn clamped_around(&self, id: Id) -> Option<Id> {
        let counts = |id: &Id| {
            let asked = self[*id].asked.as_ref();
            asked.is_some_and(|asked| asked.lines.is_some())
        };
        let mut around = std::iter::successors(Some(id), |&id| self.boxes.layout_parent(id));
        counts(&id).then(|| around.find(|id| !counts(id)))?
    }
}
