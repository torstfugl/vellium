// SPDX-License-Identifier: MIT
pub(crate) mod effects;
pub(crate) use effects::{animated_value, groups_inline, is_masked};
mod masks;
pub(crate) mod shapes;

use std::sync::Arc;

use vellium_types::Size;

use style::{
    color::{
        AbsoluteColor, ColorSpace as CssSpace,
        mix::{ColorInterpolationMethod, HueInterpolationMethod},
    },
    properties::ComputedValues,
    values::{
        computed::background::BackgroundSize,
        computed::image::{Gradient as CssGradient, Image, LineDirection},
        computed::{AngleOrPercentage, CSSPixelLength, Color, LengthPercentage as CssLength},
        generics::{
            image::{Circle, Ellipse, EndingShape, GradientItem, ShapeExtent},
            length::LengthPercentageOrAuto,
        },
        specified::{
            background::{
                BackgroundClip as Clip, BackgroundOrigin, BackgroundRepeatKeyword,
                ImageLayerAttachment,
            },
            box_::{DisplayInside, DisplayOutside, Overflow as CssOverflow},
            outline::OutlineStyle,
        },
    },
};
use vellium_assets::{ImageCatalog, IntrinsicSize, Resources};
use vellium_types::fragment::{
    ArtValues, Attachment, BackgroundClip, BackgroundImage, BackgroundLayer, BorderImage,
    BorderSide, BorderStyle, BoxPaintValues, CellArea, Clip as BoxClip, CollapsedSide, ColorSpace,
    Containment, Cursor, DisplayKind, Edges, Filter, GeometryBox, Gradient, GradientGeometry,
    GradientStop, HueInterpolation, ImageOutset, ImageRendering, ImageSideWidth, ImageSize,
    ImageSlice, ImageTiling, InteractionValues, LengthPercentage, ObjectFit, Outline, Overflow,
    OverscrollBehavior, PaintColor, PaintValues, PointerEvents, Position2D, PositionKind,
    PropertyValues, RadialExtent, Repeat, StackingValues, StopPosition, SvgPicture, TextStroke,
    Visibility,
};

/// The sizes of the boxes of a fragment, one in the other.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BoxSizes {
    pub margin: Size,
    pub border: Size,
    pub padding: Size,
    pub content: Size,
}

/// What `url()` values with only a fragment give a box, from elements of the page.
#[derive(Debug, Default)]
pub(crate) struct Referred {
    pub clip: Option<BoxClip>,
    /// Cuts the box after its mask, where no single shape does.
    pub cut: Option<SvgPicture>,
    /// The layers of the mask by their place in the style.
    pub masks: Vec<(usize, SvgPicture)>,
    pub filters: Option<Box<[Filter]>>,
}

/// Project one specified/computed background image. `image-set()` stores the
/// candidate Stylo chose for the current device pixel ratio and supported MIME
/// types; project that candidate as if it were written directly.
fn project_background_image(
    image: &Image,
    current: &AbsoluteColor,
    resources: Resources<'_>,
    images: &mut ImageCatalog,
) -> Option<BackgroundImage> {
    match image {
        Image::Url(url) => url
            .url()
            .and_then(|url| images.find(resources, url))
            .map(|image| BackgroundImage::Image(image.key)),
        Image::Gradient(gradient) => Some(BackgroundImage::Gradient(Arc::new(project_gradient(
            gradient, current, color,
        )))),
        Image::ImageSet(set) => set
            .items
            .get(set.selected_index)
            .and_then(|item| project_background_image(&item.image, current, resources, images)),
        _ => None,
    }
}

pub(crate) fn project(
    css: &ComputedValues,
    resources: Resources<'_>,
    images: &mut ImageCatalog,
    sizes: BoxSizes,
    referred: Referred,
) -> PaintValues {
    let background = css.get_background();
    let current = css.get_color();
    let mut backgrounds = Vec::new();
    let attachments = &background.background_attachment.0;
    let blends = &background.background_blend_mode.0;
    for (index, image) in background.background_image.0.iter().enumerate() {
        let Some(image) = project_background_image(image, current, resources, images) else {
            continue;
        };
        let origins = &background.background_origin.0;
        let origin = origin(origins[index % origins.len()]);
        let clip = clip(background.background_clip.0[index % background.background_clip.0.len()]);
        let size = &background.background_size.0[index % background.background_size.0.len()];
        let x = &background.background_position_x.0;
        let y = &background.background_position_y.0;
        let repeat = &background.background_repeat.0[index % background.background_repeat.0.len()];
        backgrounds.push(BackgroundLayer {
            origin,
            clip,
            size: image_size(size, &image, images),
            image,
            position: Position2D {
                x: length_percentage(&x[index % x.len()]),
                y: length_percentage(&y[index % y.len()]),
            },
            repeat: [repetition(repeat.0), repetition(repeat.1)],
            attachment: match attachments[index % attachments.len()] {
                ImageLayerAttachment::Scroll => Attachment::Scroll,
                ImageLayerAttachment::Fixed => Attachment::Fixed,
                ImageLayerAttachment::Local => Attachment::Local,
            },
            blend: effects::blend(blends[index % blends.len()]),
        });
    }
    let bottom_layer =
        background.background_image.0.len().saturating_sub(1) % background.background_clip.0.len();
    let display = *css.get_display();
    let is_inline = display.outside() == DisplayOutside::Inline;
    let display = if display.is_none() {
        DisplayKind::None
    } else {
        match (display.inside(), is_inline, display.is_list_item()) {
            (DisplayInside::Contents, _, _) => DisplayKind::Contents,
            (DisplayInside::Flex, true, _) => DisplayKind::InlineFlex,
            (DisplayInside::Flex, false, _) => DisplayKind::Flex,
            (DisplayInside::Grid, true, _) => DisplayKind::InlineGrid,
            (DisplayInside::Grid, false, _) => DisplayKind::Grid,
            (DisplayInside::Table, _, _) => DisplayKind::Table,
            (DisplayInside::FlowRoot, true, _) => DisplayKind::InlineBlock,
            (_, _, true) => DisplayKind::ListItem,
            (_, true, _) => DisplayKind::Inline,
            _ => DisplayKind::Block,
        }
    };
    use style::computed_values::{float::T as Float, isolation::T as Isolation};
    use style::computed_values::{position::T as Position, visibility::T as CssVisibility};
    use style::values::computed::{Contain, ZIndex};
    let box_style = css.get_box();
    let border = css.get_border();
    let outline = css.get_outline();
    // Chromium draws a ring as wide as this whatever its width is, half of it
    // inside of where an outline begins, or all of it over a border.
    let ring = outline.outline_style == OutlineStyle::Auto;
    let widths = border_widths(css);
    let widths = [widths.top, widths.right, widths.bottom, widths.left];
    let (width, inside) = if ring {
        let over = widths.iter().all(|width| *width >= 1.0);
        (2.0, if over { 2.0 } else { 1.0 })
    } else {
        (outline.outline_width.0.to_f32_px(), 0.0)
    };
    let contain = match crate::css::is_table_part(box_style.display) {
        true => Contain::empty(),
        false => crate::css::effective_contain(css),
    };
    let position = css.get_position();
    PaintValues {
        image_rendering: match css.get_image_rendering() {
            style::values::specified::ImageRendering::Auto => ImageRendering::Auto,
            style::values::specified::ImageRendering::Pixelated => ImageRendering::Pixelated,
            style::values::specified::ImageRendering::CrispEdges => ImageRendering::CrispEdges,
        },
        stacking: StackingValues {
            position: match css.get_box().position {
                Position::Static => PositionKind::Static,
                Position::Relative => PositionKind::Relative,
                Position::Absolute => PositionKind::Absolute,
                Position::Fixed => PositionKind::Fixed,
                Position::Sticky => PositionKind::Sticky,
            },
            display,
            visibility: match css.get_visibility() {
                CssVisibility::Visible => Visibility::Visible,
                CssVisibility::Hidden => Visibility::Hidden,
                CssVisibility::Collapse => Visibility::Collapse,
            },
            z_index: match position.z_index {
                ZIndex::Auto => None,
                ZIndex::Integer(index) => Some(index),
            },
            isolation: box_style.isolation == Isolation::Isolate,
            floating: box_style.float != Float::None,
            containment: Containment {
                size: contain.contains(Contain::SIZE),
                inline_size: contain.contains(Contain::INLINE_SIZE),
                layout: contain.contains(Contain::LAYOUT),
                style: contain.contains(Contain::STYLE),
                paint: contain.contains(Contain::PAINT),
            },
            ..Default::default()
        },
        box_paint: BoxPaintValues {
            scrollbars: None,
            resize_grip: None,
            background_clip: clip(background.background_clip.0[bottom_layer]),
            backgrounds: backgrounds.into_boxed_slice(),
            border_image: border_image(css, resources, images),
            overflow: [
                overflow(*css.get_overflow_x()),
                overflow(*css.get_overflow_y()),
            ],
            border: border_sides(css),
            border_current_color: current_border_colors(css),
            radii: radii(border),
            outline: Outline {
                width,
                offset: outline.outline_offset.to_f32_px() - inside,
                ring,
                side: BorderSide {
                    style: border_style(match outline.outline_style {
                        OutlineStyle::Auto => style::values::specified::border::BorderStyle::Solid,
                        OutlineStyle::BorderStyle(style) => style,
                    }),
                    color: color(&outline.outline_color.resolve_to_absolute(current)),
                },
            },
            overscroll: [
                overscroll(box_style.overscroll_behavior_x),
                overscroll(box_style.overscroll_behavior_y),
            ],
            ..Default::default()
        },
        art: ArtValues {
            color: color(current),
            background_color: color(&background.background_color.resolve_to_absolute(current)),
            box_shadows: effects::box_shadows(css),
            object_fit: object_fit(position.object_fit),
            object_position: position2d(&position.object_position),
            ..Default::default()
        },
        properties: PropertyValues {
            mask: masks::project(css, resources, images, &referred),
            ..effects::project(css, sizes, &referred)
        },
        interaction: interaction(css),
    }
}

fn border_image(
    css: &ComputedValues,
    resources: Resources<'_>,
    images: &mut ImageCatalog,
) -> Option<Arc<BorderImage>> {
    use style::values::{
        computed::NumberOrPercentage,
        generics::{border::GenericBorderImageSideWidth as Width, length::GenericLengthOrNumber},
        specified::border::BorderImageRepeatKeyword as Keyword,
    };
    let border = css.get_border();
    let source = &border.border_image_source;
    if matches!(source, Image::None) {
        return None;
    }
    let image = project_background_image(source, css.get_color(), resources, images)?;
    let natural_size = match image {
        BackgroundImage::Image(key) => images
            .intrinsic(key)
            .filter(|size| (size.width, size.height, size.ratio) != (None, None, None))
            .map(|size| {
                let [width, height] = size.default_object_size();
                Size { width, height }
            }),
        BackgroundImage::Gradient(_) => None,
    };
    let slice = &border.border_image_slice;
    let slices = &slice.offsets;
    let widths = &border.border_image_width;
    let outsets = &border.border_image_outset;
    let tiling = |keyword| match keyword {
        Keyword::Stretch => ImageTiling::Stretch,
        Keyword::Repeat => ImageTiling::Repeat,
        Keyword::Round => ImageTiling::Round,
        Keyword::Space => ImageTiling::Space,
    };
    Some(Arc::new(BorderImage {
        image,
        natural_size,
        slice: [&slices.0, &slices.1, &slices.2, &slices.3].map(|side| match side.0 {
            NumberOrPercentage::Number(number) => ImageSlice::Number(number),
            NumberOrPercentage::Percentage(percent) => ImageSlice::Fraction(percent.0),
        }),
        fill: slice.fill,
        width: [&widths.0, &widths.1, &widths.2, &widths.3].map(|side| match side {
            Width::Number(number) => ImageSideWidth::Number(number.0),
            Width::LengthPercentage(length) => ImageSideWidth::Length(length_percentage(&length.0)),
            Width::Auto => ImageSideWidth::Auto,
        }),
        outset: [&outsets.0, &outsets.1, &outsets.2, &outsets.3].map(|side| match side {
            GenericLengthOrNumber::Number(number) => ImageOutset::Number(number.0),
            GenericLengthOrNumber::Length(length) => ImageOutset::Length(length.0.px()),
        }),
        repeat: [
            tiling(border.border_image_repeat.0),
            tiling(border.border_image_repeat.1),
        ],
    }))
}

fn border_sides(css: &ComputedValues) -> Edges<BorderSide> {
    use style::values::specified::border::BorderStyle as Style;
    let border = css.get_border();
    let side = |style, shade: &Color| {
        // In a bevelled border (not an outline), Chromium resolves `currentcolor`
        // inside a colour function against a fixed grey instead of the text colour.
        let grey = AbsoluteColor::srgb_legacy(238, 238, 238, 1.0);
        let current = match style {
            Style::Inset | Style::Outset | Style::Groove | Style::Ridge => &grey,
            _ => css.get_color(),
        };
        BorderSide {
            style: border_style(style),
            color: color(&shade.resolve_to_absolute(current)),
        }
    };
    Edges {
        top: side(border.border_top_style, &border.border_top_color),
        right: side(border.border_right_style, &border.border_right_color),
        bottom: side(border.border_bottom_style, &border.border_bottom_color),
        left: side(border.border_left_style, &border.border_left_color),
    }
}

fn current_border_colors(css: &ComputedValues) -> Edges<bool> {
    let border = css.get_border();
    Edges {
        top: border.border_top_color.is_currentcolor(),
        right: border.border_right_color.is_currentcolor(),
        bottom: border.border_bottom_color.is_currentcolor(),
        left: border.border_left_color.is_currentcolor(),
    }
}

/// The widths of the borders of a style.
pub(crate) fn border_widths(css: &ComputedValues) -> Edges<f32> {
    let border = css.get_border();
    let width =
        |style: style::values::specified::BorderStyle,
         width: &style::values::computed::BorderSideWidth| match style.none_or_hidden() {
            true => 0.0,
            false => width.0.to_f32_px(),
        };
    Edges {
        top: width(border.border_top_style, &border.border_top_width),
        right: width(border.border_right_style, &border.border_right_width),
        bottom: width(border.border_bottom_style, &border.border_bottom_width),
        left: width(border.border_left_style, &border.border_left_width),
    }
}

/// The borders of a box in a table that collapses them.
pub(crate) fn collapsed_sides(css: &ComputedValues) -> Edges<CollapsedSide> {
    let sides = border_sides(css);
    let current = current_border_colors(css);
    let widths = border_widths(css);
    let side = |width, side: BorderSide, current_color| CollapsedSide {
        width,
        // Without a width a border is none, but a hidden one hides others.
        side: BorderSide {
            style: match side.style {
                BorderStyle::Hidden => BorderStyle::Hidden,
                _ if width == 0.0 => BorderStyle::None,
                style => style,
            },
            ..side
        },
        current_color,
    };
    Edges {
        top: side(widths.top, sides.top, current.top),
        right: side(widths.right, sides.right, current.right),
        bottom: side(widths.bottom, sides.bottom, current.bottom),
        left: side(widths.left, sides.left, current.left),
    }
}

fn radii(border: &style::properties::style_structs::Border) -> [Position2D; 4] {
    [
        radius(&border.border_top_left_radius),
        radius(&border.border_top_right_radius),
        radius(&border.border_bottom_right_radius),
        radius(&border.border_bottom_left_radius),
    ]
}

fn clip(value: Clip) -> BackgroundClip {
    match value {
        Clip::ContentBox | Clip::FillBox => BackgroundClip::Content,
        Clip::PaddingBox => BackgroundClip::Padding,
        Clip::Text => BackgroundClip::Text,
        _ => BackgroundClip::Border,
    }
}

fn image_size(size: &BackgroundSize, image: &BackgroundImage, images: &ImageCatalog) -> ImageSize {
    let size = match size {
        BackgroundSize::Contain => ImageSize::Contain,
        BackgroundSize::Cover => ImageSize::Cover,
        BackgroundSize::ExplicitSize { width, height } => {
            let value = |length: &LengthPercentageOrAuto<
                style::values::computed::NonNegativeLengthPercentage,
            >| match length {
                LengthPercentageOrAuto::Auto => None,
                LengthPercentageOrAuto::LengthPercentage(px) => Some(length_percentage(&px.0)),
            };
            ImageSize::Explicit([value(width), value(height)])
        }
    };
    let (ImageSize::Explicit([None, None]), BackgroundImage::Image(key)) = (size, image) else {
        return size;
    };
    // An SVG image without a size of its own is as large as fits.
    match images.intrinsic(*key) {
        Some(IntrinsicSize {
            width: None,
            height: None,
            ratio,
        }) => match ratio {
            Some(_) => ImageSize::Contain,
            None => ImageSize::Explicit(
                [Some(LengthPercentage {
                    px: 0.0,
                    fraction: 1.0,
                }); 2],
            ),
        },
        _ => size,
    }
}

fn origin(value: BackgroundOrigin) -> GeometryBox {
    match value {
        BackgroundOrigin::PaddingBox => GeometryBox::Padding,
        // The boxes of SVG stand for others in HTML.
        BackgroundOrigin::ContentBox | BackgroundOrigin::FillBox => GeometryBox::Content,
        _ => GeometryBox::Border,
    }
}

fn repetition(value: BackgroundRepeatKeyword) -> Repeat {
    match value {
        BackgroundRepeatKeyword::Repeat => Repeat::Repeat,
        BackgroundRepeatKeyword::Space => Repeat::Space,
        BackgroundRepeatKeyword::Round => Repeat::Round,
        BackgroundRepeatKeyword::NoRepeat => Repeat::NoRepeat,
    }
}

pub(crate) fn overflow(value: CssOverflow) -> Overflow {
    match value {
        CssOverflow::Visible => Overflow::Visible,
        CssOverflow::Clip => Overflow::Clip,
        CssOverflow::Hidden => Overflow::Hidden,
        CssOverflow::Scroll => Overflow::Scroll,
        CssOverflow::Auto => Overflow::Auto,
    }
}

pub(crate) fn color(value: &AbsoluteColor) -> PaintColor {
    PaintColor {
        space: color_space(value.color_space),
        components: [value.components.0, value.components.1, value.components.2],
        alpha: value.alpha,
    }
}

fn color_space(space: CssSpace) -> ColorSpace {
    match space {
        CssSpace::Srgb => ColorSpace::Srgb,
        CssSpace::SrgbLinear => ColorSpace::SrgbLinear,
        CssSpace::DisplayP3 => ColorSpace::DisplayP3,
        CssSpace::DisplayP3Linear => ColorSpace::DisplayP3Linear,
        CssSpace::A98Rgb => ColorSpace::A98Rgb,
        CssSpace::ProphotoRgb => ColorSpace::ProphotoRgb,
        CssSpace::Rec2020 => ColorSpace::Rec2020,
        CssSpace::XyzD50 => ColorSpace::XyzD50,
        CssSpace::XyzD65 => ColorSpace::XyzD65,
        CssSpace::Hsl => ColorSpace::Hsl,
        CssSpace::Hwb => ColorSpace::Hwb,
        CssSpace::Lab => ColorSpace::Lab,
        CssSpace::Lch => ColorSpace::Lch,
        CssSpace::Oklab => ColorSpace::Oklab,
        CssSpace::Oklch => ColorSpace::Oklch,
    }
}

pub(crate) fn length_percentage(value: &CssLength) -> LengthPercentage {
    let px = value.resolve(CSSPixelLength::new(0.0)).px();
    let fraction = (value.resolve(CSSPixelLength::new(100.0)).px() - px) / 100.0;
    LengthPercentage { px, fraction }
}

/// `color` makes the color of a stop.
fn project_gradient(
    gradient: &CssGradient,
    current: &AbsoluteColor,
    color: fn(&AbsoluteColor) -> PaintColor,
) -> Gradient {
    fn stops<T>(
        items: &[GradientItem<Color, T>],
        (current, color): (&AbsoluteColor, fn(&AbsoluteColor) -> PaintColor),
        position: impl Fn(&T) -> StopPosition,
    ) -> Box<[GradientStop]> {
        items
            .iter()
            .map(|item| match item {
                GradientItem::SimpleColorStop(stop) => GradientStop::Color {
                    position: None,
                    color: color(&stop.resolve_to_absolute(current)),
                },
                GradientItem::ComplexColorStop {
                    color: stop,
                    position: offset,
                } => GradientStop::Color {
                    position: Some(position(offset)),
                    color: color(&stop.resolve_to_absolute(current)),
                },
                GradientItem::InterpolationHint(offset) => GradientStop::Hint(position(offset)),
            })
            .collect()
    }

    let colors = (current, color);
    let length = |value: &CssLength| StopPosition::Length(length_percentage(value));
    let (geometry, items, method, repeating) = match gradient {
        CssGradient::Linear {
            direction,
            items,
            color_interpolation_method,
            flags,
            ..
        } => {
            use style::values::specified::position::{
                HorizontalPositionKeyword as X, VerticalPositionKeyword as Y,
            };
            let x = |side| match side {
                X::Left => -1,
                X::Right => 1,
            };
            let y = |side| match side {
                Y::Top => -1,
                Y::Bottom => 1,
            };
            let geometry = match *direction {
                LineDirection::Angle(value) => GradientGeometry::Linear {
                    angle_radians: value.radians(),
                },
                LineDirection::Horizontal(value) => GradientGeometry::LinearTo {
                    horizontal: x(value),
                    vertical: 0,
                },
                LineDirection::Vertical(value) => GradientGeometry::LinearTo {
                    horizontal: 0,
                    vertical: y(value),
                },
                LineDirection::Corner(a, b) => GradientGeometry::LinearTo {
                    horizontal: x(a),
                    vertical: y(b),
                },
            };
            (
                geometry,
                stops(items, colors, length),
                color_interpolation_method,
                flags.bits() & 1 != 0,
            )
        }
        CssGradient::Radial {
            shape,
            position,
            items,
            color_interpolation_method,
            flags,
            ..
        } => {
            let extent = |extent| match extent {
                ShapeExtent::ClosestSide | ShapeExtent::Contain => RadialExtent::ClosestSide,
                ShapeExtent::ClosestCorner => RadialExtent::ClosestCorner,
                ShapeExtent::FarthestSide => RadialExtent::FarthestSide,
                ShapeExtent::FarthestCorner | ShapeExtent::Cover => RadialExtent::FarthestCorner,
            };
            let radius = |value| LengthPercentage {
                px: value,
                fraction: 0.0,
            };
            let (extent, circle) = match shape {
                EndingShape::Circle(Circle::Radius(value)) => {
                    let value = radius(value.0.px());
                    (
                        RadialExtent::Explicit(Position2D { x: value, y: value }),
                        true,
                    )
                }
                EndingShape::Circle(Circle::Extent(value)) => (extent(*value), true),
                EndingShape::Ellipse(Ellipse::Radii(x, y)) => (
                    RadialExtent::Explicit(Position2D {
                        x: length_percentage(&x.0),
                        y: length_percentage(&y.0),
                    }),
                    false,
                ),
                EndingShape::Ellipse(Ellipse::Extent(value)) => (extent(*value), false),
            };
            let center = Position2D {
                x: length_percentage(&position.horizontal),
                y: length_percentage(&position.vertical),
            };
            (
                GradientGeometry::Radial {
                    center,
                    extent,
                    circle,
                },
                stops(items, colors, length),
                color_interpolation_method,
                flags.bits() & 1 != 0,
            )
        }
        CssGradient::Conic {
            angle,
            position,
            items,
            color_interpolation_method,
            flags,
        } => {
            let center = Position2D {
                x: length_percentage(&position.horizontal),
                y: length_percentage(&position.vertical),
            };
            let angular = |value: &AngleOrPercentage| {
                StopPosition::AngleRadians(match value {
                    AngleOrPercentage::Angle(angle) => angle.radians(),
                    AngleOrPercentage::Percentage(percent) => percent.0 * std::f32::consts::TAU,
                })
            };
            (
                GradientGeometry::Conic {
                    center,
                    from_radians: angle.radians(),
                },
                stops(items, colors, angular),
                color_interpolation_method,
                flags.bits() & 1 != 0,
            )
        }
    };
    let ColorInterpolationMethod { space, hue } = *method;
    Gradient {
        geometry,
        stops: items,
        space: color_space(space),
        repeating,
        hue: match hue {
            HueInterpolationMethod::Shorter | HueInterpolationMethod::Specified => {
                HueInterpolation::Shorter
            }
            HueInterpolationMethod::Longer => HueInterpolation::Longer,
            HueInterpolationMethod::Increasing => HueInterpolation::Increasing,
            HueInterpolationMethod::Decreasing => HueInterpolation::Decreasing,
        },
    }
}

/// The color that text is filled with.
pub(crate) fn text_fill(css: &ComputedValues) -> PaintColor {
    let fill = &css.get_inherited_text()._webkit_text_fill_color;
    color(&fill.resolve_to_absolute(css.get_color()))
}

fn text_stroke(css: &ComputedValues) -> Option<TextStroke> {
    let text = css.get_inherited_text();
    let width = text._webkit_text_stroke_width.to_f32_px();
    let stroke = &text._webkit_text_stroke_color;
    (width > 0.0).then(|| TextStroke {
        width,
        color: color(&stroke.resolve_to_absolute(css.get_color())),
        under_fill: stroke_is_first(css),
    })
}

fn stroke_is_first(css: &ComputedValues) -> bool {
    use style::values::specified::svg::PaintOrder;
    let order = css.get_inherited_svg().paint_order;
    let place = |part| (0..3).find(|&at| order.order_at(at) == part);
    matches!((place(PaintOrder::Stroke), place(PaintOrder::Fill)),
        (Some(stroke), Some(fill)) if stroke < fill)
}

/// The color that `currentcolor` means for the lines on text.
pub(crate) fn line_color(css: &ComputedValues) -> PaintColor {
    text_stroke(css)
        .filter(|stroke| stroke.color.alpha > 0.0)
        .map_or_else(|| text_fill(css), |stroke| stroke.color)
}

pub(crate) fn text(css: &ComputedValues) -> PaintValues {
    use style::computed_values::visibility::T as CssVisibility;
    PaintValues {
        stacking: StackingValues {
            visibility: match css.get_visibility() {
                CssVisibility::Visible => Visibility::Visible,
                CssVisibility::Hidden => Visibility::Hidden,
                CssVisibility::Collapse => Visibility::Collapse,
            },
            ..Default::default()
        },
        art: ArtValues {
            color: text_fill(css),
            text_stroke: text_stroke(css),
            text_shadows: effects::text_shadows(css),
            ..Default::default()
        },
        interaction: interaction(css),
        ..Default::default()
    }
}

/// Whether the element or one around it is `inert`, so that it is not there for
/// the pointer and its text cannot be selected.
pub(crate) fn is_inert(css: &ComputedValues) -> bool {
    css.get_inherited_ui().slow_clone__moz_inert() == style::values::specified::ui::Inert::Inert
}

pub(crate) fn interaction(css: &ComputedValues) -> InteractionValues {
    use style::values::specified::ui::{CursorKind, PointerEvents as CssPointerEvents};
    InteractionValues {
        pointer_events: match css.get_pointer_events() {
            _ if is_inert(css) => PointerEvents::None,
            CssPointerEvents::None => PointerEvents::None,
            CssPointerEvents::Auto
            | CssPointerEvents::Visiblepainted
            | CssPointerEvents::Visiblefill
            | CssPointerEvents::Visiblestroke
            | CssPointerEvents::Visible
            | CssPointerEvents::Painted
            | CssPointerEvents::Fill
            | CssPointerEvents::Stroke
            | CssPointerEvents::All => PointerEvents::Auto,
        },
        cursor: match css.get_cursor().keyword {
            CursorKind::None => Cursor::None,
            CursorKind::Default => Cursor::Default,
            CursorKind::Pointer => Cursor::Pointer,
            CursorKind::ContextMenu => Cursor::ContextMenu,
            CursorKind::Help => Cursor::Help,
            CursorKind::Progress => Cursor::Progress,
            CursorKind::Wait => Cursor::Wait,
            CursorKind::Cell => Cursor::Cell,
            CursorKind::Crosshair => Cursor::Crosshair,
            CursorKind::Text => Cursor::Text,
            CursorKind::VerticalText => Cursor::VerticalText,
            CursorKind::Alias => Cursor::Alias,
            CursorKind::Copy => Cursor::Copy,
            CursorKind::Move => Cursor::Move,
            CursorKind::NoDrop => Cursor::NoDrop,
            CursorKind::NotAllowed => Cursor::NotAllowed,
            CursorKind::Grab => Cursor::Grab,
            CursorKind::Grabbing => Cursor::Grabbing,
            CursorKind::EResize => Cursor::EResize,
            CursorKind::NResize => Cursor::NResize,
            CursorKind::NeResize => Cursor::NeResize,
            CursorKind::NwResize => Cursor::NwResize,
            CursorKind::SResize => Cursor::SResize,
            CursorKind::SeResize => Cursor::SeResize,
            CursorKind::SwResize => Cursor::SwResize,
            CursorKind::WResize => Cursor::WResize,
            CursorKind::EwResize => Cursor::EwResize,
            CursorKind::NsResize => Cursor::NsResize,
            CursorKind::NeswResize => Cursor::NeswResize,
            CursorKind::NwseResize => Cursor::NwseResize,
            CursorKind::ColResize => Cursor::ColResize,
            CursorKind::RowResize => Cursor::RowResize,
            CursorKind::AllScroll => Cursor::AllScroll,
            CursorKind::ZoomIn => Cursor::ZoomIn,
            CursorKind::ZoomOut => Cursor::ZoomOut,
            CursorKind::Auto => Cursor::Auto,
        },
    }
}

fn position2d(value: &style::values::computed::Position) -> Position2D {
    Position2D {
        x: length_percentage(&value.horizontal),
        y: length_percentage(&value.vertical),
    }
}

pub(crate) fn radius(value: &style::values::computed::border::BorderCornerRadius) -> Position2D {
    let value = &value.0;
    Position2D {
        x: length_percentage(&value.width.0),
        y: length_percentage(&value.height.0),
    }
}

pub(crate) fn border_style(value: style::values::specified::border::BorderStyle) -> BorderStyle {
    use style::values::specified::border::BorderStyle as Css;
    match value {
        Css::None => BorderStyle::None,
        Css::Hidden => BorderStyle::Hidden,
        Css::Solid => BorderStyle::Solid,
        Css::Dotted => BorderStyle::Dotted,
        Css::Dashed => BorderStyle::Dashed,
        Css::Double => BorderStyle::Double,
        Css::Groove => BorderStyle::Groove,
        Css::Ridge => BorderStyle::Ridge,
        Css::Inset => BorderStyle::Inset,
        Css::Outset => BorderStyle::Outset,
    }
}

fn overscroll(value: style::computed_values::overscroll_behavior_x::T) -> OverscrollBehavior {
    use style::computed_values::overscroll_behavior_x::T as Css;
    match value {
        Css::Auto | Css::Chain => OverscrollBehavior::Auto,
        Css::Contain => OverscrollBehavior::Contain,
        Css::None => OverscrollBehavior::None,
    }
}

fn object_fit(value: style::values::specified::position::ObjectFit) -> ObjectFit {
    use style::values::specified::position::ObjectFit as Css;
    match value {
        Css::Fill => ObjectFit::Fill,
        Css::Contain => ObjectFit::Contain,
        Css::Cover => ObjectFit::Cover,
        Css::None => ObjectFit::None,
        Css::ScaleDown => ObjectFit::ScaleDown,
    }
}

/// Whether an inline box draws an image over all of its pieces together.
pub(crate) fn spans_lines(css: &ComputedValues, style: &PaintValues) -> bool {
    use style::values::computed::BoxDecorationBreak;
    let paint = &style.box_paint;
    (!paint.backgrounds.is_empty()
        || paint.border_image.is_some()
        || style.properties.mask.is_some())
        && css.get_border().box_decoration_break == BoxDecorationBreak::Slice
}

/// Whether the size of a box decides on what clips it.
pub(crate) fn clips_by_size(css: &ComputedValues) -> bool {
    use style::values::computed::basic_shape::ClipPath;
    !matches!(css.get_clip_path(), ClipPath::None)
        || css.get_box().position.is_absolutely_positioned()
}

pub(crate) fn has_background(css: &ComputedValues) -> bool {
    let background = css.get_background();
    let color = background
        .background_color
        .resolve_to_absolute(css.get_color());
    let mut images = background.background_image.0.iter();
    color.alpha != 0.0 || images.any(|image| !matches!(image, Image::None))
}

/// The area of a table cell, which the backgrounds of the row and the row group
/// around it fill. A hidden cell has none.
pub(crate) fn cell_area(rect: vellium_types::Rect, css: &ComputedValues) -> Option<CellArea> {
    use style::computed_values::visibility::T as Visibility;
    let radii = radii(css.get_border());
    (*css.get_visibility() == Visibility::Visible).then(|| CellArea {
        rect,
        radii: (radii != <[Position2D; 4]>::default()).then(|| Box::new(radii)),
    })
}

/// Whether a table leaves out a row or column with this style.
pub(crate) fn is_collapsed(css: &ComputedValues) -> bool {
    *css.get_visibility() == style::computed_values::visibility::T::Collapse
}

/// Whether boxes with these styles have the same corners.
pub(crate) fn same_corners(a: &ComputedValues, b: &ComputedValues) -> bool {
    let (a, b) = (a.get_border(), b.get_border());
    std::ptr::eq(a, b) || radii(a) == radii(b)
}

/// Whether a table row or row group needs a box of its own for what this style
/// does to it.
pub(crate) fn shows_part(css: &ComputedValues) -> bool {
    let outline = css.get_outline();
    has_background(css)
        || effects::shows(css)
        || css.get_box().position != style::computed_values::position::T::Static
        || !css.get_effects().box_shadow.0.is_empty()
        || !matches!(
            outline.outline_style,
            OutlineStyle::BorderStyle(style::values::specified::BorderStyle::None)
        )
}

/// Whether an inline box has its own height, whatever is in it.
pub(crate) fn has_own_height(css: &ComputedValues) -> bool {
    let margin = css.get_margin();
    has_inline_box(css)
        || !style::Zero::is_zero(&margin.margin_top)
        || !style::Zero::is_zero(&margin.margin_bottom)
        || css.get_effects().opacity != 1.0
        || !css.get_outline().outline_style.none_or_hidden()
}

pub(crate) fn has_margin(css: &ComputedValues) -> bool {
    use style::Zero;
    let margin = css.get_margin();
    let sides = [
        &margin.margin_top,
        &margin.margin_right,
        &margin.margin_bottom,
        &margin.margin_left,
    ];
    sides.iter().any(|side| !side.is_zero())
}

/// Whether text of two styles, the second one in the first, needs lines of
/// the same height.
pub(crate) fn shares_lines(outer: &ComputedValues, inner: &ComputedValues) -> bool {
    let on_baseline = vellium_text::vertical_align(inner) == parley::VerticalAlign::BASELINE;
    let (outer, inner) = (outer.get_font(), inner.get_font());
    outer.font_size == inner.font_size
        && outer.font_family == inner.font_family
        && outer.line_height == inner.line_height
        && on_baseline
}

/// The widths of the top and bottom padding and border together.
pub(crate) fn vertical_edges(css: &ComputedValues, containing_width: f32) -> [f32; 2] {
    let padding = css.get_padding();
    let border = border_widths(css);
    let width = style::values::computed::CSSPixelLength::new(containing_width);
    [
        padding.padding_top.0.resolve(width).px() + border.top,
        padding.padding_bottom.0.resolve(width).px() + border.bottom,
    ]
}

pub(crate) fn has_inline_box(css: &ComputedValues) -> bool {
    use style::Zero;
    let border = css.get_border();
    let pad = css.get_padding();
    let margin = css.get_margin();
    has_background(css)
        || !border.border_top_style.none_or_hidden()
        || !border.border_right_style.none_or_hidden()
        || !border.border_bottom_style.none_or_hidden()
        || !border.border_left_style.none_or_hidden()
        || !pad.padding_top.0.is_zero()
        || !pad.padding_right.0.is_zero()
        || !pad.padding_bottom.0.is_zero()
        || !pad.padding_left.0.is_zero()
        || !margin.margin_left.is_zero()
        || !margin.margin_right.is_zero()
        || !css.get_effects().box_shadow.0.is_empty()
}
