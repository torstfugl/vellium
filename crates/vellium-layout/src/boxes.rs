// SPDX-License-Identifier: MIT
use std::{collections::HashMap, num::IntErrorKind, rc::Rc};

use parley::VerticalAlign;
use style::values::{
    generics::counters::{Content as CssContent, ContentItem},
    specified::box_::{DisplayInside, DisplayOutside},
};
use style::{properties::ComputedValues, selector_parser::PseudoElement};
use taffy::prelude::{TaffyAuto, TaffyZero};
use taffy::{Dimension, Display, Style};
use vellium_assets::{ElementImage, ImageCatalog, IntrinsicSize, Resources, svg_intrinsic};
use vellium_mirror::{Document, InputKind};
use vellium_types::{NodeId, Size, fragment::FragmentKind};

use crate::{
    Css, Id,
    anchored::{Anchored, is_anchored, is_noted},
    inline::{AlignedIn, Grouped, Inline, Mark, Token, goes_by_height},
    relative::Mover,
    tree::{BoxTree, Content, Footing, Replacement},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

/// The elements that have a box of their own, with that box.
pub(crate) type Principals = FxHashMap<NodeId, Id>;

/// The size of the box that stands for the viewport.
pub(crate) fn viewport_size(Size { width, height }: Size) -> taffy::Size<Dimension> {
    taffy::Size {
        width: Dimension::length(width),
        height: Dimension::length(height),
    }
}

pub(crate) struct Builder<'a, 'b> {
    pub tree: &'a mut BoxTree<'b>,
    pub document: &'a Document,
    pub cascade: &'a vellium_style::Cascade<'a>,
    pub images: &'a mut ImageCatalog,
    pub principals: &'a mut Principals,
    /// Elements whose box cannot be kept.
    pub dirty: &'a FxHashSet<NodeId>,
    pub ordinals: HashMap<NodeId, HashMap<NodeId, i32>>,
    /// The relative inline boxes around what is being built, in its block.
    movers: Vec<Mover>,
    /// How the inline boxes around it align text in its block.
    align: VerticalAlign,
    /// What gives the text in the inline boxes around it a direction, in its block.
    bidi: Vec<&'static str>,
    /// Those in its block that the lines place by their content.
    groups: Vec<Grouped>,
    /// The inline boxes around it that need lines of another height than what
    /// is around them.
    struts: Struts,
    /// A list without anything in it, for the next box.
    tokens: Vec<Token<'a>>,
}

/// The inline boxes that a block can be in, with a place on the lines before
/// and after it, which some need higher.
#[derive(Default)]
struct Struts {
    open: Vec<OpenStrut>,
    /// What stands for them on a line that a block began or ended.
    placed: Vec<Id>,
}

/// An inline box that did not end yet.
struct OpenStrut {
    owner: NodeId,
    css: Css,
    mark: Mark,
}

impl<'a, 'b> Builder<'a, 'b> {
    pub fn new(
        tree: &'a mut BoxTree<'b>,
        document: &'a Document,
        cascade: &'a vellium_style::Cascade<'a>,
        images: &'a mut ImageCatalog,
        principals: &'a mut Principals,
        dirty: &'a FxHashSet<NodeId>,
    ) -> Self {
        Self {
            tree,
            document,
            cascade,
            images,
            principals,
            dirty,
            ordinals: HashMap::new(),
            movers: Vec::new(),
            align: VerticalAlign::BASELINE,
            bidi: Vec::new(),
            groups: Vec::new(),
            struts: Struts::default(),
            tokens: Vec::new(),
        }
    }

    /// Builds the whole tree.
    pub fn build(&mut self, viewport: Size) -> Id {
        let style = Style {
            display: Display::FlowRoot,
            size: viewport_size(viewport),
            ..Default::default()
        };
        let document = self.document;
        let root = self.tree.add(
            document.root(),
            FragmentKind::Viewport,
            None,
            style,
            Content::Container,
        );
        for &child in document.children(document.root()).unwrap_or_default() {
            if let Some(css) = document.computed_style(child)
                && !css.get_display().is_none()
            {
                let child = self.make_box(child, css);
                self.tree.keep_margins_in(child);
                self.tree[root].children.push(child);
            }
        }
        self.principals.insert(document.root(), root);
        root
    }

    pub fn resources(&self) -> Resources<'a> {
        self.cascade.resources()
    }

    /// The box the last update left for an element, unless something that
    /// went into it changed. Boxes inside it may still be rebuilt in place.
    fn kept(&mut self, owner: NodeId, css: &Css) -> Option<Id> {
        let id = *self.principals.get(&owner)?;
        let node = self.tree.boxes.get(id)?;
        if self.dirty.contains(&owner)
            || node.owner != owner
            || node.epoch == self.tree.boxes.epoch
            || !same_boxes(&mut self.tree.alike, &node.css, css)
            // The first legend of a fieldset is sized by its own rules.
            || self.document.html_element(owner) == Some("legend")
        {
            return None;
        }
        if css.get_display().is_list_item() {
            let label = self.marker_label(owner, css);
            if label != self.tree[id].label {
                return None;
            }
        }
        self.tree[id].epoch = self.tree.boxes.epoch;
        self.tree[id].css = Some(css.clone());
        self.tree.anchors.note_moved(id);
        Some(id)
    }

    pub fn make_box(&mut self, owner: NodeId, css: Css) -> Id {
        let id = self
            .kept(owner, &css)
            .unwrap_or_else(|| self.new_box(owner, css));
        let is_layered = self.document.top_layer_order(owner).is_some();
        if is_layered {
            self.tree.anchors.note_layer(owner);
        }
        self.tree[id].in_top_layer =
            is_layered && self.tree[id].style.position == taffy::Position::Fixed;
        self.principals.insert(owner, id);
        self.note_inline(id, false);
        id
    }

    /// Notes whether the element around a box, or around those with `display:
    /// contents`, is an inline one. No fragment shows that, and it can change
    /// around a box that is kept.
    fn note_inline(&mut self, id: Id, pseudo: bool) {
        let document = self.document;
        // Every box with a transform or `preserve-3d` claims these.
        let inline = self.tree[id].claims.fixed && {
            let owner = self.tree[id].owner;
            let first = if pseudo {
                Some(owner)
            } else {
                document.flat_parent(owner)
            };
            std::iter::successors(first, |&node| document.flat_parent(node))
                .filter_map(|node| document.computed_style(node))
                .map(|css| *css.get_display())
                .find(|display| display.inside() != DisplayInside::Contents)
                .is_some_and(|display| {
                    display.outside() == DisplayOutside::Inline
                        && display.inside() == DisplayInside::Flow
                })
        };
        if self.tree[id].in_inline != inline {
            self.tree[id].in_inline = inline;
            self.tree.boxes.mark_stale(id);
        }
    }

    fn new_box(&mut self, owner: NodeId, css: Css) -> Id {
        let movers = std::mem::take(&mut self.movers);
        let align = std::mem::replace(&mut self.align, VerticalAlign::BASELINE);
        let bidi = std::mem::take(&mut self.bidi);
        let struts = std::mem::take(&mut self.struts);
        let groups = std::mem::take(&mut self.groups);
        let id = self.new_box_inside(owner, css);
        self.place_beside_anchors(id);
        self.movers = movers;
        self.align = align;
        self.bidi = bidi;
        self.struts = struts;
        self.groups = groups;
        id
    }

    /// Gives an out-of-flow box what it needs to go by its anchors.
    fn place_beside_anchors(&mut self, id: Id) {
        let node = &self.tree[id];
        let Some(css) = node.css.clone().filter(is_anchored) else {
            return;
        };
        let fallbacks = self
            .cascade
            .position_fallbacks(self.document, node.owner, &css);
        let tree = &mut *self.tree;
        let options = std::iter::once(css).chain(fallbacks).map(|css| {
            let style = Rc::unwrap_or_clone(tree.projected(&css));
            (css, style)
        });
        let anchored = Anchored::new(options);
        self.tree[id].anchored = Some(Box::new(anchored));
    }

    fn new_box_inside(&mut self, owner: NodeId, css: Css) -> Id {
        let css = crate::controls::toggle_style(self.document, owner, css);
        let mut style = self.tree.projected(&css);
        if let Some(plan) =
            crate::controls::build(self.document, self.cascade, self.tree.fonts, owner, &css)
        {
            let mut style = Rc::unwrap_or_clone(style);
            style.item_is_compressible_replaced = true;
            if style.min_size.width.is_auto()
                && matches!(
                    style.size.width.expand(),
                    taffy::style::ExpandedDimension::Percent(_)
                )
            {
                // A percentage-sized replaced control can shrink to the
                // resulting track. Its intrinsic width cannot force that
                // track wider while the percentage is being resolved.
                style.min_size.width = taffy::LengthPercentageAuto::length(0.0);
            }
            return plan.attach(self.tree, owner, css, style);
        }
        let replacement = self.replacement(owner);
        if let Some((mut size, replacement)) = replacement {
            let mut style = Rc::unwrap_or_clone(style);
            style.item_is_replaced = true;
            if matches!(replacement, Replacement::Svg) {
                // SVG width and height attributes are presentation hints and
                // can supply CSS lengths or percentages. A viewBox-only SVG
                // with automatic dimensions fills a definite containing width.
                style.size = style.size.zip_map(
                    taffy::Size {
                        width: self.svg_dimension(owner, "width", size.width),
                        height: self.svg_dimension(owner, "height", size.height),
                    },
                    |css, attribute| {
                        if css == Dimension::AUTO {
                            attribute
                        } else {
                            css
                        }
                    },
                );
                if style.size == taffy::Size::AUTO && size.ratio.is_some() {
                    style.size.width = Dimension::percent(1.0);
                }
            }
            if let Some(ratio) = style.aspect_ratio
                && css.get_position().aspect_ratio.auto
            {
                // `auto` with a ratio, as the size attributes give, is for an
                // element that has none of its own.
                style.aspect_ratio = None;
                // The room for the text of a missing image is no ratio.
                let missing = matches!(
                    replacement,
                    Replacement::BrokenImage | Replacement::EmptyImage
                );
                size.ratio = size.ratio.filter(|_| !missing).or(Some(ratio));
            }
            return self.tree.add(
                owner,
                if matches!(replacement, Replacement::IFrame) {
                    FragmentKind::EmbeddedDocument
                } else {
                    FragmentKind::Replaced
                },
                Some(css),
                style,
                Content::Replaced(Box::new((size, replacement))),
            );
        }
        let is_fieldset = self.document.html_element(owner) == Some("fieldset");
        let is_legend = crate::fieldset::is_rendered_legend(self.document, owner);
        if is_legend && style.size.width == Dimension::AUTO {
            Rc::make_mut(&mut style).size.width = Dimension::fit_content();
        }
        if (is_fieldset || is_legend) && style.display == Display::Block {
            Rc::make_mut(&mut style).display = Display::FlowRoot;
        }
        let id = self.tree.add(
            owner,
            FragmentKind::Box,
            Some(css.clone()),
            style,
            Content::Container,
        );
        self.tree[id].is_fieldset = is_fieldset;
        self.tree[id].footing = match self.document.html_element(owner) {
            Some("button") => Footing::Button,
            Some("input") if self.document.input_kind(owner) == Some(InputKind::Other) => {
                Footing::Border
            }
            Some("progress" | "meter") => Footing::Margin,
            Some("select") => {
                self.tree[id].rows = crate::controls::list_rows(
                    self.document,
                    self.cascade,
                    self.tree.fonts,
                    owner,
                    &css,
                );
                Footing::Margin
            }
            Some("optgroup") => Footing::Group,
            _ => Footing::Text,
        };
        if css.get_display().inside() == DisplayInside::Table {
            let children = self.table_children(owner);
            self.make_table(id, owner, children);
        } else {
            self.fill(id, owner, &css);
            if is_fieldset {
                self.tree.set_legend(id, self.document);
            }
            self.append_backdrop(id, owner);
        }
        id
    }

    /// Builds what is in a box that is not a table.
    fn fill(&mut self, id: Id, owner: NodeId, css: &Css) {
        let inner = self.tree[id].style.display;
        let mut tokens = std::mem::take(&mut self.tokens);
        // Enough for the text of a few inline boxes.
        tokens.reserve(16);
        // Lines among the items of a `-webkit-box` have a box together.
        let flex_or_grid = matches!(inner, Display::Flex | Display::Grid)
            && css.get_display().inside() != DisplayInside::WebkitBox;
        if css.get_display().is_list_item()
            && let Some(label) = self.marker_label(owner, css)
        {
            match self.marker(owner, css, &label) {
                Some((marker, true)) => {
                    self.tree[id].children.push(marker);
                    self.tree[id].has_marker = true;
                }
                Some((marker, false)) => tokens.push(Token::plain_box(marker)),
                None => {}
            }
            self.tree[id].label = Some(label);
        }
        self.append_pseudo(id, owner, PseudoElement::Before, &mut tokens, flex_or_grid);
        let is_option = self.document.html_element(owner) == Some("option");
        if is_option && crate::controls::in_list_box(self.document, owner) {
            self.flush_inline(id, owner, css, &mut tokens);
            crate::controls::add_option_label(self.tree, self.document, id, owner, css.clone());
        } else {
            self.collect_children(owner, css, flex_or_grid, &mut tokens, id, false);
        }
        self.append_pseudo(id, owner, PseudoElement::After, &mut tokens, flex_or_grid);
        if self.tree[id].children.is_empty()
            && !tokens.iter().any(Token::makes_line)
            && crate::text_flow::selectability::is_editing_host(self.document, owner)
        {
            // There is a line to type on.
            tokens.push(Token::Break {
                owner,
                css: css.clone(),
            });
        }
        self.flush_inline(id, owner, css, &mut tokens);
        tokens.clear();
        self.tokens = tokens;
        if flex_or_grid {
            let mut children = std::mem::take(&mut self.tree[id].children);
            children.sort_by_key(|&child| {
                self.tree[child]
                    .css
                    .as_ref()
                    .filter(|_| !matches!(self.tree[child].content, Content::Inline(_)))
                    .map_or(0, |style| *style.get_order())
            });
            self.tree[id].children = children;
        }
    }

    /// Builds what is in a box again. The box itself stays, and what was in it goes
    /// to the caller, with the line in it if that took the place of another one.
    /// Returns `None` for a box that has more to it.
    pub fn refill(&mut self, id: Id, css: &Css) -> Option<(Vec<Id>, Option<Id>)> {
        let node = &self.tree[id];
        let owner = node.owner;
        let rare = node.rare.as_ref();
        let is_plain = node.kind == FragmentKind::Box
            && matches!(node.content, Content::Container)
            && !(node.anonymous || node.has_marker || node.in_top_layer)
            && node.hoisted.is_empty()
            && rare.is_none_or(|rare| {
                rare.stack.is_none()
                    && rare.clamps.is_none()
                    && rare.limits.is_none()
                    && rare.label.is_none()
                    && rare.subgrid.is_none()
                    && rare.anchored.is_none()
                    && rare.legend.is_none()
            })
            && !css.get_display().is_list_item()
            && !is_noted(css)
            && !crate::paint::is_masked(css)
            && node
                .css
                .as_ref()
                .is_some_and(|old| style::servo_arc::Arc::ptr_eq(old, css));
        if !is_plain
            // The first legend in a fieldset stands on its border.
            || matches!(self.document.html_element(owner), Some("fieldset" | "legend" | "option"))
            || self.document.top_layer_order(owner).is_some()
        {
            return None;
        }
        let node = &mut self.tree[id];
        let old = std::mem::take(&mut node.children);
        node.moves_children = false;
        node.floats_pass_line = false;
        self.fill(id, owner, css);
        // The line stands for the one before it until it is laid out.
        let only_line = |tree: &BoxTree<'_>, children: &[Id]| match children {
            &[line] if matches!(tree[line].content, Content::Inline(_)) => Some(line),
            _ => None,
        };
        let old_line = only_line(self.tree, &old);
        let line = only_line(self.tree, &self.tree[id].children).filter(|_| old_line.is_some());
        if let (Some(old), Some(new)) = (old_line, line) {
            // Another text in it is another place for a caret.
            let texts = |id: Id| match &self.tree[id].content {
                Content::Inline(inline) => inline.shared_sources().map(|(_, sources)| {
                    let nodes = sources.nodes().map(|(node, _)| node);
                    nodes.collect::<SmallVec<[NodeId; 4]>>()
                }),
                _ => None,
            };
            let same_texts = texts(new).is_some_and(|new| Some(new) == texts(old));
            let (mut placed, mut flow) = Default::default();
            if let Content::Inline(inline) = &mut self.tree[old].content {
                placed = std::mem::take(&mut inline.placed);
                flow = inline.flow.take_if(|_| same_texts);
            }
            if let Content::Inline(inline) = &mut self.tree[new].content {
                inline.placed = placed;
                inline.flow = flow;
            }
            if let Some(rare) = &mut self.tree[id].rare
                && let Some(reach) = &mut rare.reach
            {
                let changing = reach.changing.iter_mut();
                changing
                    .filter(|child| **child == old)
                    .for_each(|child| *child = new);
            }
            let old = &mut self.tree[old];
            let (cache, asked) = (std::mem::take(&mut old.cache), old.asked.take());
            let (layout, baselines, shown) = (old.layout, old.baselines, old.shown);
            let new = &mut self.tree[new];
            (new.cache, new.asked) = (cache, asked);
            (new.layout, new.baselines) = (layout, baselines);
            if shown.is_some() {
                new.shown = shown;
            }
        }
        Some((old, line))
    }

    /// An element in the top layer has its backdrop in its own box, which comes
    /// and goes with it. Layout and paint take it out to the viewport.
    fn append_backdrop(&mut self, id: Id, owner: NodeId) {
        if self.document.top_layer_order(owner).is_none() {
            return;
        }
        let backdrop = PseudoElement::Backdrop;
        let css = self
            .cascade
            .computed_style(self.document, owner, Some(&backdrop));
        let Some(css) = css.filter(|css| !css.get_display().is_none()) else {
            return;
        };
        let mut style = Rc::unwrap_or_clone(self.tree.projected(&css));
        // Nothing in the top layer is in the flow, or scrolls the page.
        style.position = taffy::Position::Fixed;
        // Without insets it is in the corner of the viewport.
        let zero = taffy::LengthPercentageAuto::length(0.0);
        if style.inset.left.is_auto() && style.inset.right.is_auto() {
            style.inset.left = zero;
        }
        if style.inset.top.is_auto() && style.inset.bottom.is_auto() {
            style.inset.top = zero;
        }
        let child = self.tree.add(
            owner,
            FragmentKind::Backdrop,
            Some(css),
            style,
            Content::Container,
        );
        self.tree[child].in_top_layer = true;
        self.tree[id].children.push(child);
    }

    /// Collects a node's children into `parent`. Table rows, row groups and
    /// cells outside a table, with the whitespace between them, get an
    /// anonymous table: an inline one when `inline` says the children are in
    /// an inline box (CSS 2.1 § 17.2.1).
    fn collect_children(
        &mut self,
        owner: NodeId,
        css: &Css,
        flex_grid: bool,
        tokens: &mut Vec<Token<'a>>,
        parent: Id,
        inline: bool,
    ) {
        // Boxes follow the flat tree: a shadow host renders its shadow tree,
        // and a slot its assigned nodes or else its own children.
        let document = self.document;
        let children = document.flat_children(owner);
        let mut index = 0;
        while index < children.len() {
            if flex_grid || !self.is_table_part(children[index]) {
                self.collect(
                    children[index],
                    owner,
                    css,
                    flex_grid,
                    tokens,
                    parent,
                    inline,
                );
                index += 1;
                continue;
            }
            let mut end = index + 1;
            let mut scan = end;
            while scan < children.len() {
                if self.is_table_part(children[scan]) {
                    scan += 1;
                    end = scan;
                } else if self.is_space(children[scan]) {
                    scan += 1;
                } else {
                    break;
                }
            }
            let run = children[index..end]
                .iter()
                .copied()
                .filter(|&child| !self.is_space(child))
                .collect();
            self.anonymous_table(owner, css, run, tokens, parent, inline);
            index = end;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect(
        &mut self,
        owner: NodeId,
        style_owner: NodeId,
        css: &Css,
        flex_grid: bool,
        tokens: &mut Vec<Token<'a>>,
        parent: Id,
        inline: bool,
    ) {
        if self.document.is_text(owner) {
            let document = self.document;
            if let Some(units) = document.text(owner) {
                tokens.push(Token::Text {
                    owner,
                    style_owner,
                    css: css.clone(),
                    units: units.into(),
                    from: 0,
                    letter: None,
                });
            }
            return;
        }
        let Some(style) = self.document.computed_style(owner) else {
            return;
        };
        let display = *style.get_display();
        if display.is_none() {
            return;
        }
        if display.inside() == DisplayInside::Contents {
            // What it generates is there in spite of that.
            self.append_pseudo(parent, owner, PseudoElement::Before, tokens, flex_grid);
            self.collect_children(owner, &style, flex_grid, tokens, parent, inline);
            self.append_pseudo(parent, owner, PseudoElement::After, tokens, flex_grid);
        } else if self.document.html_element(owner) == Some("br") {
            tokens.push(Token::Break { owner, css: style });
        } else if !flex_grid
            && matches!(
                style.get_box().position,
                style::computed_values::position::T::Absolute
                    | style::computed_values::position::T::Fixed
            )
            && self.stays_on_line(&style, tokens)
        {
            let block = was_block(&style);
            let id = self.make_box(owner, style);
            tokens.push(Token::Positioned { id, block });
        } else if !flex_grid
            && style.get_box().float.is_floating()
            && (inline || self.lets_float(parent))
        {
            let id = self.make_box(owner, style);
            self.fit_into(id, parent);
            self.float_in(id, parent, true);
            tokens.push(Token::Float(id));
        } else if flex_grid || display.outside() != DisplayOutside::Inline {
            let in_flow = !matches!(
                style.get_box().position,
                style::computed_values::position::T::Absolute
                    | style::computed_values::position::T::Fixed
            );
            let count = self.tree[parent].children.len();
            self.flush_parent_inline(parent, tokens);
            if inline
                && in_flow
                && let Some(&before) = self.tree[parent].children.get(count)
                && let Content::Inline(before) = &mut self.tree[before].content
            {
                before.goes_on = true;
            }
            let child = self.make_box(owner, style);
            self.fit_into(child, parent);
            let movers = if in_flow { &*self.movers } else { &[] };
            self.tree.move_with(child, movers);
            self.tree[parent].moves_children |= !movers.is_empty();
            self.tree[parent].children.push(child);
        } else if display.inside() != DisplayInside::Flow
            || self.is_replaced(owner)
            || matches!(
                self.document.html_element(owner),
                Some("input" | "select" | "textarea")
            )
        {
            let child = self.make_box(owner, style);
            tokens.push(self.atomic(child, css, self.is_replaced(owner).then_some(owner)));
        } else {
            let relative = crate::relative::is_relative(&style)
                || crate::paint::groups_inline(&style)
                || is_noted(&style);
            if relative {
                let taffy = self.tree.projected(&style);
                let mover = Mover::new(owner, style.clone(), Rc::unwrap_or_clone(taffy));
                tokens.push(Token::Relative(mover.clone()));
                self.movers.push(mover);
            }
            let open = tokens.len();
            tokens.push(Token::Open(owner));
            let around = self.align;
            let aligned_in = AlignedIn {
                css: css.clone(),
                outer: around,
            };
            self.align = self.tree.aligned(&style, &aligned_in);
            let has_own_height = !crate::paint::shares_lines(css, &style);
            // Its lines are as high as it needs, also where only others have text.
            if has_own_height && (goes_by_height(self.align) || self.has_elements(owner)) {
                let id = self.groups.last().map_or(0, |group| group.id) + 1;
                self.groups.push(Grouped {
                    id,
                    owner,
                    css: style.clone(),
                    around: aligned_in,
                });
                self.align = VerticalAlign {
                    group: id,
                    ..VerticalAlign::BASELINE
                };
            }
            if self.align != around {
                tokens.push(Token::Align(self.align));
            }
            // Text in it makes its lines high enough.
            let mark = Mark {
                empty: false,
                align: self.align,
                is_strut: has_own_height && !self.has_text(owner),
            };
            self.struts.open.push(OpenStrut {
                owner,
                css: style.clone(),
                mark: Mark {
                    is_strut: has_own_height,
                    ..mark
                },
            });
            let start = tokens.len();
            let before = (tokens.len(), self.tree[parent].children.len());
            let controls = bidi_controls(&style);
            if let Some((enter, _)) = controls {
                tokens.push(Token::Bidi(enter));
                self.bidi.push(enter);
            }
            let edge_style =
                crate::paint::has_inline_box(&style).then(|| self.tree.projected(&style));
            if let Some(edge_style) = &edge_style {
                self.inline_edge(owner, &style, edge_style, true, tokens);
            }
            self.append_pseudo(parent, owner, PseudoElement::Before, tokens, flex_grid);
            self.collect_children(owner, &style, flex_grid, tokens, parent, true);
            self.append_pseudo(parent, owner, PseudoElement::After, tokens, flex_grid);
            if let Some(edge_style) = &edge_style {
                self.inline_edge(owner, &style, edge_style, false, tokens);
            }
            if let Some(strut) = self.struts.open.pop()
                && !matches!(tokens.get(open), Some(Token::Open(node)) if *node == owner)
            {
                self.stand_on_line(&strut, tokens);
            }
            if self.align != around {
                self.align = around;
                tokens.push(Token::Align(around));
            }
            // Without an edge on a line, nothing else says how far it reaches.
            let is_padded_above = edge_style
                .as_ref()
                .is_some_and(|style| has_edges(style, false) && !has_edges(style, true));
            // A block in it ends the line, and the tokens start again.
            let inside = &tokens[before.0.min(tokens.len())..];
            let added = &self.tree[parent].children[before.1..];
            if inside.iter().all(Token::takes_no_place)
                && added
                    .iter()
                    .map(|&child| &self.tree[child].style)
                    .all(|style| style.position.is_out_of_flow() || style.float.is_floated())
            {
                // With an out-of-flow box in it, it goes along with that one.
                let opened = inside
                    .iter()
                    .any(|token| matches!(token, Token::Positioned { .. } | Token::Float(_)));
                let mark = Mark {
                    empty: true,
                    ..mark
                };
                let id = self.inline_mark(owner, &style, mark);
                tokens.push(Token::Mark { id, opened });
            } else if (mark.is_strut || is_padded_above)
                && matches!(tokens.get(open), Some(Token::Open(node)) if *node == owner)
            {
                // The last line of the box needs the same as the first one.
                let id = self.inline_mark(owner, &style, mark);
                tokens.push(Token::Mark { id, opened: false });
                let id = self.inline_mark(owner, &style, mark);
                tokens.insert(start, Token::Strut(id));
            }
            use style::computed_values::text_wrap_mode::T as TextWrapMode;
            let wraps = |css: &Css| css.get_inherited_text().text_wrap_mode == TextWrapMode::Wrap;
            tokens.push(Token::Close {
                wraps: wraps(css) && !wraps(&style),
            });
            if let Some((_, exit)) = controls {
                tokens.push(Token::Bidi(exit));
                self.bidi.pop();
            }
            if relative {
                self.movers.pop();
                tokens.push(Token::EndRelative);
            }
        }
    }

    /// Whether an absolutely positioned box is part of the line it is on. A
    /// block-level one among inline content is, so that the text around it
    /// does not break, as is one that a relative inline box can contain.
    fn stays_on_line(&self, css: &Css, tokens: &[Token<'a>]) -> bool {
        !was_block(css)
            || self.movers.iter().any(Mover::is_relative)
            || tokens.iter().any(|token| match token {
                Token::Box { id, .. } => !self.generates_nothing(*id),
                _ => token.is_content(),
            })
    }

    /// Fits a finished child into the box around it.
    pub fn fit_into(&mut self, child: Id, parent: Id) {
        self.float_in(child, parent, self.lets_float(parent));
    }

    /// Whether what is right in a box can float. An inline box in it can have floats
    /// all the same, which only a `-webkit-box` has on its lines.
    fn lets_float(&self, id: Id) -> bool {
        !matches!(self.tree[id].style.display, Display::Flex | Display::Grid)
    }

    /// The direction of the box around it gives the side of a box that floats
    /// to the start or end. In a flex or grid box nothing floats.
    pub(crate) fn float_in(&mut self, child: Id, parent: Id, floats: bool) {
        let around = &self.tree[parent].style;
        let rtl = around.direction.is_rtl();
        let node = &mut self.tree[child];
        let Some(css) = &node.css else {
            return;
        };
        let (float, clear) = if floats {
            let css = css.get_box();
            (
                crate::css::float(css.float, rtl),
                crate::css::clear(css.clear, rtl),
            )
        } else {
            (taffy::Float::None, taffy::Clear::None)
        };
        if (node.style.float, node.style.clear) != (float, clear) {
            let style = Rc::make_mut(&mut node.style);
            (style.float, style.clear) = (float, clear);
            // The box can be one from before with another box around it.
            self.tree[child].escapes = crate::stacks::escapes(self.tree, child);
        }
    }

    pub(crate) fn inline_edge(
        &mut self,
        owner: NodeId,
        css: &Css,
        style: &Rc<Style<style::Atom>>,
        start: bool,
        tokens: &mut Vec<Token<'a>>,
    ) {
        let left = start != style.direction.is_rtl();
        let has_edge = |left: bool| {
            let (padding, border, margin) = if left {
                (style.padding.left, style.border.left, style.margin.left)
            } else {
                (style.padding.right, style.border.right, style.margin.right)
            };
            padding != taffy::LengthPercentage::ZERO
                || border != taffy::LengthPercentage::ZERO
                || (margin != taffy::LengthPercentageAuto::ZERO
                    && margin != taffy::LengthPercentageAuto::AUTO)
        };
        if !has_edge(left) {
            if has_edge(!left) {
                tokens.push(Token::NoEdge { start });
            }
            return;
        }
        let edge = self.tree.add(
            owner,
            FragmentKind::Box,
            Some(css.clone()),
            Rc::clone(style),
            Content::InlineEdge(left),
        );
        self.tree[edge].claims = taffy::ContainingBlockClaims::NONE;
        tokens.push(Token::Edge {
            id: edge,
            start,
            mark: None,
        });
    }

    /// Puts the edges of inline boxes on their sides in a paragraph with text
    /// or boxes from right to left. Others have them in the order of the text.
    fn turn_edges(&mut self, css: &Css, tokens: &mut [Token<'a>]) {
        if !tokens
            .iter()
            .any(|token| matches!(token, Token::Edge { .. }))
        {
            return;
        }
        let base = vellium_text::base_direction(*css.get_direction(), *css.get_unicode_bidi());
        let right_to_left = |token: &Token| match token {
            Token::Edge { id, .. } => self.tree[*id].style.direction.is_rtl(),
            Token::Text { units, .. } => units.iter().any(|&unit| is_from_right(unit)),
            Token::Bidi(controls) => controls.encode_utf16().any(is_from_right),
            _ => false,
        };
        if base != parley::BaseDirection::Rtl && !tokens.iter().any(right_to_left) {
            return;
        }
        let mut text = String::new();
        // The boxes, each with the tokens at its two ends, and the open ones.
        let mut boxes: Vec<(vellium_text::EdgedBox, [Option<usize>; 2])> = Vec::new();
        let mut open = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            let start = match token {
                Token::Text { units, .. } => {
                    text.push_str(&String::from_utf16_lossy(units));
                    continue;
                }
                Token::Break { .. } => {
                    text.push('\n');
                    continue;
                }
                Token::Box { .. } => {
                    text.push('\u{fffc}');
                    continue;
                }
                Token::Bidi(controls) => {
                    text.push_str(controls);
                    continue;
                }
                Token::Edge { start, .. } | Token::NoEdge { start } => *start,
                _ => continue,
            };
            if start {
                open.push(boxes.len());
            }
            let known = if start { None } else { open.pop() };
            let known = known.unwrap_or_else(|| {
                let edged = vellium_text::EdgedBox {
                    start: None,
                    end: None,
                    rtl: false,
                };
                boxes.push((edged, [None; 2]));
                boxes.len() - 1
            });
            let (edged, ends) = &mut boxes[known];
            ends[usize::from(!start)] = Some(index);
            if start {
                edged.start = Some(text.len());
            } else {
                edged.end = Some(text.len());
            }
            if let Token::Edge { id, .. } = token {
                edged.rtl = self.tree[*id].style.direction.is_rtl();
            }
        }
        let edged: Vec<_> = boxes.iter().map(|(edged, _)| *edged).collect();
        let sides = vellium_text::edge_sides(&text, base, &edged);
        for ((edged, ends), sides) in boxes.into_iter().zip(sides) {
            if sides.left_first == edged.rtl {
                self.swap_edges(tokens, ends);
            }
            for (end, side) in ends.into_iter().zip(sides.marks) {
                if let Some(Token::Edge { mark, .. }) = end.map(|end| &mut tokens[end]) {
                    *mark = side;
                }
            }
        }
    }

    /// Has the tokens at the ends of an inline box stand for the other edges.
    fn swap_edges(&mut self, tokens: &mut [Token<'a>], ends: [Option<usize>; 2]) {
        let mut edges = ends.map(|end| match end.map(|end| &tokens[end]) {
            Some(&Token::Edge { id, .. }) => Some(id),
            _ => None,
        });
        if let [Some(first), Some(last)] = ends {
            if edges.iter().any(Option::is_none) {
                // The only edge goes to the other end.
                tokens.swap(first, last);
                for (place, first) in [(first, true), (last, false)] {
                    if let Token::Edge { start, .. } | Token::NoEdge { start } = &mut tokens[place]
                    {
                        *start = first;
                    }
                }
                return;
            }
        } else {
            // What goes on in another paragraph keeps its edges in order.
            edges = [None; 2];
        }
        for edge in edges.into_iter().flatten() {
            if let Content::InlineEdge(left) = &mut self.tree[edge].content {
                *left = !*left;
            }
        }
    }

    /// Makes the line that a block began or ends as high as an inline box
    /// needs that goes on around the block.
    fn stand_on_line(&mut self, strut: &OpenStrut, tokens: &mut Vec<Token<'a>>) {
        let is_open = |token: &Token| matches!(token, Token::Open(owner) if *owner == strut.owner);
        let is_carried =
            |token: &&Token| matches!(token, Token::Relative(_) | Token::Align(_) | Token::Bidi(_));
        let opened = tokens.iter().rposition(is_open);
        let start = opened.map_or_else(
            || tokens.iter().take_while(is_carried).count(),
            |open| open + 1,
        );
        let mark = Mark {
            empty: tokens[start..].iter().all(Token::takes_no_place),
            ..strut.mark
        };
        if !mark.empty && (opened.is_none() || !self.has_text(strut.owner)) {
            let id = self.inline_mark(strut.owner, &strut.css, mark);
            tokens.insert(start, Token::Strut(id));
            self.struts.placed.push(id);
        }
        let id = self.inline_mark(strut.owner, &strut.css, mark);
        tokens.push(Token::Mark { id, opened: false });
        self.struts.placed.push(id);
    }

    /// The groups of the paragraph that ends. Those that are open go on.
    fn take_groups(&mut self) -> Vec<Grouped> {
        let groups = std::mem::take(&mut self.groups);
        let mut open = self.align.group;
        for group in groups.iter().rev() {
            if group.id == open {
                open = group.around.outer.group;
                self.groups.push(group.clone());
            }
        }
        self.groups.reverse();
        groups
    }

    /// Finishes a line that a block ends.
    fn stand_all_on_line(&mut self, tokens: &mut Vec<Token<'a>>) {
        if self.struts.open.is_empty() && self.struts.placed.is_empty() {
            return;
        }
        let struts = std::mem::take(&mut self.struts.open);
        let makes_line = tokens.iter().any(Token::makes_line);
        if makes_line {
            for strut in &struts {
                self.stand_on_line(strut, tokens);
            }
        }
        self.struts.open = struts;
        let placed = std::mem::take(&mut self.struts.placed);
        if !makes_line && !placed.is_empty() {
            tokens.retain(|token| match token {
                Token::Strut(id) | Token::Mark { id, .. } => !placed.contains(id),
                _ => true,
            });
            for id in placed {
                self.tree.boxes.remove(id);
            }
        }
    }

    /// Keeps the place of an inline box with nothing in it, such as an empty
    /// `<span>` that a page measures or observes.
    fn inline_mark(&mut self, owner: NodeId, css: &Css, content: Mark) -> Id {
        let mark = self.tree.add(
            owner,
            FragmentKind::Box,
            Some(css.clone()),
            Style::default(),
            Content::InlineMark(Box::new(content)),
        );
        self.tree[mark].claims = taffy::ContainingBlockClaims::NONE;
        mark
    }

    /// Whether an element has text right in it.
    fn has_text(&self, owner: NodeId) -> bool {
        let children = self.document.flat_children(owner);
        children
            .iter()
            .any(|&child| self.document.text(child).is_some() && !self.is_space(child))
    }

    fn has_elements(&self, owner: NodeId) -> bool {
        let children = self.document.flat_children(owner);
        children
            .iter()
            .any(|&child| self.document.text(child).is_none())
    }

    fn append_pseudo(
        &mut self,
        parent: Id,
        owner: NodeId,
        pseudo: PseudoElement,
        tokens: &mut Vec<Token<'a>>,
        blockified: bool,
    ) {
        let Some(child) = self.make_pseudo(owner, pseudo) else {
            return;
        };
        let css = self.tree[child].css.clone().expect("a styled box");
        let floats = !blockified && (self.tree[parent].owner != owner || self.lets_float(parent));
        self.float_in(child, parent, floats);
        self.note_inline(child, true);
        if !blockified
            && css.get_box().position.is_absolutely_positioned()
            && self.stays_on_line(&css, tokens)
        {
            let block = was_block(&css);
            tokens.push(Token::Positioned { id: child, block });
        } else if floats && css.get_box().float.is_floating() {
            tokens.push(Token::Float(child));
        } else if blockified || css.get_display().outside() != DisplayOutside::Inline {
            self.flush_parent_inline(parent, tokens);
            self.tree[parent].children.push(child);
        } else {
            let around = self.document.computed_style(owner);
            let token = match &around {
                Some(around) => self.atomic(child, around, None),
                None => Token::plain_box(child),
            };
            // Spaces at its ends collapse with those around it on the line, so they
            // are there and not in the box.
            let [first, last] = outer_spaces(&css);
            let around = around.as_ref().unwrap_or(&css);
            let space = |there: bool| {
                there.then(|| Token::Text {
                    owner: NodeId::NONE,
                    style_owner: owner,
                    css: around.clone(),
                    units: (&[0x20]).into(),
                    from: 0,
                    letter: None,
                })
            };
            tokens.extend(space(first));
            tokens.push(token);
            tokens.extend(space(last));
        }
    }

    /// The box of a `::before` or `::after`, if there is one.
    fn make_pseudo(&mut self, owner: NodeId, pseudo: PseudoElement) -> Option<Id> {
        let css = self.document.pseudo_style(owner, pseudo)?;
        let CssContent::Items(content) = css.get_content() else {
            return None;
        };
        if css.get_display().is_none() {
            return None;
        }
        let text = generated_string(&content.items[..content.alt_start]);
        let kind = match pseudo {
            PseudoElement::Before => FragmentKind::Before,
            PseudoElement::After => FragmentKind::After,
            _ => unreachable!("generated content slot"),
        };
        let mut tokens_of = Self::generated_text(owner, &css, &text);
        let is_inline = is_inline(&css);
        if is_inline && tokens_of.is_empty() {
            let style = self.tree.projected(&css);
            if has_edges(&style, true) {
                // The line is as high as for text in it.
                tokens_of.push(Token::Break {
                    owner,
                    css: css.clone(),
                });
            }
        }
        let child = self.generated_box(owner, kind, &css, tokens_of);
        if is_inline {
            // An inline box has no sizes, only margins at its sides, and does not clip.
            let style = Rc::make_mut(&mut self.tree[child].style);
            style.margin.top = taffy::LengthPercentageAuto::ZERO;
            style.margin.bottom = taffy::LengthPercentageAuto::ZERO;
            style.size = taffy::Size::AUTO;
            style.min_size = taffy::Size::AUTO;
            style.max_size = taffy::Size::AUTO;
            style.aspect_ratio = None;
            style.overflow = taffy::Point {
                x: taffy::Overflow::Visible,
                y: taffy::Overflow::Visible,
            };
        }
        self.place_beside_anchors(child);
        Some(child)
    }

    /// A box on a line, in inline boxes of which the innermost has the style
    /// `around`.
    fn atomic(&self, id: Id, around: &Css, replaced: Option<NodeId>) -> Token<'a> {
        Token::Box {
            id,
            replaced,
            around: Some(AlignedIn {
                css: around.clone(),
                outer: self.align,
            }),
        }
    }

    pub(crate) fn generated_text(owner: NodeId, css: &Css, text: &str) -> Vec<Token<'a>> {
        let text = (!text.is_empty()).then(|| Token::Text {
            owner,
            style_owner: owner,
            css: css.clone(),
            units: text.encode_utf16().collect::<Vec<_>>().into(),
            from: 0,
            letter: None,
        });
        text.into_iter().collect()
    }

    pub(crate) fn generated_box(
        &mut self,
        owner: NodeId,
        kind: FragmentKind,
        css: &Css,
        mut tokens: Vec<Token<'a>>,
    ) -> Id {
        let movers = std::mem::take(&mut self.movers);
        let align = std::mem::replace(&mut self.align, VerticalAlign::BASELINE);
        let bidi = std::mem::take(&mut self.bidi);
        let struts = std::mem::take(&mut self.struts);
        let groups = std::mem::take(&mut self.groups);
        let style = self.tree.projected(css);
        let id = self
            .tree
            .add(owner, kind, Some(css.clone()), style, Content::Container);
        self.flush_inline(id, owner, css, &mut tokens);
        self.movers = movers;
        self.align = align;
        self.bidi = bidi;
        self.struts = struts;
        self.groups = groups;
        id
    }

    /// Takes out generated content with nothing in it where nothing else makes a line.
    fn leave_out_empty(&mut self, tokens: &mut Vec<Token>) {
        let empty = |token: &Token| match token {
            Token::Box { id, .. } if self.generates_nothing(*id) => Some(*id),
            _ => None,
        };
        let makes_line = |token: &Token| token.makes_line() && empty(token).is_none();
        if !tokens.iter().any(|token| empty(token).is_some()) || tokens.iter().any(makes_line) {
            return;
        }
        let ids: Vec<_> = tokens.iter().filter_map(empty).collect();
        tokens.retain(|token| !matches!(token, Token::Box { id, .. } if ids.contains(id)));
        for id in ids {
            self.tree.boxes.remove(id);
        }
    }

    /// Whether inline generated content wraps with the text beside it as one word, and is
    /// before that text. Chromium looks at all of it together, but this is a box.
    fn joins_text(&self, id: Id) -> Option<bool> {
        let node = &self.tree[id];
        let is_first = match node.kind {
            FragmentKind::Before => true,
            FragmentKind::After => false,
            _ => return None,
        };
        let css = node.css.as_ref().filter(|css| is_inline(css))?;
        let CssContent::Items(content) = css.get_content() else {
            return None;
        };
        let text = generated_string(&content.items[..content.alt_start]);
        let mut chars = text.chars();
        let beside = match is_first {
            true => chars.last(),
            false => chars.next(),
        };
        beside.is_none_or(joins_words).then_some(is_first)
    }

    /// Whether a box is an inline `::before` or `::after` with no content and no edges.
    fn generates_nothing(&self, id: Id) -> bool {
        let node = &self.tree[id];
        matches!(node.kind, FragmentKind::Before | FragmentKind::After)
            && node.children.is_empty()
            && !has_edges(&node.style, true)
            && node.css.as_ref().is_some_and(|css| {
                let collapses = css.get_inherited_text().white_space_collapse
                    == style::computed_values::white_space_collapse::T::Collapse;
                let is_space = |text: &str| match collapses {
                    true => text.chars().all(|ch| matches!(ch, ' ' | '\t' | '\n')),
                    false => text.is_empty(),
                };
                let is_text = match css.get_content() {
                    CssContent::Items(content) => content.items[..content.alt_start]
                        .iter()
                        .any(|item| !matches!(item, ContentItem::String(text) if is_space(text))),
                    _ => false,
                };
                !is_text && is_inline(css)
            })
    }

    fn flush_parent_inline(&mut self, parent: Id, tokens: &mut Vec<Token<'a>>) {
        let owner = self.tree[parent].owner;
        let css = self.tree[parent]
            .css
            .as_ref()
            .expect("a styled container")
            .clone();
        self.flush_inline(parent, owner, &css, tokens);
    }

    fn flush_inline(&mut self, parent: Id, owner: NodeId, css: &Css, tokens: &mut Vec<Token<'a>>) {
        if tokens.is_empty() {
            return;
        }
        self.part_first_letter(parent, owner, tokens);
        self.leave_out_empty(tokens);
        self.stand_all_on_line(tokens);
        let took_floats = self.take_out_floats(parent, tokens);
        self.turn_edges(css, tokens);
        let mut inline = Inline::new(tokens);
        inline.join_generated(|id| self.joins_text(id));
        let node = &self.tree[parent];
        let has_items = matches!(node.style.display, Display::Flex | Display::Grid);
        inline.continues = !has_items && !self.tree.split_children(parent).1.is_empty();
        inline.groups = self.take_groups();
        inline.is_measured = self.asks_for_width(owner, css);
        // The inline boxes go on after the block that ends this line.
        tokens.extend(self.movers.iter().cloned().map(Token::Relative));
        tokens.extend(self.bidi.iter().copied().map(Token::Bidi));
        if self.align != VerticalAlign::BASELINE {
            tokens.push(Token::Align(self.align));
        }
        if inline.is_empty() {
            return;
        }
        let children = inline.boxes().collect();
        let style = Style {
            display: Display::Block,
            direction: self.tree[parent].style.direction,
            // The `justify-items` of a block is for the boxes in it, not its lines.
            justify_self: (!has_items).then_some(taffy::AlignSelf::STRETCH),
            ..Default::default()
        };
        let id = self.tree.add(
            owner,
            FragmentKind::Line,
            Some(css.clone()),
            style,
            Content::Inline(Box::new(inline)),
        );
        self.tree[id].claims = taffy::ContainingBlockClaims::NONE;
        self.tree[id].children = children;
        self.tree[parent].children.push(id);
        self.tree.note_text(id);
        self.tree[parent].floats_pass_line |= took_floats;
    }

    /// Whether a box goes by how wide the text in it is.
    fn asks_for_width(&self, owner: NodeId, css: &Css) -> bool {
        use style::computed_values::flex_direction::T as Direction;
        if css.get_display().inside() == DisplayInside::TableCell
            || css.get_box().float.is_floating()
        {
            return true;
        }
        let parent = self.document.flat_parent(owner);
        let Some(around) = parent.and_then(|parent| self.document.computed_style(parent)) else {
            return false;
        };
        match around.get_display().inside() {
            DisplayInside::Flex => matches!(
                around.get_position().flex_direction,
                Direction::Row | Direction::RowReverse
            ),
            DisplayInside::Grid => true,
            _ => false,
        }
    }

    /// Floats with no line to be on are blocks like others. Tells whether there
    /// were any.
    fn take_out_floats(&mut self, parent: Id, tokens: &mut Vec<Token<'a>>) -> bool {
        if tokens.iter().any(Token::makes_line) {
            for token in tokens {
                // The line moves it with its inline box.
                if let Token::Float(id) = token {
                    self.tree.move_with(*id, &[]);
                }
            }
            return false;
        }
        if !tokens.iter().any(|token| matches!(token, Token::Float(_))) {
            return false;
        }
        let mut movers = Vec::new();
        let mut floats = Vec::new();
        tokens.retain(|token| {
            match token {
                Token::Relative(mover) => movers.push(mover.clone()),
                Token::EndRelative => {
                    movers.pop();
                }
                Token::Float(id) => {
                    floats.push((*id, movers.clone()));
                    return false;
                }
                _ => {}
            }
            true
        });
        for (id, movers) in floats {
            self.tree.move_with(id, &movers);
            self.tree[parent].moves_children |= !movers.is_empty();
            self.tree[parent].children.push(id);
            self.float_in(id, parent, self.lets_float(parent));
        }
        true
    }

    /// The anonymous table around a run of table parts with no table.
    fn anonymous_table(
        &mut self,
        owner: NodeId,
        css: &Css,
        run: Vec<NodeId>,
        tokens: &mut Vec<Token<'a>>,
        parent: Id,
        inline: bool,
    ) {
        use style::values::specified::box_::Display as CssDisplay;

        let display = if inline {
            CssDisplay::InlineTable
        } else {
            CssDisplay::Table
        };
        let table_css = self.cascade.anonymous_style(css, display);
        let style = self.tree.projected(&table_css);
        let table = self.tree.add(
            owner,
            FragmentKind::Box,
            Some(table_css),
            style,
            Content::Container,
        );
        self.tree[table].anonymous = true;
        let movers = std::mem::take(&mut self.movers);
        let align = std::mem::replace(&mut self.align, VerticalAlign::BASELINE);
        let bidi = std::mem::take(&mut self.bidi);
        let struts = std::mem::take(&mut self.struts);
        let groups = std::mem::take(&mut self.groups);
        self.make_table(table, owner, run);
        self.movers = movers;
        self.align = align;
        self.bidi = bidi;
        self.struts = struts;
        self.groups = groups;
        if inline {
            tokens.push(Token::plain_box(table));
        } else {
            self.flush_parent_inline(parent, tokens);
            self.tree.move_with(table, &self.movers);
            self.tree[parent].moves_children |= !self.movers.is_empty();
            self.tree[parent].children.push(table);
        }
    }

    /// A table part's children, with `display: contents` elements replaced by
    /// their own children.
    fn table_children(&self, owner: NodeId) -> Vec<NodeId> {
        let mut children = Vec::new();
        for &child in self.document.children(owner).unwrap_or_default() {
            match self.document.computed_style(child) {
                Some(css) if css.get_display().is_none() => {}
                Some(css) if css.get_display().inside() == DisplayInside::Contents => {
                    children.extend(self.table_children(child));
                }
                Some(_) => children.push(child),
                None if self.document.is_text(child) => children.push(child),
                None => {}
            }
        }
        children
    }

    fn table_display(&self, node: NodeId) -> Option<DisplayInside> {
        self.document
            .computed_style(node)
            .map(|css| *css.get_display())
            .filter(|display| !display.is_none())
            .map(|display| display.inside())
    }

    fn is_table_part(&self, node: NodeId) -> bool {
        matches!(
            self.table_display(node),
            Some(
                DisplayInside::TableRowGroup
                    | DisplayInside::TableHeaderGroup
                    | DisplayInside::TableFooterGroup
                    | DisplayInside::TableRow
                    | DisplayInside::TableCell
            )
        ) || self.is_caption(node)
    }

    fn is_caption(&self, node: NodeId) -> bool {
        self.document.computed_style(node).is_some_and(|css| {
            !css.get_display().is_none()
                && css.get_display().outside() == DisplayOutside::TableCaption
        })
    }

    /// Whether a node is a text node of collapsible whitespace only.
    fn is_space(&self, node: NodeId) -> bool {
        is_space(self.document, node)
    }

    /// Builds a table from its children. One with captions gets a box inside
    /// for its rows and columns.
    fn make_table(&mut self, table: Id, owner: NodeId, children: Vec<NodeId>) {
        use style::computed_values::caption_side::T as CaptionSide;

        let (captions, children): (Vec<_>, _) = children
            .into_iter()
            .partition(|&node| self.is_caption(node));
        if captions.is_empty() {
            return self.make_grid(table, owner, children);
        }
        let node = &self.tree[table];
        let css = node.css.clone();
        let style = Style {
            position: taffy::Position::Static,
            margin: taffy::Rect::<taffy::LengthPercentageAuto>::ZERO,
            ..Style::clone(&node.style)
        };
        let grid = self
            .tree
            .add(owner, FragmentKind::Box, css, style, Content::Container);
        self.tree[grid].anonymous = true;
        self.tree[grid].claims = taffy::ContainingBlockClaims::NONE;
        self.make_grid(grid, owner, children);
        let (padding, border) = {
            let style = &self.tree[grid].style;
            (style.padding, style.border)
        };
        let node = &mut self.tree[table];
        node.content = Content::Captioned;
        let style = Rc::make_mut(&mut node.style);
        // The height is that of the rows. The captions add to it.
        style.size.height = Dimension::AUTO;
        style.min_size.height = taffy::LengthPercentageAuto::AUTO;
        style.max_size.height = taffy::LengthPercentageAuto::AUTO;
        style.aspect_ratio = None;
        style.overflow = taffy::Point {
            x: taffy::Overflow::Visible,
            y: taffy::Overflow::Visible,
        };
        style.padding = padding;
        style.border = border;
        let mut above = Vec::new();
        let mut below = Vec::new();
        for caption in captions {
            let Some(css) = self.document.computed_style(caption) else {
                continue;
            };
            let side = match *css.get_caption_side() {
                CaptionSide::Top => &mut above,
                CaptionSide::Bottom => &mut below,
            };
            side.push(self.make_box(caption, css));
        }
        above.push(grid);
        above.append(&mut below);
        self.tree[table].children = above;
    }

    /// Builds a table's rows and cells from its children. Content that is
    /// not a table part goes into anonymous cells, and cells outside a row
    /// into anonymous rows.
    fn make_grid(&mut self, table: Id, owner: NodeId, children: Vec<NodeId>) {
        use style::computed_values::{
            border_collapse::T as BorderCollapse, table_layout::T as TableLayout,
        };

        let css = self.tree[table].css.clone().expect("table style");
        let collapse = *css.get_border_collapse() == BorderCollapse::Collapse;
        let spacing = if collapse {
            taffy::Size::ZERO
        } else {
            let spacing = &css.get_border_spacing().0;
            taffy::Size {
                width: spacing.width.0.px(),
                height: spacing.height.0.px(),
            }
        };
        let fixed = *css.get_table_layout() == TableLayout::Fixed;
        if collapse {
            // A table whose borders collapse has no padding.
            Rc::make_mut(&mut self.tree[table].style).padding =
                taffy::Rect::<taffy::LengthPercentage>::ZERO;
        }

        // The first header group comes first and the first footer group last.
        let header = children
            .iter()
            .copied()
            .find(|&node| self.table_display(node) == Some(DisplayInside::TableHeaderGroup));
        let footer = children
            .iter()
            .copied()
            .find(|&node| self.table_display(node) == Some(DisplayInside::TableFooterGroup));
        let ordered: Vec<NodeId> = header
            .into_iter()
            .chain(
                children
                    .iter()
                    .copied()
                    .filter(|&node| Some(node) != header && Some(node) != footer),
            )
            .chain(footer)
            .collect();
        // A change in one of the other children does not reach the table.
        let is_group = |&&node: &&NodeId| {
            matches!(
                self.table_display(node),
                Some(
                    DisplayInside::TableRowGroup
                        | DisplayInside::TableHeaderGroup
                        | DisplayInside::TableFooterGroup
                )
            )
        };
        let groups = children.iter().filter(is_group);
        let inside = groups.map(|&node| self.document.children(node).map_or(0, <[_]>::len));
        let count = children.len() + inside.sum::<usize>();
        let mut grid = TableGrid {
            collapse,
            is_long: count >= LONG_TABLE,
            ..TableGrid::default()
        };
        self.table_columns(&mut grid, &children);
        self.column_boxes(table, &grid);
        let is_own = self
            .document
            .computed_style(owner)
            .is_some_and(|css| css.get_display().inside() == DisplayInside::Table);
        if is_own && header.is_none() {
            let before = (owner, PseudoElement::Before);
            self.generated_item(table, &mut grid, before, &css, Some(None));
        }
        for node in ordered {
            if is_own && Some(node) == footer {
                let after = (owner, PseudoElement::After);
                self.generated_item(table, &mut grid, after, &css, Some(None));
            }
            match self.table_display(node) {
                Some(
                    DisplayInside::TableRowGroup
                    | DisplayInside::TableHeaderGroup
                    | DisplayInside::TableFooterGroup,
                ) => {
                    self.end_anonymous_cell(table, &mut grid);
                    grid.end_group();
                    let group = grid.parts.len();
                    let group_css = self.document.computed_style(node).expect("styled group");
                    grid.parts.push(crate::table::Part {
                        owner: node,
                        rows: grid.rows.len()..grid.rows.len(),
                        is_group: true,
                        is_body: Some(node) != header && Some(node) != footer,
                        height: self.tree.projected(&group_css).size.height,
                    });
                    grid.hides_group = crate::paint::is_collapsed(&group_css);
                    let around = grid.around(table);
                    grid.group_box = self.part_box(&mut grid, group, node, &group_css, around);
                    let generated = |pseudo| (node, pseudo);
                    let before = generated(PseudoElement::Before);
                    self.generated_item(table, &mut grid, before, &group_css, Some(Some(group)));
                    for child in self.table_children(node) {
                        self.table_item(table, &mut grid, child, node, &group_css, Some(group));
                    }
                    let after = generated(PseudoElement::After);
                    self.generated_item(table, &mut grid, after, &group_css, Some(Some(group)));
                    self.end_anonymous_cell(table, &mut grid);
                    grid.end_group();
                }
                _ => self.table_item(table, &mut grid, node, owner, &css, None),
            }
            if is_own && Some(node) == header {
                let before = (owner, PseudoElement::Before);
                self.generated_item(table, &mut grid, before, &css, Some(None));
            }
        }
        if is_own && footer.is_none() {
            let after = (owner, PseudoElement::After);
            self.generated_item(table, &mut grid, after, &css, Some(None));
        }
        self.end_anonymous_cell(table, &mut grid);
        grid.end_group();
        let parts: Vec<_> = grid.parts.iter().map(|part| part.owner).collect();
        // Columns at the end with no cell and no size take no room, except in
        // a fixed layout.
        if !fixed || css.get_position().width.is_auto() {
            let used = grid.column_sizes.iter().rposition(|sizes| !sizes.is_auto());
            grid.column_sizes.truncate(used.map_or(0, |last| last + 1));
        }
        grid.columns = grid.columns.max(grid.column_sizes.len());
        if !fixed || css.get_position().width.is_auto() {
            grid.merge_columns();
        }
        let hidden = grid.hidden_tracks();
        self.tree[table].content = Content::Table(Box::new(crate::table::Table {
            spacing,
            least_width: 0.0,
            fixed,
            rows: grid.rows,
            cells: grid.cells,
            columns: grid.columns,
            is_long: grid.is_long,
            column_sizes: grid.column_sizes,
            column_parts: grid.column_parts,
            parts: grid.parts,
            boxes: grid.boxes,
            collapsed: None,
            hidden,
            tracks: Default::default(),
        }));
        if collapse {
            let style = |part: &NodeId| self.document.computed_style(*part);
            let parts: Vec<_> = parts.iter().filter_map(style).collect();
            crate::table::collapse(self.tree, table, &parts);
        }
    }

    /// Finds the columns and column groups among the children of a table.
    fn table_columns(&mut self, grid: &mut TableGrid, children: &[NodeId]) {
        for &node in children {
            match self.table_display(node) {
                Some(DisplayInside::TableColumn) => {
                    self.table_column(grid, node, crate::table::ColumnSizes::AUTO);
                }
                Some(DisplayInside::TableColumnGroup) => {
                    let start = grid.column_sizes.len();
                    let css = self.document.computed_style(node).expect("styled group");
                    let sizes = self.column_sizes(&css);
                    for child in self.table_children(node) {
                        if self.table_display(child) == Some(DisplayInside::TableColumn) {
                            self.table_column(grid, child, sizes);
                        }
                    }
                    // `span` counts only for a group without columns.
                    if grid.column_sizes.len() == start {
                        let end = start + self.column_span(node);
                        grid.column_sizes.resize(end, sizes);
                    }
                    grid.column_parts.push(crate::table::ColumnPart {
                        owner: node,
                        css,
                        columns: start..grid.column_sizes.len(),
                        is_group: true,
                    });
                }
                _ => {}
            }
        }
    }

    /// Makes boxes for the columns that draw a background, those of groups
    /// under those of the columns in them.
    fn column_boxes(&mut self, table: Id, grid: &TableGrid) {
        for is_group in [true, false] {
            for (index, column) in grid.column_parts.iter().enumerate() {
                if column.is_group != is_group || !crate::paint::has_background(&column.css) {
                    continue;
                }
                let id = self.tree.add(
                    column.owner,
                    FragmentKind::Box,
                    Some(column.css.clone()),
                    Style::default(),
                    Content::Column(Box::new(crate::table::PartContent {
                        index,
                        areas: Vec::new(),
                    })),
                );
                // Its element has the place that the table knows.
                self.tree[id].anonymous = true;
                self.tree[table].children.push(id);
            }
        }
    }

    fn table_column(
        &mut self,
        grid: &mut TableGrid,
        node: NodeId,
        group: crate::table::ColumnSizes,
    ) {
        let css = self.document.computed_style(node).expect("styled column");
        let mut sizes = self.column_sizes(&css);
        if sizes.width == Dimension::AUTO {
            sizes.width = group.width;
        }
        let start = grid.column_sizes.len();
        let end = start + self.column_span(node);
        grid.column_sizes.resize(end, sizes);
        grid.column_parts.push(crate::table::ColumnPart {
            owner: node,
            css,
            columns: start..end,
            is_group: false,
        });
    }

    fn column_sizes(&mut self, css: &Css) -> crate::table::ColumnSizes {
        let style = self.tree.projected(css);
        crate::table::ColumnSizes {
            width: style.size.width,
            min_width: style.min_size.width,
        }
    }

    fn column_span(&self, node: NodeId) -> usize {
        self.attribute(node, "span")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .map_or(1, |span| span.clamp(1, 1000))
    }

    /// Places a child of a table or row group: a row as it is, a cell in an
    /// anonymous row, and other content in an anonymous cell in that row.
    fn table_item(
        &mut self,
        table: Id,
        grid: &mut TableGrid,
        node: NodeId,
        owner: NodeId,
        css: &Css,
        group: Option<usize>,
    ) {
        match self.table_display(node) {
            Some(DisplayInside::TableRow) => {
                self.end_anonymous_cell(table, grid);
                self.table_row(table, grid, node, group);
            }
            Some(DisplayInside::TableColumn | DisplayInside::TableColumnGroup) => {}
            _ if self.is_space(node) && grid.loose.is_empty() => {}
            display => {
                if !grid.anonymous_row {
                    self.end_anonymous_cell(table, grid);
                    let is_hidden = crate::paint::is_collapsed(css);
                    grid.start_row(None, Dimension::AUTO, is_hidden, group);
                    grid.anonymous_row = true;
                }
                if display == Some(DisplayInside::TableCell) {
                    self.end_anonymous_cell(table, grid);
                    self.table_cell(table, grid, node);
                } else {
                    if grid.loose.is_empty() {
                        grid.loose_style = Some((owner, css.clone()));
                    }
                    grid.loose.push(Loose::Node(node));
                }
            }
        }
    }

    fn table_row(&mut self, table: Id, grid: &mut TableGrid, row: NodeId, group: Option<usize>) {
        let Some(css) = self.document.computed_style(row) else {
            return;
        };
        let height = self.tree.projected(&css).size.height;
        grid.start_row(Some(row), height, crate::paint::is_collapsed(&css), group);
        let part = grid.parts.len() - 1;
        let around = grid.around(table);
        if self.keep_row(grid, part, row, &css, around) {
            return;
        }
        grid.row_box = self.part_box(grid, part, row, &css, around);
        self.generated_item(table, grid, (row, PseudoElement::Before), &css, None);
        for child in self.table_children(row) {
            if self.table_display(child) == Some(DisplayInside::TableCell) {
                self.end_anonymous_cell(table, grid);
                self.table_cell(table, grid, child);
            } else if !(self.is_space(child) && grid.loose.is_empty()) {
                if grid.loose.is_empty() {
                    grid.loose_style = Some((row, css.clone()));
                }
                grid.loose.push(Loose::Node(child));
            }
        }
        self.generated_item(table, grid, (row, PseudoElement::After), &css, None);
        self.end_anonymous_cell(table, grid);
    }

    /// Places the `::before` or `::after` of a table, a row group or a row like a child
    /// there. `around` has the group of a row that it needs, unless it is in one.
    fn generated_item(
        &mut self,
        table: Id,
        grid: &mut TableGrid,
        (owner, pseudo): (NodeId, PseudoElement),
        css: &Css,
        around: Option<Option<usize>>,
    ) {
        let Some(own) = self.document.pseudo_style(owner, pseudo) else {
            return;
        };
        if own.get_display().is_none() || !matches!(own.get_content(), CssContent::Items(_)) {
            return;
        }
        if let Some(group) = around
            && !grid.anonymous_row
        {
            self.end_anonymous_cell(table, grid);
            let is_hidden = crate::paint::is_collapsed(css);
            grid.start_row(None, Dimension::AUTO, is_hidden, group);
            grid.anonymous_row = true;
        }
        if own.get_display().inside() == DisplayInside::TableCell {
            self.end_anonymous_cell(table, grid);
            if let Some(cell) = self.make_pseudo(owner, pseudo) {
                self.place_cell(table, grid, cell, 1, 1, cell_align(&own));
            }
            return;
        }
        if grid.loose.is_empty() {
            grid.loose_style = Some((owner, css.clone()));
        }
        grid.loose.push(Loose::Generated(owner, pseudo));
    }

    /// Whether an animation from the page's script or its styles runs on it.
    fn is_animated(&self, owner: NodeId) -> bool {
        let set = |set: &style::animation::ElementAnimationSet| !set.is_empty();
        self.document.with_animation_set(owner, None, set) == Some(true)
    }

    /// Whether a row or row group needs a box: one that moves, that has an effect or
    /// that draws something, and all rows of a long table, so that a change in one
    /// leaves the others alone.
    fn shows_part(&self, grid: &TableGrid, part: usize, owner: NodeId, css: &Css) -> bool {
        grid.is_long && !grid.parts[part].is_group
            || crate::paint::shows_part(css)
            || self.is_animated(owner)
    }

    /// Whether the box of a row or row group from before can take a style.
    fn keeps_part(&mut self, id: Id, owner: NodeId, css: &Css) -> bool {
        self.tree.boxes.get(id).is_some_and(|node| {
            node.owner == owner
                && node.epoch != self.tree.boxes.epoch
                && matches!(node.content, Content::Part(_))
                && same_boxes(&mut self.tree.alike, &node.css, css)
        })
    }

    /// Puts the box of a row that nothing changed into the table built around it,
    /// with its cells. Those can still get new boxes in their place. Tells whether
    /// there is one.
    fn keep_row(
        &mut self,
        grid: &mut TableGrid,
        part: usize,
        row: NodeId,
        css: &Css,
        around: Id,
    ) -> bool {
        let Some(&id) = self.principals.get(&row) else {
            return false;
        };
        let mut cells = Vec::new();
        if !self.dirty.contains(&row) && self.keeps_part(id, row, css) {
            cells.extend_from_slice(&self.tree[id].children);
        }
        let fits = |&cell: &Id| {
            let cell = &self.tree[cell];
            cell.cell.is_some() && self.tree.boxes.shares_borders(cell) == grid.collapse
        };
        // One without cells is as quickly made again.
        if cells.is_empty() || !cells.iter().all(fits) || !self.shows_part(grid, part, row, css) {
            return false;
        }
        for cell in cells {
            let cell = &self.tree[cell];
            let sizes = *cell.cell.as_ref().expect("a cell");
            let (columns, rows, align) = match &cell.css {
                Some(css) if !cell.anonymous => {
                    let (columns, rows) = self.cell_spans(cell.owner);
                    (columns, rows, cell_align(css))
                }
                _ => (1, 1, crate::table::Align::Baseline),
            };
            grid.place(columns, rows, align, sizes);
        }
        let epoch = self.tree.boxes.epoch;
        let node = &mut self.tree[id];
        node.epoch = epoch;
        node.css = Some(css.clone());
        if let Content::Part(content) = &mut node.content {
            content.index = part;
        }
        self.tree.anchors.note_moved(id);
        self.tree[around].children.push(id);
        grid.boxes.push((part, id));
        true
    }

    /// Makes a box in `around` for a row or row group that needs one.
    fn part_box(
        &mut self,
        grid: &mut TableGrid,
        part: usize,
        owner: NodeId,
        css: &Css,
        around: Id,
    ) -> Option<Id> {
        if !self.shows_part(grid, part, owner, css) {
            return None;
        }
        let kept = self.principals.get(&owner).copied().filter(|&id| {
            grid.is_long && grid.parts[part].is_group && self.keeps_part(id, owner, css)
        });
        if let Some(id) = kept {
            // It keeps the segments of its rows, which are found again.
            let epoch = self.tree.boxes.epoch;
            let rows = std::mem::take(&mut self.tree[id].children);
            self.tree.boxes.left_out.extend(rows);
            let node = &mut self.tree[id];
            (node.epoch, node.built, node.fresh) = (epoch, epoch, true);
            node.css = Some(css.clone());
            if let Content::Part(content) = &mut node.content {
                content.index = part;
            }
            self.tree.boxes.mark_stale(id);
            self.tree[around].children.push(id);
            grid.boxes.push((part, id));
            return Some(id);
        }
        let style = self.tree.projected(css);
        // The table sizes it, and it has no edges of its own.
        let style = Style {
            direction: style.direction,
            position: style.position,
            inset: style.inset,
            ..Default::default()
        };
        let id = self.tree.add(
            owner,
            FragmentKind::Box,
            Some(css.clone()),
            style,
            Content::Part(Box::new(crate::table::PartContent {
                index: part,
                areas: Vec::new(),
            })),
        );
        self.principals.insert(owner, id);
        self.tree[around].children.push(id);
        grid.boxes.push((part, id));
        Some(id)
    }

    /// Wraps the content collected outside cells in an anonymous cell.
    fn end_anonymous_cell(&mut self, table: Id, grid: &mut TableGrid) {
        if grid.loose.is_empty() {
            return;
        }
        let nodes = std::mem::take(&mut grid.loose);
        let (owner, parent_css) = grid.loose_style.take().expect("loose content style");
        let css = self.cascade.anonymous_style(
            &parent_css,
            style::values::specified::box_::Display::TableCell,
        );
        let style = self.tree.projected(&css);
        let cell = self.tree.add(
            owner,
            FragmentKind::Box,
            Some(css.clone()),
            style,
            Content::Container,
        );
        self.tree[cell].anonymous = true;
        let mut tokens = Vec::new();
        let mut index = 0;
        while index < nodes.len() {
            // Table parts among the content get an anonymous table of their
            // own inside the cell.
            let run: Vec<_> = nodes[index..]
                .iter()
                .map_while(|loose| match loose {
                    Loose::Node(node) => self.is_table_part(*node).then_some(*node),
                    Loose::Generated(..) => None,
                })
                .collect();
            if !run.is_empty() {
                index += run.len();
                self.anonymous_table(owner, &css, run, &mut tokens, cell, false);
                continue;
            }
            match nodes[index] {
                Loose::Node(node) => {
                    self.collect(node, owner, &css, false, &mut tokens, cell, false);
                }
                Loose::Generated(node, pseudo) => {
                    self.append_pseudo(cell, node, pseudo, &mut tokens, false);
                }
            }
            index += 1;
        }
        self.flush_inline(cell, owner, &css, &mut tokens);
        self.place_cell(table, grid, cell, 1, 1, crate::table::Align::Baseline);
    }

    /// The `colspan` and `rowspan` of a cell.
    fn cell_spans(&self, cell: NodeId) -> (usize, usize) {
        let span = |name, max: u16| {
            self.attribute(cell, name)
                .and_then(|value| match value.trim().parse::<u16>() {
                    Ok(span) => Some(span.min(max)),
                    Err(error) if *error.kind() == IntErrorKind::PosOverflow => Some(max),
                    Err(_) => None,
                })
        };
        let columns = usize::from(span("colspan", 1000).unwrap_or(1).max(1));
        // `rowspan="0"` spans the rest of the row group.
        let rows = match span("rowspan", 65534).unwrap_or(1) {
            0 => usize::MAX,
            rows => usize::from(rows),
        };
        (columns, rows)
    }

    /// Places a cell in the first free column of the current row.
    fn table_cell(&mut self, table: Id, grid: &mut TableGrid, cell: NodeId) {
        let Some(css) = self.document.computed_style(cell) else {
            return;
        };
        let (columns, rows) = self.cell_spans(cell);
        let align = cell_align(&css);
        let child = self.make_box(cell, css);
        self.place_cell(table, grid, child, columns, rows, align);
    }

    /// Takes the sizes that the table resolves from a cell box, which keeps automatic
    /// ones.
    pub fn fit_into_table(&mut self, child: Id) -> crate::table::CellSizes {
        let node = &mut self.tree[child];
        let sizes = crate::table::CellSizes {
            size: node.style.size,
            min_width: node.style.min_size.width,
            max_width: node.style.max_size.width,
        };
        let sizes = *node.cell.get_or_insert(sizes);
        let own = Style {
            size: taffy::Size::AUTO,
            min_size: taffy::Size::AUTO,
            max_size: taffy::Size::AUTO,
            aspect_ratio: None,
            // Table cells have no margins.
            margin: taffy::Rect::<taffy::LengthPercentageAuto>::ZERO,
            ..Style::clone(&node.style)
        };
        if *node.style != own {
            node.style = Rc::new(own);
        }
        sizes
    }

    /// Puts a cell box in the grid.
    fn place_cell(
        &mut self,
        table: Id,
        grid: &mut TableGrid,
        child: Id,
        columns: usize,
        rows: usize,
        align: crate::table::Align,
    ) {
        let sizes = self.fit_into_table(child);
        grid.place(columns, rows, align, sizes);
        let shared = self.tree.boxes.shares_borders(&self.tree[child]);
        if grid.collapse != shared {
            // Its background goes in the borders only where it does not share them.
            let emission = &mut self.tree[child].emission;
            emission.stale = true;
            emission.outdated = true;
        }
        if !grid.collapse && shared {
            // Kept from the table this one replaces, which did collapse them.
            let node = &mut self.tree[child];
            let css = node.css.clone().expect("the style of a cell");
            let border = self.tree.projected(&css).border;
            let style = Style {
                border,
                ..Style::clone(&self.tree[child].style)
            };
            crate::table::set_style(self.tree, child, Rc::new(style));
        }
        let around = grid.around(table);
        self.tree[around].children.push(child);
    }

    fn svg_dimension(&self, id: NodeId, name: &str, pixels: Option<f32>) -> Dimension {
        if let Some(pixels) = pixels {
            return Dimension::length(pixels);
        }
        self.attribute(id, name)
            .and_then(|value| value.trim().strip_suffix('%')?.trim().parse::<f32>().ok())
            .filter(|percent| percent.is_finite() && *percent >= 0.0)
            .map_or(Dimension::AUTO, |percent| {
                Dimension::percent(percent / 100.0)
            })
    }

    /// The `width` or `height` of an SVG, in pixels where it goes by the font.
    fn svg_size(&self, owner: NodeId, name: &str) -> Option<String> {
        let value = self.attribute(owner, name)?;
        let digits = value
            .trim()
            .trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let sized = |owner| {
            let css = self.document.computed_style(owner)?;
            Some(css.get_font().font_size.used_size().px())
        };
        let em = match &value.trim()[digits.len()..] {
            "em" => sized(owner),
            "ex" => sized(owner).map(|size| size / 2.0),
            "rem" => {
                let top = self.document.children(self.document.root())?;
                top.iter().find_map(|&top| sized(top))
            }
            _ => None,
        };
        let pixels = em.and_then(|em| Some(digits.parse::<f32>().ok()? * em));
        Some(pixels.map_or(value, |pixels| pixels.to_string()))
    }

    fn attribute(&self, owner: NodeId, name: &str) -> Option<String> {
        self.document
            .attribute(owner, name)
            .map(String::from_utf16_lossy)
    }

    fn is_replaced(&self, owner: NodeId) -> bool {
        matches!(
            self.document.html_element(owner),
            Some("img" | "canvas" | "iframe" | "video" | "audio")
        ) || self.document.is_svg_root(owner)
    }

    fn replacement(&mut self, owner: NodeId) -> Option<(IntrinsicSize, Replacement)> {
        if self.document.html_element(owner) == Some("img") {
            let mut broken = self.document.attribute(owner, "src").is_some();
            if let Some(url) = self
                .document
                .image_src(owner)
                .filter(|src| !src.trim().is_empty())
                .and_then(|src| self.resources().resolve(src))
            {
                broken = self.images.element_state(&url) != Some(ElementImage::Pending);
                if let Some(image) = self.images.find(self.cascade.resources(), &url) {
                    return Some((image.intrinsic, Replacement::Image(image)));
                }
            }
            let alt = self.attribute(owner, "alt").unwrap_or_default();
            let extent = if alt.is_empty() { 0.0 } else { 16.0 };
            let replacement = if broken {
                Replacement::BrokenImage
            } else {
                Replacement::EmptyImage
            };
            Some((IntrinsicSize::dimensions(extent, extent), replacement))
        } else if matches!(self.document.html_element(owner), Some("video" | "audio")) {
            // Nothing plays, so all that can show is the poster of a video.
            // Without one it has the default size, and no ratio.
            let poster = self
                .document
                .image_src(owner)
                .filter(|src| !src.trim().is_empty())
                .and_then(|src| self.resources().resolve(src))
                .and_then(|url| self.images.find(self.cascade.resources(), &url));
            let nothing = IntrinsicSize {
                width: None,
                height: None,
                ratio: None,
            };
            Some(poster.map_or((nothing, Replacement::EmptyImage), |image| {
                (image.intrinsic, Replacement::Image(image))
            }))
        } else if self.document.html_element(owner) == Some("iframe") {
            // No natural aspect ratio: specifying one dimension leaves the
            // other at the default object size.
            Some((
                IntrinsicSize {
                    width: None,
                    height: None,
                    ratio: None,
                },
                Replacement::IFrame,
            ))
        } else if let Some(size) = self.document.canvas_bitmap_size(owner) {
            Some((
                IntrinsicSize::dimensions(size[0] as f32, size[1] as f32),
                Replacement::Canvas(size),
            ))
        } else if self.document.is_svg_root(owner) {
            Some((
                svg_intrinsic(
                    self.svg_size(owner, "width").as_deref(),
                    self.svg_size(owner, "height").as_deref(),
                    self.attribute(owner, "viewBox").as_deref(),
                ),
                Replacement::Svg,
            ))
        } else {
            None
        }
    }
}

/// Whether pairs of styles make the same boxes, by the addresses of both, which the
/// entry keeps alive. A change of a class gives many boxes the same pair.
pub(crate) type Alike = FxHashMap<[*const ComputedValues; 2], ([Css; 2], bool)>;

fn same_boxes(alike: &mut Alike, old: &Option<Css>, new: &Css) -> bool {
    let Some(old) = old else {
        return false;
    };
    if style::servo_arc::Arc::ptr_eq(old, new) {
        return true;
    }
    let pair = [old, new];
    let (_, same) = alike
        .entry(pair.map(|css| &raw const **css))
        .or_insert_with(|| {
            let same = vellium_mirror::makes_same_boxes(old, new);
            (pair.map(Css::clone), same)
        });
    *same
}

/// The number of nodes in a table and its row groups from which on each row gets a
/// box.
const LONG_TABLE: usize = 64;

/// The table grid as its rows and cells are found.
#[derive(Default)]
struct TableGrid {
    collapse: bool,
    /// Whether each row gets a box.
    is_long: bool,
    rows: Vec<crate::table::Row>,
    cells: Vec<crate::table::Cell>,
    parts: Vec<crate::table::Part>,
    column_sizes: Vec<crate::table::ColumnSizes>,
    column_parts: Vec<crate::table::ColumnPart>,
    boxes: Vec<(usize, Id)>,
    group_box: Option<Id>,
    /// Whether the current row group is hidden by `visibility: collapse`.
    hides_group: bool,
    row_box: Option<Id>,
    columns: usize,
    /// The next column to try in the current row.
    column: usize,
    /// For each column, the first row that a cell from an earlier row does
    /// not span into.
    occupied: Vec<usize>,
    /// The first cell of the current row group.
    group_cells: usize,
    /// Whether the current row is an anonymous one holding cells that have
    /// no row of their own.
    anonymous_row: bool,
    /// Content of the current row that is not in a cell, waiting for an
    /// anonymous cell, and the element and style that cell inherits from.
    loose: Vec<Loose>,
    loose_style: Option<(NodeId, Css)>,
}

impl TableGrid {
    /// The innermost box around the next cell or row.
    fn around(&self, table: Id) -> Id {
        self.row_box.or(self.group_box).unwrap_or(table)
    }

    /// Leaves out the columns that cells only span into and that have no size.
    /// As in Chromium they take no room, not even that of the spacing.
    fn merge_columns(&mut self) {
        let mut used = vec![false; self.columns];
        for cell in &self.cells {
            used[cell.column] = true;
        }
        for (used, sizes) in used.iter_mut().zip(&self.column_sizes) {
            *used |= !sizes.is_auto();
        }
        if !used.contains(&false) {
            return;
        }
        // The new place of each edge between columns.
        let mut edges = Vec::with_capacity(used.len() + 1);
        let mut count = 0;
        for &used in &used {
            edges.push(count);
            count += usize::from(used);
        }
        edges.push(count);
        for cell in &mut self.cells {
            let end = edges[cell.column + cell.columns];
            cell.column = edges[cell.column];
            cell.columns = end - cell.column;
        }
        for part in &mut self.column_parts {
            let edge = |column: usize| edges[column.min(used.len())];
            part.columns = edge(part.columns.start)..edge(part.columns.end);
        }
        let mut kept = used.iter();
        self.column_sizes
            .retain(|_| *kept.next().expect("a size for a column"));
        self.columns = count;
    }

    /// Which rows and columns `visibility: collapse` hides, if it does.
    fn hidden_tracks(&self) -> Option<Box<crate::table::Hidden>> {
        let is_hidden = |part: &&crate::table::ColumnPart| crate::paint::is_collapsed(&part.css);
        let mut hidden_columns = self.column_parts.iter().filter(is_hidden).peekable();
        if hidden_columns.peek().is_none() && !self.rows.iter().any(|row| row.is_hidden) {
            return None;
        }
        let mut columns = vec![false; self.columns];
        for part in hidden_columns {
            let end = part.columns.end.min(columns.len());
            columns[part.columns.start.min(end)..end].fill(true);
        }
        let rows = self.rows.iter().map(|row| row.is_hidden).collect();
        Some(Box::new(crate::table::Hidden { rows, columns }))
    }

    fn start_row(
        &mut self,
        owner: Option<NodeId>,
        height: Dimension,
        is_hidden: bool,
        group: Option<usize>,
    ) {
        let index = self.rows.len();
        let is_hidden = is_hidden || self.hides_group;
        self.rows.push(crate::table::Row { height, is_hidden });
        if let Some(owner) = owner {
            self.parts.push(crate::table::Part {
                owner,
                rows: index..index + 1,
                is_group: false,
                is_body: false,
                height: Dimension::AUTO,
            });
        }
        if let Some(group) = group {
            self.parts[group].rows.end = index + 1;
        }
        self.column = 0;
        self.anonymous_row = false;
        self.row_box = None;
    }

    /// Puts a cell in the first free column of the current row.
    fn place(
        &mut self,
        columns: usize,
        rows: usize,
        align: crate::table::Align,
        sizes: crate::table::CellSizes,
    ) {
        let row = self.rows.len() - 1;
        let mut column = self.column;
        while self.occupied.get(column).is_some_and(|&until| until > row) {
            column += 1;
        }
        let end = column + columns;
        if self.occupied.len() < end {
            self.occupied.resize(end, 0);
        }
        for until in &mut self.occupied[column..end] {
            *until = (*until).max(row.saturating_add(rows));
        }
        self.column = end;
        self.columns = self.columns.max(end);
        self.cells.push(crate::table::Cell {
            row,
            column,
            rows,
            columns,
            span: columns,
            align,
            size: sizes.size,
            min_width: sizes.min_width,
            max_width: sizes.max_width,
        });
    }

    /// Cells span rows only within their row group.
    fn end_group(&mut self) {
        let end = self.rows.len();
        for cell in &mut self.cells[self.group_cells..] {
            cell.rows = cell.rows.min(end - cell.row);
        }
        self.group_cells = self.cells.len();
        self.occupied.clear();
        self.anonymous_row = false;
        self.group_box = None;
        self.hides_group = false;
        self.row_box = None;
    }
}

/// Content that is in no cell.
#[derive(Clone, Copy)]
enum Loose {
    Node(NodeId),
    /// The `::before` or `::after` of an element.
    Generated(NodeId, PseudoElement),
}

/// A table cell's `vertical-align`, which Stylo stores as the
/// `alignment-baseline` and `baseline-shift` longhands.
pub(crate) fn cell_align(css: &Css) -> crate::table::Align {
    use crate::table::Align;
    use style::values::{
        computed::{AlignmentBaseline, BaselineShift},
        generics::box_::BaselineShiftKeyword,
    };

    let box_style = css.get_box();
    match box_style.get_baseline_shift() {
        BaselineShift::Keyword(BaselineShiftKeyword::Top) => Align::Top,
        BaselineShift::Keyword(BaselineShiftKeyword::Bottom) => Align::Bottom,
        BaselineShift::Keyword(BaselineShiftKeyword::Center) => Align::Middle,
        _ if box_style.slow_clone_alignment_baseline() == AlignmentBaseline::Middle => {
            Align::Middle
        }
        _ => Align::Baseline,
    }
}

/// Whether text with this in it can go from right to left: Hebrew, Arabic and
/// the scripts beside them, or a control for such text.
fn is_from_right(unit: u16) -> bool {
    matches!(
        unit,
        0x590..=0x8ff
            | 0x200f
            | 0x202b
            | 0x202e
            | 0x2067
            | 0xd802..=0xd803
            | 0xd83a..=0xd83b
            | 0xfb1d..=0xfdff
            | 0xfe70..=0xfeff
    )
}

const COLLAPSIBLE: [char; 3] = [' ', '\t', '\n'];

/// The text of `content`, without the counters and images in it.
fn generated_string<I>(items: &[ContentItem<I>]) -> String {
    let texts = items.iter().filter_map(|item| match item {
        ContentItem::String(text) => Some(&**text),
        ContentItem::OpenQuote => Some("“"),
        ContentItem::CloseQuote => Some("”"),
        _ => None,
    });
    texts.collect()
}

/// Whether generated text starts and ends with spaces that collapse. One with nothing else
/// only starts with them.
fn outer_spaces(css: &Css) -> [bool; 2] {
    use style::computed_values::white_space_collapse::T as Collapse;
    let CssContent::Items(content) = css.get_content() else {
        return [false; 2];
    };
    if !is_inline(css) || css.get_inherited_text().white_space_collapse != Collapse::Collapse {
        return [false; 2];
    }
    let text = generated_string(&content.items[..content.alt_start]);
    let is_empty = text.trim_matches(COLLAPSIBLE).is_empty();
    [
        text.starts_with(COLLAPSIBLE),
        !is_empty && text.ends_with(COLLAPSIBLE),
    ]
}

/// Whether a line cannot wrap between this and a letter: letters, digits, arrows and
/// other signs, and those of icon fonts, but no spaces, punctuation or CJK.
fn joins_words(ch: char) -> bool {
    match ch {
        '\u{2190}'..='\u{2bff}' | '\u{e000}'..='\u{f8ff}' => true,
        '\u{2e80}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'.. => false,
        _ => ch.is_alphanumeric(),
    }
}

/// Whether a box is an inline one, which is no box of its own on the line.
pub(crate) fn is_inline(css: &Css) -> bool {
    let display = css.get_display();
    display.outside() == DisplayOutside::Inline && display.inside() == DisplayInside::Flow
}

/// Whether a box was block-level before its position made it so.
pub(crate) fn was_block(css: &Css) -> bool {
    css.get_box().original_display.outside() != DisplayOutside::Inline
}

fn bidi_controls(css: &Css) -> Option<(&'static str, &'static str)> {
    use style::computed_values::{direction::T as Direction, unicode_bidi::T as Bidi};
    let rtl = *css.get_direction() == Direction::Rtl;
    Some(match (*css.get_unicode_bidi(), rtl) {
        (Bidi::Normal, _) => return None,
        (Bidi::Embed, false) => ("\u{202a}", "\u{202c}"),
        (Bidi::Embed, true) => ("\u{202b}", "\u{202c}"),
        (Bidi::BidiOverride, false) => ("\u{202d}", "\u{202c}"),
        (Bidi::BidiOverride, true) => ("\u{202e}", "\u{202c}"),
        (Bidi::Isolate, false) => ("\u{2066}", "\u{2069}"),
        (Bidi::Isolate, true) => ("\u{2067}", "\u{2069}"),
        (Bidi::IsolateOverride, false) => ("\u{2066}\u{202d}", "\u{202c}\u{2069}"),
        (Bidi::IsolateOverride, true) => ("\u{2067}\u{202e}", "\u{202c}\u{2069}"),
        (Bidi::Plaintext, _) => ("\u{2068}", "\u{2069}"),
    })
}

/// Whether an inline box has padding or borders at its sides, or above or below.
fn has_edges(style: &Style<style::Atom>, sides: bool) -> bool {
    let (padding, border, margin) = (style.padding, style.border, style.margin);
    let none = taffy::LengthPercentage::ZERO;
    if sides {
        [padding.left, padding.right, border.left, border.right] != [none; 4]
            || [margin.left, margin.right] != [taffy::LengthPercentageAuto::ZERO; 2]
    } else {
        [padding.top, padding.bottom, border.top, border.bottom] != [none; 4]
    }
}

/// Whether a node is a text node of collapsible whitespace only.
pub(crate) fn is_space(document: &Document, node: NodeId) -> bool {
    document.is_text(node)
        && document.text(node).is_some_and(|units| {
            units
                .iter()
                .all(|&unit| matches!(unit, 0x20 | 0x09 | 0x0a | 0x0c | 0x0d))
        })
}
