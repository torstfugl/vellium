// SPDX-License-Identifier: MIT
//! The scale text is rasterized at. Glyph bitmaps are made for the size that
//! the transforms above the text show it at once those come to rest.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use vellium_types::{
    Size,
    fragment::{
        AnimatedValue, Fragment, FragmentContent, FragmentId, FragmentTree, PositionKind, Transform,
    },
    render::FontInstanceId,
};

/// How long a transform keeps its scale before its text is made for it.
const SETTLE: Duration = Duration::from_millis(100);

/// The largest font size, in device pixels, that a transform enlarges glyph
/// bitmaps to. Text beyond it is drawn from bitmaps of this size.
pub(crate) const MAX_SIZE: f32 = 512.0;

const MIN_SCALE: f32 = 1.0 / 16.0;

/// The linear part of a transform, column-major.
type Linear = [[f32; 3]; 3];

const IDENTITY: Linear = uniform(1.0);

const fn uniform(scale: f32) -> Linear {
    [[scale, 0.0, 0.0], [0.0, scale, 0.0], [0.0, 0.0, scale]]
}

fn multiply(a: Linear, b: Linear) -> Linear {
    b.map(|[x, y, z]| [0, 1, 2].map(|row| a[0][row] * x + a[1][row] * y + a[2][row] * z))
}

/// What is left of a transform for the boxes in a flat one.
fn flatten([[a, b, _], [c, d, _], _]: Linear) -> Linear {
    [[a, b, 0.0], [c, d, 0.0], [0.0, 0.0, 1.0]]
}

fn linear(transforms: &[Transform]) -> Linear {
    transforms.iter().fold(IDENTITY, |result, transform| {
        // Only translations depend on the size of the box.
        let [x, y, z, _] = transform.matrix(Size::default());
        multiply(result, [x, y, z].map(|[x, y, z, _]| [x, y, z]))
    })
}

/// How much a transform enlarges a bitmap. One for each axis would not fit a
/// rotation, so the larger wins, within what the other can be shrunk by
/// without skipping texels. Shearing alone enlarges nothing.
fn scale_of([[a, b, _], [c, d, _], _]: Linear) -> f32 {
    let [x, y] = [a.hypot(b), c.hypot(d)];
    let scale = if (a * c + b * d).abs() > x * y / 1024.0 {
        (a * d - b * c).abs().sqrt()
    } else {
        x.max(y).min(2.0 * x.min(y))
    };
    if !scale.is_finite() || scale <= 0.0 || (scale - 1.0).abs() < 1.0 / 1024.0 {
        return 1.0;
    }
    scale.max(MIN_SCALE)
}

/// The scale to keep for text whose transform is on the move: `current` while
/// it is close enough, and else the next power of two.
fn moving_scale(current: f32, ideal: f32) -> f32 {
    if (current * 0.45..=current * 1.1).contains(&ideal) {
        current
    } else {
        ideal.log2().ceil().exp2().max(MIN_SCALE)
    }
}

/// What a fragment's own style does to the scale of its text.
#[derive(Clone, Debug, PartialEq)]
enum Change {
    Transform(Linear),
    /// `will-change: transform`. Chromium keeps the scale it first drew such
    /// a box at, and at least its natural size.
    Held(Linear),
    /// An animation the compositor runs, by its keyframes. Chromium draws the
    /// text at the largest scale the animation reaches.
    Animated(Box<[Linear]>),
}

impl Change {
    fn of(fragment: &Fragment) -> Option<Self> {
        let properties = &fragment.style.properties;
        let keyframes: Box<[Linear]> = properties
            .animations
            .iter()
            .flat_map(|animation| &animation.keyframes)
            .filter_map(|frame| match &frame.value {
                AnimatedValue::Transform(transforms) => Some(linear(transforms)),
                _ => None,
            })
            .collect();
        if !keyframes.is_empty() {
            Some(Self::Animated(keyframes))
        } else if properties.will_change_transform {
            Some(Self::Held(linear(&properties.transform)))
        } else {
            // A box can also only pass the third dimension on.
            (!properties.transform.is_empty() || properties.preserve_3d)
                .then(|| Self::Transform(linear(&properties.transform)))
        }
    }
}

/// A fragment that changes the scale of the text below it.
#[derive(Debug)]
struct Space {
    change: Change,
    /// The space around it.
    parent: Option<FragmentId>,
    /// From the space to the pixels its text is drawn at.
    matrix: Linear,
    /// `transform-style: preserve-3d`.
    preserve_3d: bool,
    /// The scale its text would have at rest, and the one it has, which is 0
    /// until they are first worked out.
    ideal: f32,
    scale: f32,
    /// When `ideal` changed last, until it has been at rest for [`SETTLE`].
    changed: Option<Instant>,
    /// Whether it changed more than once in that time.
    moving: bool,
}

#[derive(Debug)]
pub(crate) struct TextScales {
    spaces: HashMap<FragmentId, Space>,
    /// The text fragments with a run at another scale than 1.
    scaled: HashSet<FragmentId>,
    max_size: f32,
    /// Whether a scale changed since [`Self::take_unswept`].
    unswept: bool,
}

impl Default for TextScales {
    fn default() -> Self {
        Self {
            spaces: HashMap::new(),
            scaled: HashSet::new(),
            max_size: MAX_SIZE,
            unswept: false,
        }
    }
}

/// What [`TextScales::update`] looks at.
pub(crate) struct Changed<'a> {
    pub made: &'a HashSet<FragmentId>,
    /// Fragments that have or had an animation on the compositor.
    pub animated: &'a [FragmentId],
    pub removed: &'a mut dyn Iterator<Item = FragmentId>,
}

impl TextScales {
    /// Whether a transform is still changing, so that its text waits for
    /// bitmaps of its own size.
    pub fn moving(&self) -> bool {
        self.spaces.values().any(|space| space.moving)
    }

    /// Whether bitmaps of former scales can be left, once every transform has
    /// come to rest.
    pub fn take_unswept(&mut self) -> bool {
        !self.moving() && std::mem::take(&mut self.unswept)
    }

    /// Whether a transform that was moving has come to rest by `now`.
    pub fn settles(&self, now: Instant) -> bool {
        self.spaces
            .values()
            .any(|space| space.moving && space.rests(now))
    }

    /// Whether nothing in the document transforms text.
    pub fn is_idle(&self) -> bool {
        self.spaces.is_empty()
    }

    /// The text fragments with a run at another scale than 1.
    pub fn scaled(&self) -> impl Iterator<Item = FragmentId> + '_ {
        self.scaled.iter().copied()
    }

    /// Brings the scales of the text runs up to date. `size` is the size of a
    /// font instance in device pixels. Returns the text whose scale changed.
    pub fn update(
        &mut self,
        tree: &mut FragmentTree,
        changed: Changed<'_>,
        size: &dyn Fn(FontInstanceId) -> f32,
        now: Instant,
    ) -> Vec<FragmentId> {
        let mut dropped = Vec::new();
        let mut stale = self.settles(now);
        for id in changed.removed {
            self.scaled.remove(&id);
            // What was below it can stay, in the space around it.
            stale |= self.spaces.remove(&id).is_some();
        }
        for id in changed.made.iter().chain(changed.animated) {
            let fragment = tree.nodes.get(id);
            let change = fragment.and_then(Change::of);
            let preserve_3d = fragment.is_some_and(|f| f.style.properties.preserve_3d);
            let known = self.spaces.get(id);
            let Some(change) = change else {
                if known.is_some() {
                    self.spaces.remove(id);
                    dropped.push(*id);
                    stale = true;
                }
                continue;
            };
            if known.is_some_and(|space| {
                space.change == change
                    && space.preserve_3d == preserve_3d
                    && space.parent == self.outer(tree, *id)
            }) {
                continue;
            }
            let space = self.spaces.entry(*id).or_insert_with(Space::new);
            space.change = change;
            space.preserve_3d = preserve_3d;
            stale = true;
        }
        if self.spaces.is_empty() && dropped.is_empty() {
            return Vec::new();
        }
        let mut pending = dropped;
        if stale {
            let mut done = HashSet::new();
            let ids: Vec<_> = self.spaces.keys().copied().collect();
            for id in ids {
                self.place(tree, id, now, &mut done, &mut pending);
            }
        }
        self.unswept |= !pending.is_empty();
        let mut texts: Vec<_> = pending
            .into_iter()
            .flat_map(|id| self.texts_in(tree, id))
            .collect();
        texts.extend(changed.made.iter().filter(|id| {
            tree.nodes
                .get(id)
                .is_some_and(|f| matches!(f.content, FragmentContent::Text(_)))
        }));
        self.assign(tree, &texts, size)
    }

    /// Lowers or raises the size bitmaps are enlarged to, and gives all
    /// scaled text its scale for it. Returns the text whose scale changed.
    pub fn limit(
        &mut self,
        tree: &mut FragmentTree,
        max_size: f32,
        size: &dyn Fn(FontInstanceId) -> f32,
    ) -> Vec<FragmentId> {
        if self.max_size == max_size {
            return Vec::new();
        }
        self.max_size = max_size;
        let texts: Vec<_> = self
            .spaces
            .keys()
            .flat_map(|&id| self.texts_in(tree, id))
            .collect();
        self.assign(tree, &texts, size)
    }

    /// The scale for a run in the space of `fragment` with glyphs of `size`
    /// device pixels.
    pub fn run_scale(scale: f32, size: f32, max_size: f32) -> f32 {
        scale.min((max_size / size).max(1.0))
    }

    fn assign(
        &mut self,
        tree: &mut FragmentTree,
        texts: &[FragmentId],
        size: &dyn Fn(FontInstanceId) -> f32,
    ) -> Vec<FragmentId> {
        let mut touched = Vec::new();
        for &id in texts {
            let space = self
                .around(tree, id)
                .map_or(1.0, |id| self.spaces[&id].scale);
            let FragmentContent::Text(runs) = &tree.nodes.get(&id).expect("a text").content else {
                continue;
            };
            let scale = |font| Self::run_scale(space, size(font), self.max_size);
            if runs.iter().any(|run| scale(run.font) != 1.0) {
                self.scaled.insert(id);
            } else {
                self.scaled.remove(&id);
            }
            if runs.iter().all(|run| run.scale == scale(run.font)) {
                continue;
            }
            let scales: Vec<_> = runs.iter().map(|run| scale(run.font)).collect();
            let fragment = tree.nodes.get_mut(&id).expect("a text");
            if let FragmentContent::Text(runs) = &mut fragment.content {
                for (run, scale) in runs.iter_mut().zip(scales) {
                    run.scale = scale;
                }
            }
            touched.push(id);
        }
        touched
    }

    /// Works out the scale of space `id` after those around it, and adds it to
    /// `pending` if that of its text changed.
    fn place(
        &mut self,
        tree: &FragmentTree,
        id: FragmentId,
        now: Instant,
        done: &mut HashSet<FragmentId>,
        pending: &mut Vec<FragmentId>,
    ) {
        if !done.insert(id) {
            return;
        }
        let parent = self.outer(tree, id);
        if let Some(parent) = parent {
            self.place(tree, parent, now, done, pending);
        }
        let outer = parent.map(|parent| &self.spaces[&parent]);
        let around = outer.map_or(IDENTITY, |space| {
            if space.preserve_3d {
                space.matrix
            } else {
                flatten(space.matrix)
            }
        });
        let outer = outer
            .filter(|space| space.moving)
            .map(|space| space.changed);
        let space = self.spaces.get_mut(&id).expect("a known space");
        let known = space.scale != 0.0;
        space.parent = parent;
        let ideal = match &space.change {
            Change::Transform(own) => scale_of(multiply(around, *own)),
            Change::Held(_) if known => space.ideal.max(1.0),
            Change::Held(own) => scale_of(multiply(around, *own)).max(1.0),
            Change::Animated(frames) => frames
                .iter()
                .map(|frame| scale_of(multiply(around, *frame)))
                .fold(MIN_SCALE, f32::max),
        };
        space.matrix = match &space.change {
            Change::Transform(own) => multiply(around, *own),
            _ => uniform(ideal),
        };
        if !known {
            // Boxes that a moving canvas mounts move with it.
            space.moving = outer.is_some();
            space.changed = outer.flatten();
        } else if ideal != space.ideal {
            // Layout can run more than once for a frame.
            space.moving = match space.changed {
                Some(at) if at == now => space.moving,
                Some(at) => now.saturating_duration_since(at) < SETTLE,
                None => false,
            };
            space.changed = Some(now);
        } else if space.rests(now) {
            space.moving = false;
            space.changed = None;
        }
        space.ideal = ideal;
        let scale = if space.moving {
            moving_scale(if known { space.scale } else { 1.0 }, ideal)
        } else {
            ideal
        };
        if scale != space.scale {
            space.scale = scale;
            pending.push(id);
        }
    }

    /// The space that a fragment's own box is in.
    fn outer(&self, tree: &FragmentTree, id: FragmentId) -> Option<FragmentId> {
        let fragment = tree.nodes.get(&id)?;
        if fragment.style.stacking.top_layer_order.is_some() {
            return None;
        }
        // Paint gives out-of-flow boxes the transform of their containing block.
        let from = match fragment.style.stacking.position {
            PositionKind::Absolute | PositionKind::Fixed => fragment.containing_block,
            _ => fragment.parent,
        }?;
        self.around(tree, from)
    }

    /// The space that the content of a fragment is in.
    fn around(&self, tree: &FragmentTree, id: FragmentId) -> Option<FragmentId> {
        if self.spaces.contains_key(&id) {
            return Some(id);
        }
        self.outer(tree, id)
    }

    /// The text below a fragment, without that in the spaces inside it.
    fn texts_in(&self, tree: &FragmentTree, id: FragmentId) -> Vec<FragmentId> {
        let mut texts = Vec::new();
        let mut pending = vec![id];
        while let Some(next) = pending.pop() {
            let Some(fragment) = tree.nodes.get(&next) else {
                continue;
            };
            if next != id && self.spaces.contains_key(&next) {
                continue;
            }
            if matches!(fragment.content, FragmentContent::Text(_)) {
                texts.push(next);
            }
            pending.extend(&fragment.children);
        }
        texts
    }
}

impl Space {
    fn new() -> Self {
        Self {
            change: Change::Transform(IDENTITY),
            parent: None,
            matrix: IDENTITY,
            preserve_3d: false,
            ideal: 0.0,
            scale: 0.0,
            changed: None,
            moving: false,
        }
    }

    fn rests(&self, now: Instant) -> bool {
        self.changed
            .is_some_and(|at| now.saturating_duration_since(at) >= SETTLE)
    }
}
