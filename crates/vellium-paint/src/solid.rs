// SPDX-License-Identifier: MIT
//! Where a mask leaves all of what it is over, as in the middle of a list that
//! fades out at its ends.

use vellium_types::{
    Point, Rect,
    fragment::{BackgroundImage, BackgroundLayer, ImageSize, LengthPercentage, MaskCompose},
};

use crate::{Compose, DisplayItem, EffectId, EffectNode, GradientGeometry, Primitive};

/// The largest rectangle that is known to be left whole, in the space of the
/// mask. `items` are those of the mask and all in it.
pub(crate) fn solid_part<'a>(
    mask: EffectId,
    effects: &[EffectNode],
    items: impl Iterator<Item = &'a DisplayItem>,
) -> Option<Rect> {
    let mut solid = None;
    let mut items = items.peekable();
    while let Some(first) = items.next() {
        let effect = first.properties.effect;
        if effect == mask {
            solid = larger(solid, solid_item(first));
            continue;
        }
        let mut layer = solid_item(first);
        while let Some(next) = items.next_if(|item| item.properties.effect == effect) {
            layer = larger(layer, solid_item(next));
        }
        let node = &effects[effect.0 as usize];
        solid = match node.compose {
            _ if node.parent != mask => None,
            // The rest of what is below stays as it is outside of the layer.
            Compose::Layer(MaskCompose::In) => solid
                .zip(layer)
                .and_then(|(below, layer)| below.intersection(&layer)),
            Compose::Over => solid,
            _ => None,
        };
    }
    solid
}

fn larger(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    let size = |rect: &Option<Rect>| rect.map_or(0.0, |rect| rect.size.width * rect.size.height);
    if size(&a) >= size(&b) { a } else { b }
}

fn solid_item(item: &DisplayItem) -> Option<Rect> {
    let (shape, part) = match &item.primitive {
        Primitive::RoundedRect { shape, color } if color.rgba[3] >= 1.0 => (shape, shape.rect),
        Primitive::BackgroundImage {
            shape,
            origin,
            layer,
        } => (shape, solid_layer(layer, *origin)?),
        _ => return None,
    };
    let round = shape.radii.iter().fold(0.0, |most: f32, radius| {
        most.max(radius.width).max(radius.height)
    });
    let inner = shape.rect.intersection(&part)?;
    if round == 0.0 {
        return Some(inner);
    }
    // The sides stay whole between the corners.
    let straight = shape.inset([round, 0.0, round, 0.0]).rect;
    straight.intersection(&inner)
}

/// Where a gradient over all of its box is opaque.
fn solid_layer(layer: &BackgroundLayer, origin: Rect) -> Option<Rect> {
    let BackgroundImage::Gradient(gradient) = &layer.image else {
        return None;
    };
    let whole = LengthPercentage {
        px: 0.0,
        fraction: 1.0,
    };
    if let ImageSize::Explicit(sides) = layer.size
        && sides.iter().flatten().any(|side| *side != whole)
    {
        return None;
    }
    let gradient = crate::resolve_gradient(gradient, origin);
    let opaque = |(_, color): &(f32, crate::PaintColor)| color.rgba[3] >= 1.0;
    let stops = &gradient.stops;
    if stops.iter().all(opaque) {
        return Some(origin);
    }
    let GradientGeometry::Linear { start, end } = gradient.geometry else {
        return None;
    };
    if gradient.repeating {
        return None;
    }
    let mut best: Option<[f32; 2]> = None;
    let mut at = 0;
    for run in stops.chunk_by(|a, b| opaque(a) == opaque(b)) {
        let (from, to) = (at, at + run.len());
        at = to;
        if !opaque(&run[0]) {
            continue;
        }
        let range = [
            if from == 0 {
                f32::NEG_INFINITY
            } else {
                stops[from].0
            },
            if to == stops.len() {
                f32::INFINITY
            } else {
                stops[to - 1].0
            },
        ];
        if best.is_none_or(|best| range[1] - range[0] > best[1] - best[0]) {
            best = Some(range);
        }
    }
    let range = best?;
    let [low, high] = [
        origin.origin,
        Point {
            x: origin.max_x(),
            y: origin.max_y(),
        },
    ];
    let part = |low: f32, high: f32, start: f32, end: f32| {
        // A gradient has a limited number of colors, which blend into each other.
        let blend = 2.0 + (end - start).abs() / 256.0;
        let [a, b] = range.map(|t| start + t * (end - start));
        [low.max(a.min(b) + blend), high.min(a.max(b) - blend)]
    };
    let straight = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let (x, y) = if straight(start.x, end.x) {
        ([low.x, high.x], part(low.y, high.y, start.y, end.y))
    } else if straight(start.y, end.y) {
        (part(low.x, high.x, start.x, end.x), [low.y, high.y])
    } else {
        return None;
    };
    (x[1] > x[0] && y[1] > y[0]).then(|| Rect::new(x[0], y[0], x[1] - x[0], y[1] - y[0]))
}
