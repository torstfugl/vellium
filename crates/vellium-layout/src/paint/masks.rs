// SPDX-License-Identifier: MIT
//! The layers of a mask.

use std::sync::Arc;

use style::{
    color::{AbsoluteColor, ColorSpace as CssSpace},
    properties::ComputedValues,
    values::{
        computed::Image,
        specified::{
            background::BackgroundClip as Clip,
            svg::{MaskComposite, MaskMode},
        },
    },
};
use vellium_assets::{ImageCatalog, Resources};
use vellium_types::{
    Rect,
    fragment::{
        BackgroundClip, BackgroundImage, BackgroundLayer, ColorSpace, GeometryBox, Gradient,
        ImageSize, LengthPercentage, MaskCompose, MaskLayer, PaintColor, Position2D, Repeat,
        SvgPicture,
    },
};

use super::{
    Referred, clip, image_size, length_percentage, origin, project_background_image,
    project_gradient, repetition,
};

/// The image of a layer.
enum Source {
    /// It takes no part in the mask.
    Skipped,
    /// It changes nothing about the layers below, but it is a mask.
    Missing,
    Image(BackgroundImage),
}

/// `None` without a mask. Like Chromium, this leaves out the layers whose image
/// is not there or has no size, however they go with those below. If no other is
/// left, the mask hides all.
pub(super) fn project(
    css: &ComputedValues,
    resources: Resources<'_>,
    images: &mut ImageCatalog,
    referred: &Referred,
) -> Option<Arc<[MaskLayer]>> {
    let svg = css.get_svg();
    let sources = &svg.mask_image.0;
    let cut = referred.cut.as_ref();
    if sources.iter().all(|image| matches!(image, Image::None)) {
        return cut.map(|cut| [element(cut, MaskCompose::Over)].into());
    }
    let (x, y) = (&svg.mask_position_x.0, &svg.mask_position_y.0);
    let (sizes, repeats) = (&svg.mask_size.0, &svg.mask_repeat.0);
    let (origins, clips) = (&svg.mask_origin.0, &svg.mask_clip.0);
    let (modes, composites) = (&svg.mask_mode.0, &svg.mask_composite.0);
    let mut layers = Vec::new();
    let mut masks = false;
    for (index, source) in sources.iter().enumerate().rev() {
        let bright = modes[index % modes.len()] == MaskMode::Luminance;
        let drawn = referred.masks.iter().find(|(layer, _)| *layer == index);
        if let Some((_, picture)) = drawn {
            masks = true;
            let composite = composites[index % composites.len()];
            layers.push(element(
                picture,
                match composite {
                    _ if index + 1 == sources.len() => MaskCompose::Over,
                    MaskComposite::Intersect => MaskCompose::In,
                    MaskComposite::Subtract => MaskCompose::Out,
                    MaskComposite::Exclude => MaskCompose::Xor,
                    _ => MaskCompose::Over,
                },
            ));
            continue;
        }
        let image = match image(source, css.get_color(), bright, resources, images) {
            Source::Skipped => continue,
            Source::Missing => None,
            Source::Image(image) => Some(image),
        };
        masks = true;
        let Some(image) = image else {
            continue;
        };
        let size = image_size(&sizes[index % sizes.len()], &image, images);
        let nothing = LengthPercentage::default();
        if let ImageSize::Explicit(sides) = size
            && sides.contains(&Some(nothing))
        {
            continue;
        }
        let area = match clips[index % clips.len()] {
            Clip::NoClip => None,
            area => Some(clip(area)),
        };
        let image = BackgroundLayer {
            image,
            origin: origin(origins[index % origins.len()]),
            clip: area.unwrap_or_default(),
            size,
            position: Position2D {
                x: length_percentage(&x[index % x.len()]),
                y: length_percentage(&y[index % y.len()]),
            },
            repeat: {
                let repeat = &repeats[index % repeats.len()];
                [repetition(repeat.0), repetition(repeat.1)]
            },
            attachment: Default::default(),
            blend: Default::default(),
        };
        use MaskComposite as C;
        let composite = if index + 1 == sources.len() {
            // Nothing is below it.
            C::Add
        } else {
            composites[index % composites.len()]
        };
        let (cuts, compose) = match composite {
            C::Add | C::SourceOver | C::DestinationOver => (false, Some(MaskCompose::Over)),
            C::Intersect | C::SourceIn | C::DestinationIn => (false, Some(MaskCompose::In)),
            C::Subtract | C::SourceOut => (false, Some(MaskCompose::Out)),
            C::Exclude | C::Xor => (false, Some(MaskCompose::Xor)),
            C::DestinationOut => (false, Some(MaskCompose::Cut)),
            C::PlusLighter => (false, Some(MaskCompose::Plus)),
            // As much as is there already.
            C::SourceAtop => (false, None),
            C::Clear => (true, None),
            C::Copy | C::DestinationAtop => (true, Some(MaskCompose::Over)),
        };
        // As in Chromium, one that goes by the brightness of its image has no
        // bounds.
        if cuts {
            layers.push(MaskLayer {
                clip: area.map(|area| match bright {
                    true => BackgroundClip::Border,
                    false => area,
                }),
                bounded: true,
                compose: MaskCompose::Cut,
                image: None,
            });
        }
        if let Some(compose) = compose {
            layers.push(MaskLayer {
                clip: area,
                bounded: !bright,
                compose,
                image: Some(image),
            });
        }
    }
    if let Some(cut) = cut.filter(|_| masks) {
        layers.push(element(cut, MaskCompose::In));
    }
    masks.then(|| layers.into())
}

/// A layer that an element of the page draws, which has its own place and size.
fn element(picture: &SvgPicture, compose: MaskCompose) -> MaskLayer {
    let px = |px| LengthPercentage { px, fraction: 0.0 };
    let Rect { origin, size } = picture.rect;
    MaskLayer {
        clip: None,
        bounded: false,
        compose,
        image: Some(BackgroundLayer {
            image: BackgroundImage::Image(picture.key),
            origin: GeometryBox::Border,
            clip: Default::default(),
            size: ImageSize::Explicit([Some(px(size.width)), Some(px(size.height))]),
            position: Position2D {
                x: px(origin.x),
                y: px(origin.y),
            },
            repeat: [Repeat::NoRepeat; 2],
            attachment: Default::default(),
            blend: Default::default(),
        }),
    }
}

/// With `bright`, the image covers as much as it is bright.
fn image(
    source: &Image,
    current: &AbsoluteColor,
    bright: bool,
    resources: Resources<'_>,
    images: &mut ImageCatalog,
) -> Source {
    let image = match source {
        Image::None => return Source::Skipped,
        Image::ImageSet(set) => {
            return set
                .items
                .get(set.selected_index)
                .map_or(Source::Missing, |item| {
                    image(&item.image, current, bright, resources, images)
                });
        }
        Image::Gradient(gradient) if bright => {
            let gradient = Gradient {
                // How much it covers changes evenly from stop to stop.
                space: ColorSpace::Srgb,
                ..project_gradient(gradient, current, brightness)
            };
            Some(BackgroundImage::Gradient(Arc::new(gradient)))
        }
        _ => project_background_image(source, current, resources, images),
    };
    match (image, source) {
        (Some(BackgroundImage::Image(key)), _) if bright => {
            Source::Image(BackgroundImage::Image(images.luminance(key)))
        }
        (Some(image), _) => Source::Image(image),
        (None, _) => Source::Missing,
    }
}

/// Black that covers as much as a color is bright.
fn brightness(color: &AbsoluteColor) -> PaintColor {
    let color = color.to_color_space(CssSpace::Srgb);
    let [r, g, b] = [color.components.0, color.components.1, color.components.2]
        .map(|part| part.clamp(0.0, 1.0));
    PaintColor {
        alpha: (0.2126 * r + 0.7152 * g + 0.0722 * b) * color.alpha,
        ..PaintColor::BLACK
    }
}
