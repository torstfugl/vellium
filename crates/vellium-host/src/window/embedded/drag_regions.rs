// SPDX-License-Identifier: MIT

use std::time::{Duration, Instant};

use vellium_types::Point;

const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_SLOP: f32 = 5.0;

/// An area in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn contains(&self, point: Point) -> bool {
        (self.x..self.x + self.width).contains(&point.x)
            && (self.y..self.y + self.height).contains(&point.y)
    }
}

/// The parts of the page that act as a title bar.
#[derive(Debug, Default)]
pub struct DragRegions {
    drag: Vec<Rect>,
    exclude: Vec<Rect>,
    last: Option<(Point, Instant)>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Press {
    Page,
    Drag,
    ToggleMaximized,
}

impl DragRegions {
    /// `exclude` wins where the two overlap.
    pub fn new(drag: Vec<Rect>, exclude: Vec<Rect>) -> Self {
        Self {
            drag,
            exclude,
            last: None,
        }
    }

    pub(super) fn press(&mut self, point: Point, now: Instant) -> Press {
        let hit = |areas: &[Rect]| areas.iter().any(|area| area.contains(point));
        if !hit(&self.drag) || hit(&self.exclude) {
            self.last = None;
            return Press::Page;
        }
        let double = self.last.is_some_and(|(last, at)| {
            now.duration_since(at) < DOUBLE_CLICK
                && (last.x - point.x).abs() < DOUBLE_CLICK_SLOP
                && (last.y - point.y).abs() < DOUBLE_CLICK_SLOP
        });
        // A third press starts over.
        self.last = (!double).then_some((point, now));
        if double {
            Press::ToggleMaximized
        } else {
            Press::Drag
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_bar_drags_toggles_on_a_double_click_and_leaves_its_buttons_alone() {
        let bar = Rect {
            width: 200.0,
            height: 40.0,
            ..Rect::default()
        };
        let button = Rect {
            x: 160.0,
            width: 40.0,
            height: 40.0,
            ..Rect::default()
        };
        let mut regions = DragRegions::new(vec![bar], vec![button]);
        let start = Instant::now();
        let mut press = |x, y, ms| regions.press(Point { x, y }, start + Duration::from_millis(ms));
        assert_eq!(press(10.0, 10.0, 0), Press::Drag);
        assert_eq!(press(11.0, 10.0, 200), Press::ToggleMaximized);
        assert_eq!(press(11.0, 10.0, 300), Press::Drag);
        assert_eq!(press(11.0, 10.0, 900), Press::Drag, "too slow");
        assert_eq!(press(90.0, 10.0, 950), Press::Drag, "too far");
        assert_eq!(press(170.0, 10.0, 1000), Press::Page, "a button");
        assert_eq!(press(10.0, 40.0, 1100), Press::Page, "below the bar");
    }
}
