/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Effects that script plays or steers through the Web Animations API.

use crate::derives::*;
use crate::properties::longhands::animation_direction::computed_value::single_value::T as AnimationDirection;
use crate::properties::longhands::animation_fill_mode::computed_value::single_value::T as AnimationFillMode;
use crate::stylesheets::keyframes_rule::KeyframesAnimation;
use crate::values::computed::TimingFunction;
use crate::values::generics::easing::BeforeFlag;

/// The timing of an effect that script controls. Times are in seconds.
///
/// <https://drafts.csswg.org/web-animations-1/#timing-model>
#[derive(Clone, Debug, MallocSizeOf)]
pub struct ScriptTiming {
    /// The timeline time at which the local time was zero, while time runs.
    pub start: Option<f64>,
    /// The fixed local time of a paused or finished animation.
    pub hold: Option<f64>,
    /// The playback rate.
    pub rate: f64,
    /// Whether an effect that the time is at an end of still applies, as where
    /// its timeline ends too.
    pub at_edge: bool,
    /// The start delay.
    pub delay: f64,
    /// The end delay.
    pub end_delay: f64,
    /// The duration of one iteration.
    pub duration: f64,
    /// The number of iterations, which may be infinite.
    pub iterations: f64,
    /// The iteration progress the effect starts with.
    pub iteration_start: f64,
    /// The playback direction.
    pub direction: AnimationDirection,
    /// The fill mode.
    pub fill: AnimationFillMode,
    /// The easing over each whole iteration.
    pub easing: TimingFunction,
}

impl ScriptTiming {
    fn local_time(&self, now: f64) -> Option<f64> {
        self.hold
            .or_else(|| Some((now - self.start?) * self.rate))
    }

    /// The active duration.
    pub fn active_duration(&self) -> f64 {
        if self.duration == 0. || self.iterations == 0. {
            0.
        } else {
            self.duration * self.iterations
        }
    }

    fn end(&self) -> f64 {
        (self.delay + self.active_duration() + self.end_delay).max(0.)
    }

    /// Whether the effect still changes as time passes.
    pub fn is_running(&self, now: f64) -> bool {
        self.hold.is_none()
            && self.rate != 0.
            && self.local_time(now).is_some_and(|time| {
                if self.rate > 0. {
                    time < self.end()
                } else {
                    time > 0.
                }
            })
    }

    /// The transformed progress at the given timeline time, or `None` when the
    /// effect is not in effect.
    pub fn progress(&self, now: f64) -> Option<f64> {
        self.progress_and_side(now).map(|(progress, _)| progress)
    }

    /// The progress, and whether a step at that place has yet to come.
    pub fn progress_and_side(&self, now: f64) -> Option<(f64, BeforeFlag)> {
        // Sums of parts of a scroll timeline can miss the end by a rounding error.
        let snap = |value: f64, to: f64| if (value - to).abs() < 1e-9 { to } else { value };
        let active_duration = self.active_duration();
        let start = self.delay.clamp(0., self.end());
        let finish = (self.delay + active_duration).clamp(0., self.end());
        let time = snap(self.local_time(now)?, finish);
        let before = time < start || self.rate < 0. && time == start && !self.at_edge;
        let after = !before
            && (time > finish || self.rate >= 0. && time == finish && !self.at_edge);
        let fills = match self.fill {
            AnimationFillMode::None => !before && !after,
            AnimationFillMode::Forwards => !before,
            AnimationFillMode::Backwards => !after,
            AnimationFillMode::Both => true,
        };
        if !fills {
            return None;
        }

        let active = snap(time - self.delay, active_duration).clamp(0., active_duration);
        let overall = self.iteration_start
            + if self.duration == 0. {
                if before { 0. } else { self.iterations }
            } else {
                active / self.duration
            };
        let mut simple = if overall.is_infinite() {
            self.iteration_start
        } else {
            overall
        } % 1.;
        if simple == 0. && !before && active == active_duration && self.iterations != 0. {
            simple = 1.;
        }
        let iteration = if simple == 1. {
            overall.floor() - 1.
        } else {
            overall.floor()
        };
        let odd = iteration % 2. == 1.;
        let reversed = match self.direction {
            AnimationDirection::Normal => false,
            AnimationDirection::Reverse => true,
            AnimationDirection::Alternate => odd,
            AnimationDirection::AlternateReverse => !odd,
        };
        let flag = if before && !reversed || after && reversed {
            BeforeFlag::Set
        } else {
            BeforeFlag::Unset
        };
        let directed = if reversed { 1. - simple } else { simple };
        let epsilon = if self.duration == 0. {
            0.001
        } else {
            1. / (200. * self.duration.max(0.001))
        };
        Some((self.easing.calculate_output(directed, flag, epsilon), flag))
    }
}

/// The marks of an effect in an `Animation`.
#[derive(Clone, Copy, Debug, Eq, MallocSizeOf, PartialEq)]
pub struct ScriptKey {
    /// The identity of the effect in its document.
    pub id: u32,
    /// Which set of keyframes the computed steps came from.
    pub revision: u32,
}

/// An effect that script created, whose keyframes are computed when its
/// element is styled.
#[derive(Clone, Debug, MallocSizeOf)]
pub struct ScriptEffect {
    /// The identity of the effect, and of its current keyframes.
    pub key: ScriptKey,
    /// The keyframes as specified.
    pub keyframes: KeyframesAnimation,
    /// The timing.
    pub timing: ScriptTiming,
}
