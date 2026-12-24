// SPDX-License-Identifier: MIT
//! Gives the nodes that two frames share the same places in their property
//! trees. A box that comes or goes moves the places of all nodes after its own.

use std::{collections::VecDeque, hash::Hash, sync::Arc};

use rustc_hash::FxHashMap;
use vellium_types::{DocumentNode, NodeId, fragment::FragmentId};

use crate::{
    ClipId, ClipNode, EffectId, EffectNode, Frame, Primitive, PropertyRefs, PropertyTrees,
    ScrollId, ScrollNode, TransformId, TransformNode,
};

/// The frames with trees in which a place means the same in both, or `None` if
/// that is so already. The places of the next frame stay, and those that only
/// the old one uses come after them. Which nodes are taken for the same only
/// decides how much differs, not whether the frames draw what they did.
pub(crate) fn aligned(old: &Frame, next: &Frame) -> Option<[Frame; 2]> {
    let (a, b) = (&old.property_trees, &next.property_trees);
    if in_place(a, b) {
        return None;
    }
    let scrolls = Places::find(
        &a.scrolls,
        &b.scrolls,
        |node| node.parent.0,
        |node, _| node.owner,
    );
    let transforms = Places::find(
        &a.transforms,
        &b.transforms,
        |node| node.parent.0,
        |node, _| transform_key(node),
    );
    let space = |transforms: Option<&Places>, id: TransformId| {
        transforms.map_or(id, |places| TransformId(places.of(id.0)))
    };
    let clip_key = |node: &ClipNode, places: Option<&Places>| {
        let parent = places.map_or(node.parent.0, |places| places.of(node.parent.0));
        let transforms = places.map(|_| &transforms);
        (parent, space(transforms, node.space).0)
    };
    let clips = Places::find(&a.clips, &b.clips, |node| node.parent.0, clip_key);
    let effect_key = |node: &EffectNode, places: Option<&Places>| {
        let parent = places.map_or(node.parent.0, |places| places.of(node.parent.0));
        let transforms = places.map(|_| &transforms);
        (parent, space(transforms, node.space).0)
    };
    let effects = Places::find(&a.effects, &b.effects, |node| node.parent.0, effect_key);

    let transform = |id: TransformId| TransformId(transforms.of(id.0));
    let clip = |id: ClipId| ClipId(clips.of(id.0));
    let effect = |id: EffectId| EffectId(effects.of(id.0));
    let scroll = |id: ScrollId| ScrollId(scrolls.of(id.0));
    let [old_scrolls, next_scrolls] = scrolls.merge(&a.scrolls, &b.scrolls, |node| ScrollNode {
        parent: scroll(node.parent),
        space: transform(node.space),
        ..node.clone()
    });
    let [old_transforms, next_transforms] =
        transforms.merge(&a.transforms, &b.transforms, |node| TransformNode {
            parent: transform(node.parent),
            scroll: scroll(node.scroll),
            sticky: node.sticky.map(|sticky| crate::StickyNode {
                scroll: scroll(sticky.scroll),
                ..sticky
            }),
            ..node.clone()
        });
    let [old_clips, next_clips] = clips.merge(&a.clips, &b.clips, |node| ClipNode {
        parent: clip(node.parent),
        space: transform(node.space),
        ..node.clone()
    });
    let [old_effects, next_effects] = effects.merge(&a.effects, &b.effects, |node| EffectNode {
        parent: effect(node.parent),
        space: transform(node.space),
        clip: clip(node.clip),
        ..node.clone()
    });
    let items = old.display_list.iter().map(|item| {
        let mut item = item.clone();
        let refs = item.properties;
        item.properties = PropertyRefs {
            transform: transform(refs.transform),
            clip: clip(refs.clip),
            effect: effect(refs.effect),
            scroll: scroll(refs.scroll),
        };
        if let Primitive::Scrollbar { scroll: of, .. } = &mut item.primitive {
            *of = scroll(*of);
        }
        item
    });
    Some([
        Frame {
            display_list: Arc::new(items.collect()),
            property_trees: PropertyTrees {
                transforms: old_transforms.into(),
                clips: old_clips.into(),
                effects: old_effects.into(),
                scrolls: old_scrolls.into(),
                animations: a.animations.clone(),
            },
            ..old.clone()
        },
        Frame {
            property_trees: PropertyTrees {
                transforms: next_transforms.into(),
                clips: next_clips.into(),
                effects: next_effects.into(),
                scrolls: next_scrolls.into(),
                animations: b.animations.clone(),
            },
            ..next.clone()
        },
    ])
}

type TransformKey = (Option<FragmentId>, NodeId, bool, bool);

fn transform_key(node: &TransformNode) -> TransformKey {
    let scrolls = node.scroll != ScrollId(0);
    (node.fragment, node.owner, scrolls, node.sticky.is_some())
}

fn in_place(a: &PropertyTrees, b: &PropertyTrees) -> bool {
    fn same<T, K: PartialEq>(a: &[T], b: &[T], key: impl Fn(&T) -> K) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| key(a) == key(b))
    }
    let owner = |node: &ScrollNode| -> DocumentNode { node.owner };
    (Arc::ptr_eq(&a.transforms, &b.transforms) || same(&a.transforms, &b.transforms, transform_key))
        && same(&a.scrolls, &b.scrolls, owner)
        && (Arc::ptr_eq(&a.clips, &b.clips)
            || same(&a.clips, &b.clips, |node| (node.parent, node.space)))
        && (Arc::ptr_eq(&a.effects, &b.effects)
            || same(&a.effects, &b.effects, |node| (node.parent, node.space)))
}

/// Where the nodes of an old tree go in the trees that both frames share.
struct Places {
    of: Vec<u32>,
}

impl Places {
    fn of(&self, old: u32) -> u32 {
        self.of[old as usize]
    }

    /// `key` says what makes nodes the same. It gets the places found so far
    /// for a node of the old tree, and none for one of the new tree.
    fn find<T, K: Hash + Eq>(
        old: &[T],
        next: &[T],
        parent: impl Fn(&T) -> u32,
        key: impl Fn(&T, Option<&Self>) -> K,
    ) -> Self {
        let mut free: FxHashMap<K, VecDeque<u32>> = FxHashMap::default();
        for (index, node) in next.iter().enumerate().skip(1) {
            let same = free.entry(key(node, None)).or_default();
            same.push_back(index as u32);
        }
        let mut places = Self {
            of: Vec::with_capacity(old.len()),
        };
        let mut end = next.len() as u32;
        for (index, node) in old.iter().enumerate() {
            if index == 0 {
                places.of.push(0);
                continue;
            }
            // Parents come before their children.
            let after = places.of(parent(node));
            let place = free
                .get_mut(&key(node, Some(&places)))
                .and_then(|same| same.pop_front_if(|&mut place| place > after));
            places.of.push(place.unwrap_or_else(|| {
                end += 1;
                end - 1
            }));
        }
        places
    }

    /// Both trees with all nodes. Where only the other frame has a node, a tree
    /// has a copy of that one, which nothing in it uses.
    fn merge<T: Clone>(&self, old: &[T], next: &[T], renamed: impl Fn(&T) -> T) -> [Vec<T>; 2] {
        let (mut a, mut b) = (next.to_vec(), next.to_vec());
        for (node, &place) in old.iter().zip(&self.of) {
            let node = renamed(node);
            if let Some(slot) = a.get_mut(place as usize) {
                *slot = node;
            } else {
                a.push(node.clone());
                b.push(node);
            }
        }
        [a, b]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trees as (name, parent).
    fn find(old: &[(char, u32)], next: &[(char, u32)]) -> Vec<u32> {
        Places::find(old, next, |node| node.1, |node, _| node.0).of
    }

    #[test]
    fn nodes_keep_their_names_when_others_come_and_go() {
        let next = [('r', 0), ('n', 0), ('a', 0), ('b', 2)];
        assert_eq!(find(&[('r', 0), ('a', 0), ('b', 1)], &next), [0, 2, 3]);
        // One that left goes to the end, and what was in it too.
        let old = [('r', 0), ('x', 0), ('b', 1), ('a', 0)];
        assert_eq!(find(&old, &next), [0, 4, 5, 2]);
        let nodes = |tree: &[(char, u32)]| tree.iter().map(|node| node.0).collect::<String>();
        let places = Places {
            of: find(&old, &next),
        };
        let [a, b] = places.merge(&old, &next, |&node| node);
        assert_eq!([nodes(&a), nodes(&b)], ["rnabxb", "rnabxb"]);
    }

    #[test]
    fn a_node_never_comes_before_the_one_around_it() {
        let old = [('r', 0), ('a', 0), ('b', 1)];
        assert_eq!(find(&old, &[('r', 0), ('b', 0), ('a', 0)]), [0, 2, 3]);
    }
}
