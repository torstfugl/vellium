// SPDX-License-Identifier: MIT

use std::hash::{DefaultHasher, Hash, Hasher};

use style::{
    selector_parser::PseudoElement,
    servo_arc::Arc,
    values::computed::{Appearance, BorderSideWidth, FieldSizing, LineHeight},
};
use taffy::{
    AvailableSpace, Baselines, Layout, LayoutInput, LayoutOutput, LayoutPartialTree, ResolveOrZero,
    RunMode, Size,
};
use vellium_mirror::{Document, InputKind};
use vellium_style::Cascade;
use vellium_text::{ControlMetrics, EditText, Fonts};
use vellium_types::{
    NodeId,
    engine::{Direction, MeasureText},
    journal::ElementState as State,
};

use crate::{
    Css, Id,
    inline::{Inline, in_64ths},
    tree::{BoxTree, Content},
};

mod theme;
pub(crate) use theme::{box_chrome, broken_image, control_art};

/// The frame of a control that has boxes of its own inside: a button, and an
/// input whose parts are in a shadow tree. `None` if the platform draws none.
pub(crate) fn framed(document: &Document, owner: NodeId, css: &Css) -> Option<Kind> {
    if *css.get_appearance() == Appearance::None {
        return None;
    }
    match document.html_element(owner)? {
        "button" => Some(Kind::InputButton),
        "input" => match document.input_kind(owner)? {
            InputKind::Temporal => Some(Kind::Field(InputKind::Temporal)),
            InputKind::Color => Some(Kind::Color),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Checkbox,
    Radio,
    InputButton,
    Color,
    Field(InputKind),
    Multiline,
    Menu,
    List,
}

#[derive(Debug)]
pub(crate) struct Control {
    pub kind: Kind,
    pub native: bool,
    /// With `field-sizing: content`, the size is that of the text.
    fits_text: bool,
    intrinsic: Size<f32>,
    metrics: Option<ControlMetrics>,
    /// The room of the arrow of a field that has suggestions.
    suggests: f32,
    /// How far the rows of a list are apart.
    row_height: f32,
    rows: Vec<Row>,
}

/// The room of the arrow of a native menu and around its text.
const MENU_ART: Size<f32> = Size {
    width: 20.0,
    height: 2.0,
};

/// The room of the caret in a field that is as wide as its text.
const CARET: f32 = 1.0;

struct Label {
    owner: NodeId,
    style: Css,
    text: Box<[u16]>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    pub selected: bool,
    pub indent: f32,
}

pub(crate) struct Plan {
    control: Control,
    labels: Vec<Label>,
    edit: Option<(EditText, bool)>,
}

fn control_size(document: &Document, owner: NodeId, attr: &str, default: u32) -> u32 {
    document
        .attribute(owner, attr)
        .and_then(|s| String::from_utf16_lossy(s).trim().parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

fn select_kind(document: &Document, owner: NodeId) -> Kind {
    if control_size(document, owner, "size", 1) > 1
        || document.attribute(owner, "multiple").is_some()
    {
        Kind::List
    } else {
        Kind::Menu
    }
}

pub(crate) fn menu_style(document: &Document, owner: NodeId, mut css: Css) -> Css {
    // Native dropdowns use their platform line height. List boxes and selects
    // styled with appearance:none use the authored line height.
    if *css.get_line_height() != LineHeight::Normal
        && *css.get_appearance() == Appearance::Auto
        && document.html_element(owner) == Some("select")
        && select_kind(document, owner) == Kind::Menu
    {
        Arc::make_mut(&mut css)
            .mutate_font()
            .set_line_height(LineHeight::Normal);
    }
    css
}

/// A checkbox or radio that the platform draws has no padding and no border.
pub(crate) fn toggle_style(document: &Document, owner: NodeId, mut css: Css) -> Css {
    let toggle = matches!(
        document.input_kind(owner),
        Some(InputKind::Checkbox | InputKind::Radio)
    );
    if toggle && *css.get_appearance() != Appearance::None {
        let css = Arc::make_mut(&mut css);
        let padding = css.mutate_padding();
        padding.set_padding_top(style::Zero::zero());
        padding.set_padding_right(style::Zero::zero());
        padding.set_padding_bottom(style::Zero::zero());
        padding.set_padding_left(style::Zero::zero());
        let border = css.mutate_border();
        let none = || BorderSideWidth(style::Zero::zero());
        border.set_border_top_width(none());
        border.set_border_right_width(none());
        border.set_border_bottom_width(none());
        border.set_border_left_width(none());
    }
    css
}

pub(crate) fn build(
    document: &Document,
    cascade: &Cascade<'_>,
    fonts: &mut Fonts,
    owner: NodeId,
    css: &Css,
) -> Option<Plan> {
    let native = *css.get_appearance() != Appearance::None;
    let fits_text = *css.get_field_sizing() == FieldSizing::Content;
    let number = |attr, default| control_size(document, owner, attr, default);
    let kind = match document.html_element(owner)? {
        "input" => match document.input_kind(owner)? {
            InputKind::Temporal | InputKind::Color | InputKind::File | InputKind::Other => {
                return None;
            }
            InputKind::Checkbox => Kind::Checkbox,
            InputKind::Radio => Kind::Radio,
            InputKind::Button | InputKind::Submit | InputKind::Reset => Kind::InputButton,
            field => Kind::Field(field),
        },
        "select" => select_kind(document, owner),
        "textarea" => Kind::Multiline,
        _ => return None,
    };
    let mut control = Control {
        kind,
        native,
        fits_text: fits_text && !matches!(kind, Kind::Checkbox | Kind::Radio),
        intrinsic: Size::ZERO,
        metrics: None,
        suggests: 0.0,
        row_height: 0.0,
        rows: Vec::new(),
    };
    let mut labels = Vec::new();
    let mut edit = None;
    if matches!(kind, Kind::Checkbox | Kind::Radio) {
        if native {
            control.intrinsic = Size {
                width: 13.0,
                height: 13.0,
            };
        }
        return Some(Plan {
            control,
            labels,
            edit,
        });
    }

    let menu_css = (kind == Kind::Menu).then(|| menu_style(document, owner, css.clone()));
    let css = menu_css.as_ref().unwrap_or(css);
    let mut metrics = fonts.control_metrics(css, cascade.device_pixel_ratio());
    if kind == Kind::Menu {
        // As in Chromium, a menu is as high as its text without the gap between lines.
        let [above, gap] = std::mem::take(&mut metrics.gap);
        metrics.ascent -= above;
        metrics.height -= gap;
    }
    // An option in a list box is at least so high, and has a pixel below.
    let least = in_64ths(css.get_font().font_size.computed_size().px() * 1.2);
    control.row_height = metrics.height.max(least) + 1.0;
    control.metrics = Some(metrics);
    control.intrinsic.height = metrics.height;

    let mut label = |owner, style, text, selected, indent| {
        labels.push(Label { owner, style, text });
        control.rows.push(Row { selected, indent });
    };
    match kind {
        Kind::InputButton => {
            let value = document
                .attribute(owner, "value")
                .map(<[u16]>::to_vec)
                .unwrap_or_else(|| match document.input_kind(owner) {
                    Some(InputKind::Submit) => "Submit".encode_utf16().collect(),
                    Some(InputKind::Reset) => "Reset".encode_utf16().collect(),
                    _ => Vec::new(),
                });
            control.intrinsic.width = advance(fonts, css, &value);
            label(owner, css.clone(), value.into(), false, 0.0);
        }
        Kind::Field(field) => {
            let columns = if field == InputKind::Number {
                20
            } else {
                number("size", 20)
            };
            control.intrinsic.width = metrics.field_width(columns);
            let list = document.attribute(owner, "list");
            if native && field != InputKind::Password && list.is_some_and(|id| !id.is_empty()) {
                control.suggests = css.get_font().font_size.computed_size().px() * 1.34;
            }
            let value = shown_value(document, owner, field);
            let (state, display) =
                editing_text(document, owner, &value, field == InputKind::Password);
            let placeholder =
                display.is_empty() && document.attribute(owner, "placeholder").is_some();
            let (text, style) = text_or_placeholder(document, cascade, owner, css, display);
            edit = Some((state, placeholder));
            if fits_text {
                // The buttons are beside a value, and not beside a placeholder.
                control.intrinsic.width = match field {
                    InputKind::Number if !placeholder => 15.0,
                    InputKind::Search if !placeholder => 18.0,
                    _ => 0.0,
                };
            }
            label(owner, style, text, false, 0.0);
        }
        Kind::Multiline => {
            use style::values::specified::box_::Overflow;
            let scrollbar = if matches!(css.get_overflow_y(), Overflow::Auto | Overflow::Scroll) {
                15.0
            } else {
                0.0
            };
            if !fits_text {
                control.intrinsic.width = metrics.columns_width(number("cols", 20)) + scrollbar;
                control.intrinsic.height *= number("rows", 2) as f32;
            }
            let value = document
                .live_value(owner)
                .map(<[u16]>::to_vec)
                .unwrap_or_else(|| text_content(document, owner));
            let (state, display) = editing_text(document, owner, &value, false);
            let placeholder =
                display.is_empty() && document.attribute(owner, "placeholder").is_some();
            let (text, style) = text_or_placeholder(document, cascade, owner, css, display);
            edit = Some((state, placeholder));
            label(owner, style, text, false, 0.0);
        }
        Kind::Menu | Kind::List => {
            let mut options = Vec::new();
            collect_options(document, owner, false, kind == Kind::List, &mut options);
            let transforms = !css.get_inherited_text().text_transform.is_empty();
            // To measure thousands of labels takes long, and most changes leave them as they are.
            let mut labels = DefaultHasher::new();
            (kind == Kind::List).hash(&mut labels);
            for option in &options {
                (&option.label, option.group, option.indent > 0.0).hash(&mut labels);
            }
            let widest = |fonts: &mut Fonts| {
                options
                    .iter()
                    .filter(|option| kind == Kind::List || !option.group)
                    .map(|option| {
                        // A menu has the room for its options as they are in its list.
                        let shown = transforms.then(|| {
                            let label = option.label.clone();
                            let text = Inline::control(owner, css.clone(), label, true).into_text();
                            text.encode_utf16().collect::<Vec<_>>()
                        });
                        let indent = if kind == Kind::Menu && option.indent > 0.0 {
                            advance(fonts, css, &[u16::from(b' '); 4])
                        } else {
                            0.0
                        };
                        indent
                            + advance(fonts, css, shown.as_deref().unwrap_or(&option.label))
                            + if kind == Kind::List {
                                option.indent
                            } else {
                                0.0
                            }
                    })
                    .fold(0.0, f32::max)
            };
            let max_width = fonts.widest_label(owner, css, labels.finish(), widest);
            if kind == Kind::Menu {
                let art = if native { MENU_ART } else { Size::ZERO };
                control.intrinsic.width = max_width.ceil();
                let selected = options.iter().rfind(|option| option.selected).or_else(|| {
                    // Startup packs carry attributes. A live select write can
                    // intentionally clear selectedIndex and must stay empty.
                    document
                        .live_value(owner)
                        .is_none()
                        .then(|| options.iter().find(|o| !o.disabled && !o.group))
                        .flatten()
                });
                if fits_text {
                    control.intrinsic = selected.map_or(Size::ZERO, |option| Size {
                        width: in_64ths(advance(fonts, css, &option.label)),
                        height: metrics.height,
                    });
                }
                control.intrinsic = control.intrinsic + art;
                if let Some(option) = selected {
                    label(
                        owner,
                        css.clone(),
                        option.label.clone(),
                        false,
                        if native { 4.0 } else { 0.0 },
                    );
                }
            } else {
                let rows = number(
                    "size",
                    if document.attribute(owner, "multiple").is_some() {
                        4
                    } else {
                        1
                    },
                );
                control.intrinsic.width = if options.is_empty() {
                    0.0
                } else {
                    in_64ths(max_width) + 4.0
                };
                let rows = if fits_text {
                    options.len() as u32
                } else {
                    rows
                };
                control.intrinsic.height = control.row_height * rows as f32;
                for option in options {
                    let style = document
                        .computed_style(option.owner)
                        .unwrap_or_else(|| css.clone());
                    label(
                        option.owner,
                        style,
                        option.label,
                        option.selected,
                        2.0 + option.indent,
                    );
                }
            }
        }
        Kind::Checkbox | Kind::Radio | Kind::Color => unreachable!(),
    }
    Some(Plan {
        control,
        labels,
        edit,
    })
}

/// Recreate the shaped input only when an accessibility pass requests it.
pub(crate) fn accessible_text(document: &Document, owner: NodeId) -> Option<String> {
    let css = document.computed_style(owner)?;
    let multiline = document.html_element(owner) == Some("textarea");
    let (value, password) = if multiline {
        (
            document
                .live_value(owner)
                .map(<[u16]>::to_vec)
                .unwrap_or_else(|| text_content(document, owner)),
            false,
        )
    } else {
        let kind = document.input_kind(owner)?;
        (
            shown_value(document, owner, kind),
            kind == InputKind::Password,
        )
    };
    let (_, display) = editing_text(document, owner, &value, password);
    Some(Inline::control(owner, css, display.into(), !multiline).into_text())
}

fn editing_text(
    document: &Document,
    owner: NodeId,
    value: &[u16],
    password: bool,
) -> (EditText, Vec<u16>) {
    let state = document.text_edit(owner);
    let preedit = state.filter(|_| document.focused() == Some(owner));
    EditText::project(
        value,
        state.map_or(0..0, |state| state.start..state.end),
        state.is_some_and(|state| state.backward),
        state.is_some_and(|state| state.upstream),
        preedit.map_or(&[], |state| &state.preedit),
        preedit.map_or(0, |state| state.cursor),
        password,
    )
}

/// What a field shows. A number the user is still typing need not be one yet,
/// so only the attribute has to parse.
fn shown_value(document: &Document, owner: NodeId, kind: InputKind) -> Vec<u16> {
    match document.live_value(owner) {
        Some(value) if kind == InputKind::Number => value.to_vec(),
        live => field_value(
            live.or_else(|| document.attribute(owner, "value"))
                .unwrap_or_default(),
            kind,
        ),
    }
}

fn field_value(units: &[u16], kind: InputKind) -> Vec<u16> {
    let value: Vec<u16> = units
        .iter()
        .copied()
        .filter(|unit| !matches!(unit, 10 | 13))
        .collect();
    match kind {
        InputKind::Email | InputKind::Url => {
            let start = value
                .iter()
                .position(|unit| !html_space(*unit))
                .unwrap_or(value.len());
            let end = value
                .iter()
                .rposition(|unit| !html_space(*unit))
                .map_or(start, |i| i + 1);
            value[start..end].to_vec()
        }
        InputKind::Number => {
            let text = String::from_utf16_lossy(&value);
            if text.starts_with('+') || !text.parse::<f64>().is_ok_and(f64::is_finite) {
                Vec::new()
            } else {
                value
            }
        }
        _ => value,
    }
}

fn html_space(unit: u16) -> bool {
    matches!(unit, 9 | 10 | 12 | 13 | 32)
}

fn text_or_placeholder(
    document: &Document,
    cascade: &Cascade<'_>,
    owner: NodeId,
    css: &Css,
    value: Vec<u16>,
) -> (Box<[u16]>, Css) {
    if value.is_empty()
        && let Some(hint) = document
            .attribute(owner, "placeholder")
            .filter(|hint| !hint.is_empty())
    {
        let text = hint
            .iter()
            .copied()
            .filter(|u| !matches!(u, 10 | 13))
            .collect();
        debug_assert!(document.reads_lazy_pseudos(owner, css));
        let style = cascade
            .computed_style(document, owner, Some(&PseudoElement::Placeholder))
            .unwrap_or_else(|| css.clone());
        return (text, style);
    }
    (value.into(), css.clone())
}

fn advance(fonts: &mut Fonts, style: &Css, text: &[u16]) -> f32 {
    let style_values = vellium_text::style(NodeId::NONE, style);
    let dir = if *style.get_direction() == style::computed_values::direction::T::Rtl {
        Direction::Rtl
    } else {
        Direction::Ltr
    };
    fonts
        .measure(
            MeasureText {
                font_css: "",
                text,
                direction: dir,
                letter_spacing: "",
                word_spacing: style_values.word_spacing,
                font_environment: None,
            },
            style,
        )
        .width as f32
}

struct OptionLabel {
    owner: NodeId,
    label: Box<[u16]>,
    selected: bool,
    disabled: bool,
    group: bool,
    indent: f32,
}

fn collect_options(
    document: &Document,
    parent: NodeId,
    in_group: bool,
    shown: bool,
    labels: &mut Vec<OptionLabel>,
) {
    for &owner in document.children(parent).unwrap_or_default() {
        // A list box leaves out what is hidden. A menu still has the room for it.
        let css = shown.then(|| document.computed_style(owner)).flatten();
        if css.is_some_and(|css| css.get_display().is_none()) {
            continue;
        }
        let has_group = document.html_element(owner) == Some("optgroup");
        match document.html_element(owner) {
            Some("option" | "optgroup") => {
                let default = if has_group {
                    Vec::new()
                } else {
                    text_content(document, owner)
                };
                let label = document
                    .attribute(owner, "label")
                    .filter(|label| has_group || !label.is_empty())
                    .unwrap_or(&default);
                let mut units = Vec::new();
                let mut separator = false;
                for &unit in label {
                    if html_space(unit) {
                        separator = !units.is_empty();
                    } else {
                        if std::mem::take(&mut separator) {
                            units.push(32);
                        }
                        units.push(unit);
                    }
                }
                labels.push(OptionLabel {
                    owner,
                    label: units.into(),
                    selected: document.control_state(owner).bits() & State::SELECTED.bits() != 0,
                    disabled: document.control_state(owner).bits() & State::DISABLED.bits() != 0,
                    group: has_group,
                    indent: if in_group { 18.0 } else { 0.0 },
                });
                if has_group {
                    collect_options(document, owner, true, shown, labels);
                }
            }
            Some("select") => {}
            _ => collect_options(document, owner, in_group, shown, labels),
        }
    }
}

fn text_content(document: &Document, owner: NodeId) -> Vec<u16> {
    let mut text = Vec::new();
    let mut pending = vec![owner];
    while let Some(node) = pending.pop() {
        if document.is_text(node) {
            text.extend_from_slice(document.text(node).unwrap_or_default());
        } else if document.html_element(node) != Some("script") {
            pending.extend(
                document
                    .children(node)
                    .unwrap_or_default()
                    .iter()
                    .rev()
                    .copied(),
            );
        }
    }
    text
}

impl Plan {
    pub(crate) fn attach(
        self,
        tree: &mut BoxTree<'_>,
        owner: NodeId,
        css: Css,
        style: taffy::Style<style::Atom>,
    ) -> Id {
        use vellium_types::fragment::FragmentKind;
        let single_line = self.control.kind != Kind::Multiline;
        let id = tree.add(
            owner,
            FragmentKind::Replaced,
            Some(css),
            style,
            Content::Control(Box::new(self.control)),
        );
        let mut edit = self.edit;
        for label in self.labels {
            let mut inline =
                Inline::control(label.owner, label.style.clone(), label.text, single_line);
            inline.edit = edit.take();
            let child = tree.add(
                label.owner,
                FragmentKind::Line,
                Some(label.style),
                taffy::Style {
                    display: taffy::Display::Block,
                    direction: tree[id].style.direction,
                    ..Default::default()
                },
                Content::Inline(Box::new(inline)),
            );
            tree[child].claims = taffy::ContainingBlockClaims::NONE;
            tree[id].children.push(child);
        }
        id
    }
}

pub(crate) fn compute(tree: &mut BoxTree<'_>, id: Id, input: LayoutInput) -> LayoutOutput {
    let Content::Control(control) = &tree[id].content else {
        unreachable!()
    };
    let (kind, native, intrinsic, metrics) = (
        control.kind,
        control.native,
        control.intrinsic,
        control.metrics,
    );
    let text = (control.fits_text && matches!(kind, Kind::Field(_) | Kind::Multiline))
        .then(|| tree[id].children[0]);
    let gutter = tree[id].gutter;
    let mut intrinsic = intrinsic;
    if kind == Kind::Multiline {
        intrinsic.width = (intrinsic.width - gutter.left - gutter.right).max(0.0);
    }
    if text.is_none() && matches!(kind, Kind::List | Kind::Multiline) {
        intrinsic.height = (intrinsic.height - gutter.bottom).max(0.0);
    }
    let calcs = tree.calcs.clone();
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let bars = tree.scrollbars_in_border(id);
    let style = tree[id].style_of_atom();
    let mut output = taffy::compute_leaf_layout(input, &*style, bars, resolve, |_, space| {
        text.map_or(intrinsic, |text| match kind {
            Kind::Multiline => {
                let size = tree.text_size(text, space.width);
                size.f32_max(Size {
                    width: 0.0,
                    height: intrinsic.height,
                })
            }
            _ => Size {
                width: intrinsic.width + tree.text_size(text, AvailableSpace::MaxContent).width,
                height: intrinsic.height,
            },
        })
    });
    let Some(metrics) = metrics else {
        // A checkbox stands on the line with its border box, not with its margin.
        if native {
            output.baselines = Baselines {
                first: Some(output.size.height),
                last: Some(output.size.height),
            };
        }
        return output;
    };
    let padding = style
        .padding
        .resolve_or_zero(input.parent_size.width, resolve);
    let border = style
        .border
        .resolve_or_zero(input.parent_size.width, resolve);
    let left = border.left + padding.left;
    let top = border.top + padding.top;
    let width = (output.size.width - left - border.right - padding.right).max(0.0);
    let height = (output.size.height - top - border.bottom - padding.bottom).max(0.0);
    let rtl = style.direction.is_rtl();
    let vertical_offset = if kind == Kind::Multiline || kind == Kind::List {
        0.0
    } else {
        // Only the text of a field also sticks out at the top.
        let least = if matches!(kind, Kind::Field(_)) {
            f32::NEG_INFINITY
        } else {
            0.0
        };
        ((height - metrics.height) / 2.0).max(least)
    };
    // The text is drawn at whole pixels, but a line goes by where it would be.
    let on_line = top + vertical_offset + metrics.ascent;
    let baseline = top + vertical_offset.floor() + metrics.ascent;
    if kind != Kind::Multiline && kind != Kind::List {
        output.baselines = Baselines {
            first: Some(on_line),
            last: Some(on_line),
        };
    }
    if input.run_mode != RunMode::PerformLayout {
        return output;
    }
    let labels = tree[id].children.clone();
    let Content::Control(control) = &tree[id].content else {
        unreachable!()
    };
    let rows = control.rows.clone();
    let suggests = control.suggests;
    let row_step = control.row_height;
    for (line, (child, row)) in labels.into_iter().zip(rows).enumerate() {
        let reserve = match kind {
            Kind::Menu if native => 20.0,
            Kind::Field(InputKind::Number) if native => 15.0 + suggests,
            Kind::Field(_) if suggests > 0.0 => suggests,
            _ => row.indent,
        };
        let line_width = (width - reserve).max(0.0);
        if line_width == 0.0 && kind != Kind::Multiline {
            // An update leaves none of the text that had room before.
            if let Content::Inline(inline) = &mut tree[child].content
                && inline.layout.take().is_some()
            {
                tree[child].cache.clear();
                tree.boxes.mark_laid_out(child);
            }
            continue;
        }
        let measured = tree.compute_child_layout(
            child,
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                known_dimensions: Size {
                    width: Some(line_width),
                    height: None,
                },
                parent_size: Size {
                    width: Some(line_width),
                    height: None,
                },
                available_space: Size {
                    width: AvailableSpace::Definite(line_width),
                    height: AvailableSpace::MaxContent,
                },
                ..LayoutInput::HIDDEN
            },
        );
        let x = left
            + if rtl {
                reserve - row.indent
            } else {
                row.indent
            };
        let y = if kind == Kind::Multiline {
            top
        } else {
            // An empty paragraph reports no baseline, but a caret is on its line.
            let own = measured.baselines.first.or_else(|| {
                let Content::Inline(inline) = &tree[child].content else {
                    return None;
                };
                Some(inline.layout.as_ref()?.get(0)?.metrics().baseline)
            });
            baseline + line as f32 * row_step - own.unwrap_or_default()
        };
        if kind == Kind::Multiline
            && let Content::Inline(inline) = &tree[child].content
            && let Some(layout) = &inline.layout
        {
            let origin = vellium_types::Point {
                x: padding.left,
                y: padding.top,
            };
            let port = vellium_types::Rect::new(origin.x, origin.y, width, height);
            let content = crate::editing::textarea_overflow(
                layout,
                origin,
                port,
                vellium_types::fragment::Edges {
                    top: padding.top,
                    right: padding.right,
                    bottom: padding.bottom,
                    left: padding.left,
                },
            );
            let rect = taffy::Rect {
                left: content.origin.x.min(0.0),
                top: 0.0,
                right: content.max_x(),
                bottom: content.max_y(),
            };
            output.scrollable_overflow_rect =
                taffy::ScrollableOverflow::new(rect, output.scrollable_overflow_rect.is_reversed());
        }
        tree[child].layout = Layout {
            size: measured.size,
            location: taffy::Point { x, y },
            ..Layout::new()
        };
    }
    if kind == Kind::List {
        let overflow = output.scrollable_overflow_rect;
        let mut rect = overflow.rect();
        rect.bottom = rect
            .bottom
            .max(top - border.top + tree[id].children.len() as f32 * row_step);
        output.scrollable_overflow_rect =
            taffy::ScrollableOverflow::new(rect, overflow.is_reversed());
    }
    output
}

impl BoxTree<'_> {
    /// The size of the text of a field that is as large as its text.
    fn text_size(&mut self, text: Id, space: AvailableSpace) -> Size<f32> {
        let mut measure = |width, space| {
            self.compute_child_layout(
                text,
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    known_dimensions: Size {
                        width,
                        height: None,
                    },
                    available_space: Size {
                        width: space,
                        height: AvailableSpace::MaxContent,
                    },
                    ..LayoutInput::HIDDEN
                },
            )
            .size
        };
        let width = match space {
            AvailableSpace::Definite(width) => width,
            space => measure(None, space).width,
        };
        let width = in_64ths(width).max(CARET);
        let height = measure(Some(width), AvailableSpace::Definite(width)).height;
        Size { width, height }
    }
}

impl Control {
    /// Whether it has the size of a field or a mark, and not of what is in it.
    pub(crate) fn is_field(&self) -> bool {
        !matches!(self.kind, Kind::InputButton | Kind::Menu | Kind::List) && !self.fits_text
    }

    /// Whether its text wraps in the room there is, which it takes its size from.
    pub(crate) fn wraps_to_fit(&self) -> bool {
        self.fits_text && self.kind == Kind::Multiline
    }

    pub(crate) fn set_textarea_gutter(
        &mut self,
        css: &Css,
        theme: vellium_types::engine::ScrollbarTheme,
    ) {
        use style::values::specified::{box_::Overflow, ui::ScrollbarWidth};
        if self.fits_text {
            return;
        }
        let standard = match css.get_scrollbar_width() {
            ScrollbarWidth::None => 0.0,
            width => theme.gutter(*width == ScrollbarWidth::Thin),
        };
        if matches!(css.get_overflow_y(), Overflow::Scroll | Overflow::Auto) {
            self.intrinsic.width += standard - 15.0;
        }
        if *css.get_overflow_x() == Overflow::Scroll {
            self.intrinsic.height += standard;
        }
    }

    pub(crate) fn selected_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| row.selected.then_some(i))
    }

    /// The size of a menu without its options, and nothing for the other controls.
    pub(crate) fn empty_menu(&self) -> Size<f32> {
        let Some(metrics) = self.metrics.filter(|_| self.kind == Kind::Menu) else {
            return Size::ZERO;
        };
        let art = if self.native { MENU_ART } else { Size::ZERO };
        Size {
            width: art.width,
            height: metrics.height + art.height,
        }
    }

    /// Whether its text stops short of an arrow.
    pub(crate) fn has_arrow(&self) -> bool {
        self.native && self.kind == Kind::Menu
    }

    pub(crate) fn row_height(&self) -> f32 {
        self.row_height
    }
}
