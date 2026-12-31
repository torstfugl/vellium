// SPDX-License-Identifier: MIT
//! Gives fragments that stay in place the paint values of a style with another
//! color or cursor, or that the pointer finds or not, without making them again.
use std::sync::Arc;

use rustc_hash::FxHashMap;
use style::properties::ComputedValues;
use vellium_types::{
    NodeId, Point,
    fragment::{FragmentContent, FragmentId, FragmentKind, PaintValues},
};

use super::{Around, Emitter, boxes::New};
use crate::{Css, Id, inline::Inline, tree::Context};

/// The new paint values for the old ones and a style. Boxes that shared the
/// old values share the new ones. Both are kept alive with their addresses.
#[derive(Default)]
pub(super) struct Recolored(FxHashMap<(*const PaintValues, *const ComputedValues), Pair>);

struct Pair {
    _old: Arc<PaintValues>,
    _css: Css,
    new: Arc<PaintValues>,
}

impl Recolored {
    fn get(&self, old: &Arc<PaintValues>, css: &Css) -> Option<&Arc<PaintValues>> {
        let pair = self.0.get(&(Arc::as_ptr(old), &raw const **css))?;
        Some(&pair.new)
    }

    fn insert(&mut self, old: Arc<PaintValues>, css: Css, new: Arc<PaintValues>) {
        let key = (Arc::as_ptr(&old), &raw const *css);
        let pair = Pair {
            _old: old,
            _css: css,
            new,
        };
        self.0.insert(key, pair);
    }
}

/// The paint values of the inline boxes in a paragraph, in order.
type InlinePaints = Vec<(NodeId, Arc<PaintValues>)>;

impl Emitter<'_, '_> {
    /// Paints a box that neither moved nor changed its size.
    pub(super) fn recolor_box(
        &mut self,
        node: Id,
        id: FragmentId,
        origin: Point,
        context: Context,
    ) {
        // The pointer finds one marker and not another of the same style.
        if self.tree[node].kind == FragmentKind::Marker {
            self.emit_box(node, id, origin, context, New::All);
            return;
        }
        let css = self.tree[node].css.clone().expect("a styled box");
        let old = Arc::clone(&self.fragments.nodes[&id].style);
        if let Some(new) = self.recolored.get(&old, &css) {
            let new = Arc::clone(new);
            self.set_paint(id, new);
            return;
        }
        self.emit_box(node, id, origin, context, New::All);
        let new = Arc::clone(&self.fragments.nodes[&id].style);
        self.recolored.insert(old, css, new);
    }

    /// Paints the text of a paragraph and the inline boxes in it. Returns
    /// whether it could, and changes nothing if not.
    pub(super) fn recolor_line(&mut self, node: Id, inline: &Inline, around: Around) -> bool {
        let marks = &self.out.marks.painted;
        if inline.has_letter()
            || inline.edit.is_some()
            || inline.flow.is_some_and(|flow| marks.holds(flow))
        {
            return false;
        }
        let parent = around.fragment.expect("a box around the paragraph");
        let generated = matches!(
            self.fragments.nodes[&parent].kind,
            FragmentKind::Before | FragmentKind::After | FragmentKind::Marker
        );
        let own = self.tree[node].css.clone().expect("a styled paragraph");
        let mut last: Option<(NodeId, Css)> = None;
        let mut paints = Vec::with_capacity(inline.placed.len());
        for placed in &inline.placed {
            let fragment = &self.fragments.nodes[&placed.id];
            let (owner, style) = (fragment.owner, &fragment.style);
            let paint = match (fragment.kind, &fragment.content) {
                (FragmentKind::Line, _) => continue,
                (FragmentKind::Text, FragmentContent::Text(runs))
                    if runs.iter().all(|run| run.decoration_spans.is_empty()) =>
                {
                    let css = match &last {
                        _ if generated => &own,
                        Some((node, css)) if *node == owner => css,
                        _ => {
                            let around = match self.document.is_text(owner) {
                                true => self
                                    .document
                                    .flat_parent(owner)
                                    .or_else(|| self.document.shadow_host(owner)),
                                false => Some(owner),
                            };
                            let css = around.and_then(|node| self.document.computed_style(node));
                            let Some(css) = css else {
                                return false;
                            };
                            &last.insert((owner, css)).1
                        }
                    };
                    self.paints.text(css)
                }
                (FragmentKind::Box, _) => {
                    let css = self.document.computed_style(owner);
                    let new = css.and_then(|css| self.recolored.get(style, &css));
                    let Some(new) = new else {
                        return false;
                    };
                    Arc::clone(new)
                }
                _ => return false,
            };
            paints.push((placed.id, paint));
        }
        for (id, paint) in paints {
            self.set_paint(id, paint);
        }
        true
    }

    fn set_paint(&mut self, id: FragmentId, paint: Arc<PaintValues>) {
        let old = &self.fragments.nodes[&id].style;
        if Arc::ptr_eq(old, &paint) || **old == *paint {
            return;
        }
        let nodes = &mut self.fragments.nodes;
        let fragment = nodes.get_mut(&id).expect("a fragment that stays");
        fragment.style = paint;
        self.out.make(id, fragment.kind);
    }

    pub(super) fn inline_paints(&self, inline: &Inline) -> InlinePaints {
        let placed = inline.placed.iter();
        placed
            .map(|placed| &self.fragments.nodes[&placed.id])
            .filter(|fragment| fragment.kind == FragmentKind::Box)
            .map(|fragment| (fragment.owner, Arc::clone(&fragment.style)))
            .collect()
    }

    /// Notes what the inline boxes of a paragraph that was made again paint
    /// with, for others like them.
    pub(super) fn note_inline_paints(&mut self, inline: &Inline, old: InlinePaints) {
        let new = self.inline_paints(inline);
        if !new
            .iter()
            .map(|&(owner, _)| owner)
            .eq(old.iter().map(|&(owner, _)| owner))
        {
            return;
        }
        for ((owner, new), (_, old)) in new.into_iter().zip(old) {
            if let Some(css) = self.document.computed_style(owner) {
                self.recolored.insert(old, css, new);
            }
        }
    }
}
