// SPDX-License-Identifier: MIT
use style::{
    computed_values::direction,
    values::{generics::color::ColorOrAuto, specified::text::TextAlignKeyword},
};
use vellium_types::{
    NodeId, Rect,
    fragment::{FragmentId, FragmentKind, PaintColor},
};

use super::Emitter;
use crate::{Affinity, Css, paint};

pub(super) fn color(css: &Css) -> PaintColor {
    match &css.get_caret_color().0 {
        ColorOrAuto::Auto => paint::color(css.get_color()),
        ColorOrAuto::Color(value) => paint::color(&value.resolve_to_absolute(css.get_color())),
    }
}

impl Emitter<'_, '_> {
    pub(super) fn paint_document_caret(&mut self) -> Option<(FragmentId, Rect)> {
        let selection = self.document.document_selection()?;
        let host = selection.host?;
        if self.document.focused() != Some(host) || self.out.editing.contains_key(&host) {
            return None;
        }
        let (node, _) = selection.focus;
        let owner = if self.document.is_text(node) {
            self.document.flat_parent(node)?
        } else {
            node
        };
        let css = self.document.computed_style(owner)?;
        let affinity = if selection.upstream {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        let (fragment, mut rect) = self
            .out
            .flows
            .inline_caret(self.document, selection.focus, affinity)
            .or_else(|| self.empty_caret(owner, &css))?;
        rect.size.width = 1.;
        if !selection.caret {
            return Some((fragment, rect));
        }
        let caret = self.out.ids.next_as((owner, super::CARET));
        let line = self.edit_fragment((caret, owner), fragment, rect, color(&css), None, &css);
        self.insert(line);
        self.fragments.caret = Some(vellium_types::fragment::InsertionCaret {
            fragment: caret,
            host,
            focus: selection.focus,
            upstream: selection.upstream,
            edit_revision: 0,
        });
        self.out.marks.caret = Some((fragment, caret));
        let parent = self.fragments.nodes.get_mut(&fragment)?;
        let mut children = std::mem::take(&mut parent.children).into_vec();
        children.push(caret);
        parent.children = children.into_boxed_slice();
        Some((fragment, rect))
    }

    fn empty_caret(&mut self, owner: NodeId, css: &Css) -> Option<(FragmentId, Rect)> {
        let nodes = &self.fragments.nodes;
        self.out.flows.missing.node(owner);
        let fragment = self
            .principals
            .get(&owner)
            .and_then(|&id| nodes.get(&self.tree[id].emission.fragment?))
            .filter(|fragment| fragment.kind == FragmentKind::Box)
            .or_else(|| {
                // An empty inline element with padding has a box per line.
                nodes.values().find(|f| {
                    f.owner == owner
                        && f.kind == FragmentKind::Box
                        && !self.out.anonymous.contains(&f.id)
                })
            })?;
        let font = self.tree.fonts.empty_line_caret(css)?;
        let left = fragment.border_box.origin.x + fragment.border.left + fragment.padding.left;
        let right = fragment.border_box.max_x() - fragment.border.right - fragment.padding.right;
        let rtl = *css.get_direction() == direction::T::Rtl;
        let x = match css.get_text_align() {
            TextAlignKeyword::Center | TextAlignKeyword::MozCenter => (left + right) * 0.5,
            TextAlignKeyword::Right | TextAlignKeyword::MozRight => right - 1.,
            TextAlignKeyword::End if !rtl => right - 1.,
            TextAlignKeyword::Start | TextAlignKeyword::Justify if rtl => right - 1.,
            _ => left,
        };
        let top = fragment.border_box.origin.y + fragment.border.top + fragment.padding.top;
        Some((
            fragment.id,
            Rect::new(x, top + font.baseline - font.ascent, 1., font.height),
        ))
    }
}
