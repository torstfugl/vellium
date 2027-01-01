// SPDX-License-Identifier: MIT
//! Presentational hints: the attributes that HTML and SVG map to style. They
//! are below all author rules in the cascade.

use std::borrow::Cow;

use markup5ever::{LocalName, ns};
use style::context::QuirksMode;
use style::properties::{
    Importance, PropertyDeclaration, PropertyDeclarationBlock, PropertyId,
    SourcePropertyDeclaration, parse_one_declaration_into,
};
use style::servo_arc::Arc;
use style::shared_lock::{Locked, SharedRwLock};
use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
use style::values::specified::XLang;

use super::Element;

pub(super) type Block = Arc<Locked<PropertyDeclarationBlock>>;

/// What the attributes of one element say about style.
#[derive(Debug)]
pub(super) struct Hints {
    /// For the element itself.
    pub(super) own: Option<Block>,
    /// For the cells of a table, from its `border` and `cellpadding`.
    pub(super) cells: Option<Block>,
}

const CELL_ATTRIBUTES: [&str; 2] = ["border", "cellpadding"];

/// The attribute of any element that says which language its text is in.
const LANGUAGE: &str = "lang";

/// The sizes, and then the others in order for a binary search.
const SVG_ATTRIBUTES: [&str; 45] = [
    "width",
    "height",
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
    "text-anchor",
    "transform",
    "transform-origin",
    "vector-effect",
    "visibility",
    "word-spacing",
];
const SVG_SIZES: usize = 2;

/// Only the size of an `<svg>` is laid out, in units such as `em` too.
fn is_sized(element: &Element) -> bool {
    element.name == markup5ever::local_name!("svg")
}

/// The attributes of `element` that become presentational hints.
fn attributes(element: &Element) -> &'static [&'static str] {
    if element.namespace == ns!(svg) {
        return if is_sized(element) {
            &SVG_ATTRIBUTES
        } else {
            &SVG_ATTRIBUTES[SVG_SIZES..]
        };
    }
    if element.namespace != ns!(html) {
        return &[];
    }
    match &*element.name {
        "img" | "object" => &["width", "height", "align", "border", "hspace", "vspace"],
        "input" => &[
            "type", "width", "height", "align", "border", "hspace", "vspace",
        ],
        "embed" => &["width", "height", "align", "hspace", "vspace"],
        "iframe" => &["width", "height", "align", "frameborder"],
        "video" => &["width", "height"],
        "canvas" => &["width", "height", "align"],
        "hr" => &["width", "size", "align", "color", "noshade"],
        "table" => &[
            "width",
            "height",
            "align",
            "bgcolor",
            "border",
            "cellpadding",
            "cellspacing",
        ],
        "thead" | "tbody" | "tfoot" | "tr" => &["height", "align", "valign", "bgcolor"],
        "td" | "th" => &["width", "height", "align", "valign", "bgcolor", "nowrap"],
        "col" | "colgroup" => &["width"],
        "body" => &["align", "bgcolor"],
        "br" => &["clear"],
        _ => &["align"],
    }
}

fn is_table(element: &Element) -> bool {
    element.namespace == ns!(html) && element.name == markup5ever::local_name!("table")
}

fn value<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element
        .attrs
        .iter()
        .find(|attribute| attribute.namespace == ns!() && &*attribute.name == name)
        .map(|attribute| attribute.scalar.as_str())
}

fn differs(old: &Element, new: &Element, names: &[&str]) -> bool {
    names.iter().any(|name| {
        let name = LocalName::from(*name);
        old.attr(&ns!(), &name) != new.attr(&ns!(), &name)
    })
}

/// Whether the hints differ between two versions of an element, and whether
/// those for its cells do.
pub(super) fn changed(old: &Element, new: &Element) -> [bool; 2] {
    [
        differs(old, new, attributes(new)) || differs(old, new, &[LANGUAGE]),
        is_table(new) && differs(old, new, &CELL_ATTRIBUTES),
    ]
}

fn skip_space(value: &str) -> &str {
    value.trim_start_matches([' ', '\t', '\n', '\r', '\x0c'])
}

/// A dimension attribute: a number, and whether it is a percentage.
fn dimension(value: &str) -> Option<(f32, bool)> {
    let value = skip_space(value);
    let digits = |value: &str| value.bytes().take_while(u8::is_ascii_digit).count();
    let mut end = digits(value);
    if end == 0 {
        return None;
    }
    if value[end..].starts_with('.') {
        end += 1 + digits(&value[end + 1..]);
    }
    let number = value[..end].parse().ok()?;
    // Relative lengths, such as `2*`, are only for framesets.
    (!value[end..].starts_with('*')).then(|| (number, value[end..].starts_with('%')))
}

/// An integer at the start of an attribute.
fn integer(value: &str) -> Option<i32> {
    let value = skip_space(value);
    let sign = usize::from(value.starts_with(['+', '-']));
    let end = sign + value[sign..].bytes().take_while(u8::is_ascii_digit).count();
    value[..end].parse().ok()
}

/// A color by HTML's rules for legacy color values, which give nearly every
/// string a color.
fn legacy_color(value: &str) -> Option<String> {
    let value = value.trim_matches([' ', '\t', '\n', '\r', '\x0c']);
    if value.is_empty() || value.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if let Ok((red, green, blue)) = cssparser::color::parse_named_color(value) {
        return Some(format!("rgb({red} {green} {blue})"));
    }
    if value.len() == 4
        && value.starts_with('#')
        && value[1..].bytes().all(|digit| digit.is_ascii_hexdigit())
    {
        return Some(value.to_owned());
    }
    // Characters outside the BMP count as two, and 128 are enough.
    let mut digits: Vec<u8> = value
        .encode_utf16()
        .take(128)
        .map(|unit| u8::try_from(unit).unwrap_or(b'0'))
        .collect();
    if digits.first() == Some(&b'#') {
        digits.remove(0);
    }
    for digit in &mut digits {
        if !digit.is_ascii_hexdigit() {
            *digit = b'0';
        }
    }
    while digits.is_empty() || !digits.len().is_multiple_of(3) {
        digits.push(b'0');
    }
    let length = digits.len() / 3;
    let mut parts = digits
        .chunks(length)
        .map(|part| &part[length.saturating_sub(8)..]);
    let mut parts: [&[u8]; 3] = std::array::from_fn(|_| parts.next().unwrap_or_default());
    while parts[0].len() > 2 && parts.iter().all(|part| part[0] == b'0') {
        parts = parts.map(|part| &part[1..]);
    }
    let mut color = String::from("#");
    for part in parts {
        if part.len() == 1 {
            color.push('0');
        }
        color.extend(part.iter().take(2).map(|&digit| char::from(digit)));
    }
    Some(color)
}

/// Collects the declarations of one block.
struct Declarations<'a> {
    block: PropertyDeclarationBlock,
    lock: &'a SharedRwLock,
    url: &'a UrlExtraData,
}

impl Declarations<'_> {
    fn language(&mut self, language: &str) {
        let language = PropertyDeclaration::XLang(XLang(language.into()));
        self.block.push(language, Importance::Normal);
    }

    fn add(&mut self, property: &str, value: &str) {
        self.add_as(property, value, style_traits::ParsingMode::DEFAULT);
    }

    fn add_as(&mut self, property: &str, value: &str, mode: style_traits::ParsingMode) {
        let Ok(id) = PropertyId::parse_enabled_for_all_content(property) else {
            return;
        };
        let mut declarations = SourcePropertyDeclaration::default();
        if parse_one_declaration_into(
            &mut declarations,
            id,
            value,
            Origin::Author,
            self.url,
            None,
            mode,
            QuirksMode::NoQuirks,
            CssRuleType::Style,
        )
        .is_ok()
        {
            self.block.extend(declarations.drain(), Importance::Normal);
        }
    }

    fn add_dimension(&mut self, properties: &[&str], value: Option<&str>) {
        let Some((number, percent)) = value.and_then(dimension) else {
            return;
        };
        let unit = if percent { "%" } else { "px" };
        for property in properties {
            self.add(property, &format!("{number}{unit}"));
        }
    }

    fn add_nonzero(&mut self, property: &str, value: Option<&str>) {
        let nonzero = |value: &&str| dimension(value).is_some_and(|(number, _)| number != 0.0);
        self.add_dimension(&[property], value.filter(nonzero));
    }

    /// The ratio of the size attributes, for when nothing else gives one.
    fn add_ratio(&mut self, size: Option<[f32; 2]>) {
        if let Some([width, height]) = size {
            self.add("aspect-ratio", &format!("auto {width} / {height}"));
        }
    }

    fn add_color(&mut self, property: &str, value: Option<&str>) {
        if let Some(color) = value.and_then(legacy_color) {
            self.add(property, &color);
        }
    }

    fn finish(self) -> Option<Block> {
        (!self.block.is_empty()).then(|| Arc::new(self.lock.wrap(self.block)))
    }
}

/// `align` on elements that text flows around.
fn align_replaced(out: &mut Declarations<'_>, value: &str) {
    let value = value.to_ascii_lowercase();
    let vertical = match &*value {
        "left" | "right" => {
            out.add("float", &value);
            "top"
        }
        "absmiddle" => "middle",
        // Chromium puts the middle on the baseline, which has no keyword here.
        "middle" | "center" => "middle",
        "absbottom" => "bottom",
        "bottom" => "baseline",
        "texttop" => "text-top",
        value => value,
    };
    out.add("vertical-align", vertical);
}

/// `align` on elements that align the text in them. Block children of `block`
/// elements go with the text, which the `-webkit-` keywords say.
fn align_text(out: &mut Declarations<'_>, value: &str, block: bool, cell: bool) {
    let value = value.to_ascii_lowercase();
    out.add(
        "text-align",
        match (&*value, block) {
            ("middle", false) => "center",
            ("center" | "middle", true) => "-webkit-center",
            ("left", true) => "-webkit-left",
            ("right", true) => "-webkit-right",
            ("absmiddle", true) if cell => "center",
            (value, _) => value,
        },
    );
}

fn align_margins(out: &mut Declarations<'_>, value: &str) {
    let [left, right] = if value.eq_ignore_ascii_case("left") {
        ["0", "auto"]
    } else if value.eq_ignore_ascii_case("right") {
        ["auto", "0"]
    } else {
        ["auto", "auto"]
    };
    out.add("margin-left", left);
    out.add("margin-right", right);
}

/// The width that `border` on a table asks for. Nearly all values that are
/// not numbers mean 1.
fn table_border(element: &Element) -> i32 {
    value(element, "border").map_or(0, |value| {
        integer(value).filter(|&width| width >= 0).unwrap_or(1)
    })
}

/// The `transform` attribute of an SVG as CSS writes it. It has numbers for
/// lengths and angles, and turns can have a center.
fn svg_transform(value: &str) -> Option<String> {
    let mut css = String::new();
    for function in value.split(')') {
        let function = function.trim_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if function.is_empty() {
            continue;
        }
        let (name, arguments) = function.split_once('(')?;
        let numbers = arguments.split(|c: char| c.is_ascii_whitespace() || c == ',');
        let numbers = numbers.filter(|number| !number.is_empty());
        let numbers: Vec<f32> = numbers
            .map(|number| number.parse().ok())
            .collect::<Option<_>>()?;
        css += &match (name.trim(), &numbers[..]) {
            ("translate", [x]) => format!("translate({x}px) "),
            ("translate", [x, y]) => format!("translate({x}px,{y}px) "),
            ("rotate", [angle]) => format!("rotate({angle}deg) "),
            ("rotate", [angle, x, y]) => format!(
                "translate({x}px,{y}px) rotate({angle}deg) translate({}px,{}px) ",
                -x, -y
            ),
            (name @ ("skewX" | "skewY"), [angle]) => format!("{name}({angle}deg) "),
            ("scale", [x]) => format!("scale({x}) "),
            ("scale", [x, y]) => format!("scale({x},{y}) "),
            ("matrix", [a, b, c, d, e, f]) => format!("matrix({a},{b},{c},{d},{e},{f}) "),
            _ => return None,
        };
    }
    Some(css)
}

fn svg(out: &mut Declarations<'_>, element: &Element) {
    // Drawings read the attributes of the elements in them, but their own boxes
    // go by the style.
    if &*element.name == "svg"
        && let Some(transform) = value(element, "transform").and_then(svg_transform)
    {
        out.add("transform", &transform);
    }
    let (sizes, known) = SVG_ATTRIBUTES.split_at(SVG_SIZES);
    let sizes = if is_sized(element) { sizes } else { &[] };
    for attribute in &element.attrs {
        if attribute.namespace == ns!()
            && &*attribute.name != "transform"
            && (known.binary_search(&&*attribute.name).is_ok() || sizes.contains(&&*attribute.name))
        {
            // Lengths are in user units there.
            out.add_as(
                &attribute.name,
                attribute.scalar.as_str(),
                style_traits::ParsingMode::ALLOW_UNITLESS_LENGTH,
            );
        }
    }
}

fn html(out: &mut Declarations<'_>, element: &Element) {
    let get = |name| value(element, name);
    let name = &*element.name;
    if matches!(name, "img" | "input" | "object" | "embed") {
        out.add_dimension(&["margin-left", "margin-right"], get("hspace"));
        out.add_dimension(&["margin-top", "margin-bottom"], get("vspace"));
    }
    // Other fields take no more than their margins from these attributes.
    if name == "input" && !get("type").is_some_and(|kind| kind.eq_ignore_ascii_case("image")) {
        return;
    }
    match name {
        "img" | "input" | "object" | "embed" | "iframe" | "video" => {
            out.add_dimension(&["width"], get("width"));
            out.add_dimension(&["height"], get("height"));
            if matches!(name, "img" | "input" | "video") {
                let pixels = |name| {
                    let (number, percent) = dimension(get(name)?)?;
                    (!percent).then_some(number)
                };
                out.add_ratio(pixels("width").zip(pixels("height")).map(<[f32; 2]>::from));
            }
            if name == "iframe" {
                if get("frameborder").is_some_and(|value| integer(value).unwrap_or(0) == 0) {
                    out.add("border-width", "0px");
                }
            } else if name != "embed"
                && name != "video"
                && let Some(border) = get("border")
            {
                let width = integer(border).unwrap_or(0).max(0);
                out.add("border", &format!("{width}px solid"));
            }
            if name != "video"
                && let Some(align) = get("align")
            {
                align_replaced(out, align);
            }
        }
        "br" => {
            if let Some(clear) = get("clear") {
                let clear = clear.to_ascii_lowercase();
                out.add("clear", if clear == "all" { "both" } else { &clear });
            }
        }
        "hr" => {
            let color = get("color").and_then(legacy_color);
            let flat = color.is_some() || get("noshade").is_some();
            if flat {
                let color = color.map_or(Cow::Borrowed("gray"), Cow::Owned);
                out.add("border-style", "solid");
                out.add("border-color", &color);
                out.add("background-color", &color);
            }
            if let Some(size) = get("size") {
                match integer(size).unwrap_or(0) {
                    ..=1 => out.add("border-bottom-width", "0"),
                    size => out.add("height", &format!("{}px", size - 2)),
                }
            }
            out.add_dimension(&["width"], get("width"));
            if let Some(align) = get("align") {
                align_margins(out, align);
            }
        }
        "table" => {
            out.add_nonzero("width", get("width"));
            out.add_nonzero("height", get("height"));
            out.add_color("background-color", get("bgcolor"));
            let border = table_border(element);
            if border > 0 {
                out.add("border", &format!("{border}px outset"));
            }
            if let Some((spacing, false)) = get("cellspacing").and_then(dimension) {
                out.add("border-spacing", &format!("{spacing}px"));
            }
            match get("align") {
                Some(align) if align.eq_ignore_ascii_case("center") => {
                    align_margins(out, align);
                }
                Some(align) => out.add("float", align),
                None => {}
            }
        }
        "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" => {
            if matches!(name, "td" | "th") {
                out.add_nonzero("width", get("width"));
                out.add_nonzero("height", get("height"));
                if get("nowrap").is_some() {
                    out.add("white-space", "nowrap");
                }
            } else {
                out.add_dimension(&["height"], get("height"));
            }
            out.add_color("background-color", get("bgcolor"));
            if let Some(align) = get("align") {
                align_text(out, align, true, true);
            }
            let aligns = ["top", "middle", "bottom", "baseline"];
            if let Some(align) = get("valign")
                && let Some(align) = aligns.iter().find(|name| name.eq_ignore_ascii_case(align))
            {
                out.add("vertical-align", align);
            }
        }
        "col" | "colgroup" => out.add_dimension(&["width"], get("width")),
        _ => {
            if name == "canvas" {
                // Its attributes are the size of its bitmap, not style.
                let side = |name| integer(get(name)?).filter(|&side| side >= 0);
                let size = side("width").zip(side("height"));
                out.add_ratio(size.map(|(width, height)| [width as f32, height as f32]));
            }
            out.add_color(
                "background-color",
                get("bgcolor").filter(|_| name == "body"),
            );
            if let Some(align) = get("align") {
                align_text(out, align, matches!(name, "div" | "p"), false);
            }
        }
    }
}

fn cells(out: &mut Declarations<'_>, table: &Element) {
    if table_border(table) > 0 {
        out.add("border", "1px inset");
        out.add("border-color", "inherit");
    }
    if let Some(padding) = value(table, "cellpadding").filter(|value| !value.is_empty()) {
        let padding = integer(padding).unwrap_or(0).max(0);
        out.add("padding", &format!("{padding}px"));
    }
}

/// The language that a `<meta http-equiv="content-language">` gives the page.
pub(super) fn content_language(element: &Element) -> Option<&str> {
    if element.name != markup5ever::local_name!("meta") || element.namespace != ns!(html) {
        return None;
    }
    let names = |name: &&str| name.eq_ignore_ascii_case("content-language");
    value(element, "http-equiv").filter(names)?;
    value(element, "content").filter(|language| !language.is_empty())
}

/// The hint for an element in a language.
pub(super) fn language(language: &str, lock: &SharedRwLock, url: &UrlExtraData) -> Block {
    let mut out = Declarations {
        block: PropertyDeclarationBlock::default(),
        lock,
        url,
    };
    out.language(language);
    out.finish().expect("a declaration")
}

pub(super) fn hints(
    element: &Element,
    lock: &SharedRwLock,
    url: &UrlExtraData,
) -> Option<Box<Hints>> {
    let names = attributes(element);
    let gives_hint = |name: &str| names.contains(&name) || name == LANGUAGE;
    if !element
        .attrs
        .iter()
        .any(|attribute| attribute.namespace == ns!() && gives_hint(&attribute.name))
    {
        return None;
    }
    let collect = |collect: fn(&mut Declarations<'_>, &Element)| {
        let mut out = Declarations {
            block: PropertyDeclarationBlock::default(),
            lock,
            url,
        };
        collect(&mut out, element);
        out.finish()
    };
    let hints = Hints {
        own: collect(|out, element| {
            if element.namespace == ns!(svg) {
                svg(out, element);
            } else if element.namespace == ns!(html) {
                html(out, element);
            }
            if let Some(language) = value(element, LANGUAGE) {
                out.language(language);
            }
        }),
        cells: is_table(element).then(|| collect(cells)).flatten(),
    };
    (hints.own.is_some() || hints.cells.is_some()).then(|| Box::new(hints))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checked in Chromium with `bgcolor`.
    #[test]
    fn reads_legacy_colors_as_chromium_does() {
        for (value, color) in [
            ("red", Some("rgb(255 0 0)")),
            (" RED ", Some("rgb(255 0 0)")),
            ("#f00", Some("#f00")),
            ("#ff0000", Some("#ff0000")),
            ("f00", Some("#0f0000")),
            ("chucknorris", Some("#c00000")),
            ("transparent", None),
            ("", None),
            ("#12", Some("#010200")),
            ("#1234567890", Some("#125690")),
            ("rgb(1,2,3)", Some("#001030")),
            ("inherit", Some("#00e000")),
            ("currentcolor", Some("#c0e000")),
            ("blue green", Some("#b000e0")),
            ("GrayText", Some("#0a0e00")),
        ] {
            assert_eq!(legacy_color(value).as_deref(), color, "{value:?}");
        }
    }

    #[test]
    fn reads_dimensions_as_chromium_does() {
        for (value, expected) in [
            (" 10", Some((10.0, false))),
            ("+10", None),
            ("-10", None),
            ("10.5.5", Some((10.5, false))),
            (".5", None),
            ("10px", Some((10.0, false))),
            ("10%", Some((10.0, true))),
            ("2*", None),
            ("1e2", Some((1.0, false))),
            ("", None),
        ] {
            assert_eq!(dimension(value), expected, "{value:?}");
        }
    }
}
