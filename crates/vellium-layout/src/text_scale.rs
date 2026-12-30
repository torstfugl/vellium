// SPDX-License-Identifier: MIT
//! The scale text is rasterized at. Glyph bitmaps are made for the size that
//! the transforms above the text show it at, in every frame. Text far from the
//! screen keeps the bitmaps of its own size. SVG images take the same scale.

use rustc_hash::{FxHashMap, FxHashSet};
use vellium_types::{
    Point, Rect, Size,
    fragment::{
        AnimatedValue, DisplayKind, Fragment, FragmentContent, FragmentId, FragmentTree,
        PositionKind, PropertyValues, Transform,
    },
    pages::IdSet,
    render::FontInstanceId,
};

use crate::query::{Geometry, around};

mod near;
pub(crate) use near::NearChanges;
use near::{Found, Units};

/// The largest font sizes, in device pixels, that a transform enlarges glyph
/// bitmaps to, from the best down to those that take the least memory. Text
/// beyond it is drawn from bitmaps of this size.
pub(crate) const MAX_SIZES: [Option<f32>; 7] = [
    Some(512.0),
    Some(256.0),
    Some(128.0),
    Some(64.0),
    Some(32.0),
    Some(0.0),
    None,
];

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

/// Whether nothing of the third dimension is left around a fragment. That only
/// a perspective sees it does not count here.
fn flattens(tree: &FragmentTree, fragment: &Fragment) -> bool {
    !around(tree, fragment).is_some_and(PropertyValues::keeps_depth)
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

/// The scale for a run with glyphs of `size` device pixels in a space of
/// `scale`. Without a limit that fits, text keeps the bitmaps of its own size.
pub(crate) fn run_scale(scale: f32, size: f32, max_size: Option<f32>) -> f32 {
    max_size.map_or(1.0, |max| scale.min((max / size).max(1.0)))
}

/// A text near the screen, with where its space starts in the document and the
/// scale it shows at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Near {
    pub id: FragmentId,
    pub origin: Point,
    pub scale: f32,
}

/// From a space to the screen, if neither turns or tilts it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    scale: [f32; 2],
    offset: Point,
}

impl View {
    const SCREEN: Self = Self {
        scale: [1.0; 2],
        offset: Point { x: 0.0, y: 0.0 },
    };

    fn point(self, Point { x, y }: Point) -> Point {
        self.offset.offset(Point {
            x: x * self.scale[0],
            y: y * self.scale[1],
        })
    }

    fn moved(self, by: Point) -> Self {
        Self {
            offset: self.point(by),
            ..self
        }
    }

    fn then(self, transform: &Transform, reference: Size) -> Option<Self> {
        let [[x, a, b, c], [d, y, e, f], [g, h, _, i], [tx, ty, _, w]] =
            transform.matrix(reference);
        ([a, b, c, d, e, f, g, h, i] == [0.0; 9] && w == 1.0).then(|| Self {
            scale: [self.scale[0] * x, self.scale[1] * y],
            ..self.moved(Point { x: tx, y: ty })
        })
    }

    fn shows(self, rect: Rect, on: Rect) -> bool {
        let (a, b) = (
            self.point(rect.origin),
            self.point(Point {
                x: rect.max_x(),
                y: rect.max_y(),
            }),
        );
        a.x.min(b.x) <= on.max_x()
            && a.x.max(b.x) >= on.origin.x
            && a.y.min(b.y) <= on.max_y()
            && a.y.max(b.y) >= on.origin.y
    }
}

fn negative(Point { x, y }: Point) -> Point {
    Point { x: -x, y: -y }
}

/// Gives a text the scale of its space, and notes it if that is another one.
/// Tells whether any of its runs is scaled.
fn set_scale(
    tree: &mut FragmentTree,
    id: FragmentId,
    space: f32,
    max_size: Option<f32>,
    size: &dyn Fn(FontInstanceId) -> f32,
    touched: &mut Vec<FragmentId>,
) -> bool {
    let scale = |font| run_scale(space, size(font), max_size);
    let Some(FragmentContent::Text(runs)) = tree.nodes.get(&id).map(|f| &f.content) else {
        return false;
    };
    let scaled = runs.iter().any(|run| scale(run.font) != 1.0);
    if runs.iter().any(|run| run.scale != scale(run.font)) {
        let fragment = tree.nodes.get_mut(&id).expect("a text");
        if let FragmentContent::Text(runs) = &mut fragment.content {
            for run in runs {
                run.scale = scale(run.font);
            }
        }
        touched.push(id);
    }
    scaled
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
        let display = fragment.style.stacking.display;
        if display == DisplayKind::Inline && !fragment.kind.is_replaced() {
            return None;
        }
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
            (!properties.transform.is_empty() || properties.keeps_depth())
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
    /// The boxes around it pass no depth on to it.
    flattens: bool,
    /// The scale of its text, which is 0 until it is first worked out.
    scale: f32,
    /// The scale instead of that one, by a perspective that shows the space.
    projected: Option<f32>,
}

#[derive(Debug, Default)]
pub(crate) struct TextScales {
    spaces: FxHashMap<FragmentId, Space>,
    /// The boxes with a perspective.
    perspectives: FxHashSet<FragmentId>,
    /// The text fragments with a run at another scale than 1.
    scaled: FxHashSet<FragmentId>,
    near: Vec<Near>,
    /// The scale of the space of each box near the screen that draws an image,
    /// where that is not 1.
    images: FxHashMap<FragmentId, f32>,
    units: Units,
}

/// What [`TextScales::update`] looks at.
pub(crate) struct Changed<'a> {
    /// The new fragments but for lines and text.
    pub made: &'a IdSet,
    /// Fragments that have or had an animation on the compositor.
    pub animated: &'a [FragmentId],
    pub removed: &'a mut dyn Iterator<Item = FragmentId>,
}

impl TextScales {
    /// Brings the scales of the spaces up to date.
    pub fn update(&mut self, tree: &FragmentTree, changed: Changed<'_>) {
        let mut stale = false;
        for id in changed.removed {
            // What was below it can stay, in the space around it.
            stale |= self.spaces.remove(&id).is_some();
            self.perspectives.remove(&id);
        }
        let mut other_spaces = stale;
        let made = changed.made.iter().map(FragmentId);
        for id in &made
            .chain(changed.animated.iter().copied())
            .collect::<Vec<_>>()
        {
            let fragment = tree.nodes.get(id);
            let change = fragment.and_then(Change::of);
            if fragment.is_some_and(|f| f.style.properties.perspective.is_some()) {
                self.perspectives.insert(*id);
            } else {
                self.perspectives.remove(id);
            }
            let (Some(fragment), Some(change)) = (fragment, change) else {
                other_spaces |= self.spaces.remove(id).is_some();
                continue;
            };
            let flattens = flattens(tree, fragment);
            let known = self.spaces.get(id);
            if known.is_some_and(|space| {
                space.change == change
                    && space.flattens == flattens
                    && space.parent == self.outer(tree, *id).0
            }) {
                continue;
            }
            other_spaces |= known.is_none();
            let space = self.spaces.entry(*id).or_insert_with(Space::new);
            space.change = change;
            stale = true;
        }
        if other_spaces {
            self.units.clear();
        }
        if stale || other_spaces {
            let mut done = FxHashSet::default();
            let ids: Vec<_> = self.spaces.keys().copied().collect();
            for id in ids {
                self.place(tree, id, &mut done);
            }
        }
    }

    /// Works out the scales by perspective, which depend on where boxes are.
    /// Chromium draws such a layer at a whole scale of device pixels, and at
    /// least at its natural size.
    pub fn project(&mut self, geometry: &Geometry<'_>, dpr: f32) {
        for (id, space) in &mut self.spaces {
            space.projected = None;
            if !self.perspectives.is_empty()
                && matches!(space.change, Change::Transform(_))
                && let Some(scale) = geometry.perspective_scale(&geometry.tree.nodes[id])
            {
                space.projected = Some(((scale * dpr).round() / dpr).max(1.0));
            }
        }
    }

    /// Finds the text and the images that are on the screen or less than a
    /// screen away, below a transform that scales them. Tells which text is new
    /// or has another place or scale than the last time.
    pub fn find_near(&mut self, tree: &FragmentTree) -> NearChanges {
        if self.spaces.is_empty() {
            self.units.clear();
            self.units.skip_changes(tree);
            self.images.clear();
            return NearChanges::between(&std::mem::take(&mut self.near), &[]);
        }
        let screen = tree.nodes[&tree.root].border_box;
        let Size { width, height } = screen.size;
        let reach = Rect::new(
            screen.origin.x - width,
            screen.origin.y - height,
            3.0 * width,
            3.0 * height,
        );
        let is_space = |id| self.spaces.contains_key(&id);
        self.units.follow(tree, is_space);
        let mut views = FxHashMap::with_capacity_and_hasher(self.spaces.len(), Default::default());
        let mut near = Vec::with_capacity(self.near.len());
        self.images.clear();
        for (&id, space) in &self.spaces {
            let scale = space.projected.unwrap_or(space.scale);
            if scale != 1.0 {
                let (view, origin) = self.view(tree, id, &mut views);
                self.units.find(
                    tree,
                    (id, view, origin),
                    reach,
                    is_space,
                    |found| match found {
                        Found::Text(id, origin) => near.push(Near { id, origin, scale }),
                        Found::Image(id) => {
                            self.images.insert(id, scale);
                        }
                    },
                );
            }
        }
        let changes = NearChanges::between(&self.near, &near);
        self.near = near;
        changes
    }

    /// Makes the next [`Self::find_near`] walk through all of the text.
    pub fn forget_units(&mut self) {
        self.units.clear();
    }

    /// What [`Self::find_near`] found.
    pub fn near(&self) -> &[Near] {
        &self.near
    }

    /// The scales of the boxes with images that [`Self::find_near`] found.
    pub fn images(&self) -> &FxHashMap<FragmentId, f32> {
        &self.images
    }

    /// Gives the text near the screen its scales, within a size that fits, and
    /// all other text its own size. `size` is the size of a font instance in
    /// device pixels. Returns the text whose scale changed.
    pub fn assign(
        &mut self,
        tree: &mut FragmentTree,
        max_size: Option<f32>,
        size: &dyn Fn(FontInstanceId) -> f32,
    ) -> Vec<FragmentId> {
        let mut touched = Vec::new();
        let mut scaled = FxHashSet::default();
        for &Near { id, scale, .. } in &self.near {
            if set_scale(tree, id, scale, max_size, size, &mut touched) {
                scaled.insert(id);
            }
            self.scaled.remove(&id);
        }
        for &id in &self.scaled {
            set_scale(tree, id, 1.0, max_size, size, &mut touched);
        }
        self.scaled = scaled;
        self.units.skip_changes(tree);
        touched
    }

    /// [`Self::assign`] at the best size after the last did that too, given the
    /// texts that changed since.
    pub fn assign_changed(
        &mut self,
        tree: &mut FragmentTree,
        changes: &NearChanges,
        size: &dyn Fn(FontInstanceId) -> f32,
    ) -> Vec<FragmentId> {
        let best = MAX_SIZES[0];
        let mut touched = Vec::new();
        for &id in &changes.gone {
            if self.scaled.remove(&id) {
                set_scale(tree, id, 1.0, best, size, &mut touched);
            }
        }
        for &Near { id, scale, .. } in &changes.added {
            if set_scale(tree, id, scale, best, size, &mut touched) {
                self.scaled.insert(id);
            } else {
                self.scaled.remove(&id);
            }
        }
        self.units.skip_changes(tree);
        touched
    }

    /// Works out the scale of space `id` after those around it.
    fn place(&mut self, tree: &FragmentTree, id: FragmentId, done: &mut FxHashSet<FragmentId>) {
        if !done.insert(id) {
            return;
        }
        let (parent, _) = self.outer(tree, id);
        if let Some(parent) = parent {
            self.place(tree, parent, done);
        }
        let outer = parent.map(|parent| &self.spaces[&parent]);
        let flattens = flattens(tree, &tree.nodes[&id]);
        let around = outer.map_or(IDENTITY, |space| {
            if flattens {
                flatten(space.matrix)
            } else {
                space.matrix
            }
        });
        let space = self.spaces.get_mut(&id).expect("a known space");
        space.parent = parent;
        space.flattens = flattens;
        space.scale = match &space.change {
            Change::Transform(own) => scale_of(multiply(around, *own)),
            Change::Held(_) if space.scale != 0.0 => space.scale.max(1.0),
            Change::Held(own) => scale_of(multiply(around, *own)).max(1.0),
            Change::Animated(frames) => frames
                .iter()
                .map(|frame| scale_of(multiply(around, *frame)))
                .fold(MIN_SCALE, f32::max),
        };
        space.matrix = match &space.change {
            Change::Transform(own) => multiply(around, *own),
            _ => uniform(space.scale),
        };
    }

    /// The space that a fragment's own box is in, and how far what scrolls
    /// between them has scrolled, unless something moves the box in a way that
    /// takes more to find out.
    fn outer(
        &self,
        tree: &FragmentTree,
        mut id: FragmentId,
    ) -> (Option<FragmentId>, Option<Point>) {
        let mut scrolled = Some(Point::default());
        while let Some(fragment) = tree.nodes.get(&id) {
            let stacking = &fragment.style.stacking;
            if stacking.top_layer_order.is_some() {
                return (None, None);
            }
            // Paint gives out-of-flow boxes the transform of their containing block.
            let from = match stacking.position {
                PositionKind::Absolute | PositionKind::Fixed => fragment.containing_block,
                _ => fragment.parent,
            };
            let Some(around) = from.and_then(|id| tree.nodes.get(&id)) else {
                break;
            };
            if fragment.sticky.is_some() || around.style.properties.perspective.is_some() {
                scrolled = None;
            }
            let stays = stacking.position == PositionKind::Fixed && around.id == tree.root;
            if let Some(scroll) = around.scroll.as_ref().filter(|_| !stays) {
                scrolled = scrolled.map(|by| by.offset(scroll.offset));
            }
            if self.spaces.contains_key(&around.id) {
                return (Some(around.id), scrolled);
            }
            id = around.id;
        }
        (None, scrolled)
    }

    /// Where the space of `id` shows, `None` if it can be anywhere, and where
    /// the box starts in the document.
    fn view(
        &self,
        tree: &FragmentTree,
        id: FragmentId,
        known: &mut FxHashMap<FragmentId, (Option<View>, Point)>,
    ) -> (Option<View>, Point) {
        if let Some(view) = known.get(&id) {
            return *view;
        }
        let (outer, scrolled) = self.outer(tree, id);
        let fragment = &tree.nodes[&id];
        let (around, start) = match outer {
            Some(outer) => {
                let (view, start) = self.view(tree, outer, known);
                (view, (fragment.parent == Some(outer)).then_some(start))
            }
            None => (Some(View::SCREEN), None),
        };
        let start = start.unwrap_or_else(|| tree.origin(id));
        let place = || {
            let properties = &fragment.style.properties;
            if matches!(self.spaces[&id].change, Change::Animated(_)) {
                return None;
            }
            let reference = crate::query::transform_reference_box(fragment);
            let origin = crate::query::reference_point(reference, properties.transform_origin);
            let origin = start.offset(origin);
            let around = around?.moved(negative(scrolled?)).moved(origin);
            properties
                .transform
                .iter()
                .try_fold(around, |view, transform| {
                    view.then(transform, reference.size)
                })
                .map(|view| view.moved(negative(origin)))
        };
        let view = (place(), start);
        known.insert(id, view);
        view
    }
}

impl Space {
    fn new() -> Self {
        Self {
            change: Change::Transform(IDENTITY),
            parent: None,
            matrix: IDENTITY,
            flattens: true,
            scale: 0.0,
            projected: None,
        }
    }
}
