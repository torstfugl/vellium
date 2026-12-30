// SPDX-License-Identifier: MIT

use std::fmt::Write;

use style::{
    color::AbsoluteColor,
    properties::ComputedValues,
    values::computed::{SVGPaint, SVGPaintKind, VectorEffect},
};
use style_traits::ToCss;
use vellium_mirror::Document;
use vellium_text::Fonts;
use vellium_types::{
    NodeId, Rect, Size,
    fragment::{MirrorRead, PathCommand},
};

use crate::{svg_map::Names, svg_text::Run};

/// What an inline SVG draws at a size, as a document of its own. Empty when the
/// size is.
pub(crate) fn markup(document: &Document, fonts: &mut Fonts, root: NodeId, size: Size) -> String {
    let mut xml = String::new();
    if size.width > 0.0 && size.height > 0.0 {
        write_node(document, fonts, root, Some(size), None, &mut xml);
    }
    xml
}

pub(crate) fn element_name(document: &Document, id: NodeId) -> Option<String> {
    let name = document.node(id)?.name?;
    let namespace = document.atom(name.namespace?)?;
    namespace
        .iter()
        .copied()
        .eq("http://www.w3.org/2000/svg".encode_utf16())
        .then(|| String::from_utf16_lossy(document.atom(name.local).unwrap_or_default()))
}

/// Writes the boxes of a text and of the elements in it.
fn write_text_boxes(
    document: &Document,
    fonts: &mut Fonts,
    text: NodeId,
    names: &mut Names,
    xml: &mut String,
) {
    let name = names.name(document, text, "text");
    let _ = write!(xml, "<g id=\"{}\"", escaped(&name));
    if let Some(transform) = document.attribute(text, "transform") {
        xml.push_str(" transform=\"");
        escape(transform, xml);
        xml.push('"');
    }
    xml.push('>');
    let runs = crate::svg_text::runs(fonts, document, text);
    let mut pending = vec![text];
    while let Some(node) = pending.pop() {
        let children = document.children(node).unwrap_or_default().iter().rev();
        pending.extend(children.copied().filter(|&child| {
            let kind = element_name(document, child);
            matches!(kind.as_deref(), Some("tspan" | "textPath" | "a"))
        }));
        let rects = crate::svg_text::within(document, &runs, node).map(|run| run.rect);
        let Rect { origin, size } = crate::query::bounding(rects);
        let name = names.name(document, node, "tspan");
        let _ = write!(
            xml,
            "<rect id=\"{}\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/>",
            escaped(&name),
            origin.x,
            origin.y,
            size.width,
            size.height
        );
    }
    xml.push_str("</g>");
}

/// Writes the glyphs of an SVG text as paths, in a group for each element in it.
fn write_glyphs(
    document: &Document,
    fonts: &mut Fonts,
    node: NodeId,
    runs: &[Run],
    xml: &mut String,
) {
    for &child in document.children(node).unwrap_or_default() {
        if let Some(run) = runs.iter().find(|run| run.source == child) {
            let glyphs = crate::svg_text::draw(fonts, document, run);
            xml.push_str("<path d=\"");
            for command in glyphs {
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
            xml.push_str("\"/>");
        } else if matches!(
            element_name(document, child).as_deref(),
            Some("tspan" | "a")
        ) {
            xml.push_str("<g");
            write_paints(document, child, false, false, xml);
            for name in ["fill", "stroke"] {
                // Paint servers stay in the attributes.
                if let Some(value) = document.attribute(child, name) {
                    let _ = write!(xml, " {name}=\"");
                    escape(value, xml);
                    xml.push('"');
                }
            }
            xml.push('>');
            write_glyphs(document, fonts, child, runs, xml);
            xml.push_str("</g>");
        }
    }
}

/// Whether nothing in an element has a box.
fn is_empty(document: &Document, node: NodeId) -> bool {
    document
        .children(node)
        .unwrap_or_default()
        .iter()
        .all(|&child| match element_name(document, child).as_deref() {
            Some("g" | "a") => is_empty(document, child),
            Some("title" | "desc" | "defs" | "clipPath" | "mask" | "style") | None => true,
            _ => false,
        })
}

/// Writes an element and what is in it. With `names` it is written to be
/// mapped: each element with an id, and all shapes painted.
pub(crate) fn write_node(
    document: &Document,
    fonts: &mut Fonts,
    id: NodeId,
    root_size: Option<Size>,
    mut names: Option<&mut Names>,
    xml: &mut String,
) {
    let Some(node) = MirrorRead::node(document, id) else {
        return;
    };
    let Some(name) = node.name else {
        if let Some(text) = node.text {
            escape(text, xml);
        }
        return;
    };
    if !name
        .namespace
        .and_then(|ns| document.atom(ns))
        .is_some_and(|ns| {
            ns.iter()
                .copied()
                .eq("http://www.w3.org/2000/svg".encode_utf16())
        })
    {
        return;
    }
    let name = String::from_utf16_lossy(document.atom(name.local).unwrap_or_default());
    if !is_xml_name(&name) {
        return;
    }
    if name == "text"
        && let Some(names) = names.as_deref_mut()
    {
        write_text_boxes(document, fonts, id, names, xml);
        return;
    }
    let runs = (name == "text").then(|| crate::svg_text::runs(fonts, document, id));
    let own_name = names
        .as_deref_mut()
        .map(|names| names.name(document, id, &name));
    // An image counts as its box, whatever is in it.
    let name = match &*name {
        "image" if names.is_some() => "rect".to_owned(),
        "text" => "g".to_owned(),
        _ => name,
    };
    // The root has a group for all in it, which its own attributes do not move.
    let has_group = root_size.is_some() && own_name.is_some();
    let _ = write!(xml, "<{name}");
    if let Some(size) = root_size {
        let _ = write!(
            xml,
            " xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{}\" height=\"{}\"",
            size.width, size.height
        );
    }
    let is_mapped = names.is_some();
    let projected = write_paints(document, id, root_size.is_some(), is_mapped, xml);
    for attr in node.attrs {
        let Some(name) = document.atom(attr.name) else {
            continue;
        };
        let name = String::from_utf16_lossy(name);
        let name = name.rsplit('\0').next().unwrap_or_default();
        if !is_xml_name(name)
            || name == "xmlns"
            || name.starts_with("xmlns:")
            || (projected && matches!(name, "style" | "vector-effect"))
            || (root_size.is_some() && matches!(name, "width" | "height"))
            || (is_mapped && matches!(name, "id" | "mask" | "filter"))
        {
            continue;
        }
        let _ = write!(xml, " {name}=\"");
        escape(attr.value, xml);
        xml.push('"');
    }
    if let Some(name) = own_name.as_deref().filter(|_| !has_group) {
        let _ = write!(xml, " id=\"{}\"", escaped(name));
    }
    xml.push('>');
    if let Some(name) = own_name.as_deref().filter(|_| has_group) {
        let _ = write!(xml, "<g id=\"{}\">", escaped(name));
    }
    if let (Some(names), Some(own_name)) = (names.as_deref_mut(), &own_name)
        && matches!(&*name, "g" | "a")
        && is_empty(document, id)
    {
        // Something that shows where the coordinates of the group start.
        names.mark_empty(own_name);
        xml.push_str("<path d=\"M0 0H1V1H0Z\"/>");
    }
    if let Some(runs) = runs {
        write_glyphs(document, fonts, id, &runs, xml);
    } else {
        for &child in document.children(id).unwrap_or_default() {
            write_node(document, fonts, child, None, names.as_deref_mut(), xml);
        }
    }
    if has_group {
        xml.push_str("</g>");
    }
    let _ = write!(xml, "</{name}>");
}

fn write_paints(
    document: &Document,
    id: NodeId,
    root: bool,
    is_mapped: bool,
    xml: &mut String,
) -> bool {
    let Some(css) = document.computed_style(id) else {
        return false;
    };
    let original = document.attribute(id, "style");
    let parent = (!root)
        .then(|| {
            document
                .parent(id)
                .and_then(|parent| document.computed_style(parent))
        })
        .flatten();
    // usvg sees this subtree in isolation. Carry computed paints over the
    // document cascade, including values reached through custom properties.
    // Leave inherited declarations implicit so a referenced <use> subtree
    // can still pick up the instance's own inherited paint.
    xml.push_str(" style=\"");
    let current = css.get_color();
    if original.is_some()
        || parent
            .as_ref()
            .is_none_or(|parent| parent.get_color() != current)
    {
        write_color("color", current, xml);
    }
    if original.is_some()
        || parent
            .as_ref()
            .is_none_or(|parent| parent.get_fill() != css.get_fill())
    {
        write_paint("fill", css.get_fill(), current, xml);
    }
    if original.is_some()
        || parent
            .as_ref()
            .is_none_or(|parent| parent.get_stroke() != css.get_stroke())
    {
        write_paint("stroke", css.get_stroke(), current, xml);
    }
    write_shape(document, id, &css, parent.as_deref(), root, xml);
    if let Some(original) = original {
        escape(original, xml);
    }
    if is_mapped {
        // The pointer hits some shapes that do not show, and all have boxes.
        xml.push_str(
            ";fill:#000!important;fill-opacity:1!important;stroke:#000!important;\
             stroke-opacity:1!important;visibility:visible!important;opacity:1!important",
        );
    }
    xml.push('"');
    if css.get_svg().vector_effect != VectorEffect::none() {
        xml.push_str(" vector-effect=\"non-scaling-stroke\"");
    }
    true
}

/// How shapes are drawn, as far as it is not what they get from around them.
fn write_shape(
    document: &Document,
    id: NodeId,
    css: &ComputedValues,
    parent: Option<&ComputedValues>,
    root: bool,
    xml: &mut String,
) {
    let from = parent.map(|parent| parent.get_inherited_svg());
    let own = css.get_inherited_svg();
    let styled = document.attribute(id, "style").is_some();
    macro_rules! inherited {
        ($($name:literal: $get:ident,)*) => {$(
            let value = &own.$get;
            if from.is_none_or(|from| *value != from.$get)
                || styled
                || document.attribute(id, $name).is_some()
            {
                let _ = write!(xml, "{}:{}!important;", $name, value.to_css_string());
            }
        )*};
    }
    inherited! {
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
    // The box of the drawing itself is hidden and faded as any other.
    if root {
        xml.push_str("opacity:1!important;");
        return;
    }
    if css.get_display().is_none() {
        xml.push_str("display:none!important;");
    }
    let opacity = css.get_effects().opacity;
    if opacity != 1.0 || styled {
        let _ = write!(xml, "opacity:{opacity}!important;");
    }
    let visibility = css.get_inherited_box().visibility;
    if styled
        || document.attribute(id, "visibility").is_some()
        || parent.is_none_or(|parent| parent.get_inherited_box().visibility != visibility)
    {
        let _ = write!(xml, "visibility:{}!important;", visibility.to_css_string());
    }
}

fn write_paint(property: &str, paint: &SVGPaint, current: &AbsoluteColor, xml: &mut String) {
    match &paint.kind {
        SVGPaintKind::None => {
            let _ = write!(xml, "{property}:none!important;");
        }
        SVGPaintKind::Color(color) if color.is_currentcolor() => {
            let _ = write!(xml, "{property}:currentColor!important;");
        }
        SVGPaintKind::Color(color) => {
            write_color(property, &color.resolve_to_absolute(current), xml);
        }
        // Keep paint servers and context-dependent values in the SVG source.
        _ => {}
    }
}

fn write_color(property: &str, color: &AbsoluteColor, xml: &mut String) {
    let [r, g, b, a] = vellium_style::canvas_rgba8(color);
    let _ = write!(xml, "{property}:#{r:02x}{g:02x}{b:02x}{a:02x}!important;");
}

fn is_xml_name(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn escaped(value: &str) -> String {
    let mut out = String::new();
    escape(&value.encode_utf16().collect::<Vec<_>>(), &mut out);
    out
}

fn escape(value: &[u16], xml: &mut String) {
    for c in char::decode_utf16(value.iter().copied()) {
        match c.unwrap_or(char::REPLACEMENT_CHARACTER) {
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
