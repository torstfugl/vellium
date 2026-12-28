// SPDX-License-Identifier: MIT
//! The rhythm of the keys, to keep idle callbacks out of the way of the next.
//! One can take longer than its deadline, and a key would wait for it.

use std::time::{Duration, Instant};

/// Someone who has not pressed a key for this long has stopped typing. Gaps of
/// half a second and more are common between words, and the idle callbacks that
/// follow then come one after another, so that most keys would wait for one.
const STOPPED: Duration = Duration::from_secs(1);
/// Idle callbacks that waited this long get one turn all the same, right after
/// a key is shown, so that they come to an end while someone types on.
const LONGEST_WAIT: Duration = Duration::from_secs(2);
/// Keys come unevenly, so the next is expected as soon as any of these came.
const REMEMBERED: usize = 6;
/// How long after a key is shown an idle callback that may not fit can start.
/// Later it would only get closer to the next key.
const START: Duration = Duration::from_millis(10);
/// A key that nothing was drawn for after this long changed nothing on screen.
const DRAWN: Duration = Duration::from_millis(50);

#[derive(Debug, Default)]
pub(super) struct Typing {
    /// The last key, and the last one that was no modifier.
    last: Option<Instant>,
    last_letter: Option<Instant>,
    /// When the first frame since the last key was made.
    shown: Option<Instant>,
    /// The times between the last keys.
    between: [Option<Duration>; REMEMBERED],
    next: usize,
    /// Since when idle callbacks wait.
    waiting: Option<Instant>,
}

impl Typing {
    pub fn key(&mut self, now: Instant, key: &str) {
        self.shown = None;
        // Shift comes with a letter and says nothing about the next one.
        let modifier = matches!(
            key,
            "Shift" | "Control" | "Alt" | "Meta" | "AltGraph" | "CapsLock"
        );
        self.last = Some(now);
        if modifier {
            return;
        }
        let since = self
            .last_letter
            .replace(now)
            .map(|last| now.saturating_duration_since(last));
        if let Some(since) = since.filter(|&since| since < STOPPED) {
            self.between[self.next % REMEMBERED] = Some(since);
            self.next += 1;
        }
    }

    /// Typing can start. Its rhythm is not known yet.
    pub fn expected(&mut self, now: Instant) {
        *self = Self {
            last: Some(now),
            waiting: self.waiting,
            ..Self::default()
        };
    }

    pub fn shown(&mut self, now: Instant) {
        self.shown.get_or_insert(now);
    }

    /// Whether the user waits for the frame that shows the last key.
    pub fn waits_for_frame(&self, now: impl FnOnce() -> Instant) -> bool {
        self.frame_expected().is_some_and(|by| now() < by)
    }

    /// When the frame that shows the last key is there at the latest.
    pub fn frame_expected(&self) -> Option<Instant> {
        let unshown = self.last.filter(|_| self.shown.is_none());
        unshown.map(|last| last + DRAWN)
    }

    /// Idle callbacks could not run at `now`.
    pub fn deferred(&mut self, now: Instant) {
        self.waiting.get_or_insert(now);
    }

    pub fn ran_idle(&mut self) {
        self.waiting = None;
    }

    /// Whether idle callbacks have waited as long as they may.
    pub fn starved(&self, now: Instant) -> bool {
        self.waiting
            .is_some_and(|start| now.saturating_duration_since(start) >= LONGEST_WAIT)
    }

    /// The time until the next key can come, while someone types. About one key
    /// in seven comes sooner than after the shortest of the last six gaps, so a
    /// third of it stays free.
    pub fn gap(&self, now: Instant) -> Option<Duration> {
        let since = now.saturating_duration_since(self.last?);
        let between = self.between.iter().flatten().min();
        let between = between.map(|&shortest| shortest * 2 / 3);
        (since < STOPPED).then(|| between.unwrap_or(STOPPED).saturating_sub(since))
    }

    /// How long a callback that can take `cost` has to wait at `now`. One that
    /// has to run by `latest` would hold up some key, unless it goes now.
    pub fn pause(&self, now: Instant, cost: Duration, latest: Option<Instant>) -> Option<Duration> {
        let since = now.saturating_duration_since(self.last?);
        if since >= STOPPED {
            return None;
        }
        let starved = self.starved(now);
        // Nothing is known before the second key.
        let known = self.between.iter().any(Option::is_some);
        let fits = known && self.gap(now).is_some_and(|gap| cost < gap);
        let between = self.between.iter().flatten().min();
        let next_turn = now + between.copied().unwrap_or(STOPPED);
        let last_turn = latest.is_some_and(|latest| latest <= next_turn);
        let starts = self
            .shown
            .is_some_and(|shown| now.saturating_duration_since(shown) <= START);
        if self.shown.is_some() && fits || starts && (starved || last_turn) {
            return None;
        }
        Some(STOPPED - since)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COST: Duration = Duration::from_millis(35);

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// Types keys at these times and shows each 5 ms later. Returns for each
    /// whether a callback could run then.
    fn gaps(typing: &mut Typing, start: Instant, keys: &[u64]) -> Vec<bool> {
        keys.iter()
            .map(|&at| {
                typing.key(start + ms(at), "a");
                assert!(
                    typing.pause(start + ms(at), COST, None).is_some(),
                    "not shown"
                );
                typing.shown(start + ms(at + 5));
                let runs = typing.pause(start + ms(at + 5), COST, None).is_none();
                if runs {
                    typing.ran_idle();
                } else {
                    typing.deferred(start + ms(at + 5));
                }
                runs
            })
            .collect()
    }

    #[test]
    fn work_runs_between_keys_that_leave_room_for_it() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        let runs = gaps(&mut typing, start, &[0, 100, 210, 290, 400]);
        assert_eq!(runs, [false, true, true, true, true]);
        // It starts too late to be done before the next key.
        assert!(typing.pause(start + ms(445), COST, None).is_some());
        assert_eq!(typing.pause(start + ms(700), COST, None), Some(ms(700)));
        assert!(typing.pause(start + ms(1400), COST, None).is_none());
    }

    #[test]
    fn work_waits_for_the_first_keys_after_a_press_into_text() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        gaps(&mut typing, start, &[0, 100, 200]);
        typing.expected(start + ms(5000));
        typing.shown(start + ms(5005));
        assert_eq!(typing.pause(start + ms(5020), COST, None), Some(ms(980)));
        assert_eq!(typing.gap(start + ms(5020)), Some(ms(980)));
        typing.key(start + ms(5400), "a");
        typing.shown(start + ms(5405));
        // The time since the press is no gap between keys.
        assert!(typing.pause(start + ms(5405), COST, None).is_some());
        assert_eq!(gaps(&mut typing, start, &[5600, 5800]), [true, true]);
        typing.expected(start + ms(9000));
        assert!(typing.pause(start + ms(10_000), COST, None).is_none());
    }

    #[test]
    fn a_key_waits_for_its_frame_only_so_long() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        assert!(!typing.waits_for_frame(|| start));
        typing.key(start, "a");
        assert!(typing.waits_for_frame(|| start + ms(49)));
        assert!(!typing.waits_for_frame(|| start + ms(50)));
        typing.shown(start + ms(5));
        assert!(!typing.waits_for_frame(|| start + ms(6)));
    }

    #[test]
    fn quick_or_held_keys_leave_no_room_until_work_has_waited_long() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        let keys: Vec<_> = (0..130).map(|key| key * 33).collect();
        let runs = gaps(&mut typing, start, &keys);
        let ran: Vec<_> = (0..130).filter(|&key| runs[key as usize]).collect();
        assert_eq!(ran, [61, 123], "about once in two seconds");
    }

    #[test]
    fn work_that_has_to_run_before_the_next_turn_goes_right_after_a_key() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        let long = ms(200);
        gaps(&mut typing, start, &[0, 100, 200, 300]);
        let pause = |at, latest| typing.pause(start + ms(at), long, Some(start + ms(latest)));
        assert!(pause(305, 700).is_some());
        assert!(pause(305, 400).is_none());
        assert!(pause(320, 400).is_some(), "too close to the next key");
        typing.key(start + ms(400), "a");
        let latest = Some(start + ms(420));
        assert!(typing.pause(start + ms(401), long, latest).is_some());
    }

    #[test]
    fn one_quick_pair_makes_the_next_keys_expected_as_soon() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        let keys = [0, 150, 300, 340, 490, 640, 790, 940, 1090, 1240];
        let runs = gaps(&mut typing, start, &keys);
        assert_eq!(runs[1..3], [true, true]);
        assert!(runs[3..9].iter().all(|runs| !runs), "{runs:?}");
        assert!(runs[9]);
    }

    #[test]
    fn work_does_not_start_in_a_pause_between_two_words() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        gaps(&mut typing, start, &[0, 300, 600, 1250]);
        for late in [600, 700, 900] {
            assert!(typing.pause(start + ms(1250 + late), COST, None).is_some());
        }
    }

    #[test]
    fn a_key_can_come_somewhat_sooner_than_the_ones_before() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        gaps(&mut typing, start, &[0, 300, 600, 900]);
        assert!(typing.pause(start + ms(1050), COST, None).is_none());
        assert!(typing.pause(start + ms(1070), COST, None).is_some());
    }

    #[test]
    fn a_modifier_says_nothing_about_the_next_letter() {
        let (mut typing, start) = (Typing::default(), Instant::now());
        gaps(&mut typing, start, &[0, 150]);
        typing.key(start + ms(290), "Shift");
        assert_eq!(gaps(&mut typing, start, &[300]), [true]);
    }
}
