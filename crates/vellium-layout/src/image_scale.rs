// SPDX-License-Identifier: MIT
//! How large a page draws an image, for each pixel of its natural size.

use vellium_types::{
    Size,
    fragment::{BackgroundLayer, Edges, Fragment, GeometryBox, ImageSize, ObjectFit},
};

type Scale = Option<[f32; 2]>;

fn inside(size: Size, edges: &[&Edges<f32>]) -> [f32; 2] {
    edges
        .iter()
        .fold([size.width, size.height], |[w, h], edge| {
            [w - edge.left - edge.right, h - edge.top - edge.bottom]
        })
}

fn stretch(size: [f32; 2], natural: [u32; 2]) -> [f32; 2] {
    std::array::from_fn(|i| size[i] / natural[i] as f32)
}

/// The scale of the image in a replaced element.
pub(crate) fn content(fragment: &Fragment, natural: [u32; 2]) -> Scale {
    let size = inside(
        fragment.border_box.size,
        &[&fragment.border, &fragment.padding],
    );
    let [x, y] = stretch(size, natural);
    let even = match fragment.style.art.object_fit {
        ObjectFit::Fill => return Some([x, y]),
        ObjectFit::Contain => x.min(y),
        ObjectFit::Cover => x.max(y),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => x.min(y).min(1.0),
    };
    Some([even; 2])
}

/// The scale of a background image.
pub(crate) fn background(fragment: &Fragment, layer: &BackgroundLayer, natural: [u32; 2]) -> Scale {
    let edges: &[&Edges<f32>] = match layer.origin {
        GeometryBox::Padding => &[&fragment.border],
        GeometryBox::Content => &[&fragment.border, &fragment.padding],
        _ => &[],
    };
    let area = inside(fragment.border_box.size, edges);
    let [x, y] = stretch(area, natural);
    let sides = match layer.size {
        ImageSize::Contain => return Some([x.min(y); 2]),
        ImageSize::Cover => return Some([x.max(y); 2]),
        ImageSize::Explicit(sides) => sides,
    };
    let sides: [Option<f32>; 2] = std::array::from_fn(|i| {
        let side = sides[i]?;
        Some((side.px + side.fraction * area[i]) / natural[i] as f32)
    });
    match sides {
        [Some(x), Some(y)] => Some([x, y]),
        [Some(even), None] | [None, Some(even)] => Some([even; 2]),
        [None, None] => Some([1.0; 2]),
    }
}
