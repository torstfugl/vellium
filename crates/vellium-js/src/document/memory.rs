// SPDX-License-Identifier: MIT

use std::time::{Duration, Instant};
use vellium_types::host::{WindowVisibility, WindowVisibilityUpdate};

/// The platform can post delayed V8 work without waking the document channel.
pub(super) struct IdlePumps {
    deadlines: std::array::IntoIter<Instant, 2>,
}

impl IdlePumps {
    pub(super) fn after(turn: Instant) -> Self {
        Self {
            deadlines: [1, 9].map(|s| turn + Duration::from_secs(s)).into_iter(),
        }
    }

    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        self.deadlines
            .as_slice()
            .first()
            .map(|at| at.saturating_duration_since(now))
    }

    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        let remaining = self.deadlines.len();
        // Coalesce missed deadlines after system suspend.
        while self.wait(now) == Some(Duration::ZERO) {
            self.deadlines.next();
        }
        self.deadlines.len() != remaining
    }
}

/// Collects garbage once after a pause in the user's work. V8 starts a
/// collection on allocation, so a page that has gone quiet keeps what it
/// dropped last. The collection stops the page for up to a tenth of a second
/// or so, which is why it waits for a long pause.
pub(super) struct IdleCollection(Option<Instant>);

impl IdleCollection {
    /// No input and no frame with new work for this long before the collection.
    const DELAY: Duration = Duration::from_secs(15);

    pub(super) fn after(activity: Instant) -> Self {
        Self(Some(activity + Self::DELAY))
    }

    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        self.0.map(|at| at.saturating_duration_since(now))
    }

    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        self.0.take_if(|at| *at <= now).is_some()
    }
}

/// When to cache the code that the user's keys and clicks ran, so that the first
/// keys of the next start find it compiled. It takes some milliseconds, so it
/// waits for a pause and does one module at a time. It writes only a few times,
/// and waits longer after a pause that had no new code.
pub(super) struct CodeCaching {
    at: Option<Instant>,
    delay: Duration,
    left: u8,
    module: usize,
    grew: bool,
}

impl CodeCaching {
    const DELAY: Duration = Duration::from_secs(3);
    const LONGEST: Duration = Duration::from_secs(48);

    pub(super) fn new() -> Self {
        Self {
            at: None,
            delay: Self::DELAY,
            left: 4,
            module: 0,
            grew: false,
        }
    }

    pub(super) fn input(&mut self, now: Instant) {
        self.at = (self.left > 0).then(|| now + self.delay);
    }

    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        self.at.map(|at| at.saturating_duration_since(now))
    }

    /// The module to look at now.
    pub(super) fn due(&self, now: Instant) -> Option<usize> {
        self.at.filter(|at| *at <= now).map(|_| self.module)
    }

    /// Whether the module had new code, or nothing if there was no such module.
    pub(super) fn looked(&mut self, grew: Option<bool>) {
        if let Some(grew) = grew {
            self.grew |= grew;
            self.module += 1;
            return;
        }
        if self.grew {
            self.left -= 1;
            self.delay = Self::DELAY;
        } else {
            self.delay = (self.delay * 2).min(Self::LONGEST);
        }
        self.at = None;
        self.module = 0;
        self.grew = false;
    }
}

pub(super) fn visibility_pressure(
    current: &mut WindowVisibilityUpdate,
    update: WindowVisibilityUpdate,
) -> Option<v8::MemoryPressureLevel> {
    use WindowVisibility::{Hidden, Occluded, Visible};
    let previous = current.visibility;
    current.receive(update);
    match (previous, current.visibility) {
        (Visible, Hidden | Occluded) => Some(v8::MemoryPressureLevel::Moderate),
        (Hidden | Occluded, Visible) => Some(v8::MemoryPressureLevel::None),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_pumps_stop_and_overdue_deadlines_coalesce() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut pumps = IdlePumps::after(start);
        assert_eq!(pumps.wait(start), Some(Duration::from_secs(1)));
        assert!(!pumps.take_due(start));
        assert!(pumps.take_due(at(1)));
        assert_eq!(pumps.wait(at(1)), Some(Duration::from_secs(8)));
        assert!(!pumps.take_due(at(8)));
        assert!(pumps.take_due(at(9)));
        assert_eq!(pumps.wait(at(20)), None);

        let mut pumps = IdlePumps::after(at(8));
        assert_eq!(pumps.wait(at(8)), Some(Duration::from_secs(1)));
        assert!(pumps.take_due(at(20)));
        assert!(!pumps.take_due(at(20)));
        assert_eq!(pumps.wait(at(20)), None);
    }

    #[test]
    fn garbage_is_collected_once_per_pause() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut idle = IdleCollection::after(start);
        assert_eq!(idle.wait(at(5)), Some(Duration::from_secs(10)));
        assert!(!idle.take_due(at(14)));
        assert!(idle.take_due(at(15)));
        assert!(!idle.take_due(at(60)));
        assert_eq!(idle.wait(at(60)), None);
    }

    #[test]
    fn code_is_cached_in_the_first_pauses_after_input() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut caching = CodeCaching::new();
        assert_eq!(caching.wait(start), None);
        for pause in 0..4 {
            caching.input(at(pause * 10));
            caching.input(at(pause * 10 + 2));
            assert_eq!(caching.due(at(pause * 10 + 4)), None);
            assert_eq!(
                caching.wait(at(pause * 10 + 4)),
                Some(Duration::from_secs(1))
            );
            let now = at(pause * 10 + 5);
            assert_eq!(caching.due(now), Some(0));
            caching.looked(Some(true));
            assert_eq!(
                (caching.due(now), caching.wait(now)),
                (Some(1), Some(Duration::ZERO))
            );
            caching.looked(Some(false));
            caching.looked(None);
            assert_eq!((caching.due(at(100)), caching.wait(now)), (None, None));
        }
        caching.input(at(50));
        assert_eq!(caching.wait(at(50)), None);
    }

    #[test]
    fn a_key_stops_the_caching_and_pauses_without_new_code_wait_longer() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut caching = CodeCaching::new();
        caching.input(at(0));
        caching.looked(Some(false));
        caching.input(at(4));
        assert_eq!(caching.due(at(6)), None);
        assert_eq!(caching.due(at(7)), Some(1));
        caching.looked(None);
        for wait in [6, 12, 24, 48, 48, 48] {
            caching.input(at(100));
            assert_eq!(caching.wait(at(100)), Some(Duration::from_secs(wait)));
            caching.looked(None);
        }
        caching.input(at(200));
        caching.looked(Some(true));
        caching.looked(None);
        caching.input(at(300));
        assert_eq!(caching.wait(at(300)), Some(Duration::from_secs(3)));
    }

    #[test]
    fn only_new_background_transitions_change_pressure() {
        use WindowVisibility::{Hidden, Occluded, Visible};
        use v8::MemoryPressureLevel::{Moderate, None as Clear};
        let mut current = WindowVisibilityUpdate::default();
        let mut receive = |revision, visibility| {
            visibility_pressure(
                &mut current,
                WindowVisibilityUpdate {
                    revision,
                    visibility,
                },
            )
        };
        assert_eq!(receive(1, Visible), None);
        assert_eq!(receive(2, Hidden), Some(Moderate));
        assert_eq!(receive(3, Occluded), None);
        assert_eq!(receive(1, Visible), None);
        assert_eq!(receive(3, Visible), None);
        assert_eq!(receive(4, Visible), Some(Clear));
        assert_eq!(receive(5, Occluded), Some(Moderate));
    }
}
