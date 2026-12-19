// SPDX-License-Identifier: MIT

use std::time::{Duration, Instant};

use vellium_types::Point;

/// The motion of one scroll container after a mouse wheel notch. Durations
/// follow Chromium: a longer distance takes less time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Glide {
    pub from: Point,
    pub to: Point,
    /// CSS pixels per second at `start`.
    velocity: Point,
    start: Instant,
    duration: Duration,
}

impl Glide {
    /// Heads for `to`, keeping the speed of the glide it replaces.
    pub fn new(from: Point, to: Point, previous: Option<&Self>, now: Instant) -> Self {
        let distance = (to.x - from.x).abs().max((to.y - from.y).abs());
        // 200 ms up to 120 px, falling to 100 ms at 480 px.
        let seconds = 0.2 - 0.1 * ((distance - 120.0) / 360.0).clamp(0.0, 1.0);
        let speed = previous.map_or_else(Point::default, |glide| glide.velocity_at(now));
        // Three times the average speed is the most that cannot overshoot.
        let keep = |speed: f32, distance: f32| {
            let limit = 3.0 * distance / seconds;
            speed.clamp(limit.min(0.0), limit.max(0.0))
        };
        Self {
            from,
            to,
            velocity: Point {
                x: keep(speed.x, to.x - from.x),
                y: keep(speed.y, to.y - from.y),
            },
            start: now,
            duration: Duration::from_secs_f32(seconds),
        }
    }

    /// Where the glide is at `now`, on a whole device pixel. Text drawn between
    /// two of them is blurred.
    pub fn at(&self, now: Instant, scale: f32) -> Point {
        if self.finished(now) {
            return self.to;
        }
        let (t, seconds) = self.progress(now);
        let ease = t * t * (3.0 - 2.0 * t);
        let carry = t * (1.0 - t) * (1.0 - t) * seconds;
        let axis = |from: f32, to: f32, speed: f32| {
            ((from + (to - from) * ease + speed * carry) * scale).round() / scale
        };
        Point {
            x: axis(self.from.x, self.to.x, self.velocity.x),
            y: axis(self.from.y, self.to.y, self.velocity.y),
        }
    }

    pub fn finished(&self, now: Instant) -> bool {
        now >= self.start + self.duration
    }

    pub fn shift(&mut self, by: Point) {
        for point in [&mut self.from, &mut self.to] {
            point.x += by.x;
            point.y += by.y;
        }
    }

    fn velocity_at(&self, now: Instant) -> Point {
        if self.finished(now) {
            return Point::default();
        }
        let (t, seconds) = self.progress(now);
        let ease = 6.0 * t * (1.0 - t) / seconds;
        let carry = (1.0 - t) * (1.0 - 3.0 * t);
        Point {
            x: (self.to.x - self.from.x) * ease + self.velocity.x * carry,
            y: (self.to.y - self.from.y) * ease + self.velocity.y * carry,
        }
    }

    fn progress(&self, now: Instant) -> (f32, f32) {
        let seconds = self.duration.as_secs_f32();
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32();
        (elapsed / seconds, seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn down(y: f32) -> Point {
        Point { x: 0.0, y }
    }

    #[test]
    fn a_glide_moves_every_frame_and_never_passes_its_target() {
        let start = Instant::now();
        let mut glide = Glide::new(down(0.0), down(100.0), None, start);
        let mut last = 0.0;
        for frame in 1..=30 {
            let now = start + Duration::from_millis(16) * frame;
            // A notch every third frame, as from a fast wheel.
            if frame % 3 == 0 && frame < 15 {
                glide = Glide::new(down(last), down(glide.to.y + 100.0), Some(&glide), now);
            } else {
                let y = glide.at(now, 1.0).y;
                assert!(
                    y > last || last == glide.to.y,
                    "frame {frame}: {last} to {y}"
                );
                assert!(y <= glide.to.y);
                last = y;
            }
        }
        assert_eq!(last, 500.0);
    }

    #[test]
    fn a_glide_stops_on_device_pixels() {
        let start = Instant::now();
        let glide = Glide::new(down(0.0), down(100.0), None, start);
        for ms in [16, 33, 50, 66] {
            let pixels = glide.at(start + Duration::from_millis(ms), 1.25).y * 1.25;
            assert!((pixels - pixels.round()).abs() < 1e-4, "{pixels}");
        }
    }

    #[test]
    fn a_notch_the_other_way_turns_at_once() {
        let start = Instant::now();
        let glide = Glide::new(down(0.0), down(100.0), None, start);
        let now = start + Duration::from_millis(100);
        let here = glide.at(now, 1.0);
        let back = Glide::new(here, down(0.0), Some(&glide), now);
        assert!(back.at(now + Duration::from_millis(32), 1.0).y < here.y);
    }
}
