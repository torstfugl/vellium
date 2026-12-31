// SPDX-License-Identifier: MIT
//! Which filters of the renderer do what an SVG `filter` element does. They
//! follow one another, so only what is a chain of them, with shadows below the
//! content, can be drawn.

use style::{properties::ComputedValues, values::computed::svg::ColorInterpolation};
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{Filter, PaintColor, Shadow},
};

/// What a primitive gives.
#[derive(Clone, Debug, PartialEq)]
enum Image {
    /// The content after some filters.
    Content(Vec<Filter>),
    /// The shape of the content in one color.
    Shape(Shadow),
    /// A color all over.
    Flood([f32; 4]),
}

const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// What a `filter` element does to a box, or nothing if that takes more than the
/// renderer has.
pub(crate) fn read(
    document: &Document,
    cascade: &Cascade<'_>,
    filter: NodeId,
) -> Option<Vec<Filter>> {
    let is_scaled = document.attribute_str(filter, "primitiveUnits") == Some("objectBoundingBox");
    let mut named: Vec<(&str, Image)> = Vec::new();
    let mut last = Image::Content(Vec::new());
    let mut any = false;
    for &node in document.children(filter)? {
        let Some(name) = document
            .svg_element(node)
            .filter(|name| name.starts_with("fe"))
        else {
            continue;
        };
        let attribute = |name| document.attribute_str(node, name).map(str::trim);
        // A part of the area is not a filter of all of it.
        if is_scaled
            || ["x", "y", "width", "height"]
                .iter()
                .any(|&name| attribute(name).is_some())
        {
            return None;
        }
        let named_image = |name: Option<&str>| -> Option<Image> {
            match name.map(str::trim) {
                None | Some("") => Some(last.clone()),
                Some("SourceGraphic") => Some(Image::Content(Vec::new())),
                Some("SourceAlpha") => Some(shape(BLACK)),
                Some("BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint") => None,
                Some(name) => {
                    let known = named.iter().rev().find(|(known, _)| *known == name);
                    Some(known.map_or_else(|| last.clone(), |(_, image)| image.clone()))
                }
            }
        };
        let input = |name| named_image(attribute(name));
        let css = cascade.any_style(document, node)?;
        let pair = |name| numbers(attribute(name).unwrap_or_default());
        let number = |name, unset| pair(name).first().copied().unwrap_or(unset);
        let result = match name {
            "feGaussianBlur" => {
                let deviation = pair("stdDeviation");
                let x = deviation.first().copied().unwrap_or(0.0);
                if deviation.get(1).is_some_and(|&y| y != x) {
                    return None;
                }
                blurred(input("in")?, x.max(0.0))
            }
            "feOffset" => moved(input("in")?, number("dx", 0.0), number("dy", 0.0))?,
            "feFlood" => Image::Flood(flood(&css)),
            "feDropShadow" => {
                let deviation = number("stdDeviation", 2.0).max(0.0);
                let shadow = Shadow {
                    offset: Point {
                        x: number("dx", 2.0),
                        y: number("dy", 2.0),
                    },
                    blur: deviation,
                    ..plain(flood(&css))
                };
                over(input("in")?, Image::Shape(shadow))?
            }
            "feMerge" => {
                let mut merged: Option<Image> = None;
                for &part in document.children(node)? {
                    if document.svg_element(part) != Some("feMergeNode") {
                        continue;
                    }
                    let top = named_image(document.attribute_str(part, "in"))?;
                    merged = Some(match merged {
                        Some(below) => over(top, below)?,
                        None => top,
                    });
                }
                merged?
            }
            "feBlend" if matches!(attribute("mode"), None | Some("normal")) => {
                over(input("in")?, input("in2")?)?
            }
            "feComposite" => match attribute("operator") {
                None | Some("over") => over(input("in")?, input("in2")?)?,
                Some("in") => within(input("in")?, input("in2")?)?,
                _ => return None,
            },
            "feColorMatrix" => recolored(
                input("in")?,
                attribute("type").unwrap_or("matrix"),
                &pair("values"),
                css.get_inherited_svg().color_interpolation_filters == ColorInterpolation::Srgb,
            )?,
            "feComponentTransfer" => transferred(document, node, input("in")?)?,
            _ => return None,
        };
        any = true;
        if let Some(name) = attribute("result") {
            named.push((name, result.clone()));
        }
        last = result;
    }
    match last {
        // An empty one shows nothing.
        _ if !any => Some(vec![Filter::Opacity(0.0)]),
        Image::Content(filters) => Some(filters),
        Image::Shape(shadow) => Some(vec![Filter::ShadowOnly(shadow)]),
        Image::Flood(_) => None,
    }
}

/// Where a filter of a box with this style and size shows.
pub(crate) fn region(
    document: &Document,
    filter: NodeId,
    css: &ComputedValues,
    size: Size,
) -> Rect {
    crate::svg::area_of(document, filter, "filterUnits", css, size)
}

fn numbers(value: &str) -> Vec<f32> {
    let parts = value.split(|c: char| c.is_ascii_whitespace() || c == ',');
    let parts = parts.filter(|part| !part.is_empty());
    parts.map_while(|part| part.parse().ok()).collect()
}

fn plain([r, g, b, a]: [f32; 4]) -> Shadow {
    Shadow {
        offset: Point::default(),
        blur: 0.0,
        spread: 0.0,
        color: PaintColor::srgb(r, g, b, a),
        inset: false,
    }
}

fn shape(color: [f32; 4]) -> Image {
    Image::Shape(plain(color))
}

fn parts(shadow: &Shadow) -> [f32; 4] {
    let [r, g, b] = shadow.color.components;
    [r, g, b, shadow.color.alpha]
}

fn flood(css: &ComputedValues) -> [f32; 4] {
    let svg = css.get_svg();
    let color = svg.flood_color.resolve_to_absolute(css.get_color());
    let [r, g, b, a] = vellium_style::canvas_rgba8(&color).map(|part| f32::from(part) / 255.0);
    [r, g, b, a * svg.flood_opacity]
}

fn blurred(image: Image, deviation: f32) -> Image {
    match image {
        Image::Content(mut filters) => {
            if deviation > 0.0 {
                filters.push(Filter::Blur(deviation));
            }
            Image::Content(filters)
        }
        // One blur after another is as one with the squares of both.
        Image::Shape(shadow) => Image::Shape(Shadow {
            blur: shadow.blur.hypot(deviation),
            ..shadow
        }),
        flood => flood,
    }
}

fn moved(image: Image, x: f32, y: f32) -> Option<Image> {
    match image {
        Image::Shape(shadow) => Some(Image::Shape(Shadow {
            offset: shadow.offset.offset(Point { x, y }),
            ..shadow
        })),
        Image::Content(_) if (x, y) != (0.0, 0.0) => None,
        same => Some(same),
    }
}

fn over(top: Image, below: Image) -> Option<Image> {
    match (top, below) {
        (top, Image::Flood([.., 0.0])) => Some(top),
        (Image::Flood([.., 0.0]), below) => Some(below),
        // The shadow is of the content without filters, so none may come first.
        (Image::Content(filters), Image::Shape(shadow)) if filters.is_empty() => {
            Some(Image::Content(vec![Filter::DropShadow(shadow)]))
        }
        _ => None,
    }
}

fn within(top: Image, area: Image) -> Option<Image> {
    match (top, area) {
        (Image::Flood([r, g, b, a]), Image::Shape(shadow)) => {
            let color = PaintColor::srgb(r, g, b, a * shadow.color.alpha);
            Some(Image::Shape(Shadow { color, ..shadow }))
        }
        (Image::Flood(color), Image::Content(filters)) if filters.is_empty() => Some(shape(color)),
        _ => None,
    }
}

/// `is_srgb` says whether the matrix is for the colors as they are, and not as
/// light adds up.
fn recolored(image: Image, kind: &str, values: &[f32], is_srgb: bool) -> Option<Image> {
    let first = values.first().copied();
    match image {
        Image::Content(mut filters) => {
            let filter = match (kind, values) {
                ("saturate", _) if is_srgb => Filter::Saturate(first.unwrap_or(1.0)),
                ("hueRotate", _) if is_srgb => Filter::HueRotate(first.unwrap_or(0.0).to_radians()),
                ("matrix", []) => return Some(Image::Content(filters)),
                (
                    "matrix",
                    &[
                        r,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        g,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        b,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        a,
                        0.0,
                    ],
                ) if r == g && g == b && (is_srgb || r == 1.0) && a <= 1.0 => {
                    if a < 1.0 {
                        filters.push(Filter::Opacity(a.max(0.0)));
                    }
                    Filter::Brightness(r)
                }
                _ => return None,
            };
            if filter != Filter::Brightness(1.0) {
                filters.push(filter);
            }
            Some(Image::Content(filters))
        }
        Image::Shape(shadow) if kind == "matrix" && values.len() == 20 => {
            let own = parts(&shadow);
            // Black is the same in both, other colors are not.
            if own[..3] != [0.0; 3] {
                return None;
            }
            let row = |i: usize| (values[i * 5 + 3] == 0.0).then(|| values[i * 5 + 4]);
            let color = [row(0)?, row(1)?, row(2)?].map(|part| part.clamp(0.0, 1.0));
            if values[19] != 0.0 {
                return None;
            }
            let alpha = values[18] * own[3];
            // Soft edges would become hard ones.
            if alpha > 1.0 && shadow.blur > 0.0 {
                return None;
            }
            let [r, g, b] = if is_srgb { color } else { color.map(encoded) };
            let color = PaintColor::srgb(r, g, b, alpha.clamp(0.0, 1.0));
            Some(Image::Shape(Shadow { color, ..shadow }))
        }
        _ => None,
    }
}

/// How sRGB writes an amount of light.
fn encoded(light: f32) -> f32 {
    if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    }
}

fn transferred(document: &Document, node: NodeId, image: Image) -> Option<Image> {
    // The slope and the start of the line of each channel.
    let mut lines = [[1.0, 0.0]; 4];
    for &function in document.children(node)? {
        let channel = match document.svg_element(function) {
            Some("feFuncR") => 0,
            Some("feFuncG") => 1,
            Some("feFuncB") => 2,
            Some("feFuncA") => 3,
            _ => continue,
        };
        let number = |name, unset| {
            let value = document.attribute_str(function, name);
            value
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(unset)
        };
        lines[channel] = match document.attribute_str(function, "type").map(str::trim) {
            None | Some("identity") => [1.0, 0.0],
            Some("linear") => [number("slope", 1.0), number("intercept", 0.0)],
            Some("table") => {
                let table = document.attribute_str(function, "tableValues");
                match numbers(table.unwrap_or_default())[..] {
                    [] => [1.0, 0.0],
                    [from, to] => [to - from, from],
                    _ => return None,
                }
            }
            _ => return None,
        };
    }
    let [r, g, b, a] = lines;
    if r != g || g != b || a[1] != 0.0 || !(0.0..=1.0).contains(&a[0]) {
        return None;
    }
    let fade = (a[0] < 1.0).then_some(a[0]);
    match image {
        Image::Content(mut filters) => {
            let is_srgb = document.computed_style(node).is_some_and(|css| {
                css.get_inherited_svg().color_interpolation_filters == ColorInterpolation::Srgb
            });
            let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
            match r {
                [1.0, 0.0] => {}
                _ if !is_srgb => return None,
                [slope, 0.0] if slope >= 0.0 => filters.push(Filter::Brightness(slope)),
                [slope, start] if slope >= 0.0 && close(start, 0.5 - 0.5 * slope) => {
                    filters.push(Filter::Contrast(slope));
                }
                // From what is left to all but that.
                [slope, start] if slope < 0.0 && close(start, 0.5 - 0.5 * slope) => {
                    filters.push(Filter::Invert(start));
                }
                _ => return None,
            }
            filters.extend(fade.map(Filter::Opacity));
            Some(Image::Content(filters))
        }
        Image::Shape(shadow) if r == [1.0, 0.0] => {
            let color = PaintColor {
                alpha: shadow.color.alpha * a[0],
                ..shadow.color
            };
            Some(Image::Shape(Shadow { color, ..shadow }))
        }
        _ => None,
    }
}
