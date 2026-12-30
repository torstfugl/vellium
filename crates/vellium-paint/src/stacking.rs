// SPDX-License-Identifier: MIT
//! CSS 2.2 Appendix E and CSS Positioned Layout §2.2.

use std::sync::Arc;

use rustc_hash::FxHashMap;
use vellium_types::{NodeId, Point};

use crate::{PropertyRefs, input::*};

/// An element can contribute at several points in its context. In particular,
/// an in-flow block's decoration is below floats and its text is above them.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Phase {
    Decoration,
    Content,
    /// The collapsed borders of a table, over the backgrounds in it.
    Collapsed,
    Outline,
    Chrome,
    /// The mask of the group that the element makes, after all else in it.
    Mask,
}

#[derive(Debug)]
pub(crate) struct PaintFragment {
    pub id: FragmentId,
    pub fragment: Arc<Fragment>,
    pub decoration: PropertyRefs,
    pub content: PropertyRefs,
    /// Where the space of its geometry starts, in the document's.
    pub origin: Point,
    /// The space around it, in which it was not [`crate::properties::culled`].
    pub space: crate::TransformId,
    /// It or a box around it says that it will get a transform.
    pub will_move: bool,
    /// It added no property nodes.
    pub plain: bool,
}

#[derive(Debug)]
enum Entry {
    Fragment(usize, Phase),
    Group(usize),
}

#[derive(Debug, Default)]
struct Context {
    /// None for an inline box that has no fragment around the blocks in it.
    root: Option<usize>,
    /// The root is an inline box, whose background is part of its line and
    /// so above the boxes with a negative level.
    inline_root: bool,
    masked: bool,
    negative: Vec<(i32, usize)>,
    blocks: Vec<Entry>,
    floats: Vec<Entry>,
    inline: Vec<Entry>,
    positioned: Vec<Entry>,
    positive: Vec<(i32, usize)>,
    outlines: Vec<Entry>,
}

impl Context {
    /// Adds a context at a level of the one with the index `stack`.
    fn enter(contexts: &mut Vec<Self>, stack: usize, level: i32, context: Self) -> usize {
        let inner = contexts.len();
        contexts.push(context);
        match level {
            z if z < 0 => contexts[stack].negative.push((z, inner)),
            0 => contexts[stack].positioned.push(Entry::Group(inner)),
            z => contexts[stack].positive.push((z, inner)),
        }
        inner
    }

    fn emit(contexts: &[Self], index: usize, emit: &mut impl FnMut(usize, Phase)) {
        let context = &contexts[index];
        let root = |phase, emit: &mut dyn FnMut(usize, Phase)| {
            if let Some(root) = context.root {
                emit(root, phase);
            }
        };
        if !context.inline_root {
            root(Phase::Decoration, emit);
        }
        for &(_, index) in &context.negative {
            Self::emit(contexts, index, emit);
        }
        if context.inline_root {
            root(Phase::Decoration, emit);
        }
        Self::emit_entries(contexts, &context.blocks, emit);
        Self::emit_entries(contexts, &context.floats, emit);
        root(Phase::Content, emit);
        Self::emit_entries(contexts, &context.inline, emit);
        // As in Chromium, positioned boxes cover the outlines too.
        Self::emit_entries(contexts, &context.outlines, emit);
        root(Phase::Outline, emit);
        Self::emit_entries(contexts, &context.positioned, emit);
        for &(_, index) in &context.positive {
            Self::emit(contexts, index, emit);
        }
        root(Phase::Chrome, emit);
        if context.masked {
            root(Phase::Mask, emit);
        }
    }

    fn emit_entries(contexts: &[Self], entries: &[Entry], emit: &mut impl FnMut(usize, Phase)) {
        for entry in entries {
            match entry {
                Entry::Fragment(index, phase) => emit(*index, *phase),
                Entry::Group(index) => Self::emit(contexts, *index, emit),
            }
        }
    }
}

/// The actual stacking context owns positioned and stacking descendants of
/// atomic in-flow groups such as floats, inline-blocks and some flex items.
pub(crate) fn paint_order(
    fragments: &[PaintFragment],
    root: FragmentId,
    mut emit: impl FnMut(usize, Phase),
) {
    if fragments.is_empty() {
        return;
    }

    let mut contexts = Vec::new();
    let mut top_layer = Vec::new();
    // The contexts without a root fragment, by the one around them.
    let mut rootless: FxHashMap<(usize, NodeId), usize> = FxHashMap::default();
    let mut pending = vec![(root, 0, 0, None)];
    let mut index = 0;
    while let Some((id, stack, group, finish)) = pending.pop() {
        if let Some((index, phase)) = finish {
            let context: &mut Context = &mut contexts[group];
            let entries = match phase {
                Phase::Collapsed => &mut context.blocks,
                _ => &mut context.inline,
            };
            entries.push(Entry::Fragment(index, phase));
            continue;
        }
        // `fragments` has this order too, without the fragments that have no box.
        let Some(fragment) = fragments
            .get(index)
            .map(|paint| &*paint.fragment)
            .filter(|fragment| fragment.id == id)
        else {
            continue;
        };
        let style = &fragment.style;
        let is_positioned = style.position != Position::Static;
        // Chromium paints a box that hides its backface on its own as well.
        let positioned = is_positioned || style.backface_hidden;
        let level = if is_positioned || style.flex_or_grid_item {
            style.z_index
        } else {
            None
        };
        let (mut stack, mut group) = (stack, group);
        for &(owner, level) in &style.inside {
            stack = *rootless
                .entry((stack, owner))
                .or_insert_with(|| Context::enter(&mut contexts, stack, level, Context::default()));
            group = stack;
        }
        let (stack, group) = if id == root || style.creates_context() || level.is_some() {
            let context = Context {
                root: Some(index),
                inline_root: fragment.kind == FragmentKind::Box && style.display == Display::Inline,
                masked: style.mask.is_some(),
                ..Context::default()
            };
            let inner = if id == root || style.top_layer.is_some() {
                contexts.push(context);
                contexts.len() - 1
            } else {
                Context::enter(&mut contexts, stack, level.unwrap_or(0), context)
            };
            if id != root
                && let Some(order) = style.top_layer
            {
                // The backdrop of an element is below it.
                let above = fragment.kind != FragmentKind::Backdrop;
                top_layer.push(((order, above), inner));
            }
            (inner, inner)
        } else if positioned
            || style.floating
            || style.atomic
            || style.display == Display::InlineBlock
        {
            let inner = contexts.len();
            contexts.push(Context {
                root: Some(index),
                ..Context::default()
            });
            let entry = Entry::Group(inner);
            if positioned {
                contexts[stack].positioned.push(entry);
            } else if style.floating {
                contexts[group].floats.push(entry);
            } else {
                contexts[group].inline.push(entry);
            }
            (stack, inner)
        } else {
            let context = &mut contexts[group];
            let decoration = Entry::Fragment(index, Phase::Decoration);
            if style.display == Display::Block
                && !matches!(
                    fragment.kind,
                    FragmentKind::Line | FragmentKind::Text | FragmentKind::Marker
                )
            {
                context.blocks.push(decoration);
            } else {
                context.inline.push(decoration);
            }
            context.inline.push(Entry::Fragment(index, Phase::Content));
            if style.scrollbars.is_some() || style.resize_grip.is_some() {
                pending.push((id, stack, group, Some((index, Phase::Chrome))));
            }
            context
                .outlines
                .push(Entry::Fragment(index, Phase::Outline));
            (stack, group)
        };
        if matches!(fragment.content, FragmentContent::Collapsed(_)) {
            pending.push((id, stack, group, Some((index, Phase::Collapsed))));
        }
        index += 1;
        pending.extend(
            fragment
                .children
                .iter()
                .rev()
                .map(|child| (*child, stack, group, None)),
        );
    }

    debug_assert_eq!(index, fragments.len());
    for context in &mut contexts {
        context.negative.sort_by_key(|(level, _)| *level);
        context.positive.sort_by_key(|(level, _)| *level);
    }
    Context::emit(&contexts, 0, &mut emit);
    top_layer.sort_by_key(|(order, _)| *order);
    for (_, index) in top_layer {
        Context::emit(&contexts, index, &mut emit);
    }
}
