// SPDX-License-Identifier: MIT
//! Writes inline SVGs as documents of their own, for usvg to read. They get the
//! computed styles of the page, copies of what their `use` elements show, and
//! whatever else on the page they refer to.

use std::fmt::Write;

use kurbo::BezPath;
use rustc_hash::{FxHashMap, FxHashSet};
use style::{
    color::AbsoluteColor,
    computed_values::{isolation::T as Isolation, mix_blend_mode::T as MixBlendMode},
    properties::ComputedValues,
    values::{
        computed::{
            CSSPixelLength, Image, LengthPercentage as CssLength, Overflow, SVGPaint, SVGPaintKind,
            Size as CssSize, TransformBox, VectorEffect,
            basic_shape::ClipPath,
            effects::Filter,
            svg::{ColorInterpolation, MaskMode, MaskType},
            url::ComputedUrl,
        },
        generics::{basic_shape::ShapeGeometryBox, svg::SVGPaintFallback, url::UrlOrNone},
    },
};
use style_traits::ToCss;
use vellium_assets::ImageCatalog;
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_text::Fonts;
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{ClipShape, FillRule, LengthPercentage, PathCommand},
};

use crate::{
    Css,
    paint::{
        effects::{flat_transform, has_transform},
        shapes::basic_shape,
    },
    svg_map::Names,
    svg_text::Run,
};

/// The elements that paint servers and the like are, by what refers to them.
const PAINT_SERVERS: &[&str] = &["linearGradient", "radialGradient", "pattern"];
const ANY: &[&str] = &[];

/// Attributes that the written style stands for, or that say nothing about the
/// drawing, in order.
const LEFT_OUT: &[&str] = &[
    "class",
    "clip-path",
    "clip-rule",
    "color",
    "color-interpolation-filters",
    "cursor",
    "display",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "href",
    "id",
    "letter-spacing",
    "lighting-color",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "mask-type",
    "opacity",
    "overflow",
    "paint-order",
    "pointer-events",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "style",
    "text-anchor",
    "transform-origin",
    "vector-effect",
    "visibility",
    "word-spacing",
    "xmlns",
];

/// The most elements to write for the copies in one drawing, as copies of copies
/// can be more than anyone wants.
const MOST_COPIES: usize = 100_000;
const DEEPEST_COPY: usize = 32;

/// An id that a drawing has asked for, with the tree it is in and what it names.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reference {
    pub tree: NodeId,
    pub id: String,
    pub target: Option<NodeId>,
}

impl Reference {
    /// Looks for an id in the tree of the element that refers to it.
    pub fn find(document: &Document, from: NodeId, id: &str) -> Self {
        let tree = document.containing_shadow_root(from);
        let tree = tree.unwrap_or_else(|| document.root());
        Self {
            tree,
            id: id.to_owned(),
            target: document.element_by_id(tree, id),
        }
    }
}

/// What drawings are made from.
pub(crate) struct Sources<'a> {
    pub document: &'a Document,
    pub cascade: &'a Cascade<'a>,
    pub fonts: &'a mut Fonts,
    pub images: &'a mut ImageCatalog,
}

impl Sources<'_> {
    pub fn again(&mut self) -> Sources<'_> {
        Sources {
            document: self.document,
            cascade: self.cascade,
            fonts: self.fonts,
            images: self.images,
        }
    }
}

/// The outline of a shape in the coordinates of what is around it.
pub(crate) fn outline(sources: Sources<'_>, shape: NodeId) -> Option<BezPath> {
    let mut names = Names::default();
    let mut writer = Writer::new(sources, None, NO_VIEW, Some(&mut names));
    let css = writer.cascade.any_style(writer.document, shape)?;
    writer.open_document();
    writer.write_node(shape, css, Place::default());
    writer.xml.push_str("</svg>");
    let xml = writer.xml;
    names.outline_in(&xml, shape)
}

/// For a drawing that is only measured.
const NO_VIEW: Size = Size {
    width: 100.0,
    height: 100.0,
};

/// What an inline SVG draws at a size, as a document of its own, and what it
/// refers to outside of itself. Empty when the size is.
pub(crate) fn markup(sources: Sources<'_>, root: NodeId, size: Size) -> (String, Vec<Reference>) {
    if size.width <= 0.0 || size.height <= 0.0 {
        return Default::default();
    }
    let mut writer = Writer::new(sources, Some(root), size, None);
    writer.write_root(root);
    (writer.xml, writer.references)
}

/// What in an element of the page something cuts a box with this size out of.
pub(crate) enum Cut {
    /// The shape of a `clipPath` element, for a box of its own.
    Clip,
    /// How much a `mask` element shows, all around the box, by this mode if not by
    /// its own.
    Mask(Option<MaskMode>),
}

/// A drawing that covers as much as is left of a box when an element, which `url`
/// names, cuts it. Nothing if that is not there.
pub(crate) fn cut_markup(
    sources: Sources<'_>,
    owner: NodeId,
    url: &ComputedUrl,
    cut: Cut,
    size: Size,
) -> (Option<String>, Vec<Reference>) {
    let mut writer = Writer::new(sources, None, size, None);
    writer.open_document();
    let written = match cut {
        Cut::Clip => writer.link_url(owner, url, &["clipPath"]).map(|label| {
            let _ = write!(
                writer.xml,
                "<rect width=\"{}\" height=\"{}\" clip-path=\"url(#{label})\"/>",
                size.width, size.height
            );
        }),
        Cut::Mask(mode) => writer
            .link_url(owner, url, &["mask"])
            .and_then(|_| writer.write_page_mask(owner, url, mode, size)),
    };
    writer.write_wanted();
    writer.xml.push_str("</svg>");
    (written.map(|()| writer.xml), writer.references)
}

/// The same as [`markup`] but to be mapped, each element with an id, and all
/// shapes painted.
pub(crate) fn mapped_markup(
    sources: Sources<'_>,
    root: NodeId,
    size: Size,
    names: &mut Names,
) -> String {
    let mut writer = Writer::new(sources, Some(root), size, Some(names));
    writer.write_root(root);
    writer.xml
}

pub(crate) fn element_name(document: &Document, id: NodeId) -> Option<&str> {
    document.svg_element(id)
}

/// Whether nothing in an element has a box.
fn is_empty(document: &Document, node: NodeId) -> bool {
    let mut children = document.children(node).unwrap_or_default().iter();
    children.all(|&child| match element_name(document, child) {
        Some("g" | "a") => is_empty(document, child),
        Some("title" | "desc" | "defs" | "clipPath" | "mask" | "style") | None => true,
        _ => false,
    })
}

/// Where an element is written.
#[derive(Clone, Copy, Default)]
struct Place<'a> {
    /// The style around it, unless it stands apart.
    around: Option<&'a ComputedValues>,
    /// How deep in copies it is.
    copies: usize,
    /// It is right in a `clipPath`, which has no groups. The transforms around
    /// it, to put before its own.
    in_clip: Option<&'a str>,
}

struct Writer<'a, 'b> {
    document: &'a Document,
    cascade: &'a Cascade<'a>,
    fonts: &'a mut Fonts,
    images: &'a mut ImageCatalog,
    root: Option<NodeId>,
    /// The outer size, for the root, and what percentages are of.
    size: Size,
    view: Size,
    names: Option<&'b mut Names>,
    /// The numbers in the ids that elements are written with.
    labels: FxHashMap<NodeId, usize>,
    references: Vec<Reference>,
    /// Elements outside of the drawing that it refers to, to write yet.
    wanted: Vec<NodeId>,
    copied: usize,
    /// What the copies being written show, one in the other.
    copying: Vec<NodeId>,
    /// Shapes from style sheets that clip elements, with the boxes they are in.
    shapes: Vec<(ClipShape, Rect)>,
    /// An element to write without its transform.
    bare: Option<NodeId>,
    xml: String,
}

impl<'a, 'b> Writer<'a, 'b> {
    fn new(
        sources: Sources<'a>,
        root: Option<NodeId>,
        size: Size,
        names: Option<&'b mut Names>,
    ) -> Self {
        Self {
            document: sources.document,
            cascade: sources.cascade,
            fonts: sources.fonts,
            images: sources.images,
            root,
            size,
            view: size,
            names,
            labels: FxHashMap::default(),
            references: Vec::new(),
            wanted: Vec::new(),
            copied: 0,
            copying: Vec::new(),
            shapes: Vec::new(),
            bare: None,
            xml: String::new(),
        }
    }

    fn write_root(&mut self, root: NodeId) {
        let document = self.document;
        let Some(css) = document.computed_style(root) else {
            return;
        };
        let _ = write!(
            self.xml,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\"",
            self.size.width, self.size.height
        );
        for name in ["viewBox", "preserveAspectRatio"] {
            if let Some(value) = document.attribute_str(root, name) {
                self.write_attribute(name, value);
            }
        }
        let view = document.attribute_str(root, "viewBox").map(|view| {
            let sides = view.split(|c: char| c.is_ascii_whitespace() || c == ',');
            let mut sides = sides.filter_map(|side| side.parse::<f32>().ok()).skip(2);
            [sides.next(), sides.next()]
        });
        if let Some([Some(width), Some(height)]) = view {
            self.view = Size { width, height };
        }
        self.write_style(root, "svg", &css, None);
        self.xml.push('>');
        // A group for all in it, which the attributes of the root do not move.
        let name = self.note(root, "svg", &css);
        if let Some(name) = &name {
            let _ = write!(self.xml, "<g id=\"{name}\">");
        }
        self.write_children(root, &css, Place::default());
        if name.is_some() {
            self.xml.push_str("</g>");
        }
        self.write_wanted();
        self.xml.push_str("</svg>");
    }

    /// Writes what the drawing refers to outside of itself.
    fn write_wanted(&mut self) {
        let mut written = FxHashSet::default();
        while let Some(node) = self.wanted.pop() {
            let document = self.document;
            let mut around = std::iter::successors(Some(node), |&id| document.parent(id));
            if around.any(|id| written.contains(&id)) {
                continue;
            }
            written.insert(node);
            let Some(css) = self.cascade.any_style(document, node) else {
                continue;
            };
            self.xml.push_str("<defs>");
            // It is no part of what is measured.
            let names = self.names.take();
            self.write_node(node, css, Place::default());
            self.names = names;
            self.xml.push_str("</defs>");
        }
        self.write_shapes();
    }

    /// Writes the shapes from style sheets that clip elements.
    fn write_shapes(&mut self) {
        for (index, (shape, area)) in std::mem::take(&mut self.shapes).into_iter().enumerate() {
            let Rect { origin, size } = area;
            let _ = write!(
                self.xml,
                "<clipPath id=\"shape{index}\" transform=\"translate({} {})\">",
                origin.x, origin.y
            );
            let x = |length: LengthPercentage| length.px + length.fraction * size.width;
            let y = |length: LengthPercentage| length.px + length.fraction * size.height;
            let rule = |rule| match rule {
                FillRule::NonZero => "nonzero",
                FillRule::EvenOdd => "evenodd",
            };
            let _ = match shape {
                ClipShape::Inset { edges, radii } => {
                    let (left, top) = (x(edges.left), y(edges.top));
                    let width = (size.width - left - x(edges.right)).max(0.0);
                    let height = (size.height - top - y(edges.bottom)).max(0.0);
                    // All corners as the first.
                    write!(
                        self.xml,
                        "<rect x=\"{left}\" y=\"{top}\" width=\"{width}\" height=\"{height}\" rx=\"{}\" ry=\"{}\"/>",
                        x(radii[0].x),
                        y(radii[0].y)
                    )
                }
                ClipShape::Ellipse { center, radii } => write!(
                    self.xml,
                    "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\"/>",
                    x(center.x),
                    y(center.y),
                    x(radii.x),
                    y(radii.y)
                ),
                ClipShape::Polygon { points, fill_rule } => {
                    let _ = write!(
                        self.xml,
                        "<polygon clip-rule=\"{}\" points=\"",
                        rule(fill_rule)
                    );
                    for point in &points {
                        let _ = write!(self.xml, "{} {} ", x(point.x), y(point.y));
                    }
                    self.xml.write_str("\"/>")
                }
                ClipShape::Path {
                    commands,
                    fill_rule,
                } => {
                    let _ = write!(self.xml, "<path clip-rule=\"{}\" d=\"", rule(fill_rule));
                    self.write_commands(commands.iter().copied());
                    self.xml.write_str("\"/>")
                }
                ClipShape::Box => write!(
                    self.xml,
                    "<rect width=\"{}\" height=\"{}\"/>",
                    size.width, size.height
                ),
            };
            self.xml.push_str("</clipPath>");
        }
    }

    /// The id that an element is written with.
    fn label(&mut self, node: NodeId) -> String {
        let next = self.labels.len();
        format!("e{}", self.labels.entry(node).or_insert(next))
    }

    /// Notes an element to be mapped, and returns its id.
    fn note(&mut self, node: NodeId, kind: &str, css: &ComputedValues) -> Option<String> {
        self.names.is_some().then(|| {
            let label = self.label(node);
            let names = self.names.as_mut().expect("names to note");
            names.note(label.clone(), node, kind, css);
            label
        })
    }

    /// The element with an id, in the tree of the one that refers to it.
    fn find(&mut self, from: NodeId, id: &str) -> Option<NodeId> {
        let document = self.document;
        let tree = document.containing_shadow_root(from);
        let tree = tree.unwrap_or_else(|| document.root());
        let known = |known: &&Reference| known.tree == tree && known.id == id;
        if let Some(known) = self.references.iter().find(known) {
            return known.target;
        }
        let found = Reference::find(document, from, id);
        let target = found.target;
        self.references.push(found);
        target
    }

    /// The id that an element of one of these kinds is written with, which another
    /// one refers to.
    fn link(&mut self, from: NodeId, id: &str, kinds: &[&str]) -> Option<String> {
        let target = self.find(from, id)?;
        let kind = element_name(self.document, target)?;
        if !kinds.is_empty() && !kinds.contains(&kind) {
            return None;
        }
        // As in Chromium, only filters work where nothing is displayed.
        if kind != "filter" && self.document.computed_style(target).is_none() {
            return None;
        }
        let root = self.root;
        let mut around = std::iter::successors(Some(target), |&id| self.document.parent(id));
        if root.is_none() || around.all(|id| Some(id) != root) {
            self.wanted.push(target);
        }
        Some(self.label(target))
    }

    fn link_url(&mut self, from: NodeId, url: &ComputedUrl, kinds: &[&str]) -> Option<String> {
        self.link(from, url.local()?, kinds)
    }

    fn write_children(&mut self, node: NodeId, css: &ComputedValues, place: Place<'_>) {
        let place = Place {
            around: Some(css),
            ..place
        };
        for &child in self.document.children(node).unwrap_or_default() {
            if self.document.svg_element(child).is_some()
                && let Some(css) = self.style_in(child, place)
            {
                self.write_node(child, css, place);
            }
        }
    }

    fn style_in(&self, node: NodeId, place: Place<'_>) -> Option<Css> {
        match (place.around, self.copying.last()) {
            (Some(around), Some(&top)) if place.copies > 0 => {
                self.cascade.style_inside(self.document, node, top, around)
            }
            _ => self.cascade.any_style(self.document, node),
        }
    }

    /// Writes an element and what is in it.
    fn write_node(&mut self, id: NodeId, css: Css, place: Place<'_>) {
        let document = self.document;
        let Some(name) = document.svg_element(id) else {
            return;
        };
        if !is_xml_name(name)
            || css.get_display().is_none()
            || matches!(
                name,
                "style" | "script" | "title" | "desc" | "metadata" | "foreignObject" | "view"
            )
        {
            return;
        }
        if place.copies > 0 {
            self.copied += 1;
            if self.copied > MOST_COPIES {
                return;
            }
        }
        match name {
            "text" if self.names.is_some() && place.copies == 0 => {
                self.write_text_boxes(id, &css);
                return;
            }
            "text" if place.in_clip.is_some() => {
                self.write_text_outline(id, &css, place);
                return;
            }
            "use" => {
                self.write_use(id, &css, place);
                return;
            }
            _ => {}
        }
        let own_name = (place.copies == 0)
            .then(|| self.note(id, name, &css))
            .flatten();
        // An image counts as its box, whatever is in it.
        let tag = match name {
            "image" if self.names.is_some() => "rect",
            "text" => "g",
            _ => name,
        };
        let _ = write!(self.xml, "<{tag}");
        self.write_attributes(id, name, &css, place);
        if let Some(name) = &own_name {
            let _ = write!(self.xml, " id=\"{name}\"");
        } else if place.copies == 0 && document.attribute(id, "id").is_some() {
            let label = self.label(id);
            let _ = write!(self.xml, " id=\"{label}\"");
        }
        self.xml.push('>');
        if let Some(own_name) = &own_name
            && matches!(name, "g" | "a")
            && is_empty(document, id)
        {
            // Something that shows where the coordinates of the group start.
            let names = self.names.as_mut().expect("names to map");
            names.mark_empty(own_name);
            self.xml.push_str("<path d=\"M0 0H1V1H0Z\"/>");
        }
        if name == "text" {
            let runs = self.runs(id);
            self.write_glyphs(id, &css, &runs);
        } else {
            let in_clip = (name == "clipPath").then_some("");
            self.write_children(id, &css, Place { in_clip, ..place });
        }
        let _ = write!(self.xml, "</{tag}>");
    }

    /// Writes the attributes of an element with the style that is not that of
    /// the element around it.
    fn write_attributes(&mut self, id: NodeId, name: &str, css: &ComputedValues, place: Place<'_>) {
        let document = self.document;
        self.write_style(id, name, css, place.around);
        let geometry = self.write_geometry(name, css);
        for (name, value) in document.attributes(id) {
            let stands = LEFT_OUT.binary_search(&name).is_ok()
                || name == "transform"
                || ["xmlns:", "data-", "aria-", "on"]
                    .iter()
                    .any(|start| name.starts_with(start));
            if !stands && is_xml_name(name) && !geometry.contains(&name) {
                self.write_attribute(name, value);
            }
        }
        self.write_transform(id, css, [place.in_clip.unwrap_or_default(), ""]);
        // Gradients, patterns and filters take what they lack from another one.
        let href = document.href(id).filter(|_| name != "a");
        match (href, href.and_then(|href| href.trim().strip_prefix('#'))) {
            (_, Some(target)) => {
                if let Some(label) = self.link(id, target, ANY) {
                    let _ = write!(self.xml, " href=\"#{label}\"");
                }
            }
            (Some(href), None) if matches!(name, "image" | "feImage") => {
                let resources = self.cascade.resources();
                let url = resources.resolve(href);
                if let Some(data) = url.and_then(|url| self.images.inline(resources, &url)) {
                    self.write_attribute("href", &data);
                }
            }
            _ => {}
        }
    }

    fn write_attribute(&mut self, name: &str, value: &str) {
        let _ = write!(self.xml, " {name}=\"");
        escape(value, &mut self.xml);
        self.xml.push('"');
    }

    /// Writes the places and sizes that style sheets give a shape, and returns
    /// the attributes that they take the place of.
    fn write_geometry(&mut self, name: &str, css: &ComputedValues) -> Vec<&'static str> {
        let (svg, position) = (css.get_svg(), css.get_position());
        let is_set = |size: &CssSize| matches!(size, CssSize::LengthPercentage(_));
        let sized = is_set(&position.width) || is_set(&position.height);
        let initial = self.cascade.initial_style().get_svg();
        let known: &'static [&'static str] = match name {
            _ if std::ptr::eq(svg, initial) && !sized => return Vec::new(),
            "rect" => &["x", "y", "rx", "ry", "width", "height"],
            "circle" => &["cx", "cy", "r"],
            "ellipse" => &["cx", "cy", "rx", "ry"],
            "path" => &["d"],
            "svg" | "image" => &["x", "y", "width", "height"],
            _ => return Vec::new(),
        };
        let mut set = Vec::new();
        for &name in known {
            let value = match name {
                "x" if svg.x != initial.x => svg.x.to_css_string(),
                "y" if svg.y != initial.y => svg.y.to_css_string(),
                "cx" if svg.cx != initial.cx => svg.cx.to_css_string(),
                "cy" if svg.cy != initial.cy => svg.cy.to_css_string(),
                "r" if svg.r != initial.r => svg.r.to_css_string(),
                "rx" if svg.rx != initial.rx => svg.rx.to_css_string(),
                "ry" if svg.ry != initial.ry => svg.ry.to_css_string(),
                "width" if is_set(&position.width) => position.width.to_css_string(),
                "height" if is_set(&position.height) => position.height.to_css_string(),
                "d" if svg.d != initial.d => {
                    let path = svg.d.to_css_string();
                    let inner = path.strip_prefix("path(\"");
                    let inner = inner.and_then(|path| path.strip_suffix("\")"));
                    inner.unwrap_or_default().to_owned()
                }
                _ => continue,
            };
            self.write_attribute(name, &value);
            set.push(name);
        }
        set
    }

    /// Writes the transform of an element after those `around` it and before what
    /// is `inside` of it. One from a style sheet takes the place of the attribute.
    fn write_transform(&mut self, id: NodeId, css: &ComputedValues, [around, inside]: [&str; 2]) {
        let mut own = String::new();
        if self.bare != Some(id) {
            let attribute = self.document.attribute_str(id, "transform");
            let styled = has_transform(css);
            if styled || attribute.is_some() {
                let place = css.get_box();
                let at = &place.transform_origin;
                let sides = [&at.horizontal, &at.vertical];
                let is_moved = sides
                    .iter()
                    .any(|side| side.to_length().is_none_or(|length| length.px() != 0.0));
                let area = match place.transform_box {
                    TransformBox::ViewBox => Rect::new(0.0, 0.0, self.view.width, self.view.height),
                    _ if styled || is_moved => self.own_box(id),
                    _ => Rect::default(),
                };
                if styled {
                    let [a, b, c, d, e, f] = flat_transform(css, area.size);
                    let _ = write!(own, "matrix({a} {b} {c} {d} {e} {f})");
                } else {
                    own.push_str(attribute.unwrap_or_default());
                }
                let of =
                    |length: &CssLength, basis| length.resolve(CSSPixelLength::new(basis)).px();
                let point = Point {
                    x: area.origin.x + of(&at.horizontal, area.size.width),
                    y: area.origin.y + of(&at.vertical, area.size.height),
                };
                if point != Point::default() {
                    let Point { x, y } = point;
                    own = format!("translate({x} {y}) {own} translate({} {})", -x, -y);
                }
            }
        }
        if [around, &own, inside].iter().any(|part| !part.is_empty()) {
            self.write_attribute("transform", &format!("{around}{own} {inside}"));
        }
    }

    /// The box around an element in its own coordinates, without its stroke.
    fn own_box(&mut self, id: NodeId) -> Rect {
        let mut names = Names::default();
        let sources = Sources {
            document: self.document,
            cascade: self.cascade,
            fonts: self.fonts,
            images: self.images,
        };
        let mut writer = Writer::new(sources, None, self.view, Some(&mut names));
        writer.bare = Some(id);
        let Some(css) = writer.cascade.any_style(writer.document, id) else {
            return Rect::default();
        };
        writer.open_document();
        writer.write_node(id, css, Place::default());
        writer.xml.push_str("</svg>");
        let xml = writer.xml;
        names.bounds_in(&xml, id).unwrap_or_default()
    }

    /// Writes all that a mask shows of a box of this size, also outside of the
    /// box, which usvg would take for a part of what the mask is on.
    fn write_page_mask(
        &mut self,
        owner: NodeId,
        url: &ComputedUrl,
        mode: Option<MaskMode>,
        size: Size,
    ) -> Option<()> {
        let mask = self.find(owner, url.local()?)?;
        // It is written here.
        self.wanted.clear();
        let document = self.document;
        let css = self.cascade.any_style(document, mask)?;
        let area = area_of(document, mask, "maskUnits", &css, size);
        let Rect {
            origin: Point { x, y },
            size: Size { width, height },
        } = area;
        let area = format!("x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\"");
        let _ = write!(
            self.xml,
            "<rect {area} mask=\"url(#page)\"/><mask id=\"page\" maskUnits=\"userSpaceOnUse\" {area}"
        );
        let own = css.get_svg().mask_type == MaskType::Alpha;
        if mode.map_or(own, |mode| mode == MaskMode::Alpha) {
            self.xml.push_str(" mask-type=\"alpha\"");
        }
        self.xml.push_str("><g");
        self.write_style(mask, "g", &css, None);
        self.xml.push('>');
        let is_box = document.attribute_str(mask, "maskContentUnits") == Some("objectBoundingBox");
        let (x, y) = if is_box {
            (size.width, size.height)
        } else {
            (1.0, 1.0)
        };
        let _ = write!(self.xml, "<g transform=\"scale({x} {y})\">");
        self.write_children(mask, &css, Place::default());
        self.xml.push_str("</g></g></mask>");
        Some(())
    }

    fn open_document(&mut self) {
        let Size { width, height } = self.size;
        let _ = write!(
            self.xml,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">"
        );
    }

    /// Writes how an element is drawn, as far as it does not get that from the
    /// one around it.
    fn write_style(
        &mut self,
        id: NodeId,
        name: &str,
        css: &ComputedValues,
        around: Option<&ComputedValues>,
    ) {
        self.xml.push_str(" style=\"");
        let start = self.xml.len();
        let is_mapped = self.names.is_some();
        let is_root = self.root == Some(id);
        let color = css.get_color();
        if around.is_none_or(|around| around.get_color() != color) {
            write_color("color", color, &mut self.xml);
        }
        let size = css.get_font().font_size.used_size();
        if around.is_none_or(|around| around.get_font().font_size.used_size() != size) {
            let _ = write!(self.xml, "font-size:{}px;", size.px());
        }
        self.write_inherited(id, css, around);
        let visibility = css.get_inherited_box().visibility;
        if around.is_none_or(|around| around.get_inherited_box().visibility != visibility) {
            let _ = write!(self.xml, "visibility:{};", visibility.to_css_string());
        }
        if name == "feDropShadow" {
            // resvg takes the color of the shadow for light in sRGB. The rest is
            // the same either way.
            self.xml.push_str("color-interpolation-filters:linearRGB;");
        }
        // The box of the drawing itself is hidden, faded and cut as any other.
        if !is_root {
            self.write_own(id, name, css);
        }
        if is_mapped {
            // The pointer hits some shapes that do not show, and all have boxes.
            self.xml.push_str(
                "fill:#000;fill-opacity:1;stroke:#000;stroke-opacity:1;visibility:visible;opacity:1",
            );
        }
        if self.xml.len() == start {
            self.xml.truncate(start - " style=\"".len());
        } else {
            self.xml.push('"');
        }
        if css.get_svg().vector_effect != VectorEffect::none() {
            self.xml.push_str(" vector-effect=\"non-scaling-stroke\"");
        }
    }

    fn write_inherited(
        &mut self,
        id: NodeId,
        css: &ComputedValues,
        around: Option<&ComputedValues>,
    ) {
        let own = css.get_inherited_svg();
        let from = around.map(|around| around.get_inherited_svg());
        if from.is_some_and(|from| std::ptr::eq(from, own)) {
            return;
        }
        let is_mapped = self.names.is_some();
        for (name, paint, from) in [
            ("fill", &own.fill, from.map(|from| &from.fill)),
            ("stroke", &own.stroke, from.map(|from| &from.stroke)),
        ] {
            if !is_mapped && from.is_none_or(|from| from != paint) {
                self.write_paint(id, name, paint, css.get_color());
            }
        }
        macro_rules! inherited {
            ($($name:literal: $get:ident,)*) => {$(
                let value = &own.$get;
                if from.is_none_or(|from| *value != from.$get) {
                    let _ = write!(self.xml, "{}:{};", $name, value.to_css_string());
                }
            )*};
        }
        inherited! {
            "clip-rule": clip_rule,
            "fill-opacity": fill_opacity,
            "fill-rule": fill_rule,
            "paint-order": paint_order,
            "stroke-dasharray": stroke_dasharray,
            "stroke-dashoffset": stroke_dashoffset,
            "stroke-linecap": stroke_linecap,
            "stroke-linejoin": stroke_linejoin,
            "stroke-miterlimit": stroke_miterlimit,
            "stroke-opacity": stroke_opacity,
            "stroke-width": stroke_width,
        }
        if own.color_interpolation_filters != ColorInterpolation::Linearrgb
            || from.is_some_and(|from| {
                from.color_interpolation_filters != own.color_interpolation_filters
            })
        {
            // Only one of the two has a name in lower case.
            let space = match own.color_interpolation_filters {
                ColorInterpolation::Linearrgb => "linearRGB",
                _ => "sRGB",
            };
            let _ = write!(self.xml, "color-interpolation-filters:{space};");
        }
    }

    /// Writes what an element does not hand on to those in it.
    fn write_own(&mut self, id: NodeId, name: &str, css: &ComputedValues) {
        let is_mapped = self.names.is_some();
        let effects = css.get_effects();
        if effects.opacity != 1.0 {
            let _ = write!(self.xml, "opacity:{};", effects.opacity);
        }
        if effects.mix_blend_mode != MixBlendMode::Normal {
            let mode = effects.mix_blend_mode.to_css_string();
            let _ = write!(self.xml, "mix-blend-mode:{mode};");
        }
        // Only the lines themselves have them, as usvg takes glyphs and copies for
        // lines too.
        if matches!(name, "path" | "line" | "polyline" | "polygon") && !is_mapped {
            let lines = css.get_inherited_svg();
            for (name, marker) in [
                ("marker-start", &lines.marker_start),
                ("marker-mid", &lines.marker_mid),
                ("marker-end", &lines.marker_end),
            ] {
                if let UrlOrNone::Url(url) = marker
                    && let Some(label) = self.link_url(id, url, &["marker"])
                {
                    self.write_link(name, &label);
                }
            }
        }
        if css.get_box().isolation == Isolation::Isolate {
            self.xml.push_str("isolation:isolate;");
        }
        if !effects.filter.0.is_empty() && !is_mapped {
            self.write_filters(id, &effects.filter.0, css.get_color());
        }
        if matches!(name, "svg" | "symbol" | "marker" | "pattern")
            && *css.get_overflow_x() == Overflow::Visible
        {
            self.xml.push_str("overflow:visible;");
        }
        let svg = css.get_svg();
        let initial = self.cascade.initial_style().get_svg();
        if std::ptr::eq(svg, initial) {
            return;
        }
        match &svg.clip_path {
            ClipPath::Url(url) => {
                if let Some(label) = self.link_url(id, url, &["clipPath"]) {
                    self.write_link("clip-path", &label);
                }
            }
            ClipPath::Shape(shape, area) if self.bare != Some(id) => {
                let area = match area {
                    ShapeGeometryBox::ViewBox => {
                        Rect::new(0.0, 0.0, self.view.width, self.view.height)
                    }
                    _ => self.own_box(id),
                };
                let label = format!("shape{}", self.shapes.len());
                self.shapes.push((basic_shape(shape, area.size), area));
                self.write_link("clip-path", &label);
            }
            _ => {}
        }
        if let Some(Image::Url(url)) = svg.mask_image.0.first()
            && !is_mapped
            && let Some(label) = self.link_url(id, url, &["mask"])
        {
            self.write_link("mask", &label);
        }
        for (name, color, from) in [
            ("stop-color", &svg.stop_color, &initial.stop_color),
            ("flood-color", &svg.flood_color, &initial.flood_color),
            (
                "lighting-color",
                &svg.lighting_color,
                &initial.lighting_color,
            ),
        ] {
            if color != from {
                let color = color.resolve_to_absolute(css.get_color());
                write_color(name, &color, &mut self.xml);
            }
        }
        for (name, opacity) in [
            ("stop-opacity", svg.stop_opacity),
            ("flood-opacity", svg.flood_opacity),
        ] {
            if opacity != 1.0 {
                let _ = write!(self.xml, "{name}:{opacity};");
            }
        }
        if svg.mask_type != initial.mask_type {
            let _ = write!(self.xml, "mask-type:{};", svg.mask_type.to_css_string());
        }
    }

    fn write_link(&mut self, name: &str, label: &str) {
        let _ = write!(self.xml, "{name}:url(#{label});");
    }

    /// One that is not there leaves the element without any.
    fn write_filters(&mut self, id: NodeId, filters: &[Filter], current: &AbsoluteColor) {
        let mut all = String::new();
        for filter in filters {
            if let Filter::Url(url) = filter {
                let Some(label) = self.link_url(id, url, &["filter"]) else {
                    return;
                };
                let _ = write!(all, "url(#{label}) ");
            } else if let Filter::DropShadow(shadow) = filter {
                let color = shadow.color.resolve_to_absolute(current);
                let [r, g, b, a] = vellium_style::canvas_rgba8(&color);
                let (x, y) = (shadow.horizontal.px(), shadow.vertical.px());
                let _ = write!(
                    all,
                    "drop-shadow({x} {y} {} #{r:02x}{g:02x}{b:02x}{a:02x}) ",
                    shadow.blur.0.px()
                );
            } else {
                all.push_str(&filter.to_css_string());
                all.push(' ');
            }
        }
        let _ = write!(self.xml, "filter:{all};");
    }

    fn write_paint(&mut self, id: NodeId, name: &str, paint: &SVGPaint, current: &AbsoluteColor) {
        let color = match &paint.kind {
            SVGPaintKind::Color(color) => Some(color),
            SVGPaintKind::PaintServer(url) => {
                if let Some(label) = self.link_url(id, url, PAINT_SERVERS) {
                    self.write_link(name, &label);
                    return;
                }
                match &paint.fallback {
                    SVGPaintFallback::Color(color) => Some(color),
                    _ => None,
                }
            }
            SVGPaintKind::ContextFill => {
                let _ = write!(self.xml, "{name}:context-fill;");
                return;
            }
            SVGPaintKind::ContextStroke => {
                let _ = write!(self.xml, "{name}:context-stroke;");
                return;
            }
            SVGPaintKind::None => None,
        };
        match color {
            Some(color) if color.is_currentcolor() => {
                let _ = write!(self.xml, "{name}:currentColor;");
            }
            Some(color) => {
                write_color(name, &color.resolve_to_absolute(current), &mut self.xml);
            }
            None => {
                let _ = write!(self.xml, "{name}:none;");
            }
        }
    }

    /// Writes a copy of what a `use` element shows, with the styles that it has
    /// there.
    fn write_use(&mut self, id: NodeId, css: &ComputedValues, place: Place<'_>) {
        let document = self.document;
        let own_name = (place.copies == 0)
            .then(|| self.note(id, "use", css))
            .flatten();
        let Some(href) = document.href(id) else {
            return;
        };
        let Some(target) = href.trim().strip_prefix('#') else {
            self.write_file_part(id, css, place, href, own_name.as_deref());
            return;
        };
        let Some(target) = self.find(id, target) else {
            return;
        };
        let mut around = std::iter::successors(Some(id), |&id| document.parent(id));
        if around.any(|id| id == target)
            || self.copying.contains(&target)
            || self.copying.len() >= DEEPEST_COPY
        {
            return;
        }
        let Some(kind) = document.svg_element(target) else {
            return;
        };
        let Some(target_css) = self.cascade.style_inside(document, target, target, css) else {
            return;
        };
        let font_size = css.get_font().font_size.used_size().px();
        let initial = self.cascade.initial_style().get_svg();
        let svg = css.get_svg();
        let (width, height) = (self.view.width, self.view.height);
        let offset = |styled: &CssLength, unset: &CssLength, name, basis: f32| {
            if styled != unset {
                return styled.resolve(CSSPixelLength::new(basis)).px();
            }
            document
                .attribute_str(id, name)
                .and_then(|value| crate::svg_text::length(value, font_size, basis))
                .unwrap_or_default()
        };
        let at = Point {
            x: offset(&svg.x, &initial.x, "x", width),
            y: offset(&svg.y, &initial.y, "y", height),
        };
        let translate = if at == Point::default() {
            String::new()
        } else {
            format!("translate({} {})", at.x, at.y)
        };
        self.copying.push(target);
        if let Some(around) = place.in_clip {
            // It can only be a shape there.
            let own = document.attribute_str(id, "transform").unwrap_or_default();
            let transform = format!("{around}{own} {translate} ");
            let place = Place {
                around: Some(css),
                copies: place.copies + 1,
                in_clip: Some(&transform),
            };
            self.write_node(target, target_css, place);
            self.copying.pop();
            return;
        }
        self.xml.push_str("<g");
        self.write_style(id, "use", css, place.around);
        // Its place is a part of its own transform, also for what cuts it.
        self.write_transform(id, css, ["", &translate]);
        if let Some(name) = &own_name {
            let _ = write!(self.xml, " id=\"{name}\"");
        }
        self.xml.push('>');
        let place = Place {
            around: Some(css),
            copies: place.copies + 1,
            in_clip: None,
        };
        // What is measured stands for the element that shows the copy.
        if matches!(kind, "symbol" | "svg") {
            self.xml.push_str("<svg");
            for (name, size) in [
                ("width", &css.get_position().width),
                ("height", &css.get_position().height),
            ] {
                let own = document.attribute_str(id, name);
                let from = document
                    .attribute_str(target, name)
                    .filter(|_| kind == "svg");
                if let CssSize::LengthPercentage(size) = size {
                    self.write_attribute(name, &size.to_css_string());
                } else if let Some(value) = own.or(from) {
                    self.write_attribute(name, value);
                }
            }
            for name in ["viewBox", "preserveAspectRatio"] {
                if let Some(value) = document.attribute_str(target, name) {
                    self.write_attribute(name, value);
                }
            }
            self.write_style(target, kind, &target_css, Some(css));
            self.xml.push('>');
            self.write_children(target, &target_css, place);
            self.xml.push_str("</svg>");
        } else {
            self.write_node(target, target_css, place);
        }
        self.xml.push_str("</g>");
        self.copying.pop();
    }

    /// Writes what a `use` element shows of another file. That has its own styles, and
    /// those of the element for what they leave open.
    fn write_file_part(
        &mut self,
        id: NodeId,
        css: &ComputedValues,
        place: Place<'_>,
        href: &str,
        own_name: Option<&str>,
    ) {
        let document = self.document;
        let resources = self.cascade.resources();
        let Some((part, target)) = resources
            .resolve(href)
            // Chromium takes no data there.
            .filter(|url| place.in_clip.is_none() && url.scheme() != "data")
            .and_then(|url| self.images.part_of_file(resources, &url))
        else {
            return;
        };
        self.xml.push_str(&part);
        self.xml.push_str("<g");
        self.write_style(id, "use", css, place.around);
        self.write_transform(id, css, [""; 2]);
        if let Some(name) = own_name {
            let _ = write!(self.xml, " id=\"{name}\"");
        }
        self.xml.push_str("><use");
        for name in ["x", "y", "width", "height"] {
            if let Some(value) = document.attribute_str(id, name) {
                self.write_attribute(name, value);
            }
        }
        self.write_attribute("href", &format!("#{target}"));
        self.xml.push_str("/></g>");
    }

    /// The runs of a text, with the paths that it goes along noted.
    fn runs(&mut self, text: NodeId) -> Vec<Run> {
        let document = self.document;
        for &child in document.children(text).unwrap_or_default() {
            if document.svg_element(child) == Some("textPath")
                && let Some(href) = document.href(child)
                && let Some(id) = href.trim().strip_prefix('#')
            {
                self.find(child, id);
            }
        }
        let sources = Sources {
            document,
            cascade: self.cascade,
            fonts: self.fonts,
            images: self.images,
        };
        crate::svg_text::runs(sources, text)
    }

    /// Writes the boxes of a text and of the elements in it.
    fn write_text_boxes(&mut self, text: NodeId, css: &ComputedValues) {
        let document = self.document;
        self.xml.push_str("<g");
        if let Some(name) = self.note(text, "text", css) {
            let _ = write!(self.xml, " id=\"{name}\"");
        }
        self.write_transform(text, css, [""; 2]);
        self.xml.push('>');
        let runs = self.runs(text);
        let mut pending = vec![text];
        while let Some(node) = pending.pop() {
            let children = document.children(node).unwrap_or_default().iter().rev();
            pending.extend(children.copied().filter(|&child| {
                let kind = element_name(document, child);
                matches!(kind, Some("tspan" | "textPath" | "a"))
            }));
            let rects = crate::svg_text::within(document, &runs, node).map(|run| run.rect);
            let Rect { origin, size } = crate::query::bounding(rects);
            if let Some(css) = self.cascade.any_style(document, node)
                && let Some(name) = self.note(node, "tspan", &css)
            {
                let _ = write!(
                    self.xml,
                    "<rect id=\"{name}\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/>",
                    origin.x, origin.y, size.width, size.height
                );
            }
        }
        self.xml.push_str("</g>");
    }

    /// Writes a text as one shape.
    fn write_text_outline(&mut self, text: NodeId, css: &ComputedValues, place: Place<'_>) {
        let runs = self.runs(text);
        self.xml.push_str("<path");
        self.write_transform(text, css, [place.in_clip.unwrap_or_default(), ""]);
        self.xml.push_str(" d=\"");
        for run in &runs {
            self.write_outline(run);
        }
        self.xml.push_str("\"/>");
    }

    fn write_outline(&mut self, run: &Run) {
        let commands = crate::svg_text::draw(self.fonts, self.document, run);
        self.write_commands(commands.into_iter());
    }

    fn write_commands(&mut self, commands: impl Iterator<Item = PathCommand>) {
        let xml = &mut self.xml;
        for command in commands {
            let _ = match command {
                PathCommand::Move(to) => write!(xml, "M{} {}", to.x, to.y),
                PathCommand::Line(to) => write!(xml, "L{} {}", to.x, to.y),
                PathCommand::Quad { control, to } => {
                    write!(xml, "Q{} {} {} {}", control.x, control.y, to.x, to.y)
                }
                PathCommand::Cubic {
                    control1: a,
                    control2: b,
                    to,
                } => write!(xml, "C{} {} {} {} {} {}", a.x, a.y, b.x, b.y, to.x, to.y),
                PathCommand::Close => write!(xml, "Z"),
            };
        }
    }

    /// Writes the glyphs of an SVG text as paths, in a group for each element in it.
    fn write_glyphs(&mut self, node: NodeId, css: &ComputedValues, runs: &[Run]) {
        for &child in self.document.children(node).unwrap_or_default() {
            let mut own = runs.iter().filter(|run| run.source == child).peekable();
            if own.peek().is_some() {
                self.xml.push_str("<path d=\"");
                own.for_each(|run| self.write_outline(run));
                self.xml.push_str("\"/>");
            } else if let Some(kind @ ("tspan" | "textPath" | "a")) =
                element_name(self.document, child)
                && let Some(own) = self.cascade.any_style(self.document, child)
            {
                self.xml.push_str("<g");
                self.write_style(child, kind, &own, Some(css));
                self.xml.push('>');
                self.write_glyphs(child, &own, runs);
                self.xml.push_str("</g>");
            }
        }
    }
}

/// The area that a mask or a filter is for, on a box of this size.
pub(crate) fn area_of(
    document: &Document,
    element: NodeId,
    units: &str,
    css: &ComputedValues,
    size: Size,
) -> Rect {
    let font_size = css.get_font().font_size.used_size().px();
    let is_scaled = document.attribute_str(element, units) != Some("userSpaceOnUse");
    let side = |name, unset: f32, all: f32| {
        // A number is a part of the box there, as percentages always are.
        let (basis, scale) = if is_scaled { (1.0, all) } else { (all, 1.0) };
        let value = document.attribute_str(element, name);
        let value = value.and_then(|value| crate::svg_text::length(value, font_size, basis));
        value.map_or(unset * all, |value| value * scale)
    };
    Rect::new(
        side("x", -0.1, size.width),
        side("y", -0.1, size.height),
        side("width", 1.2, size.width),
        side("height", 1.2, size.height),
    )
}

fn write_color(property: &str, color: &AbsoluteColor, xml: &mut String) {
    let [r, g, b, a] = vellium_style::canvas_rgba8(color);
    let _ = write!(xml, "{property}:#{r:02x}{g:02x}{b:02x}{a:02x};");
}

fn is_xml_name(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn escape(value: &str, xml: &mut String) {
    for c in value.chars() {
        match c {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' => xml.push_str("&quot;"),
            c @ ('\t' | '\n' | '\r') => xml.push(c),
            c if !c.is_control() => xml.push(c),
            _ => {}
        }
    }
}
