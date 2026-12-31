// SPDX-License-Identifier: MIT

use style::{
    color::AbsoluteColor,
    computed_values::{mix_blend_mode::T as CssBlend, position::T as Position},
    properties::{ComputedValues, animated_properties::AnimationValue},
    values::computed::{
        Angle, CSSPixelLength, ClipRectOrAuto, Image, LengthPercentage as CssLengthPercentage,
        Overflow, Perspective, Rotate, Scale, Translate,
        basic_shape::ClipPath,
        effects::{Filter as CssFilter, SimpleShadow},
        transform::{Transform as CssTransform, TransformOperation as Op, TransformStyle},
    },
    values::generics::transform::get_normalized_vector_and_angle,
};
use style_traits::ToCss;
use vellium_types::{
    Point, Size,
    fragment::{
        AnimatedValue, BlendMode, Filter, GeometryBox, LengthPercentage, Position2D,
        PropertyValues, Shadow, Transform,
    },
};

use super::{BoxSizes, Referred, color, length_percentage, position2d};
use style::values::{animated::ToAnimatedValue, specified::box_::WillChangeBits};

pub(crate) fn has_transform(css: &ComputedValues) -> bool {
    let geometry = css.get_box();
    !geometry.transform.0.is_empty()
        || !matches!(geometry.translate, Translate::None)
        || !matches!(geometry.rotate, Rotate::None)
        || !matches!(geometry.scale, Scale::None)
}

/// The transform that the properties of a box with this border box add up to.
fn own_transform(css: &ComputedValues, border: Size) -> Box<[Transform]> {
    let geometry = css.get_box();
    let mut operations = Vec::new();
    match &geometry.translate {
        Translate::None => {}
        Translate::Translate(x, y, z) => operations.push(Op::Translate3D(x.clone(), y.clone(), *z)),
    }
    match geometry.rotate {
        Rotate::None => {}
        Rotate::Rotate(angle) => operations.push(Op::Rotate(angle)),
        Rotate::Rotate3D(x, y, z, angle) => operations.push(Op::Rotate3D(x, y, z, angle)),
    }
    if let Scale::Scale(x, y, z) = geometry.scale {
        operations.push(Op::Scale3D(x, y, z));
    }
    operations.extend(geometry.transform.0.iter().cloned());
    transform(&operations, border).unwrap_or_default()
}

/// The transform of an SVG element whose reference box has this size, as
/// `matrix()` takes it.
pub(crate) fn flat_transform(css: &ComputedValues, area: Size) -> [f32; 6] {
    match &*own_transform(css, area) {
        [transform] => {
            let [x, y, _, w] = transform.matrix(area);
            [x[0], x[1], y[0], y[1], w[0], w[1]]
        }
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// Where the transform of a box shows an area of it. Both start at its border
/// box. Like Chromium, this divides by the depth of a point behind the viewer
/// too, and leaves one right at the viewer undivided.
pub(crate) fn transformed(
    css: &ComputedValues,
    border: Size,
    area: taffy::Rect<f32>,
) -> taffy::Rect<f32> {
    let transforms = own_transform(css, border);
    let [transform] = &*transforms else {
        return area;
    };
    let matrix = transform.matrix(border);
    let origin = &css.get_box().transform_origin;
    let of = |length: &CssLengthPercentage, basis| length.resolve(CSSPixelLength::new(basis)).px();
    let (x, y) = (
        of(&origin.horizontal, border.width),
        of(&origin.vertical, border.height),
    );
    let z = origin.depth.px();
    let corners = [
        (area.left, area.top),
        (area.right, area.top),
        (area.left, area.bottom),
        (area.right, area.bottom),
    ];
    let shown = corners.map(|(left, top)| {
        let point = [left - x, top - y, -z, 1.0];
        let [a, b, w] = [0, 1, 3].map(|to| {
            (0..4)
                .map(|from| point[from] * matrix[from][to])
                .sum::<f32>()
        });
        let (a, b) = (a + x * w, b + y * w);
        if w.abs() > 1e-6 {
            [a / w, b / w]
        } else {
            [a, b]
        }
    });
    let [a, b, c, d] = shown;
    let edge = |axis: usize, pick: fn(f32, f32) -> f32| {
        let edge = pick(pick(a[axis], b[axis]), pick(c[axis], d[axis]));
        // The error of a turn by 90 degrees must not reach into view.
        let whole = edge.round();
        if (edge - whole).abs() < 1e-3 {
            whole
        } else {
            edge
        }
    };
    taffy::Rect {
        left: edge(0, f32::min),
        right: edge(0, f32::max),
        top: edge(1, f32::min),
        bottom: edge(1, f32::max),
    }
}

pub(super) fn project(
    css: &ComputedValues,
    sizes: BoxSizes,
    referred: &Referred,
) -> PropertyValues {
    let border = sizes.border;
    let geometry = css.get_box();
    let effects = css.get_effects();
    let origin = &geometry.transform_origin;
    PropertyValues {
        transform: own_transform(css, border),
        transform_origin: Position2D {
            x: length_percentage(&origin.horizontal),
            y: length_percentage(&origin.vertical),
        },
        transform_origin_z: origin.depth.px(),
        transform_box: GeometryBox::Border,
        perspective: match geometry.perspective {
            Perspective::Length(length) => Some(length.0.px().max(1.0)),
            Perspective::None => None,
        },
        perspective_origin: position2d(&geometry.perspective_origin),
        preserve_3d: geometry.transform_style == TransformStyle::Preserve3d,
        grouped: grouped(css),
        in_inline: false,
        backface_hidden: hides_backface(css),
        will_change_transform: geometry
            .will_change
            .bits
            .contains(WillChangeBits::TRANSFORM),
        will_change_context: geometry.will_change.bits.intersects(
            WillChangeBits::STACKING_CONTEXT_UNCONDITIONAL
                | WillChangeBits::TRANSFORM
                | WillChangeBits::PERSPECTIVE
                | WillChangeBits::OPACITY,
        ),
        // The second is that of the filters.
        will_change_effect: geometry
            .will_change
            .bits
            .intersects(WillChangeBits::OPACITY | WillChangeBits::FIXPOS_CB_NON_SVG),
        clip: (referred.clip.clone()).or_else(|| super::shapes::clip(css.get_clip_path(), sizes)),
        clip_rect: matches!(geometry.position, Position::Absolute | Position::Fixed)
            .then(|| super::shapes::clip_rect(&effects.clip, border))
            .flatten(),
        opacity: effects.opacity,
        filters: (referred.filters.clone())
            .unwrap_or_else(|| filters(&effects.filter.0, css.get_color())),
        backdrop_filters: filters(&effects.backdrop_filter.0, css.get_color()),
        blend: blend(effects.mix_blend_mode),
        ..Default::default()
    }
}

fn hides_backface(css: &ComputedValues) -> bool {
    css.get_box().backface_visibility == style::computed_values::backface_visibility::T::Hidden
}

/// Whether the group of a box has a mask.
pub(crate) fn is_masked(css: &ComputedValues) -> bool {
    let mut images = css.get_svg().mask_image.0.iter();
    images.any(|image| !matches!(image, Image::None))
}

/// Whether a transform, an effect or a clip applies to a box with this style,
/// or an animation or transition can give it one.
pub(super) fn shows(css: &ComputedValues) -> bool {
    let geometry = css.get_box();
    let effects = css.get_effects();
    let ui = css.get_ui();
    let will_change = WillChangeBits::TRANSFORM
        | WillChangeBits::PERSPECTIVE
        | WillChangeBits::OPACITY
        | WillChangeBits::POSITION
        | WillChangeBits::STACKING_CONTEXT_UNCONDITIONAL
        | WillChangeBits::FIXPOS_CB_NON_SVG;
    has_transform(css)
        || hides_backface(css)
        || geometry.transform_style == TransformStyle::Preserve3d
        || !matches!(geometry.perspective, Perspective::None)
        || geometry.isolation == style::computed_values::isolation::T::Isolate
        || geometry.will_change.bits.intersects(will_change)
        || effects.opacity != 1.0
        || !effects.filter.0.is_empty()
        || !effects.backdrop_filter.0.is_empty()
        || effects.mix_blend_mode != CssBlend::Normal
        || !matches!(css.get_clip_path(), ClipPath::None)
        || is_masked(css)
        || ui
            .animation_name_iter()
            .any(|name| name.as_atom().is_some())
        || ui
            .transition_property_iter()
            .enumerate()
            .any(|(index, property)| {
                ui.transition_duration_mod(index).seconds() > 0.0
                    && (property.is_all()
                        || matches!(
                            property.to_css_string().as_str(),
                            "transform" | "translate" | "rotate" | "scale" | "opacity" | "filter"
                        ))
            })
}

/// Whether an inline box has all that is in it in one stacking context, though
/// it is not positioned. A transform does not apply to it, so neither does the
/// `will-change` of one.
pub(crate) fn groups_inline(css: &ComputedValues) -> bool {
    let effects = css.get_effects();
    let geometry = css.get_box();
    effects.opacity != 1.0
        || !effects.filter.0.is_empty()
        || !effects.backdrop_filter.0.is_empty()
        || effects.mix_blend_mode != CssBlend::Normal
        || !matches!(css.get_clip_path(), ClipPath::None)
        || is_masked(css)
        || geometry.isolation == style::computed_values::isolation::T::Isolate
        // The second is that of the filters.
        || geometry
            .will_change
            .bits
            .intersects(WillChangeBits::OPACITY | WillChangeBits::FIXPOS_CB_NON_SVG)
}

/// Whether a grouping property of css-transforms-2 makes `transform-style`
/// flat. As in Chromium, `contain` does not, and `will-change` only does with
/// the opacity or a filter.
fn grouped(css: &ComputedValues) -> bool {
    use style::computed_values::isolation::T as Isolation;

    let geometry = css.get_box();
    let effects = css.get_effects();
    let visible = |overflow| overflow == Overflow::Visible;
    !visible(geometry.overflow_x)
        || !visible(geometry.overflow_y)
        || effects.opacity != 1.0
        || !effects.filter.0.is_empty()
        || !effects.backdrop_filter.0.is_empty()
        || effects.mix_blend_mode != CssBlend::Normal
        || !matches!(css.get_clip_path(), ClipPath::None)
        || is_masked(css)
        || matches!(geometry.position, Position::Absolute | Position::Fixed)
            && !matches!(effects.clip, ClipRectOrAuto::Auto)
        || geometry.isolation == Isolation::Isolate
        // The second is that of the filters.
        || geometry
            .will_change
            .bits
            .intersects(WillChangeBits::OPACITY | WillChangeBits::FIXPOS_CB_NON_SVG)
}

fn transform(operations: &[Op], border: Size) -> Option<Box<[Transform]>> {
    if operations.is_empty() {
        Some(Box::default())
    } else {
        let reference = euclid::default::Rect::new(
            euclid::point2(CSSPixelLength::new(0.0), CSSPixelLength::new(0.0)),
            euclid::size2(
                CSSPixelLength::new(border.width),
                CSSPixelLength::new(border.height),
            ),
        );
        CssTransform::components_to_transform_3d_matrix(operations, Some(&reference))
            .map(|(matrix, _)| Box::<[Transform]>::from([Transform::Matrix(matrix.to_arrays())]))
            .ok()
    }
}

/// An animated transform list as functions the compositor can interpolate the
/// way CSS does. A rotation keeps its angle, which a matrix loses:
/// `rotate(360deg)` is the identity matrix, so a spinner built from matrices
/// would never move. Scales and skews keep their factors and angles, and
/// translations are resolved against the border box as the matrix path does.
/// Every other function becomes its matrix.
fn primitives(operations: &[Op], border: Size) -> Option<Box<[Transform]>> {
    let translate = |x: f32, y: f32, z: f32| Transform::Translate {
        xy: Position2D {
            x: LengthPercentage {
                px: x,
                fraction: 0.0,
            },
            y: LengthPercentage {
                px: y,
                fraction: 0.0,
            },
        },
        z,
    };
    let width = |value: &CssLengthPercentage| value.resolve(CSSPixelLength::new(border.width)).px();
    let height =
        |value: &CssLengthPercentage| value.resolve(CSSPixelLength::new(border.height)).px();
    let rotate = |axis: [f32; 3], angle: &Angle| Transform::Rotate {
        axis,
        angle: angle.radians(),
    };
    operations
        .iter()
        .map(|operation| {
            Some(match operation {
                Op::Translate(x, y) => translate(width(x), height(y), 0.0),
                Op::TranslateX(x) => translate(width(x), 0.0, 0.0),
                Op::TranslateY(y) => translate(0.0, height(y), 0.0),
                Op::TranslateZ(z) => translate(0.0, 0.0, z.px()),
                Op::Translate3D(x, y, z) => translate(width(x), height(y), z.px()),
                Op::Rotate(angle) | Op::RotateZ(angle) => rotate([0.0, 0.0, 1.0], angle),
                Op::RotateX(angle) => rotate([1.0, 0.0, 0.0], angle),
                Op::RotateY(angle) => rotate([0.0, 1.0, 0.0], angle),
                Op::Rotate3D(x, y, z, angle) => {
                    let (x, y, z, angle) = get_normalized_vector_and_angle(*x, *y, *z, *angle);
                    rotate([x, y, z], &angle)
                }
                Op::Scale(x, y) => Transform::Scale {
                    x: *x,
                    y: *y,
                    z: 1.0,
                },
                Op::ScaleX(x) => Transform::Scale {
                    x: *x,
                    y: 1.0,
                    z: 1.0,
                },
                Op::ScaleY(y) => Transform::Scale {
                    x: 1.0,
                    y: *y,
                    z: 1.0,
                },
                Op::ScaleZ(z) => Transform::Scale {
                    x: 1.0,
                    y: 1.0,
                    z: *z,
                },
                Op::Scale3D(x, y, z) => Transform::Scale {
                    x: *x,
                    y: *y,
                    z: *z,
                },
                Op::Skew(x, y) => Transform::Skew {
                    x: x.radians(),
                    y: y.radians(),
                },
                Op::SkewX(x) => Transform::Skew {
                    x: x.radians(),
                    y: 0.0,
                },
                Op::SkewY(y) => Transform::Skew {
                    x: 0.0,
                    y: y.radians(),
                },
                other => *transform(std::slice::from_ref(other), border)?.first()?,
            })
        })
        .collect()
}

pub(crate) fn animated_value(
    value: &AnimationValue,
    css: &ComputedValues,
    border: Size,
) -> Option<AnimatedValue> {
    match value {
        AnimationValue::Opacity(value) => Some(AnimatedValue::Opacity(*value)),
        AnimationValue::Transform(value) => {
            let geometry = css.get_box();
            if geometry.translate != Translate::None
                || geometry.rotate != Rotate::None
                || geometry.scale != Scale::None
            {
                return None;
            }
            let value = CssTransform::from_animated_value(value.clone());
            Some(AnimatedValue::Transform(primitives(&value.0, border)?))
        }
        AnimationValue::Filter(value) => {
            use style::properties::longhands::filter::computed_value::T as FilterList;
            let value = FilterList::from_animated_value(value.clone());
            let projected = filters(&value.0, css.get_color());
            (projected.len() == value.0.len()).then_some(AnimatedValue::Filter(projected))
        }
        _ => None,
    }
}

pub(super) fn box_shadows(css: &ComputedValues) -> Box<[Shadow]> {
    css.get_effects()
        .box_shadow
        .0
        .iter()
        .map(|value| Shadow {
            spread: value.spread.px(),
            inset: value.inset,
            ..shadow(&value.base, css.get_color())
        })
        .collect()
}

pub(super) fn text_shadows(css: &ComputedValues) -> Box<[Shadow]> {
    css.get_inherited_text()
        .text_shadow
        .0
        .iter()
        .map(|value| shadow(value, css.get_color()))
        .collect()
}

fn shadow(value: &SimpleShadow, current: &AbsoluteColor) -> Shadow {
    Shadow {
        offset: Point {
            x: value.horizontal.px(),
            y: value.vertical.px(),
        },
        blur: value.blur.0.px(),
        spread: 0.0,
        color: color(&value.color.resolve_to_absolute(current)),
        inset: false,
    }
}

pub(crate) fn filters(values: &[CssFilter], current: &AbsoluteColor) -> Box<[Filter]> {
    values
        .iter()
        .filter_map(|value| {
            Some(match value {
                CssFilter::Blur(v) => Filter::Blur(v.0.px()),
                CssFilter::Brightness(v) => Filter::Brightness(v.0),
                CssFilter::Contrast(v) => Filter::Contrast(v.0),
                CssFilter::DropShadow(v) => Filter::DropShadow(shadow(v, current)),
                CssFilter::Grayscale(v) => Filter::Grayscale(v.0),
                CssFilter::HueRotate(v) => Filter::HueRotate(v.radians()),
                CssFilter::Invert(v) => Filter::Invert(v.0),
                CssFilter::Opacity(v) => Filter::Opacity(v.0),
                CssFilter::Saturate(v) => Filter::Saturate(v.0),
                CssFilter::Sepia(v) => Filter::Sepia(v.0),
                CssFilter::Url(_) => return None,
            })
        })
        .collect()
}

pub(super) fn blend(value: CssBlend) -> BlendMode {
    match value {
        CssBlend::Normal => BlendMode::Normal,
        CssBlend::Multiply => BlendMode::Multiply,
        CssBlend::Screen => BlendMode::Screen,
        CssBlend::Overlay => BlendMode::Overlay,
        CssBlend::Darken => BlendMode::Darken,
        CssBlend::Lighten => BlendMode::Lighten,
        CssBlend::ColorDodge => BlendMode::ColorDodge,
        CssBlend::ColorBurn => BlendMode::ColorBurn,
        CssBlend::HardLight => BlendMode::HardLight,
        CssBlend::SoftLight => BlendMode::SoftLight,
        CssBlend::Difference => BlendMode::Difference,
        CssBlend::Exclusion => BlendMode::Exclusion,
        CssBlend::Hue => BlendMode::Hue,
        CssBlend::Saturation => BlendMode::Saturation,
        CssBlend::Color => BlendMode::Color,
        CssBlend::Luminosity => BlendMode::Luminosity,
        CssBlend::PlusLighter => BlendMode::PlusLighter,
    }
}

#[cfg(test)]
mod tests {
    use style::values::computed::{Length, Percentage};

    use super::*;

    #[test]
    fn animated_transform_primitives_resolve_to_stylos_matrices() {
        let border = Size {
            width: 120.0,
            height: 80.0,
        };
        let deg = Angle::from_degrees;
        let px = |value| CssLengthPercentage::new_length(Length::new(value));
        let percent = |value| CssLengthPercentage::new_percent(Percentage(value));
        let operations = [
            Op::Rotate(deg(30.0)),
            Op::RotateZ(deg(-75.0)),
            Op::RotateX(deg(40.0)),
            Op::RotateY(deg(-50.0)),
            Op::Rotate3D(1.0, 2.0, 3.0, deg(70.0)),
            Op::Rotate3D(0.0, 0.0, 0.0, deg(40.0)),
            Op::Scale(2.0, 3.0),
            Op::ScaleX(-1.0),
            Op::ScaleZ(0.5),
            Op::Scale3D(2.0, 3.0, 4.0),
            Op::Skew(deg(10.0), deg(20.0)),
            Op::SkewX(deg(-15.0)),
            Op::SkewY(deg(25.0)),
            Op::Translate(px(10.0), percent(0.25)),
            Op::TranslateX(percent(-0.5)),
            Op::TranslateZ(Length::new(5.0)),
            Op::Translate3D(percent(0.5), px(-4.0), Length::new(3.0)),
        ];
        for operation in operations {
            let [primitive] = *primitives(std::slice::from_ref(&operation), border).unwrap() else {
                panic!("{operation:?} became more than one function");
            };
            let [Transform::Matrix(expected)] =
                *transform(std::slice::from_ref(&operation), border).unwrap()
            else {
                panic!("{operation:?} has no Stylo matrix");
            };
            let actual = primitive.matrix(border);
            let close = actual
                .iter()
                .flatten()
                .zip(expected.iter().flatten())
                .all(|(a, b)| (a - b).abs() < 1e-5);
            assert!(close, "{operation:?}: {actual:?} != {expected:?}");
        }
    }

    #[test]
    fn a_full_turn_keeps_its_angle_as_a_keyframe() {
        let border = Size {
            width: 10.0,
            height: 10.0,
        };
        let turn = Op::Rotate(Angle::from_degrees(360.0));
        assert_eq!(
            *primitives(&[turn], border).unwrap(),
            [Transform::Rotate {
                axis: [0.0, 0.0, 1.0],
                angle: std::f32::consts::TAU,
            }]
        );
    }
}
