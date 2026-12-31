// SPDX-License-Identifier: MIT

use std::sync::Arc;

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;
use vellium_types::{DocumentId, DocumentNode, NodeId, Point, Rect, Size};

use crate::{AnimationTarget, RoundedRect, animation::affects_transform, input::*};

/// Column-major, multiplying column vectors.
pub type Matrix = [[f32; 4]; 4];

pub(crate) const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

pub(crate) fn multiply(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|col| {
        std::array::from_fn(|row| (0..4).map(|axis| a[axis][row] * b[col][axis]).sum())
    })
}

/// Whether a transform moves anything along the z axis or by it.
pub(crate) fn has_depth([x, y, z, w]: &Matrix) -> bool {
    *z != IDENTITY[2] || x[2] != 0.0 || y[2] != 0.0 || w[2] != 0.0
}

/// What is left of a transform for the boxes that it holds flat.
pub(crate) fn flatten(matrix: Matrix) -> Matrix {
    let mut flat = matrix.map(|[x, y, _, w]| [x, y, 0.0, w]);
    flat[2] = [0.0, 0.0, 1.0, 0.0];
    flat
}

pub(crate) fn translation(x: f32, y: f32, z: f32) -> Matrix {
    let mut matrix = IDENTITY;
    matrix[3] = [x, y, z, 1.0];
    matrix
}

pub(crate) fn with_origin(matrix: Matrix, [x, y, z]: [f32; 3]) -> Matrix {
    if matrix == IDENTITY {
        return IDENTITY;
    }
    multiply(
        multiply(translation(x, y, z), matrix),
        translation(-x, -y, -z),
    )
}

/// Whether a space is only moved, by whole device pixels, so that the edges of
/// its boxes snap to them. At a fractional scale an offset far down a page
/// can't be a whole number of pixels exactly, and a box that is as far down
/// the page can end up near the top with the same error.
pub fn pixel_aligned(world: Matrix, scale: f32) -> bool {
    let whole = |at: f32| {
        let pixels = at * scale;
        (pixels - pixels.round()).abs() <= 1.0 / 256.0
    };
    world[0] == [1.0, 0.0, 0.0, 0.0]
        && world[1] == [0.0, 1.0, 0.0, 0.0]
        && world[3][3] == 1.0
        && whole(world[3][0])
        && whole(world[3][1])
}

macro_rules! property_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub struct $name(pub u32);

        impl $name {
            fn next(len: usize) -> Self {
                Self(u32::try_from(len).expect("property tree cannot exceed u32 indices"))
            }
        }
    };
}

property_id!(TransformId);
property_id!(ClipId);
property_id!(EffectId);
property_id!(ScrollId);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PropertyRefs {
    pub transform: TransformId,
    pub clip: ClipId,
    pub effect: EffectId,
    pub scroll: ScrollId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClipShape {
    Rect(Rect),
    RoundedRect(RoundedRect),
    Path(Arc<kurbo::BezPath>, FillRule),
    /// Overflow clips only the named axes in the clip's space.
    AxisAligned {
        rect: Rect,
        axes: [bool; 2],
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow(crate::Shadow),
    TextShadow(crate::Shadow),
}

impl From<vellium_types::fragment::Filter> for Filter {
    fn from(value: vellium_types::fragment::Filter) -> Self {
        crate::shared::filter(value)
    }
}

/// Whether what a transform holds shows from behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backface {
    /// As what is around it.
    Inherited,
    Visible,
    Hidden,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransformNode {
    pub fragment: Option<FragmentId>,
    pub parent: TransformId,
    pub owner: NodeId,
    pub local: Matrix,
    /// Offset introduced at this node. Descendants inherit it in their matrix.
    pub scroll: ScrollId,
    pub sticky: Option<StickyNode>,
    pub preserve_3d: bool,
    /// The parent passes no depth on to this node.
    pub flattens: bool,
    pub backface: Backface,
}

/// The box right around a fragment, for the depth of the fragment in it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Around {
    owner: NodeId,
    flat: bool,
    pub will_move: bool,
}

impl Around {
    pub const NOTHING: Self = Self {
        owner: NodeId::NONE,
        flat: true,
        will_move: false,
    };

    /// The box around what is right in `fragment`. Lines, groups and anonymous
    /// boxes are none themselves, and pass on the one around them.
    pub fn inside(self, fragment: &Fragment) -> Self {
        let passes = match fragment.kind {
            FragmentKind::Line | FragmentKind::Text | FragmentKind::Group => true,
            FragmentKind::Box => fragment.owner == self.owner,
            _ => false,
        };
        if passes {
            return self;
        }
        Self {
            owner: fragment.owner,
            will_move: self.will_move || fragment.style.will_move,
            flat: !fragment.style.preserve_3d && fragment.style.perspective.is_none(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyNode {
    pub scroll: ScrollId,
    pub normal_rect: Rect,
    pub containing_rect: Rect,
    pub insets: [Option<f32>; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipNode {
    pub parent: ClipId,
    pub space: TransformId,
    pub shape: Option<ClipShape>,
    /// Whether what overflows a box is cut off, which leaves hits on every pixel
    /// that the box touches. A clip path takes only the points inside of it.
    pub overflow: bool,
}

/// How many groups can be in each other.
const MOST_NESTED: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct EffectNode {
    pub parent: EffectId,
    pub bounds: RoundedRect,
    pub space: TransformId,
    pub clip: ClipId,
    pub opacity: f32,
    pub filters: Box<[Filter]>,
    pub backdrop: Box<[Filter]>,
    pub blend: BlendMode,
    pub isolated: bool,
    pub compose: Compose,
}

/// What a group does to the one around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Compose {
    /// It goes over what is there.
    #[default]
    Over,
    /// Once the group around it is drawn and filtered, that keeps only as much
    /// of each pixel as this one covers.
    Masks,
    /// Goes with what is below in a mask, inside of its own clip.
    Layer(MaskCompose),
}

impl EffectNode {
    /// Whether the group only has opacity and a clip, so that each of its
    /// pixels changes no other than the one it is drawn on.
    pub fn is_plain(&self) -> bool {
        self.filters.is_empty() && self.backdrop.is_empty() && self.blend == BlendMode::Normal
    }

    /// Whether two groups treat what is in them the same. The bounds only
    /// matter to a backdrop filter, and grow with a page that is still loading.
    pub(crate) fn draws_like(&self, other: &Self) -> bool {
        self == other
            || self.backdrop.is_empty()
                && *self
                    == Self {
                        bounds: self.bounds,
                        ..other.clone()
                    }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollNode {
    pub parent: ScrollId,
    pub owner: DocumentNode,
    pub space: TransformId,
    pub scrollport: Rect,
    pub overflow: Rect,
    pub initial_offset: Point,
    pub generation: u64,
    /// See `vellium_types::fragment::ScrollFrame::moved`.
    pub moved: Point,
    pub axes: [bool; 2],
    pub wheel_axes: [bool; 2],
    pub overlay_scrollbars: bool,
    pub scrollbar_interaction: [crate::ScrollbarInteraction; 3],
    pub overscroll: [OverscrollBehavior; 2],
    /// The offsets whose view the display list covers, when paint left out
    /// groups below this node. `None` when it covers every offset.
    pub covers: Option<Rect>,
    /// Set while the content stays near where the document last drew it, see
    /// [`ScrollAhead::waits`].
    pub waits: Option<Wait>,
}

/// A view that waits for its document during a drag of the scrollbar's thumb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wait {
    /// The offset the document drew its content for.
    pub drawn: Point,
    /// The offset the user has scrolled to, where the thumb is.
    pub target: Point,
}

/// Where the compositor has scrolled a node ahead of the document, as of
/// `generation`: its offset now, where a running glide ends, and the
/// document's own scrolling it has applied, see [`ScrollNode::moved`], once
/// it has seen the node. `step` is how far it moved the node in its last
/// frame, and zero once the node stops. With `waits`, the view goes no further
/// than [`ScrollNode::near`] the offset the document draws for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAhead {
    pub generation: u64,
    pub now: Point,
    pub to: Point,
    pub moved: Option<Point>,
    pub step: Point,
    pub waits: bool,
}

/// Frames a build takes to be shown after the compositor's offsets it
/// starts from.
const LATENCY: f32 = 2.0;

/// Scrollports of offsets a build covers at most, which bounds paint
/// whatever the speed.
const MAX_REACH: f32 = 6.0;

/// The offsets a build covers on one axis, from `low` to `high` where the
/// view goes and `step` pixels a frame in a scrollport of `port`. A view at
/// rest gets a scrollport each way. A moving one gets half a scrollport
/// behind and the way to where it will be when the build is shown, plus a
/// scrollport, as far as [`MAX_REACH`] allows. Either way the view itself
/// is covered.
fn overscan(low: f32, high: f32, step: f32, port: f32) -> (f32, f32) {
    if step == 0.0 {
        return (low - port, high + port);
    }
    let ahead = LATENCY * step.abs() + port;
    if step > 0.0 {
        let from = low - port / 2.0;
        (from, (high + ahead).min(from + MAX_REACH * port))
    } else {
        let to = high + port / 2.0;
        ((low - ahead).max(to - MAX_REACH * port), to)
    }
}

/// Scrollports of a glide a build covers. Paint stays independent of the
/// document's size even when a glide crosses all of it.
const MAX_TRAVEL: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxis {
    Horizontal,
    Vertical,
}

impl ScrollNode {
    /// `offset` within the limits, on the axes that scroll.
    pub fn clamp(&self, offset: Point) -> Point {
        let [[min_x, max_x], [min_y, max_y]] = self.offset_limits();
        Point {
            x: if self.axes[0] {
                offset.x.clamp(min_x, max_x)
            } else {
                0.0
            },
            y: if self.axes[1] {
                offset.y.clamp(min_y, max_y)
            } else {
                0.0
            },
        }
    }

    /// The offsets the compositor shows next, from `ahead` or else the
    /// document's offset. The document's own scrolling since the compositor
    /// last looked shifts them as the compositor will. A glide too long to
    /// cover counts from where it is now.
    pub fn travel(&self, ahead: Option<&ScrollAhead>) -> [Point; 2] {
        let Some(ahead) = ahead.filter(|ahead| ahead.generation >= self.generation) else {
            return [self.initial_offset; 2];
        };
        let applied = ahead.moved.unwrap_or(self.moved);
        let shift = |at: Point| {
            self.clamp(Point {
                x: at.x + self.moved.x - applied.x,
                y: at.y + self.moved.y - applied.y,
            })
        };
        let [now, to] = [shift(ahead.now), shift(ahead.to)];
        if ahead.waits {
            return [self.near(self.initial_offset, now); 2];
        }
        let port = self.scrollport.size;
        if (to.x - now.x).abs() > MAX_TRAVEL * port.width
            || (to.y - now.y).abs() > MAX_TRAVEL * port.height
        {
            return [now; 2];
        }
        [now, to]
    }

    /// The offset closest to `target` within half a scrollport of `drawn`,
    /// which a build for `drawn` covers with room to scroll on.
    pub fn near(&self, drawn: Point, target: Point) -> Point {
        let within = |at: f32, target: f32, port: f32| {
            let room = (port / 2.0).floor();
            target.clamp(at - room, at + room)
        };
        let port = self.scrollport.size;
        self.clamp(Point {
            x: within(drawn.x, target.x, port.width),
            y: within(drawn.y, target.y, port.height),
        })
    }

    /// The offset the scrollbars show, which is ahead of the content while the
    /// node [waits](Self::waits).
    pub fn bar_offset(&self) -> Point {
        self.waits.map_or(self.initial_offset, |wait| wait.target)
    }

    /// How far the compositor moved the node in its last frame, as of an
    /// `ahead` no older than the document's offset.
    fn step(&self, ahead: Option<&ScrollAhead>) -> Point {
        ahead
            .filter(|ahead| ahead.generation >= self.generation && !ahead.waits)
            .map_or(Point::default(), |ahead| ahead.step)
    }

    /// Whether the display list covers the view at `offset`.
    pub fn covers_view(&self, offset: Point) -> bool {
        self.covers.is_none_or(|covers| contains(covers, offset))
    }

    /// What a display list covering the offsets `covers` holds, in the space
    /// of the content: the scrollport at each of them.
    pub fn reach(&self, covers: Rect) -> Rect {
        Rect {
            origin: self.scrollport.origin.offset(covers.origin),
            size: Size {
                width: covers.size.width + self.scrollport.size.width,
                height: covers.size.height + self.scrollport.size.height,
            },
        }
    }

    /// Whether the node shows all of its content, so that no offset of its
    /// moves what is inside.
    fn fixed(&self) -> bool {
        self.offset_limits().iter().all(|[min, max]| min >= max)
    }

    /// The offsets whose view a build covers, across the [`Self::travel`]
    /// of `ahead` and past it by [`overscan`].
    pub fn coverage(&self, ahead: Option<&ScrollAhead>) -> Rect {
        let [now, to] = self.travel(ahead);
        let step = self.step(ahead);
        let port = self.scrollport.size;
        let (left, right) = overscan(now.x.min(to.x), now.x.max(to.x), step.x, port.width);
        let (top, bottom) = overscan(now.y.min(to.y), now.y.max(to.y), step.y, port.height);
        Rect::new(left, top, right - left, bottom - top)
    }

    pub fn offset_limits(&self) -> [[f32; 2]; 2] {
        use vellium_types::scroll::reach;
        [
            [
                reach(self.overflow.origin.x, self.scrollport.origin.x).min(0.0),
                reach(self.overflow.max_x(), self.scrollport.max_x()).max(0.0),
            ],
            [
                reach(self.overflow.origin.y, self.scrollport.origin.y).min(0.0),
                reach(self.overflow.max_y(), self.scrollport.max_y()).max(0.0),
            ],
        ]
    }
}

#[derive(Clone, Debug)]
pub struct PropertyTrees {
    pub transforms: Arc<[TransformNode]>,
    pub clips: Arc<[ClipNode]>,
    pub effects: Arc<[EffectNode]>,
    pub scrolls: Box<[ScrollNode]>,
    pub animations: Arc<[AnimationTarget]>,
}

/// Equal if they are the same allocation, which spares a walk over the nodes
/// of a frame that reused the previous one.
fn same_nodes<T: PartialEq>(a: &Arc<[T]>, b: &Arc<[T]>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

impl PartialEq for PropertyTrees {
    fn eq(&self, other: &Self) -> bool {
        self.same_structure(other)
            && same_nodes(&self.animations, &other.animations)
            && self.scrolls == other.scrolls
    }
}

impl PropertyTrees {
    /// Whether the transforms, clips and effects are equal.
    pub fn same_structure(&self, other: &Self) -> bool {
        same_nodes(&self.transforms, &other.transforms)
            && same_nodes(&self.clips, &other.clips)
            && same_nodes(&self.effects, &other.effects)
    }

    /// Moves each scroll node to the offset of the scroll frame `frame_of`
    /// finds for the fragment that introduced it, which is what a build from
    /// those frames gives. Returns false if a frame is missing or differs in
    /// more than its offset, and then the scroll nodes are unspecified and the
    /// caller builds again. See [`Self::covers_travel`] for whether the display
    /// list still covers the new offsets.
    pub fn sync_scrolls(
        &mut self,
        frame_of: impl Fn(DocumentId, FragmentId) -> Option<vellium_types::fragment::ScrollFrame>,
    ) -> bool {
        let mut synced = 1;
        for transform in self.transforms.iter().filter(|t| t.scroll != ScrollId(0)) {
            let (Some(fragment), Some(node)) = (
                transform.fragment,
                self.scrolls.get_mut(transform.scroll.0 as usize),
            ) else {
                return false;
            };
            let Some(frame) = frame_of(node.owner.document, fragment) else {
                return false;
            };
            if node.owner.node != frame.owner
                || node.scrollport != frame.scrollport
                || node.overflow != frame.content
                || node.axes != [frame.scroll_x, frame.scroll_y]
            {
                return false;
            }
            node.initial_offset = frame.offset;
            node.generation = frame.generation;
            node.moved = frame.moved;
            synced += 1;
        }
        synced == self.scrolls.len()
    }

    /// Whether the display list still covers where the compositor shows each
    /// scroll node next, and a frame later at the speed it moves, half a
    /// scrollport short of the edge so that it can scroll on from there
    /// before a new build arrives.
    pub fn covers_travel(&self, ahead: &BTreeMap<DocumentNode, ScrollAhead>) -> bool {
        self.scrolls.iter().all(|node| {
            node.covers.is_none_or(|covers| {
                let inside = grown(
                    covers,
                    -node.scrollport.size.width / 2.0,
                    -node.scrollport.size.height / 2.0,
                );
                let ahead = ahead.get(&node.owner);
                let [now, to] = node.travel(ahead);
                let step = node.step(ahead);
                let next = node.clamp(Point {
                    x: now.x + step.x,
                    y: now.y + step.y,
                });
                [now, to, next].iter().all(|&at| contains(inside, at))
            })
        })
    }
}

fn grown(rect: Rect, x: f32, y: f32) -> Rect {
    Rect::new(
        rect.origin.x - x,
        rect.origin.y - y,
        rect.size.width + 2.0 * x,
        rect.size.height + 2.0 * y,
    )
}

fn contains(rect: Rect, at: Point) -> bool {
    rect.origin.x <= at.x && at.x <= rect.max_x() && rect.origin.y <= at.y && at.y <= rect.max_y()
}

fn misses(ink: Rect, area: Rect) -> bool {
    ink.max_x() < area.origin.x
        || ink.origin.x > area.max_x()
        || ink.max_y() < area.origin.y
        || ink.origin.y > area.max_y()
}

/// The scroll node that leaves out ink in the space of a transform, with the
/// offsets it covers, or `None` if the ink is in reach. Out of reach is outside
/// the scrollport of the nearest scroll node that can move it at every offset
/// of its [`ScrollNode::coverage`], or else `screen` grown by its size each
/// way, for which the node is [`ScrollId`] 0. Scroll nodes that show all their
/// content, such as a box with hidden overflow and an auto height, pass the ink
/// on to the one around them, and so does a transform that keeps the ink flat
/// and its axes aligned, with no perspective or preserve-3d, as in Chromium's
/// cull rect. Never past another transform, an animated one or a sticky box,
/// which can bring it anywhere.
pub(crate) fn culled(
    (transforms, scrolls, animations): (&[TransformNode], &[ScrollNode], &[AnimationTarget]),
    (mut transform, viewport): (TransformId, TransformId),
    mut ink: Rect,
    screen: Rect,
    ahead: &BTreeMap<DocumentNode, ScrollAhead>,
) -> Option<(ScrollId, Rect)> {
    let id = loop {
        if transform == viewport {
            let reach = grown(screen, screen.size.width, screen.size.height);
            return misses(ink, reach).then_some((ScrollId(0), reach));
        }
        let node = &transforms[transform.0 as usize];
        if node.sticky.is_some() {
            return None;
        }
        if node.scroll == ScrollId(0) {
            let m = node.local;
            let flat = [m[0][1], m[1][0], m[0][3], m[1][3], m[2][3]] == [0.0; 5]
                && m[3][3] == 1.0
                && !node.preserve_3d;
            let animated = animations
                .iter()
                .any(|target| target.transform() == Some(transform));
            ink = crate::damage::project_bounds(ink, m).filter(|_| flat && !animated)?;
            transform = node.parent;
            continue;
        }
        let scroll = &scrolls[node.scroll.0 as usize];
        if !scroll.fixed() {
            break node.scroll;
        }
        ink.origin.x -= scroll.initial_offset.x;
        ink.origin.y -= scroll.initial_offset.y;
        transform = node.parent;
    };
    let scroll = &scrolls[id.0 as usize];
    let covers = scroll.coverage(ahead.get(&scroll.owner));
    misses(ink, scroll.reach(covers)).then_some((id, covers))
}

/// The transform origin of a fragment in the space around it.
fn transform_origin(fragment: &Fragment) -> [f32; 3] {
    let Point { x, y } = fragment.border_box.origin;
    let [left, top, z] = fragment.style.transform_origin;
    [left + x, top + y, z]
}

/// The transform of a fragment in the space around it.
pub(crate) fn own_transform(fragment: &Fragment) -> Matrix {
    let own = fragment.style.transform.unwrap_or(IDENTITY);
    with_origin(own, transform_origin(fragment))
}

#[derive(Debug)]
pub(crate) struct PropertyBuilder {
    pub document: DocumentId,
    pub viewport: PropertyRefs,
    /// The part of the viewport that shows the document, without its
    /// scrollbars.
    pub screen: Rect,
    transforms: Vec<TransformNode>,
    clips: Vec<ClipNode>,
    /// The fragment that introduced an overflow clip, if any.
    overflow_clips: Vec<Option<FragmentId>>,
    effects: Vec<EffectNode>,
    scrolls: Vec<ScrollNode>,
    animations: Vec<AnimationTarget>,
    /// What content positioned by a fragment inherits, for the out-of-flow
    /// boxes it contains.
    descendants: FxHashMap<FragmentId, PropertyRefs>,
    pub ahead: BTreeMap<DocumentNode, ScrollAhead>,
}

impl PropertyBuilder {
    pub fn new() -> Self {
        Self {
            document: DocumentId::ROOT,
            viewport: PropertyRefs::default(),
            screen: Rect::default(),
            transforms: vec![TransformNode {
                fragment: None,
                parent: TransformId(0),
                owner: NodeId::NONE,
                local: IDENTITY,
                scroll: ScrollId(0),
                sticky: None,
                preserve_3d: false,
                flattens: false,
                backface: Backface::Inherited,
            }],
            clips: vec![ClipNode {
                parent: ClipId(0),
                space: TransformId(0),
                shape: None,
                overflow: false,
            }],
            overflow_clips: vec![None],
            effects: vec![EffectNode {
                parent: EffectId(0),
                bounds: RoundedRect::new(Rect::default(), Default::default()),
                space: TransformId(0),
                clip: ClipId(0),
                opacity: 1.0,
                filters: Box::new([]),
                backdrop: Box::new([]),
                blend: BlendMode::Normal,
                isolated: false,
                compose: Compose::Over,
            }],
            scrolls: vec![ScrollNode {
                parent: ScrollId(0),
                owner: DocumentId::ROOT.node(NodeId::NONE),
                space: TransformId(0),
                scrollport: Rect::default(),
                overflow: Rect::default(),
                initial_offset: Point::default(),
                generation: 0,
                moved: Point::default(),
                axes: [false; 2],
                wheel_axes: [false; 2],
                overlay_scrollbars: false,
                scrollbar_interaction: Default::default(),
                overscroll: [OverscrollBehavior::Auto; 2],
                covers: None,
                waits: None,
            }],
            descendants: FxHashMap::default(),
            animations: Vec::new(),
            ahead: BTreeMap::new(),
        }
    }

    /// How many property nodes there are.
    pub fn node_count(&self) -> usize {
        self.transforms.len()
            + self.clips.len()
            + self.effects.len()
            + self.scrolls.len()
            + self.animations.len()
    }

    pub fn start_document(&mut self) {
        self.descendants.clear();
    }

    /// The scroll node by which ink in the space of `refs` is [`culled`], which
    /// takes a mark of it.
    pub fn culls(&mut self, ink: Rect, refs: PropertyRefs, screen: Rect) -> Option<ScrollId> {
        let nodes = (&*self.transforms, &*self.scrolls, &*self.animations);
        let space = (refs.transform, self.viewport.transform);
        let (scroll, covers) = culled(nodes, space, ink, screen, &self.ahead)?;
        if scroll != ScrollId(0) {
            self.scrolls[scroll.0 as usize].covers = Some(covers);
        }
        Some(scroll)
    }

    fn transform(&mut self, node: TransformNode) -> TransformId {
        let id = TransformId::next(self.transforms.len());
        self.transforms.push(node);
        id
    }

    fn clip(&mut self, node: ClipNode, overflow_owner: Option<FragmentId>) -> ClipId {
        let id = ClipId::next(self.clips.len());
        self.clips.push(node);
        self.overflow_clips.push(overflow_owner);
        id
    }

    /// Skip overflow clips between an out-of-flow box and its containing block.
    /// Clip-path and effect ancestry still follows the paint tree.
    fn out_of_flow_clip(&mut self, clip: ClipId, containing: ClipId) -> ClipId {
        if clip == containing || clip == ClipId(0) {
            return clip;
        }
        let mut node = self.clips[clip.0 as usize].clone();
        let parent = self.out_of_flow_clip(node.parent, containing);
        if self.overflow_clips[clip.0 as usize].is_some() {
            return parent;
        }
        if parent == node.parent {
            return clip;
        }
        node.parent = parent;
        self.clip(node, None)
    }

    /// The properties of a fragment's decoration, its content and its
    /// descendants. `None` if the document has added the fragment before.
    pub fn add(
        &mut self,
        fragment: &Fragment,
        inherited: PropertyRefs,
        around: Around,
        root: FragmentId,
    ) -> Option<(PropertyRefs, PropertyRefs, PropertyRefs)> {
        let style = &fragment.style;
        let mut decoration = inherited;
        if matches!(style.position, Position::Absolute | Position::Fixed) {
            let containing = fragment
                .containing_block
                .filter(|&id| style.position != Position::Fixed || id != root)
                .and_then(|id| self.descendants.get(&id))
                .copied()
                .unwrap_or(self.viewport);
            decoration.transform = containing.transform;
            decoration.scroll = containing.scroll;
            decoration.clip = self.out_of_flow_clip(inherited.clip, containing.clip);
        }
        if style.top_layer.is_some() {
            decoration = self.viewport;
        }
        let animated_transform = style.animations.iter().any(affects_transform);
        if style.transform.is_some()
            || animated_transform
            || fragment.sticky.is_some()
            || style.preserve_3d
            || style.backface_hidden
        {
            let local = own_transform(fragment);
            decoration.transform = self.transform(TransformNode {
                fragment: Some(fragment.id),
                parent: decoration.transform,
                owner: fragment.owner,
                local,
                scroll: ScrollId(0),
                sticky: fragment.sticky.and_then(|constraints| {
                    self.find_scroll_owner(decoration.scroll, constraints.scroll_owner)
                        .map(|scroll| StickyNode {
                            scroll,
                            normal_rect: fragment.border_box,
                            containing_rect: constraints.containing_rect,
                            insets: constraints.insets,
                        })
                }),
                preserve_3d: style.preserve_3d,
                flattens: around.flat || style.in_inline,
                backface: if style.backface_hidden {
                    Backface::Hidden
                } else if style.transform.is_some() || animated_transform || style.preserve_3d {
                    Backface::Visible
                } else {
                    Backface::Inherited
                },
            });
        }
        if let Some(rect) = style.clip_rect {
            decoration = self.add_clip(decoration, ClipShape::Rect(rect));
        }
        if let Some(shape) = &style.clip {
            decoration.clip = self.clip(
                ClipNode {
                    parent: decoration.clip,
                    space: decoration.transform,
                    shape: Some(shape.clone()),
                    overflow: false,
                },
                None,
            );
        }
        // As in Chromium, nothing takes hits outside of a masked box, unless its
        // mask goes on there.
        let masked = style.mask.as_ref().filter(|layers| {
            let clipped = |layer: &MaskLayer| layer.area.is_some();
            layers.iter().all(clipped)
        });
        let border_box = ClipShape::Rect(fragment.border_box);
        // A filter brings pixels into the box from outside of it.
        let filtered = !style.filters.is_empty()
            || style
                .animations
                .iter()
                .any(crate::animation::affects_effect);
        if masked.is_some() && filtered {
            decoration = self.add_clip(decoration, border_box.clone());
        }
        if style.has_effect() {
            let (parent, around) = self.effect_around(decoration.effect);
            decoration.effect = EffectId::next(self.effects.len());
            self.effects.push(EffectNode {
                parent,
                bounds: RoundedRect::new(fragment.border_box, fragment.style.radii),
                space: decoration.transform,
                clip: decoration.clip,
                opacity: around * style.opacity,
                filters: style.filters.clone(),
                backdrop: style.backdrop.clone(),
                blend: style.blend,
                isolated: style.isolation,
                compose: Compose::Over,
            });
        }

        if !style.animations.is_empty() {
            self.animations.push(AnimationTarget::new(
                style,
                transform_origin(fragment),
                animated_transform.then(|| {
                    (
                        decoration.transform,
                        self.transforms[decoration.transform.0 as usize].local,
                    )
                }),
                style.has_effect().then_some(decoration.effect),
            ));
        }

        if masked.is_some() && !filtered {
            decoration = self.add_clip(decoration, border_box);
        }

        let mut content = decoration;
        if let Some(scroll) = &fragment.scroll {
            content = self.scroll_content(fragment, scroll, content);
        }
        let mut descendants = content;
        if let Some(local) = style.perspective {
            descendants.transform = self.transform(TransformNode {
                fragment: Some(fragment.id),
                parent: content.transform,
                owner: fragment.owner,
                local,
                scroll: ScrollId(0),
                sticky: None,
                preserve_3d: style.preserve_3d,
                flattens: !style.preserve_3d,
                backface: Backface::Inherited,
            });
        }
        if self.descendants.insert(fragment.id, descendants).is_some() {
            return None;
        }
        Some((decoration, content, descendants))
    }

    /// For each effect node, whether its content paints nothing: the node
    /// has opacity 0 and no compositor animation that could raise it, or it
    /// is nested in such a node. Such content still takes hit tests.
    pub fn hidden_effects(&self) -> Vec<bool> {
        let mut hidden = vec![false; self.effects.len()];
        let animated: Vec<EffectId> = self
            .animations
            .iter()
            .filter_map(AnimationTarget::effect)
            .collect();
        // A node's parent precedes it, so one pass in order resolves nesting.
        for (index, node) in self.effects.iter().enumerate().skip(1) {
            let own = node.opacity == 0.0 && !animated.contains(&EffectId::next(index));
            hidden[index] = own || hidden[node.parent.0 as usize];
        }
        hidden
    }

    pub fn add_transform(
        &mut self,
        mut refs: PropertyRefs,
        owner: NodeId,
        local: Matrix,
    ) -> PropertyRefs {
        refs.transform = self.transform(TransformNode {
            fragment: None,
            parent: refs.transform,
            owner,
            local,
            scroll: ScrollId(0),
            sticky: None,
            preserve_3d: false,
            flattens: false,
            backface: Backface::Inherited,
        });
        refs
    }

    pub fn add_text_shadow(
        &mut self,
        mut refs: PropertyRefs,
        rect: Rect,
        shadow: crate::Shadow,
    ) -> PropertyRefs {
        refs = self.add_group(refs, rect, BlendMode::Normal);
        self.effects[refs.effect.0 as usize].filters = Box::new([Filter::TextShadow(shadow)]);
        refs
    }

    /// The group for one in `parent` to be in, and the opacity to add to its
    /// own. Each group in another takes a texture as large as what it shows, so
    /// those deeper than [`MOST_NESTED`] are beside each other.
    fn effect_around(&self, parent: EffectId) -> (EffectId, f32) {
        let around = |id: EffectId| self.effects[id.0 as usize].parent;
        let outer = std::iter::successors(Some(parent), |&id| {
            (id != self.viewport.effect && around(id) != id).then(|| around(id))
        });
        let node = &self.effects[parent.0 as usize];
        if node.compose == Compose::Over && outer.take(MOST_NESTED + 1).count() > MOST_NESTED {
            (node.parent, node.opacity)
        } else {
            (parent, 1.0)
        }
    }

    /// Starts a group that is drawn on its own and then blended.
    pub fn add_group(
        &mut self,
        mut refs: PropertyRefs,
        rect: Rect,
        blend: BlendMode,
    ) -> PropertyRefs {
        let parent = refs.effect;
        refs.effect = EffectId::next(self.effects.len());
        self.effects.push(EffectNode {
            parent,
            bounds: RoundedRect::new(rect, Default::default()),
            space: refs.transform,
            clip: refs.clip,
            opacity: 1.0,
            filters: Box::new([]),
            backdrop: Box::new([]),
            blend,
            isolated: true,
            compose: Compose::Over,
        });
        refs
    }

    /// Starts a group whose shape is all that stays of the one around it.
    pub fn add_mask(&mut self, mut refs: PropertyRefs, rect: Rect) -> PropertyRefs {
        refs.clip = self.effects[refs.effect.0 as usize].clip;
        self.add_layer(refs, rect, Compose::Masks)
    }

    /// Starts a group that goes with what is below it in another way than over it.
    pub fn add_layer(&mut self, refs: PropertyRefs, rect: Rect, compose: Compose) -> PropertyRefs {
        let refs = self.add_group(refs, rect, BlendMode::Normal);
        self.effects[refs.effect.0 as usize].compose = compose;
        refs
    }

    /// Whether no transform is between a space and the viewport, only
    /// scrolling and boxes that stick.
    pub fn only_scrolls(&self, mut space: TransformId) -> bool {
        while space != self.viewport.transform {
            let node = &self.transforms[space.0 as usize];
            if node.scroll == ScrollId(0) && node.sticky.is_none() {
                return false;
            }
            space = node.parent;
        }
        true
    }

    pub fn add_clip(&mut self, mut refs: PropertyRefs, shape: ClipShape) -> PropertyRefs {
        refs.clip = self.clip(
            ClipNode {
                parent: refs.clip,
                space: refs.transform,
                shape: Some(shape),
                overflow: false,
            },
            None,
        );
        refs
    }

    fn find_scroll_owner(&self, mut scroll: ScrollId, owner: NodeId) -> Option<ScrollId> {
        while scroll != ScrollId(0) {
            let node = &self.scrolls[scroll.0 as usize];
            if node.owner == self.document.node(owner) {
                return Some(scroll);
            }
            scroll = node.parent;
        }
        None
    }

    fn scroll_content(
        &mut self,
        fragment: &Fragment,
        scroll: &ScrollFrame,
        mut refs: PropertyRefs,
    ) -> PropertyRefs {
        let clip_axes = [scroll.clip_x, scroll.clip_y];
        if clip_axes.contains(&true) {
            let padding_box =
                RoundedRect::new(fragment.border_box, fragment.style.radii).inset(fragment.border);
            let shape = if scroll.clip_x && scroll.clip_y {
                ClipShape::RoundedRect(RoundedRect::new(scroll.scrollport, padding_box.radii))
            } else {
                ClipShape::AxisAligned {
                    rect: scroll.scrollport,
                    axes: clip_axes,
                }
            };
            refs.clip = self.clip(
                ClipNode {
                    parent: refs.clip,
                    space: refs.transform,
                    shape: Some(shape),
                    overflow: true,
                },
                Some(fragment.id),
            );
        }
        let axes = [scroll.scroll_x, scroll.scroll_y];
        if axes.contains(&true) {
            let id = ScrollId::next(self.scrolls.len());
            self.scrolls.push(ScrollNode {
                parent: refs.scroll,
                owner: self.document.node(scroll.owner),
                space: refs.transform,
                scrollport: scroll.scrollport,
                overflow: scroll.content,
                initial_offset: scroll.offset,
                generation: scroll.generation,
                moved: scroll.moved,
                axes,
                wheel_axes: scroll.wheel_axes,
                overlay_scrollbars: fragment
                    .style
                    .scrollbars
                    .as_ref()
                    .is_some_and(|bar| bar.overlay),
                scrollbar_interaction: Default::default(),
                overscroll: fragment.style.overscroll,
                covers: None,
                waits: None,
            });
            refs.scroll = id;
            refs.transform = self.transform(TransformNode {
                fragment: Some(fragment.id),
                parent: refs.transform,
                owner: scroll.owner,
                local: IDENTITY,
                scroll: id,
                sticky: None,
                preserve_3d: fragment.style.preserve_3d,
                flattens: false,
                backface: Backface::Inherited,
            });
        }
        refs
    }

    pub fn finish(self) -> PropertyTrees {
        PropertyTrees {
            transforms: self.transforms.into(),
            clips: self.clips.into(),
            effects: self.effects.into(),
            scrolls: self.scrolls.into_boxed_slice(),
            animations: self.animations.into(),
        }
    }
}

#[cfg(test)]
mod grid_tests {
    use super::*;

    #[test]
    fn a_row_far_down_a_page_stays_on_the_pixel_grid() {
        // 4980 - 4800.8 is 224 device pixels at this scale.
        let world = multiply(
            translation(0.0, -4800.8, 0.0),
            translation(0.0, 4980.0, 0.0),
        );
        assert_ne!((world[3][1] * 1.25).fract(), 0.0);
        assert!(pixel_aligned(world, 1.25));
        assert!(!pixel_aligned(translation(0.0, 10.25, 0.0), 1.0));
        assert!(!pixel_aligned(
            with_origin(translation(0.5, 0.0, 0.0), [0.0; 3]),
            1.0
        ));
    }
}
