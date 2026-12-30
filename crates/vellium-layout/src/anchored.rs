// SPDX-License-Identifier: MIT
//! CSS anchor positioning: out-of-flow boxes that go beside other boxes, their
//! anchors (<https://drafts.csswg.org/css-anchor-position-1/>).
//!
//! The box that contains such a box finds its anchors when all that comes
//! before it has a place. A box that is an anchor can move later without a new
//! layout of that container. So each anchor and the boxes around it, up to the
//! container, are watched, and `settle_anchors` has the container place the box
//! again when one of them moved.
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};
use style::{
    Atom,
    computed_values::visibility::T as Visibility,
    logical_geometry::{LogicalAxis, PhysicalSide, WritingMode},
    values::{
        DashedIdent,
        computed::{Length, length_percentage::AnchorQuery, position::AnchorSide},
        generics::{
            length::{AnchorSizeKeyword, GenericAnchorSizeFunction},
            position::{AnchorSideKeyword, GenericAnchorSide},
        },
        specified::{
            align::AlignFlags,
            position::{
                PositionAnchorKeyword, PositionAreaKeyword, PositionAreaTrack, PositionTryOrder,
                PositionVisibility,
            },
        },
    },
};
use taffy::{
    AlignItems, AnchoredPlace, Dimension, Direction, LengthPercentageAuto, OofCandidate,
    OofPositioningArea, Overflow, Point, Rect, Size, prelude::TaffyAuto,
};
use vellium_mirror::Document;
use vellium_types::{NodeId, fragment::FragmentKind};

use crate::{
    Css, Id,
    boxes::Principals,
    css::{item_alignment, paint_containment, stylo},
    paint::effects::transformed,
    reach::{is_transformed, moved, scrolls},
    tree::{BoxNode, BoxTree, Boxes, Content},
};

type Style = taffy::Style<Atom>;

/// What a box has whose place depends on anchors, or which has fallbacks.
#[derive(Debug)]
pub(crate) struct Anchored {
    /// Its computed style and those of its fallbacks.
    options: Vec<(Css, Placing)>,
    /// What the box itself had when it was built, which can differ from the
    /// first of them.
    own: Option<Placing>,
    /// The element that is its anchor without a name.
    implicit: Option<Named>,
    /// The elements around it, and itself, with `anchor-scope`, inner ones first.
    scopes: Vec<NodeId>,
    /// The anchors it asked for when it was last placed, and where they were.
    found: Vec<(Wanted, Option<Rect<f32>>)>,
    /// Which of the options it was last placed with.
    chosen: usize,
    /// The one that the last update left it with, which it keeps for as long as
    /// it fits.
    kept: Option<usize>,
    /// Whether it is beside its default anchor or centered on it, and so goes out
    /// of sight with it.
    beside: bool,
    /// Whether it sticks out of its area with every option.
    sticks_out: bool,
    /// Whether nothing shows of it, as `position-visibility` can have it.
    pub hidden: bool,
    /// Whether its container came to it through another out-of-flow box, after
    /// those that are its own.
    is_late: bool,
    /// The insets that it has, where they are not `auto`.
    pub insets: Rect<Option<f32>>,
    /// The boxes that move its anchors.
    watched: Vec<Id>,
}

/// An anchor that a box asks for: one with a name, or the one without.
#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    name: Option<Atom>,
    /// Whether it is the default anchor, which the box follows where it scrolls.
    /// It goes by the others as if nothing were scrolled.
    follows: bool,
}

/// The part of a style that `@position-try` can change.
#[derive(Clone, Debug, PartialEq)]
struct Placing {
    inset: Rect<LengthPercentageAuto>,
    margin: Rect<LengthPercentageAuto>,
    size: Size<Dimension>,
    min_size: Size<LengthPercentageAuto>,
    max_size: Size<LengthPercentageAuto>,
    justify_self: Option<AlignItems>,
    align_self: Option<AlignItems>,
}

impl Placing {
    fn of(style: &Style) -> Self {
        Self {
            inset: style.inset,
            margin: style.margin,
            size: style.size,
            min_size: style.min_size,
            max_size: style.max_size,
            justify_self: style.justify_self,
            align_self: style.align_self,
        }
    }

    /// Takes over what `new` has other than `old`.
    fn overlay(&mut self, old: &Self, new: &Self) {
        macro_rules! take {
            ($($name:ident),+) => {
                $(if new.$name != old.$name {
                    self.$name = new.$name;
                })+
            };
        }
        take!(
            inset,
            margin,
            size,
            min_size,
            max_size,
            justify_self,
            align_self
        );
    }
}

/// An element that is an anchor.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Named {
    /// Its box, or the paragraph that an inline one is in.
    id: Id,
    owner: NodeId,
}

/// The elements with one anchor name.
#[derive(Debug, Default)]
struct Bearers {
    all: FxHashSet<Named>,
    /// The same in the order of the document, each with the element around it
    /// that limits the name with `anchor-scope`.
    sorted: Vec<(Option<NodeId>, Named)>,
    /// The boxes that asked for the name.
    askers: FxHashSet<Id>,
}

/// What scrolling moves.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Shifted {
    /// All that is in the box of an element.
    Inside(NodeId),
    /// The sticky box of an element.
    Sticky(NodeId),
}

/// Which boxes are anchors, and which have some.
#[derive(Debug, Default)]
pub(crate) struct Anchors {
    /// The boxes whose place depends on others.
    users: FxHashSet<Id>,
    names: FxHashMap<Atom, Bearers>,
    /// The boxes that depend on where a box is.
    watchers: FxHashMap<Id, Vec<Id>>,
    /// The watched boxes that moved since the last layout.
    moved: Vec<Id>,
    /// The names and the boxes that are new since the last one.
    new_names: FxHashSet<Atom>,
    new_users: Vec<Id>,
    /// The elements that limit names.
    scopes: FxHashMap<NodeId, Css>,
    rescoped: bool,
    /// Whether elements were put somewhere else in the document.
    pub reordered: bool,
    /// How far the content of scrolled boxes and sticky boxes are from where the
    /// layout has them.
    shifts: FxHashMap<Shifted, vellium_types::Point>,
    /// The boxes that this update placed, or whose anchors moved in it.
    placed: Vec<Id>,
    /// The fallbacks that boxes had which this update built again.
    remembered: FxHashMap<(NodeId, u8), (Css, usize)>,
    /// Boxes in the top layer, from the bottom up.
    top_layer: FxHashMap<Id, u32>,
}

/// Whether the place of an out-of-flow box depends on others, or it has fallbacks.
pub(crate) fn is_anchored(css: &Css) -> bool {
    use stylo::{InsetVal, MarginVal, MaxSize, Size};
    let pos = css.get_position();
    let box_ = css.get_box();
    if !matches!(
        box_.position,
        stylo::Position::Absolute | stylo::Position::Fixed
    ) {
        return false;
    }
    let margin = css.get_margin();
    let inset = |value: &InsetVal| !matches!(value, InsetVal::LengthPercentage(_) | InsetVal::Auto);
    let size = |value: &Size| {
        matches!(
            value,
            Size::AnchorSizeFunction(_) | Size::AnchorContainingCalcFunction(_)
        )
    };
    let max = |value: &MaxSize| {
        matches!(
            value,
            MaxSize::AnchorSizeFunction(_) | MaxSize::AnchorContainingCalcFunction(_)
        )
    };
    let edge =
        |value: &MarginVal| !matches!(value, MarginVal::LengthPercentage(_) | MarginVal::Auto);
    !pos.position_area.is_none()
        || !pos.position_try_fallbacks.value.is_none()
        || pos.justify_self.0.value() == AlignFlags::ANCHOR_CENTER
        || pos.align_self.0.value() == AlignFlags::ANCHOR_CENTER
        || [&pos.left, &pos.right, &pos.top, &pos.bottom]
            .into_iter()
            .any(inset)
        || [&pos.width, &pos.height, &pos.min_width, &pos.min_height]
            .into_iter()
            .any(size)
        || [&pos.max_width, &pos.max_height].into_iter().any(max)
        || [
            &margin.margin_left,
            &margin.margin_right,
            &margin.margin_top,
            &margin.margin_bottom,
        ]
        .into_iter()
        .any(edge)
}

/// Whether an element is an anchor by name.
pub(crate) fn has_anchor_name(css: &Css) -> bool {
    !css.get_box().anchor_name.value.0.is_empty()
}

/// Whether an element keeps the anchors in it with a name to those in it.
fn limits_name(css: &Css, name: &Atom) -> bool {
    css.get_box().anchor_scope.value.contains(name)
}

impl Anchored {
    pub fn new(options: impl Iterator<Item = (Css, Style)>) -> Self {
        Self {
            options: options
                .map(|(css, style)| (css, Placing::of(&style)))
                .collect(),
            own: None,
            implicit: None,
            scopes: Vec::new(),
            found: Vec::new(),
            chosen: 0,
            kept: None,
            beside: false,
            sticks_out: false,
            hidden: false,
            is_late: false,
            insets: Rect {
                left: None,
                right: None,
                top: None,
                bottom: None,
            },
            watched: Vec::new(),
        }
    }

    /// Whether what is in the box decides which style it has.
    pub fn has_fallbacks(&self) -> bool {
        self.options.len() > 1
    }
}

impl Anchors {
    /// The names that a box brings, its own or those of inline boxes in it.
    fn named(id: Id, node: &BoxNode) -> impl Iterator<Item = (&Css, Named)> {
        let own = node
            .css
            .as_ref()
            .filter(|_| !node.anonymous && !matches!(node.content, Content::Inline(_)));
        let inline = match &node.content {
            Content::Inline(inline) => &*inline.relatives,
            _ => &[],
        };
        let inline = inline.iter().map(|relative| &relative.mover);
        // A block in an inline box is a part of that.
        let inline = inline
            .chain(&node.movers)
            .map(|mover| (&mover.css, mover.owner));
        own.map(|css| (css, node.owner))
            .into_iter()
            .chain(inline)
            .filter(|(css, _)| has_anchor_name(css))
            .map(move |(css, owner)| (css, Named { id, owner }))
    }

    /// Takes note of a new box.
    pub fn note(&mut self, id: Id, node: &BoxNode) {
        for (css, named) in Self::named(id, node) {
            for name in css.get_box().anchor_name.value.0.iter() {
                self.names
                    .entry(name.0.clone())
                    .or_default()
                    .all
                    .insert(named);
                self.new_names.insert(name.0.clone());
            }
        }
        if let Some(css) = &node.css
            && !matches!(node.content, Content::Inline(_))
        {
            if !css.get_box().anchor_scope.value.is_none() {
                self.scopes.insert(node.owner, css.clone());
                self.rescoped = true;
            } else if !self.scopes.is_empty() {
                self.rescoped |= self.scopes.remove(&node.owner).is_some();
            }
        }
        if node.anchored.is_some() {
            self.users.insert(id);
            self.new_users.push(id);
        }
    }

    /// Takes note that a box is gone, or that another one gets its id.
    pub fn forget(&mut self, id: Id, node: &BoxNode) {
        for (css, named) in Self::named(id, node) {
            for name in css.get_box().anchor_name.value.0.iter() {
                if let Some(bearers) = self.names.get_mut(&name.0)
                    && bearers.all.remove(&named)
                {
                    self.new_names.insert(name.0.clone());
                }
            }
        }
        if let Some(anchored) = &node.anchored {
            if let (Some(kept), Some(css)) = (anchored.kept, &node.css) {
                let key = (node.owner, node.kind as u8);
                self.remembered.insert(key, (css.clone(), kept));
            }
            self.users.remove(&id);
            self.unwatch(id, &anchored.watched);
            for (wanted, _) in &anchored.found {
                let name = wanted.name.as_ref();
                if let Some(bearers) = name.and_then(|name| self.names.get_mut(name)) {
                    bearers.askers.remove(&id);
                }
            }
        }
        self.note_moved(id);
    }

    fn unwatch(&mut self, user: Id, watched: &[Id]) {
        for id in watched {
            if let Some(users) = self.watchers.get_mut(id) {
                users.retain(|&id| id != user);
                if users.is_empty() {
                    self.watchers.remove(id);
                }
            }
        }
    }

    /// Notes that a box has another place or size, or other lines in it.
    pub fn note_moved(&mut self, id: Id) {
        if !self.watchers.is_empty() && self.watchers.contains_key(&id) {
            self.moved.push(id);
        }
    }

    /// Whether any box goes by where others are.
    pub fn is_used(&self) -> bool {
        !self.users.is_empty()
    }

    /// Whether a box has to look for its anchors again.
    pub fn have_moved(&self) -> bool {
        !self.moved.is_empty()
    }

    /// Takes over how far scrolling moves boxes, and tells whether any of them
    /// is or has an anchor.
    pub fn scroll(
        &mut self,
        shifts: FxHashMap<Shifted, vellium_types::Point>,
        principals: &Principals,
    ) -> bool {
        let old = std::mem::replace(&mut self.shifts, shifts);
        for at in old.keys().chain(self.shifts.keys()) {
            let (Shifted::Inside(owner) | Shifted::Sticky(owner)) = at;
            if old.get(at) != self.shifts.get(at)
                && let Some(id) = principals.get(owner)
                && self.watchers.contains_key(id)
            {
                self.moved.push(*id);
            }
        }
        self.have_moved()
    }

    /// Puts the anchors in order for the boxes that ask for them, as far as
    /// either are new.
    pub fn prepare(&mut self, boxes: &mut Boxes, document: &Document, principals: &Principals) {
        let reordered = std::mem::take(&mut self.reordered);
        if self.users.is_empty() {
            return;
        }
        let scopes = &self.scopes;
        let around = |node| std::iter::successors(Some(node), |&node| document.flat_parent(node));
        let all_again = std::mem::take(&mut self.rescoped) || reordered && !scopes.is_empty();
        let new_users = std::mem::take(&mut self.new_users);
        let again = if all_again {
            self.users.iter().copied().collect()
        } else {
            new_users
        };
        self.top_layer.retain(|&id, _| boxes.get(id).is_some());
        for user in again {
            let Some(node) = boxes.get(user) else {
                continue;
            };
            let owner = node.owner;
            let is_generated = matches!(node.kind, FragmentKind::Before | FragmentKind::After);
            let implicit = if is_generated {
                Some(owner)
            } else {
                document.implicit_anchor(owner)
            };
            let implicit = implicit.and_then(|owner| {
                Some(Named {
                    id: *principals.get(&owner)?,
                    owner,
                })
            });
            match document.top_layer_order(owner).filter(|_| !is_generated) {
                Some(order) => self.top_layer.insert(user, order),
                None => self.top_layer.remove(&user),
            };
            let node = &mut boxes[user];
            let old = self.remembered.remove(&(owner, node.kind as u8));
            if node.anchored.is_some() {
                let css = node.css.clone();
                let anchored = node.anchored.as_mut().unwrap();
                if let (Some((old, kept)), Some(css)) = (old, css)
                    && old.get_position().position_try_fallbacks
                        == css.get_position().position_try_fallbacks
                    && kept < anchored.options.len()
                {
                    anchored.kept = Some(kept);
                }
                anchored.implicit = implicit;
                anchored.scopes = if scopes.is_empty() {
                    Vec::new()
                } else {
                    around(owner)
                        .filter(|node| scopes.contains_key(node))
                        .collect()
                };
            }
            self.moved.push(user);
        }
        let names = std::mem::take(&mut self.new_names);
        let mut order = Order {
            document,
            places: FxHashMap::default(),
        };
        let mut sort = |name: &Atom, bearers: &mut Bearers| {
            let mut sorted: Vec<_> = bearers.all.iter().copied().collect();
            if sorted.len() > 1 {
                sorted.sort_by_cached_key(|named| order.path(named.owner));
            }
            let sorted = sorted.into_iter().map(|named| {
                let mut limits = around(named.owner).filter(|_| !scopes.is_empty());
                let is_limit =
                    |node: &NodeId| scopes.get(node).is_some_and(|css| limits_name(css, name));
                (limits.find(is_limit), named)
            });
            let sorted: Vec<_> = sorted.collect();
            if sorted != bearers.sorted {
                bearers.sorted = sorted;
                self.moved.extend(&bearers.askers);
            }
        };
        if all_again || reordered {
            for (name, bearers) in &mut self.names {
                if all_again || bearers.all.len() > 1 || names.contains(name) {
                    sort(name, bearers);
                }
            }
        } else {
            for name in &names {
                if let Some(bearers) = self.names.get_mut(name) {
                    sort(name, bearers);
                }
            }
        }
        for name in names {
            let is_unused = |bearers: &Bearers| bearers.all.is_empty() && bearers.askers.is_empty();
            if self.names.get(&name).is_some_and(is_unused) {
                self.names.remove(&name);
            }
        }
    }
}

/// The place of elements in the document.
struct Order<'a> {
    document: &'a Document,
    places: FxHashMap<NodeId, FxHashMap<NodeId, usize>>,
}

impl Order<'_> {
    fn path(&mut self, node: NodeId) -> Vec<usize> {
        let mut path = Vec::new();
        let mut node = node;
        while let Some(parent) = self.document.flat_parent(node) {
            let places = self.places.entry(parent).or_insert_with(|| {
                let children = self.document.flat_children(parent);
                children
                    .iter()
                    .enumerate()
                    .map(|(place, &child)| (child, place))
                    .collect()
            });
            path.push(places.get(&node).copied().unwrap_or(0));
            node = parent;
        }
        path.reverse();
        path
    }
}

/// A side or a size of an anchor.
#[derive(Clone, Copy)]
enum Asked {
    /// The place of a side, for an inset of this side.
    Side(AnchorSide, PhysicalSide),
    /// A size, for a property of this axis.
    Size(AnchorSizeKeyword, bool),
}

/// Puts lengths in the place of the anchor functions in a style.
struct Resolver<'a> {
    css: &'a Css,
    /// The containing block, which percentages beside the functions are of.
    area: Size<f32>,
    answer: &'a mut dyn FnMut(&DashedIdent, Asked) -> Option<f32>,
}

const SIDES: [PhysicalSide; 4] = [
    PhysicalSide::Left,
    PhysicalSide::Right,
    PhysicalSide::Top,
    PhysicalSide::Bottom,
];

fn is_horizontal(side: PhysicalSide) -> bool {
    matches!(side, PhysicalSide::Left | PhysicalSide::Right)
}

impl Resolver<'_> {
    fn basis(&self, horizontal: bool) -> f32 {
        if horizontal {
            self.area.width
        } else {
            self.area.height
        }
    }

    /// A `calc()` with anchor functions in it. `side` is that of an inset.
    fn calc(
        &mut self,
        value: &stylo::LengthPercentage,
        side: Option<PhysicalSide>,
        horizontal: bool,
        basis: f32,
    ) -> Option<f32> {
        let stylo::UnpackedLengthPercentage::Calc(calc) = value.unpack() else {
            return None;
        };
        let answer = &mut *self.answer;
        let resolved = calc.resolve_anchors(&mut |query| {
            let length = match query {
                AnchorQuery::Side(name, of) => {
                    let side = side.filter(|&side| of.valid_for(side))?;
                    answer(name, Asked::Side(of, side))
                }
                AnchorQuery::Size(name, size) => answer(name, Asked::Size(size, horizontal)),
            };
            length.map(Length::new)
        });
        Some(resolved.ok()?.resolve(Length::new(basis)).px())
    }

    fn size_of<Fallback>(
        &mut self,
        function: &GenericAnchorSizeFunction<Fallback>,
        horizontal: bool,
    ) -> Option<f32> {
        (self.answer)(
            &function.target_element.value,
            Asked::Size(function.size, horizontal),
        )
    }

    /// `None` for one without a function.
    fn inset(
        &mut self,
        value: &stylo::InsetVal,
        side: PhysicalSide,
    ) -> Option<LengthPercentageAuto> {
        use stylo::InsetVal as Inset;
        let horizontal = is_horizontal(side);
        let (length, fallback) = match value {
            Inset::LengthPercentage(_) | Inset::Auto => return None,
            Inset::AnchorFunction(function) => {
                let name = &function.target_element.value;
                let length = if function.side.valid_for(side) {
                    (self.answer)(name, Asked::Side(function.side, side))
                } else {
                    None
                };
                (length, function.fallback.as_ref())
            }
            Inset::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Inset::AnchorContainingCalcFunction(value) => {
                let basis = self.basis(horizontal);
                (self.calc(value, Some(side), horizontal, basis), None)
            }
        };
        Some(match (length, fallback) {
            (Some(length), _) => LengthPercentageAuto::length(length),
            (None, None) => LengthPercentageAuto::AUTO,
            (None, Some(fallback)) => match fallback {
                Inset::LengthPercentage(value) => {
                    let basis = Length::new(self.basis(horizontal));
                    LengthPercentageAuto::length(value.resolve(basis).px())
                }
                value => self
                    .inset(value, side)
                    .unwrap_or(LengthPercentageAuto::AUTO),
            },
        })
    }

    fn margin(
        &mut self,
        value: &stylo::MarginVal,
        horizontal: bool,
    ) -> Option<LengthPercentageAuto> {
        use stylo::MarginVal as Margin;
        let basis = self.area.width;
        let (length, fallback) = match value {
            Margin::LengthPercentage(_) | Margin::Auto => return None,
            Margin::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Margin::AnchorContainingCalcFunction(value) => {
                (self.calc(value, None, horizontal, basis), None)
            }
        };
        Some(match (length, fallback) {
            (Some(length), _) => LengthPercentageAuto::length(length),
            (None, None) => LengthPercentageAuto::length(0.0),
            (None, Some(Margin::Auto)) => LengthPercentageAuto::AUTO,
            (None, Some(Margin::LengthPercentage(value))) => {
                LengthPercentageAuto::length(value.resolve(Length::new(basis)).px())
            }
            (None, Some(value)) => self
                .margin(value, horizontal)
                .unwrap_or(LengthPercentageAuto::length(0.0)),
        })
    }

    /// The length for a size, `Some(None)` for one that is `auto`, or `None` if
    /// it has no function.
    fn size(&mut self, value: &stylo::Size, horizontal: bool) -> Option<Option<f32>> {
        use stylo::Size as Value;
        let (length, fallback) = match value {
            Value::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Value::AnchorContainingCalcFunction(value) => {
                let basis = self.basis(horizontal);
                (self.calc(&value.0, None, horizontal, basis), None)
            }
            _ => return None,
        };
        Some(match (length, fallback) {
            (Some(length), _) => Some(length.max(0.0)),
            (None, Some(Value::LengthPercentage(value))) => {
                let basis = Length::new(self.basis(horizontal));
                Some(value.0.resolve(basis).px())
            }
            (None, Some(value)) => self.size(value, horizontal).flatten(),
            (None, None) => None,
        })
    }

    fn max(&mut self, value: &stylo::MaxSize, horizontal: bool) -> Option<Option<f32>> {
        use stylo::MaxSize as Value;
        let (length, fallback) = match value {
            Value::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Value::AnchorContainingCalcFunction(value) => {
                let basis = self.basis(horizontal);
                (self.calc(&value.0, None, horizontal, basis), None)
            }
            _ => return None,
        };
        Some(match (length, fallback) {
            (Some(length), _) => Some(length.max(0.0)),
            (None, Some(Value::LengthPercentage(value))) => {
                let basis = Length::new(self.basis(horizontal));
                Some(value.0.resolve(basis).px())
            }
            (None, Some(value)) => self.max(value, horizontal).flatten(),
            (None, None) => None,
        })
    }

    fn resolve(mut self, style: &mut Placing) {
        let pos = self.css.get_position();
        let insets = [&pos.left, &pos.right, &pos.top, &pos.bottom];
        let own = &mut style.inset;
        let targets = [&mut own.left, &mut own.right, &mut own.top, &mut own.bottom];
        for ((value, side), target) in insets.into_iter().zip(SIDES).zip(targets) {
            if let Some(length) = self.inset(value, side) {
                *target = length;
            }
        }
        let css = self.css.get_margin();
        let margins = [
            &css.margin_left,
            &css.margin_right,
            &css.margin_top,
            &css.margin_bottom,
        ];
        let own = &mut style.margin;
        let targets = [&mut own.left, &mut own.right, &mut own.top, &mut own.bottom];
        for ((value, side), target) in margins.into_iter().zip(SIDES).zip(targets) {
            if let Some(length) = self.margin(value, is_horizontal(side)) {
                *target = length;
            }
        }
        let auto = LengthPercentageAuto::AUTO;
        if let Some(width) = self.size(&pos.width, true) {
            style.size.width = width.map_or(Dimension::AUTO, Dimension::length);
        }
        if let Some(height) = self.size(&pos.height, false) {
            style.size.height = height.map_or(Dimension::AUTO, Dimension::length);
        }
        if let Some(width) = self.size(&pos.min_width, true) {
            style.min_size.width = width.map_or(auto, LengthPercentageAuto::length);
        }
        if let Some(height) = self.size(&pos.min_height, false) {
            style.min_size.height = height.map_or(auto, LengthPercentageAuto::length);
        }
        if let Some(width) = self.max(&pos.max_width, true) {
            style.max_size.width = width.map_or(auto, LengthPercentageAuto::length);
        }
        if let Some(height) = self.max(&pos.max_height, false) {
            style.max_size.height = height.map_or(auto, LengthPercentageAuto::length);
        }
    }
}

/// The place of a side of an anchor, along the axis of an inset.
fn place_of_side(
    anchor: Rect<f32>,
    side: AnchorSide,
    of: PhysicalSide,
    cb: WritingMode,
    own: WritingMode,
) -> f32 {
    use AnchorSideKeyword as K;
    let horizontal = is_horizontal(of);
    let (first, last) = if horizontal {
        (anchor.left, anchor.right)
    } else {
        (anchor.top, anchor.bottom)
    };
    let (start, end) = if horizontal && !cb.is_bidi_ltr() {
        (last, first)
    } else {
        (first, last)
    };
    let (self_start, self_end) = if horizontal && !own.is_bidi_ltr() {
        (last, first)
    } else {
        (first, last)
    };
    let is_first = matches!(of, PhysicalSide::Left | PhysicalSide::Top);
    match side {
        GenericAnchorSide::Percentage(part) => start + (end - start) * part.0,
        GenericAnchorSide::Keyword(keyword) => match keyword {
            K::Inside => {
                if is_first {
                    first
                } else {
                    last
                }
            }
            K::Outside => {
                if is_first {
                    last
                } else {
                    first
                }
            }
            K::Left | K::Top => first,
            K::Right | K::Bottom => last,
            K::Start => start,
            K::End => end,
            K::SelfStart => self_start,
            K::SelfEnd => self_end,
            K::Center => (first + last) / 2.0,
        },
    }
}

/// The part of the containing block that `position-area` picks along one axis.
fn part_of(track: PositionAreaTrack, around: [f32; 2], anchor: [f32; 2]) -> [f32; 2] {
    let lines = [
        around[0].min(anchor[0]),
        anchor[0],
        anchor[1],
        around[1].max(anchor[1]),
    ];
    let tracks = track as u8;
    let first = tracks.trailing_zeros() as usize;
    let last = (8 - tracks.leading_zeros()) as usize;
    [lines[first], lines[last]]
}

fn writing_mode(css: Option<&Css>, direction: Direction) -> WritingMode {
    let mode = css.map_or(WritingMode::horizontal_tb(), |css| css.writing_mode);
    if mode.is_bidi_ltr() == !direction.is_rtl() {
        return mode;
    }
    // The viewport has that of the root element.
    if direction.is_rtl() {
        WritingMode::RTL | WritingMode::INLINE_REVERSED
    } else {
        WritingMode::horizontal_tb()
    }
}

fn edges_of(area: OofPositioningArea) -> Rect<f32> {
    Rect {
        left: area.offset.x,
        right: area.offset.x + area.size.width,
        top: area.offset.y,
        bottom: area.offset.y + area.size.height,
    }
}

/// A box in one of its options.
struct Tried {
    placing: Placing,
    place: AnchoredPlace,
    beside: bool,
}

/// The border box of an anchor, and whether anything shows of it.
struct Found {
    rect: Rect<f32>,
    shows: bool,
}

/// Whether a box clips what sticks out of it.
fn clips(node: &BoxNode) -> bool {
    let overflow = node.style.overflow;
    overflow.x != Overflow::Visible
        || overflow.y != Overflow::Visible
        || node.css.as_ref().is_some_and(|css| paint_containment(css))
}

/// Whether one out-of-flow box of a container is placed before another.
type IsBefore<'a> = &'a dyn Fn(Id) -> bool;

impl BoxTree<'_> {
    /// How far a box is from where the layout has it in `around`, which can
    /// be scrolled.
    fn shift(&self, id: Id, around: Option<Id>) -> vellium_types::Point {
        let shifts = &self.anchors.shifts;
        let mut shift = vellium_types::Point::default();
        if shifts.is_empty() {
            return shift;
        }
        let node = &self[id];
        if node.style.position == taffy::Position::Sticky
            && let Some(by) = shifts.get(&Shifted::Sticky(node.owner))
        {
            shift = *by;
        }
        if let Some(around) = around.map(|id| &self[id])
            && (around.kind == FragmentKind::Viewport || scrolls(&around.style))
            && let Some(by) = shifts.get(&Shifted::Inside(around.owner))
        {
            shift = shift.offset(*by);
        }
        shift
    }

    /// The border box of an anchor in the space of the box that contains
    /// `user`, if that one can go by it. `passed` gets the boxes that move it.
    fn anchor_rect(
        &self,
        named: Named,
        follows: bool,
        user: Id,
        container: Id,
        is_before: IsBefore<'_>,
        passed: &mut Vec<Id>,
    ) -> Option<Found> {
        let node = self.boxes.get(named.id)?;
        let mut css = node.css.as_ref();
        let mut rect = match &node.content {
            Content::Inline(inline) => {
                let mut relatives = inline.relatives.iter();
                let relative = relatives.find(|one| one.mover.owner == named.owner)?;
                css = Some(&relative.mover.css);
                let basis = node.asked.as_ref()?.input.parent_size.width;
                relative.bounds(basis, &self.calcs)?
            }
            // The box is laid out before the size of its container is known.
            _ if named.id == container => return None,
            _ => Rect {
                left: 0.0,
                top: 0.0,
                right: node.layout.size.width,
                bottom: node.layout.size.height,
            },
        };
        let mut shows = css.is_none_or(|css| *css.get_visibility() == Visibility::Visible);
        let is_empty = rect.right <= rect.left || rect.bottom <= rect.top;
        let mut shown = rect;
        let is_fixed = |id: Id| self[id].style.position == taffy::Position::Fixed;
        let mut id = named.id;
        while id != container {
            if id == user {
                return None;
            }
            passed.push(id);
            let node = &self[id];
            shows &= !node
                .anchored
                .as_ref()
                .is_some_and(|anchored| anchored.hidden);
            let around = if !node.style.position.is_out_of_flow() {
                self.boxes.layout_parent(id)?
            } else {
                node.containing
                    .filter(|&around| around != container || is_before(id))?
            };
            if let Some(css) = node.css.as_ref().filter(|_| is_transformed(node)) {
                let Size { width, height } = node.layout.size;
                let border = vellium_types::Size { width, height };
                rect = transformed(css, border, rect);
                shown = transformed(css, border, shown);
            }
            let by = self.moved_by(id);
            let mut offset = Point {
                x: node.layout.location.x + by.x,
                y: node.layout.location.y + by.y,
            };
            if follows {
                // What scrolls the user as well moves both.
                let is_window = self[around].kind == FragmentKind::Viewport;
                let scrolls_both =
                    around == container && !(is_window && is_fixed(user) && !is_fixed(id));
                let is_scrolled = !(scrolls_both || is_window && is_fixed(id));
                let shift = self.shift(id, is_scrolled.then_some(around));
                offset.x += shift.x;
                offset.y += shift.y;
            }
            rect = moved(rect, offset);
            shown = moved(shown, offset);
            if around != container && clips(&self[around]) {
                let Size { width, height } = self[around].layout.size;
                let border = self[around].layout.border;
                shown = Rect {
                    left: shown.left.max(border.left),
                    right: shown.right.min(width - border.right),
                    top: shown.top.max(border.top),
                    bottom: shown.bottom.min(height - border.bottom),
                };
                let room = (shown.right - shown.left).min(shown.bottom - shown.top);
                shows &= room > 0.0 || is_empty && room == 0.0;
            }
            id = around;
        }
        // The container places the box again if it changes itself, but not if
        // it scrolls.
        passed.push(container);
        Some(Found { rect, shows })
    }

    /// The anchor with a name, or the default one without, that a box can use.
    fn find_anchor(
        &self,
        wanted: &Wanted,
        user: Id,
        anchored: &Anchored,
        container: Id,
        is_before: IsBefore<'_>,
        passed: &mut Vec<Id>,
    ) -> Option<Found> {
        let mut find = |named: Named| {
            // The box around it that the container placed can go on after it.
            let is_before = &|id| {
                is_before(id)
                    && (!anchored.is_late
                        || self.anchors.top_layer.contains_key(&user)
                        || self.boxes.comes_before(named.id, user))
            };
            let before = passed.len();
            let found = self.anchor_rect(named, wanted.follows, user, container, is_before, passed);
            if found.is_none() {
                passed.truncate(before);
            }
            found
        };
        let Some(name) = &wanted.name else {
            return find(anchored.implicit?);
        };
        let sorted = &self.anchors.names.get(name)?.sorted;
        let limits = |scope: &NodeId| {
            let css = self.anchors.scopes.get(scope);
            css.is_some_and(|css| limits_name(css, name))
        };
        let scope = anchored.scopes.iter().copied().find(limits);
        // An inline element can be in more than one box.
        let mut parts = sorted.chunk_by(|(_, a), (_, b)| a.owner == b.owner).rev();
        parts.find_map(|parts| {
            let mut found = parts.iter().filter(|(own, _)| *own == scope);
            let first = found.find_map(|&(_, named)| find(named))?;
            // Parts without any area only count if there is nothing else.
            let is_empty = |rect: Rect<f32>| rect.left >= rect.right || rect.top >= rect.bottom;
            let all = found
                .filter_map(|&(_, named)| find(named))
                .fold(first, |all, part| Found {
                    rect: match (is_empty(all.rect), is_empty(part.rect)) {
                        (_, true) => all.rect,
                        (true, false) => part.rect,
                        (false, false) => all.rect.union(part.rect),
                    },
                    shows: all.shows || part.shows,
                });
            Some(all)
        })
    }

    /// The style and the place for one of the options.
    #[allow(clippy::too_many_arguments)]
    fn try_option(
        &self,
        css: &Css,
        mut placing: Placing,
        container: Id,
        area: OofPositioningArea,
        limit: Rect<f32>,
        direction: Direction,
        find: &mut dyn FnMut(Wanted) -> Option<Rect<f32>>,
    ) -> Tried {
        let pos = css.get_position();
        let around = edges_of(area);
        let has_area = !pos.position_area.is_none();
        let default = match &pos.position_anchor.value {
            PositionAnchorKeyword::Ident(name) => Some(Some(&name.0)),
            PositionAnchorKeyword::Auto => Some(None),
            PositionAnchorKeyword::Normal if has_area => Some(None),
            _ => None,
        };
        let cb = writing_mode(self[container].css.as_ref(), direction);
        let own = css.writing_mode;
        let mut place = AnchoredPlace {
            area,
            limit,
            center: Point { x: None, y: None },
        };
        let centers = [pos.justify_self.0, pos.align_self.0]
            .map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
        let anchor = (has_area || centers != [false; 2])
            .then(|| {
                find(Wanted {
                    name: default?.cloned(),
                    follows: true,
                })
            })
            .flatten();
        let mut aligned = [pos.justify_self.0, pos.align_self.0];
        let in_area = has_area && anchor.is_some();
        // Whether a box is aligned by the area that it is in.
        let mut by_area = [false; 2];
        if in_area && let Some(anchor) = anchor {
            let physical = pos.position_area.to_physical(cb, own);
            let track = |keyword: PositionAreaKeyword| {
                keyword.track().unwrap_or(PositionAreaTrack::SpanAll)
            };
            let [left, right] = part_of(
                track(physical.first),
                [around.left, around.right],
                [anchor.left, anchor.right],
            );
            let [top, bottom] = part_of(
                track(physical.second),
                [around.top, around.bottom],
                [anchor.top, anchor.bottom],
            );
            place.area = OofPositioningArea {
                size: Size {
                    width: right - left,
                    height: bottom - top,
                },
                offset: Point { x: left, y: top },
            };
            let normal =
                |align: AlignFlags| matches!(align.value(), AlignFlags::AUTO | AlignFlags::NORMAL);
            let keywords = [
                (physical.first, LogicalAxis::Inline),
                (physical.second, LogicalAxis::Block),
            ];
            for ((align, by_area), (keyword, axis)) in
                aligned.iter_mut().zip(&mut by_area).zip(keywords)
            {
                if normal(*align)
                    && let Some(own) = keyword.to_self_alignment(axis, &cb)
                {
                    *align = own;
                    *by_area = true;
                }
            }
        }
        let area = place.area;
        let mut beside = anchor.is_some();
        let mut answer = |name: &DashedIdent, asked: Asked| {
            let name = if name.0.is_empty() {
                default?
            } else {
                Some(&name.0)
            };
            let wanted = Wanted {
                name: name.cloned(),
                follows: default == Some(name),
            };
            let anchor = find(wanted)?;
            Some(match asked {
                Asked::Side(side, of) => {
                    beside |= default == Some(name);
                    let place = place_of_side(anchor, side, of, cb, own);
                    match of {
                        PhysicalSide::Left => place - area.offset.x,
                        PhysicalSide::Right => area.offset.x + area.size.width - place,
                        PhysicalSide::Top => place - area.offset.y,
                        PhysicalSide::Bottom => area.offset.y + area.size.height - place,
                    }
                }
                Asked::Size(size, horizontal) => {
                    use AnchorSizeKeyword as K;
                    let horizontal = match size {
                        K::None => horizontal,
                        K::Width | K::Inline | K::SelfInline => true,
                        K::Height | K::Block | K::SelfBlock => false,
                    };
                    if horizontal {
                        anchor.right - anchor.left
                    } else {
                        anchor.bottom - anchor.top
                    }
                }
            })
        };
        Resolver {
            css,
            area: area.size,
            answer: &mut answer,
        }
        .resolve(&mut placing);
        let is_centered = aligned.map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
        if anchor.is_some() {
            let Placing { inset, margin, .. } = &mut placing;
            let axes = [
                (
                    [&mut inset.left, &mut inset.right],
                    [&mut margin.left, &mut margin.right],
                ),
                (
                    [&mut inset.top, &mut inset.bottom],
                    [&mut margin.top, &mut margin.bottom],
                ),
            ];
            for (axis, (inset, margin)) in axes.into_iter().enumerate() {
                if !in_area && !is_centered[axis] {
                    continue;
                }
                let zero = |edge: &mut LengthPercentageAuto| {
                    let is_auto = edge.is_auto();
                    if is_auto {
                        *edge = LengthPercentageAuto::length(0.0);
                    }
                    is_auto
                };
                margin.into_iter().for_each(|edge| _ = zero(edge));
                let sides = match axis {
                    0 => [AlignFlags::LEFT, AlignFlags::RIGHT],
                    _ => [AlignFlags::START, AlignFlags::END],
                };
                // With one inset a box goes to that side by itself.
                match inset.map(zero) {
                    [false, true] if by_area[axis] => aligned[axis] = AlignFlags::UNSAFE | sides[0],
                    [true, false] if by_area[axis] => aligned[axis] = AlignFlags::UNSAFE | sides[1],
                    _ => {}
                }
            }
        }
        if let Some(anchor) = anchor {
            let [x, y] = aligned.map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
            place.center = Point {
                x: x.then_some((anchor.left + anchor.right) / 2.0),
                y: y.then_some((anchor.top + anchor.bottom) / 2.0),
            };
        }
        for (align, target) in aligned.into_iter().zip([
            (&mut placing.justify_self, direction.is_rtl()),
            (&mut placing.align_self, false),
        ]) {
            let (target, rtl) = target;
            *target = item_alignment(align, rtl);
        }
        Tried {
            placing,
            place,
            beside,
        }
    }

    /// Finds the place of an out-of-flow box, whose style is then without
    /// anchor functions.
    pub fn place_anchored(
        &mut self,
        container: Id,
        candidate: &OofCandidate,
        is_late: bool,
        mut area: OofPositioningArea,
        direction: Direction,
        overflow: Point<Overflow>,
    ) -> Option<AnchoredPlace> {
        let user = candidate.node;
        // Those after it can go by its place.
        self[user].containing = Some(container);
        let node = &mut self[user];
        if node.containing_inline.is_some() {
            node.containing_inline = None;
        }
        // To take from a box that has none would make room for one.
        node.anchored.as_ref()?;
        let mut anchored = node.anchored.take()?;
        anchored.is_late = is_late;
        // A box in a part of the container can still go on in all of that.
        let limit = edges_of(area);
        if let taffy::DetailedLayoutInfo::Grid(grid) = &self[container].details {
            let style = &self[user].style;
            let cell = grid.resolve_absolute_grid_area(
                style.grid_row.clone(),
                style.grid_column.clone(),
                direction,
                limit,
            );
            area = OofPositioningArea {
                size: Size {
                    width: cell.right - cell.left,
                    height: cell.bottom - cell.top,
                },
                offset: Point {
                    x: cell.left,
                    y: cell.top,
                },
            };
        }
        let old = std::mem::take(&mut anchored.watched);
        self.anchors.unwatch(user, &old);
        let own = anchored
            .own
            .get_or_insert_with(|| Placing::of(&self[user].style))
            .clone();
        let mut passed = Vec::new();
        let mut found: Vec<(Wanted, Option<Rect<f32>>)> = Vec::new();
        let first = &anchored.options[0].1;
        let tried: Vec<Tried> = anchored
            .options
            .iter()
            .map(|(css, new)| {
                let mut placing = own.clone();
                placing.overlay(first, new);
                let mut find = |wanted: Wanted| {
                    if let Some((_, rect)) = found.iter().find(|(own, _)| *own == wanted) {
                        return *rect;
                    }
                    let before = &|_| true;
                    let anchor =
                        self.find_anchor(&wanted, user, &anchored, container, before, &mut passed);
                    let rect = anchor.map(|anchor| anchor.rect);
                    found.push((wanted, rect));
                    rect
                };
                self.try_option(css, placing, container, area, limit, direction, &mut find)
            })
            .collect();
        passed.sort_unstable_by_key(|&id| usize::from(id));
        passed.dedup();
        for &id in &passed {
            self.anchors.watchers.entry(id).or_default().push(user);
        }
        for name in found.iter().filter_map(|(wanted, _)| wanted.name.as_ref()) {
            self.anchors
                .names
                .entry(name.clone())
                .or_default()
                .askers
                .insert(user);
        }
        anchored.watched = passed;
        anchored.found = found;
        let order = anchored.options[0].0.get_position().position_try_order;
        let chosen = self.choose(candidate, &tried, anchored.kept, order, direction, overflow);
        let Tried {
            placing,
            place,
            beside,
        } = &tried[chosen];
        anchored.chosen = chosen;
        anchored.beside = *beside;
        let visibility = anchored.options[0].0.get_position().position_visibility;
        anchored.sticks_out = visibility.contains(PositionVisibility::NO_OVERFLOW)
            && !self
                .try_place(candidate, &tried[chosen], direction, overflow)
                .0;
        self.anchors.placed.push(user);
        self.take_placing(user, placing);
        let resolve = |edge: LengthPercentageAuto, basis| {
            edge.resolve_to_option(basis, |calc, basis| self.calcs.resolve(calc, basis))
        };
        anchored.insets = Rect {
            left: resolve(placing.inset.left, place.area.size.width),
            right: resolve(placing.inset.right, place.area.size.width),
            top: resolve(placing.inset.top, place.area.size.height),
            bottom: resolve(placing.inset.bottom, place.area.size.height),
        };
        self[user].anchored = Some(anchored);
        Some(*place)
    }

    /// Gives a box the style for its place.
    fn take_placing(&mut self, id: Id, new: &Placing) {
        let old = Placing::of(&self[id].style);
        if old == *new {
            return;
        }
        let node = &mut self[id];
        let style = Rc::make_mut(&mut node.style);
        let Placing {
            inset,
            margin,
            size,
            min_size,
            max_size,
            justify_self,
            align_self,
        } = new.clone();
        (style.inset, style.margin) = (inset, margin);
        (style.size, style.min_size, style.max_size) = (size, min_size, max_size);
        (style.justify_self, style.align_self) = (justify_self, align_self);
        node.cache.clear();
    }

    /// Lays a box out with one of its options, and gives back whether it is
    /// inside its area and how large that is.
    fn try_place(
        &mut self,
        candidate: &OofCandidate,
        option: &Tried,
        direction: Direction,
        overflow: Point<Overflow>,
    ) -> (bool, Size<f32>) {
        // Positions are whole parts of this in Chromium.
        const UNIT: f32 = 1.0 / 64.0;
        self.take_placing(candidate.node, &option.placing);
        let (layout, area) =
            taffy::try_oof_place(self, *candidate, &option.place, direction, overflow);
        let Point { x, y } = layout.location;
        let is_inside = x - layout.margin.left >= area.left - UNIT
            && x + layout.size.width + layout.margin.right <= area.right + UNIT
            && y - layout.margin.top >= area.top - UNIT
            && y + layout.size.height + layout.margin.bottom <= area.bottom + UNIT;
        (
            is_inside,
            Size {
                width: area.right - area.left,
                height: area.bottom - area.top,
            },
        )
    }

    /// The option it had if the box is inside its area with that, or else the
    /// first with which it is. If there is none, it stays as it was.
    fn choose(
        &mut self,
        candidate: &OofCandidate,
        tried: &[Tried],
        kept: Option<usize>,
        order: PositionTryOrder,
        direction: Direction,
        overflow: Point<Overflow>,
    ) -> usize {
        if tried.len() == 1 {
            return 0;
        }
        let kept = kept.unwrap_or(0);
        let mut try_place =
            |index: usize| self.try_place(candidate, &tried[index], direction, overflow);
        if order.is_normal() {
            let mut all = std::iter::once(kept).chain(0..tried.len());
            return all.find(|&index| try_place(index).0).unwrap_or(kept);
        }
        let mut fits: Vec<_> = (0..tried.len())
            .map(|index| {
                let (is_inside, area) = try_place(index);
                let room = match order {
                    PositionTryOrder::MostWidth | PositionTryOrder::MostInlineSize => area.width,
                    _ => area.height,
                };
                (index, is_inside, room)
            })
            .collect();
        fits.sort_by(|a, b| b.2.total_cmp(&a.2));
        fits.iter()
            .find(|(_, is_inside, _)| *is_inside)
            .map_or(kept, |&(index, ..)| index)
    }

    /// Lays the boxes out again whose anchors moved, as long as those move
    /// others in turn.
    pub fn settle_anchors(&mut self) {
        // Anchored boxes that are anchors settle one after the other.
        for _ in 0..16 {
            let mut users = Vec::new();
            for id in std::mem::take(&mut self.anchors.moved) {
                if let Some(own) = self.anchors.watchers.get(&id) {
                    users.extend(own);
                }
                if self.anchors.users.contains(&id) {
                    users.push(id);
                }
            }
            users.sort_unstable_by_key(|&id| usize::from(id));
            users.dedup();
            self.anchors.placed.extend(&users);
            let mut containers = FxHashMap::<Id, FxHashMap<Id, usize>>::default();
            let mut again = Vec::new();
            for user in users {
                let Some(container) = self.boxes.get(user).and_then(|node| node.containing) else {
                    continue;
                };
                if self.boxes.get(container).is_none() {
                    continue;
                }
                let order = containers.entry(container).or_insert_with(|| {
                    let hoisted = self[container].hoisted.iter();
                    hoisted
                        .enumerate()
                        .map(|(place, &id)| (id, place))
                        .collect()
                });
                if self.finds_others(user, container, order) {
                    again.push((self.boxes.depth(container), usize::from(container)));
                }
            }
            again.sort_unstable();
            again.dedup();
            if again.is_empty() {
                break;
            }
            for (_, id) in again {
                self.absorb(Id::from(id));
            }
            self.settle();
        }
        self.anchors.moved.clear();
    }

    /// Has the boxes that were placed keep the fallbacks that they ended up with,
    /// and hides those that go with an anchor that is out of sight.
    pub fn finish_anchored(&mut self, keeps: bool) {
        self.anchors.remembered.clear();
        let mut pending = std::mem::take(&mut self.anchors.placed);
        while let Some(id) = pending.pop() {
            let Some(anchored) = self.boxes.get(id).and_then(|node| node.anchored.as_ref()) else {
                continue;
            };
            let kept = (keeps && anchored.has_fallbacks()).then_some(anchored.chosen);
            let css = anchored.options[0].0.get_position();
            let goes_along = css
                .position_visibility
                .contains(PositionVisibility::ANCHORS_VISIBLE)
                && anchored.beside;
            let hidden = anchored.sticks_out || goes_along && !self.shows_anchor(id, anchored);
            let anchored = self[id].anchored.as_mut().expect("an anchored box");
            anchored.kept = kept;
            if std::mem::replace(&mut anchored.hidden, hidden) != hidden {
                self.boxes.mark_stale(id);
                // It can be an anchor itself, or have some in it.
                if let Some(users) = self.anchors.watchers.get(&id) {
                    pending.extend(users);
                }
            }
        }
    }

    /// Whether anything shows of the default anchor of a box, as far as it is
    /// clipped where the box is not.
    fn shows_anchor(&self, user: Id, anchored: &Anchored) -> bool {
        let Some(container) = self[user].containing else {
            return true;
        };
        let default = anchored.found.iter().find(|(wanted, _)| wanted.follows);
        let Some((wanted, Some(_))) = default else {
            return true;
        };
        let passed = &mut Vec::new();
        self.find_anchor(wanted, user, anchored, container, &|_| true, passed)
            .is_none_or(|anchor| anchor.shows)
    }

    /// Whether a box would find its anchors elsewhere than when it was placed.
    fn finds_others(&self, user: Id, container: Id, order: &FxHashMap<Id, usize>) -> bool {
        let Some(anchored) = &self[user].anchored else {
            return false;
        };
        let own = order.get(&user);
        let is_before = |id: Id| order.get(&id) < own;
        anchored.found.iter().any(|(wanted, rect)| {
            let passed = &mut Vec::new();
            let anchor = self.find_anchor(wanted, user, anchored, container, &is_before, passed);
            anchor.map(|anchor| anchor.rect) != *rect
        })
    }

    /// The place of a box in the top layer. Those come after the others, which
    /// can so be their anchors.
    pub fn top_layer_place(&self, id: Id) -> Option<u32> {
        self.anchors.top_layer.get(&id).copied()
    }
}
