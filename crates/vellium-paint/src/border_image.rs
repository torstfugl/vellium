// SPDX-License-Identifier: MIT
//! Border images, cut into nine pieces as CSS Backgrounds §6 says.

use vellium_types::{
    Rect, Size,
    fragment::{
        BackgroundImage, BorderImage, ImageOutset, ImageSideWidth, ImageSlice, ImageTiling,
    },
};

use crate::resolve_length;

/// A part of an image that fills a rectangle once or many times.
#[derive(Clone, Debug, PartialEq)]
pub struct ImagePiece {
    pub image: BackgroundImage,
    /// The size of the whole image, in the units of `from`.
    pub size: Size,
    pub from: Rect,
    pub to: Rect,
    /// One copy of the part.
    pub tile: Rect,
    /// How far the next copy is on each axis, or zero without one.
    pub period: [f32; 2],
}

/// Where the image draws for a border box with borders of these widths.
pub(crate) fn area(image: &BorderImage, border_box: Rect, border: [f32; 4]) -> Rect {
    let [top, right, bottom, left] = std::array::from_fn(|side| match image.outset[side] {
        ImageOutset::Number(number) => number * border[side],
        ImageOutset::Length(length) => length,
    });
    Rect::new(
        border_box.origin.x - left,
        border_box.origin.y - top,
        border_box.size.width + left + right,
        border_box.size.height + top + bottom,
    )
}

/// The parts of one axis: where the start, the middle and the end are in the
/// image and in the area.
#[derive(Clone, Copy)]
struct Axis {
    slices: [f32; 2],
    widths: [f32; 2],
    image: f32,
    area: f32,
}

impl Axis {
    fn from(&self, part: usize) -> [f32; 2] {
        Self::part(self.slices, self.image, part)
    }

    fn to(&self, part: usize) -> [f32; 2] {
        Self::part(self.widths, self.area, part)
    }

    /// The start and the length of a part.
    fn part([start, end]: [f32; 2], all: f32, part: usize) -> [f32; 2] {
        match part {
            0 => [0.0, start],
            1 => [start, (all - start - end).max(0.0)],
            _ => [all - end, end],
        }
    }

    /// How much larger than in the image a side is drawn, if it is there.
    fn scale(&self, side: usize) -> Option<f32> {
        let (slice, width) = (self.slices[side], self.widths[side]);
        (slice > 0.0 && width > 0.0).then(|| width / slice)
    }
}

/// How copies of a part of the image go over a length in the area: the start
/// and the length of the first one, and how far the next one is. `None` if not
/// one fits.
///
/// As in Chromium, the scale and the count come from the part itself, and the
/// copies are of `drawn`, which is the part or a little more on either side.
fn tiles(
    tiling: ImageTiling,
    [from, length]: [f32; 2],
    drawn: [f32; 2],
    to: f32,
    scale: f32,
) -> Option<[f32; 3]> {
    let tile = length * scale;
    let (start, tile, gap) = match tiling {
        ImageTiling::Stretch => (0.0, to, None),
        ImageTiling::Repeat => ((to - tile) / 2.0, tile, Some(0.0)),
        ImageTiling::Round => (0.0, to / (to / tile).round().max(1.0), Some(0.0)),
        ImageTiling::Space => {
            let count = (to / tile).floor();
            let gap = (to - count * tile) / (count + 1.0);
            (count >= 1.0).then_some((gap, tile, Some(gap)))?
        }
    };
    let scale = tile / length;
    let tile = drawn[1] * scale;
    let period = gap.map_or(0.0, |gap| tile + gap);
    Some([start - (from - drawn[0]) * scale, tile, period])
}

/// The whole pixels that a part of a bitmap touches.
fn rounded_out([start, length]: [f32; 2]) -> [f32; 2] {
    // A slice such as 10% of 30 is whole, though not exactly in floats.
    let near = 1.0 / 256.0;
    let first = (start + near).floor();
    [first, (start + length - near).ceil() - first]
}

/// The pieces of the image in `area`, for a device pixel of the width `pixel`.
pub(crate) fn pieces(
    image: &BorderImage,
    area: Rect,
    border: [f32; 4],
    pixel: f32,
) -> Vec<ImagePiece> {
    let size = image.natural_size.unwrap_or(area.size);
    let empty = |size: Size| size.width <= 0.0 || size.height <= 0.0;
    if empty(size) || empty(area.size) {
        return Vec::new();
    }
    let along = |side: usize, of: Size| {
        if side.is_multiple_of(2) {
            of.height
        } else {
            of.width
        }
    };
    let slices: [f32; 4] = std::array::from_fn(|side| {
        let all = along(side, size);
        let slice = match image.slice[side] {
            ImageSlice::Number(number) => number.round(),
            ImageSlice::Fraction(fraction) => fraction * all,
        };
        slice.min(all)
    });
    let mut widths: [f32; 4] = std::array::from_fn(|side| match image.width[side] {
        ImageSideWidth::Auto => slices[side],
        ImageSideWidth::Number(number) => number * border[side],
        ImageSideWidth::Length(length) => resolve_length(length, along(side, area.size)).max(0.0),
    });
    // Whole device pixels, as in Chromium. 12 pixels may come as 11.9999.
    widths = widths.map(|width| (width / pixel + 1.0 / 256.0).floor() * pixel);
    // Sides that overlap shrink together.
    let fit = |start: f32, end: f32, all: f32| all / (start + end).max(1.0);
    let shrink = fit(widths[3], widths[1], area.size.width)
        .min(fit(widths[0], widths[2], area.size.height))
        .min(1.0);
    widths = widths.map(|width| width * shrink);
    let axis = |start: usize, end: usize| Axis {
        slices: [slices[start], slices[end]],
        widths: [widths[start], widths[end]],
        image: along(start, size),
        area: along(start, area.size),
    };
    let (x, y) = (axis(3, 1), axis(0, 2));
    let mut pieces = Vec::new();
    for row in 0..3 {
        for column in 0..3 {
            let middle = (column == 1, row == 1);
            if middle == (true, true) && !image.fill {
                continue;
            }
            let [from_x, from_width] = x.from(column);
            let [from_y, from_height] = y.from(row);
            let [to_x, to_width] = x.to(column);
            let [to_y, to_height] = y.to(row);
            if [from_width, from_height, to_width, to_height]
                .iter()
                .any(|&length| length <= 0.0)
            {
                continue;
            }
            // A side keeps the shape its slice has across it. The middle goes
            // by the sides next to it.
            let (scale_x, scale_y) = match middle {
                (true, false) => (y.scale(row / 2), None),
                (false, true) => (None, x.scale(column / 2)),
                (true, true) => (
                    y.scale(0).or(y.scale(1)).or(Some(1.0)),
                    x.scale(0).or(x.scale(1)).or(Some(1.0)),
                ),
                _ => (None, None),
            };
            let tiled =
                |scale: Option<f32>, tiling| scale.is_some() && tiling != ImageTiling::Stretch;
            let whole = matches!(image.image, BackgroundImage::Image(_))
                && (tiled(scale_x, image.repeat[0]) || tiled(scale_y, image.repeat[1]));
            let drawn = |part| if whole { rounded_out(part) } else { part };
            let (across, down) = ([from_x, from_width], [from_y, from_height]);
            let (drawn_x, drawn_y) = (drawn(across), drawn(down));
            let place = |scale: Option<f32>, tiling, from, drawn, to| match scale {
                Some(scale) => tiles(tiling, from, drawn, to, scale),
                None => tiles(ImageTiling::Stretch, from, drawn, to, 1.0),
            };
            let (Some([left, width, period_x]), Some([top, height, period_y])) = (
                place(scale_x, image.repeat[0], across, drawn_x, to_width),
                place(scale_y, image.repeat[1], down, drawn_y, to_height),
            ) else {
                continue;
            };
            let to = Rect::new(
                area.origin.x + to_x,
                area.origin.y + to_y,
                to_width,
                to_height,
            );
            pieces.push(ImagePiece {
                image: image.image.clone(),
                size,
                from: Rect::new(drawn_x[0], drawn_y[0], drawn_x[1], drawn_y[1]),
                to,
                tile: Rect::new(to.origin.x + left, to.origin.y + top, width, height),
                period: [period_x, period_y],
            });
        }
    }
    pieces
}

#[cfg(test)]
mod tests {
    use vellium_types::{fragment::LengthPercentage, render::ImageKey};

    use super::*;

    fn image(repeat: ImageTiling) -> BorderImage {
        BorderImage {
            image: BackgroundImage::Image(ImageKey(1)),
            natural_size: Some(Size {
                width: 30.0,
                height: 30.0,
            }),
            slice: [ImageSlice::Number(10.0); 4],
            fill: false,
            width: [ImageSideWidth::Number(1.0); 4],
            outset: [ImageOutset::Number(0.0); 4],
            repeat: [repeat; 2],
        }
    }

    fn top(repeat: ImageTiling) -> ImagePiece {
        let area = Rect::new(5.0, 5.0, 95.0, 60.0);
        let pieces = pieces(&image(repeat), area, [20.0; 4], 1.0);
        assert_eq!(pieces.len(), 8);
        assert_eq!(pieces[0].from, Rect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(pieces[0].to, Rect::new(5.0, 5.0, 20.0, 20.0));
        pieces[1].clone()
    }

    #[test]
    fn a_side_fills_its_place_as_the_keyword_says() {
        // 55 pixels for copies of 20.
        let stretched = top(ImageTiling::Stretch);
        assert_eq!(stretched.to, Rect::new(25.0, 5.0, 55.0, 20.0));
        assert_eq!((stretched.tile, stretched.period), (stretched.to, [0.0; 2]));
        let repeated = top(ImageTiling::Repeat);
        assert_eq!(repeated.tile, Rect::new(42.5, 5.0, 20.0, 20.0));
        assert_eq!(repeated.period, [20.0, 0.0]);
        let rounded = top(ImageTiling::Round);
        assert_eq!(rounded.tile.size.width, 55.0 / 3.0);
        let spaced = top(ImageTiling::Space);
        assert_eq!(spaced.tile.origin.x, 30.0);
        assert_eq!(spaced.period, [25.0, 0.0]);
    }

    #[test]
    fn copies_of_a_bitmap_are_of_whole_pixels() {
        let area = Rect::new(0.0, 0.0, 94.0, 60.0);
        let mut image = image(ImageTiling::Round);
        image.slice = [ImageSlice::Number(9.7); 4];
        assert_eq!(
            pieces(&image, area, [20.0; 4], 1.0)[0].from.size.width,
            10.0
        );
        // 10.5 to 19.5 is drawn from 10 to 20, and three copies of the 9 pixels
        // fill 54, so at twice the size.
        image.slice = [ImageSlice::Fraction(0.35); 4];
        let top = pieces(&image, area, [20.0; 4], 1.0)[1].clone();
        assert_eq!(top.from, Rect::new(10.0, 0.0, 10.0, 11.0));
        assert!((top.period[0] - 20.0).abs() < 1e-3);
        assert!((top.tile.origin.x - 19.0).abs() < 1e-3);
        assert!((top.tile.size.height - 20.0 / 10.5 * 11.0).abs() < 1e-3);
        image.repeat = [ImageTiling::Stretch; 2];
        assert_eq!(pieces(&image, area, [20.0; 4], 1.0)[1].from.size.width, 9.0);
    }

    #[test]
    fn sides_are_whole_device_pixels_wide() {
        let area = Rect::new(0.0, 0.0, 100.0, 60.0);
        let mut image = image(ImageTiling::Stretch);
        image.width = [ImageSideWidth::Length(LengthPercentage {
            px: 12.7,
            fraction: 0.0,
        }); 4];
        for (pixel, width) in [(1.0, 12.0), (0.5, 12.5)] {
            assert_eq!(
                pieces(&image, area, [20.0; 4], pixel)[0].to.size.width,
                width
            );
        }
    }

    #[test]
    fn wide_sides_shrink_to_the_area_and_overlapping_slices_leave_no_middle() {
        let mut image = image(ImageTiling::Stretch);
        image.slice = [ImageSlice::Fraction(0.6); 4];
        image.fill = true;
        let pieces = pieces(&image, Rect::new(0.0, 0.0, 100.0, 20.0), [20.0; 4], 1.0);
        assert_eq!(pieces.len(), 4, "the corners only");
        for piece in pieces {
            assert_eq!(piece.to.size, piece.tile.size);
            assert_eq!((piece.to.size.width, piece.to.size.height), (10.0, 10.0));
        }
    }
}
