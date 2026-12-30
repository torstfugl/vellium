// SPDX-License-Identifier: MIT

use vellium_paint::{resolve_length, resolve_position};
use vellium_types::{
    Rect, Size,
    fragment::{BackgroundLayer, ImageSize, Repeat},
};

#[derive(Clone, Copy, Debug)]
pub(super) struct Tile {
    pub rect: Rect,
    pub period: [f32; 2],
}

impl Tile {
    /// Puts the sides that fill all of `origin` where that ends on whole pixels.
    /// The next tile would start in what the box takes past them.
    pub fn snapped(mut self, origin: Rect, snapped: Rect) -> Self {
        let period = |old: f32, size: f32| if old == 0.0 { 0.0 } else { size };
        if self.fills(origin.origin.x, origin.size.width, 0) {
            self.rect.origin.x = snapped.origin.x;
            self.rect.size.width = snapped.size.width;
            self.period[0] = period(self.period[0], snapped.size.width);
        }
        if self.fills(origin.origin.y, origin.size.height, 1) {
            self.rect.origin.y = snapped.origin.y;
            self.rect.size.height = snapped.size.height;
            self.period[1] = period(self.period[1], snapped.size.height);
        }
        self
    }

    fn fills(&self, start: f32, size: f32, axis: usize) -> bool {
        let (own, own_size) = self.side(axis);
        (own - start).abs() < 1e-3 && (own_size - size).abs() < 1e-3
    }

    fn side(&self, axis: usize) -> (f32, f32) {
        let Rect { origin, size } = self.rect;
        [(origin.x, size.width), (origin.y, size.height)][axis]
    }

    /// The same for a gradient in `shape`, which goes on past the sides of a
    /// tile that all of the shape is in. A soft edge reaches out of it.
    pub fn around(mut self, shape: Rect) -> Self {
        let within = |low: f32, high: f32, (start, size): (f32, f32)| {
            low >= start - 1e-3 && high <= start + size + 1e-3
        };
        if within(shape.origin.x, shape.max_x(), self.side(0)) {
            self.rect.origin.x -= self.rect.size.width;
            self.rect.size.width *= 3.0;
            self.period[0] = 0.0;
        }
        if within(shape.origin.y, shape.max_y(), self.side(1)) {
            self.rect.origin.y -= self.rect.size.height;
            self.rect.size.height *= 3.0;
            self.period[1] = 0.0;
        }
        self
    }
}

pub(super) fn tile(layer: &BackgroundLayer, origin: Rect, intrinsic: Option<Size>) -> Option<Tile> {
    let available = [origin.size.width, origin.size.height];
    let intrinsic_size = intrinsic.map(|size| [size.width, size.height]);
    let intrinsic_ratio = intrinsic_size.map(|[w, h]| w / h);
    let auto = match layer.size {
        ImageSize::Explicit(lengths) => lengths.map(|length| length.is_none()),
        _ => [false; 2],
    };
    let mut size = match layer.size {
        ImageSize::Contain | ImageSize::Cover => intrinsic_size.map_or(available, |[w, h]| {
            let [x, y] = [available[0] / w, available[1] / h];
            let scale = if layer.size == ImageSize::Contain {
                x.min(y)
            } else {
                x.max(y)
            };
            [w * scale, h * scale]
        }),
        ImageSize::Explicit(lengths) => {
            let hinted: [Option<f32>; 2] = std::array::from_fn(|i| {
                lengths[i].map(|length| resolve_length(length, available[i]))
            });
            match (hinted, intrinsic_ratio) {
                ([Some(w), None], Some(ratio)) => [w, w / ratio],
                ([None, Some(h)], Some(ratio)) => [h * ratio, h],
                _ => {
                    let fallback = intrinsic_size.unwrap_or(available);
                    std::array::from_fn(|i| hinted[i].unwrap_or(fallback[i]))
                }
            }
        }
    };
    if size
        .iter()
        .any(|&dimension| !dimension.is_finite() || dimension <= 0.0)
    {
        return None;
    }
    for i in 0..2 {
        if layer.repeat[i] == Repeat::Round {
            let count = (available[i] / size[i]).round().max(1.0);
            let dimension = available[i] / count;
            let other = 1 - i;
            if auto[other] && layer.repeat[other] != Repeat::Round && intrinsic_ratio.is_some() {
                size[other] *= dimension / size[i];
            }
            size[i] = dimension;
        }
    }
    if size.iter().any(|&dimension| dimension <= 0.0) {
        return None;
    }
    let position = resolve_position(
        layer.position,
        Size {
            width: available[0] - size[0],
            height: available[1] - size[1],
        },
    );
    let mut offset = [position.x, position.y];
    let mut period = [0.0; 2];
    for i in 0..2 {
        period[i] = match layer.repeat[i] {
            Repeat::Repeat | Repeat::Round => size[i],
            Repeat::Space if available[i] >= 2.0 * size[i] => {
                let count = (available[i] / size[i]).floor();
                offset[i] = 0.0;
                (available[i] - size[i]) / (count - 1.0)
            }
            _ => 0.0,
        };
    }
    Some(Tile {
        rect: Rect::new(
            origin.origin.x + offset[0],
            origin.origin.y + offset[1],
            size[0],
            size[1],
        ),
        period,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vellium_types::{
        fragment::{BackgroundClip, BackgroundImage, GeometryBox, LengthPercentage},
        render::ImageKey,
    };

    #[test]
    fn a_tile_ends_where_its_box_does_and_repeats_only_if_it_did() {
        let origin = Rect::new(2.4, 3.0, 34.3, 40.0);
        let snapped = Rect::new(2.0, 3.0, 35.0, 40.0);
        for period in [[0.0; 2], [34.3, 40.0]] {
            let rect = origin;
            let tile = Tile { rect, period }.snapped(origin, snapped);
            assert_eq!(tile.rect, snapped);
            assert_eq!(
                tile.period,
                period.map(|p| if p == 34.3 { 35.0 } else { p })
            );
            // More of the box than the tile.
            let around = tile.around(Rect::new(0.0, 3.0, 40.0, 40.0));
            assert_eq!(around.side(0), tile.side(0));
            assert_eq!(around.period, [tile.period[0], 0.0]);
        }
        let rect = Rect::new(4.4, 3.0, 34.3, 20.0);
        let period = [34.3, 20.0];
        let tile = Tile { rect, period }.snapped(origin, snapped);
        assert_eq!((tile.rect, tile.period), (rect, period));
    }

    #[test]
    fn space_repeat_positions_end_tiles_at_both_edges() {
        let layer = BackgroundLayer {
            image: BackgroundImage::Image(ImageKey(1)),
            origin: GeometryBox::Border,
            clip: BackgroundClip::Border,
            size: ImageSize::Explicit([
                Some(LengthPercentage {
                    px: 10.0,
                    fraction: 0.0,
                }),
                None,
            ]),
            position: Default::default(),
            repeat: [Repeat::Space, Repeat::NoRepeat],
            attachment: Default::default(),
            blend: Default::default(),
        };
        let tile = tile(
            &layer,
            Rect::new(2.0, 3.0, 34.0, 40.0),
            Some(Size {
                width: 20.0,
                height: 10.0,
            }),
        )
        .unwrap();
        assert_eq!(tile.rect, Rect::new(2.0, 3.0, 10.0, 5.0));
        assert_eq!(tile.period, [12.0, 0.0]);
    }
}
