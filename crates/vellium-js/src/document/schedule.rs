// SPDX-License-Identifier: MIT
//! What the document thread does next. In this order:
//!
//! 1. Input, in the order it came. A pointer move waits for the next frame.
//! 2. The frame, with its animation callbacks, layout and paint.
//! 3. Timers and posted tasks, at most `TASK_BUDGET` at a time. A timer that
//!    was set well before the last key waits until the key is shown.
//! 4. Idle callbacks, for at most `MAX_IDLE_PERIOD_MS`, and not while the next
//!    key could come or the view scrolls. `typing` knows when that is.
//! 5. Maintenance, in pauses: fragments that no frame needed yet, work that V8
//!    posts, a garbage collection, and caching the code that input ran. V8's work also goes before the tasks
//!    of 3, but not between a key and its frame.
//!
//! Input and frames that come during 3 and 4 end them after the callback that
//! runs. Nothing can interrupt a callback.

use super::{
    DocumentTask, Duration, Instant, MAX_IDLE_PERIOD_MS, TASK_BUDGET,
    memory::{CodeCaching, IdleCollection, IdlePumps},
    typing::Typing,
};
use vellium_types::host::{Input, KeyKind, PointerKind};

/// Whether the user waits for a message, so that timers, posted tasks and idle
/// callbacks that are ready make way for it.
pub(super) fn goes_first(message: &DocumentTask) -> bool {
    matches!(message, DocumentTask::Frame(_) | DocumentTask::Shutdown) || is_input(message)
}

/// Whether a message is input that doesn't wait for the next frame.
pub(super) fn is_input(message: &DocumentTask) -> bool {
    matches!(
        message,
        DocumentTask::Input { task, .. } if !matches!(
            task.input,
            Input::Pointer {
                kind: PointerKind::Move,
                ..
            }
        )
    )
}

fn is_key_or_click(message: &DocumentTask) -> bool {
    is_input(message)
        && !matches!(message, DocumentTask::Input { task, .. } if matches!(task.input, Input::Wheel { .. }))
}

/// How long after its last step a view counts as scrolling. A wheel turned
/// slowly takes one about every 100 ms.
const SCROLLING: Duration = Duration::from_millis(150);

/// How long fragments are made ahead of time before the thread looks for input
/// and frames again. It ends with the group that is being made, of about 20
/// blocks.
pub(super) const FRAGMENTS_AT_ONCE: Duration = Duration::from_micros(500);

/// One piece of work for a pause.
pub(super) enum Maintenance {
    /// Makes some of the fragments that the last frame did not need.
    MakeFragments,
    /// Caches the code of the module at an index.
    CacheCode(usize),
    CollectGarbage,
    PumpV8,
}

/// The state behind the order. `now` is the clock of the document, which a
/// headless run can move, apart from the times for maintenance.
pub(super) struct Schedule {
    typing: Typing,
    /// When a view last scrolled.
    scrolled: Option<Instant>,
    /// When the document was last done with what had come in.
    done_at: Option<Instant>,
    pumps: IdlePumps,
    collection: IdleCollection,
    caching: CodeCaching,
    late_fragments: bool,
}

impl Schedule {
    pub fn new() -> Self {
        let real = Instant::now();
        Self {
            typing: Typing::default(),
            scrolled: None,
            done_at: None,
            pumps: IdlePumps::after(real),
            collection: IdleCollection::after(real),
            caching: CodeCaching::new(),
            late_fragments: false,
        }
    }

    /// A message was taken from the queue. Returns whether the user did
    /// something with it.
    pub fn received(&mut self, message: &DocumentTask) -> bool {
        if is_key_or_click(message) {
            self.caching.input(Instant::now());
        }
        matches!(message, DocumentTask::Input { .. })
    }

    pub fn dispatching(&mut self, input: &Input, now: Instant) {
        match input {
            Input::Key { kind, key, .. } if *kind == KeyKind::Down => self.typing.key(now, key),
            Input::Ime { .. } => self.typing.key(now, ""),
            _ => {}
        }
    }

    /// A press put the caret into text, or left it there.
    pub fn pressed_into_text(&mut self, now: Instant) {
        self.typing.expected(now);
    }

    pub fn frame_shown(&mut self, now: Instant) {
        self.typing.shown(now);
    }

    /// The document is done with all that had come in, or with one input. The
    /// next may have come during it.
    pub fn caught_up(&mut self, now: Instant) {
        self.done_at = Some(now);
    }

    /// An input that came during a task was held up by it.
    pub fn ran_task(&mut self) {
        self.done_at = None;
    }

    /// The timers due by this time go before an input that came at `came`. If
    /// nothing held it up, only those that were due when it came count. The
    /// clock of a headless run goes ahead of the `real` time when the host asks
    /// for a frame, which can be while the input before it waits. That holds
    /// nothing up.
    pub fn timers_before_input(&self, came: Instant, now: Instant, real: Instant) -> Instant {
        if self.done_at.is_some_and(|done| done <= came) {
            now.min(came)
        } else {
            now.min(came.max(real))
        }
    }

    pub fn scrolled(&mut self, now: Instant) {
        self.scrolled = Some(now);
    }

    /// The time until a view that scrolls counts as still, if it goes no further.
    fn scrolling(&self, now: Instant) -> Option<Duration> {
        let since = now.saturating_duration_since(self.scrolled?);
        SCROLLING.checked_sub(since).filter(|left| !left.is_zero())
    }

    pub fn is_busy(&self, now: Instant) -> bool {
        self.typing.gap(now).is_some() || self.scrolling(now).is_some()
    }

    /// How long idle callbacks wait at `now` because someone types or scrolls.
    /// One of them can take `cost`, and one has to run by `latest`.
    pub fn idle_pause(
        &self,
        now: Instant,
        cost: Duration,
        latest: Option<Instant>,
    ) -> Option<Duration> {
        let scrolling = self
            .scrolling(now)
            .filter(|_| !self.typing.starved(now) && latest.is_none_or(|latest| latest > now));
        self.typing.pause(now, cost, latest).max(scrolling)
    }

    /// Whether the work V8 posts has to wait for the frame of a key. It then
    /// comes soon after.
    pub fn defers_v8(&mut self, now: impl FnOnce() -> Instant) -> bool {
        let waits = self.typing.waits_for_frame(now);
        if waits {
            self.pumped_v8(true);
        }
        waits
    }

    /// Until when timers from before the last key wait for its frame.
    pub fn holds_timers(&self) -> Option<Instant> {
        self.typing.frame_expected()
    }

    pub fn idle_deferred(&mut self, now: Instant) {
        self.typing.deferred(now);
    }

    pub fn ran_idle(&mut self) {
        self.typing.ran_idle();
    }

    /// How long an idle period can be, if the next task is due in `next`.
    pub fn idle_period(&self, now: Instant, wants_frame: bool, next: Option<Duration>) -> Duration {
        let longest = if wants_frame {
            TASK_BUDGET
        } else {
            Duration::from_secs_f64(MAX_IDLE_PERIOD_MS / 1000.0)
        };
        // One that has to run now gets its turn also if no time is left.
        let key = self.typing.gap(now);
        let key = key.map(|left| left.max(Duration::from_millis(1)));
        [key, next]
            .into_iter()
            .flatten()
            .fold(longest, Duration::min)
    }

    /// Whether there are fragments left to make.
    pub fn left_fragments(&mut self, late: bool) {
        self.late_fragments = late;
    }

    /// How long fragments that are left wait for a key that can come. A view that
    /// scrolls needs some of them for its next frame, so they are also made
    /// between those.
    fn fragments_wait(&self, now: Instant, wants_frame: bool) -> Option<Duration> {
        let pause = self.typing.pause(now, FRAGMENTS_AT_ONCE, None);
        (self.late_fragments && !wants_frame).then(|| pause.unwrap_or_default())
    }

    /// The time from `now` until there is maintenance to do. Only the work V8
    /// posts goes on while a frame is wanted. The frame may never come in a
    /// hidden window.
    pub fn maintenance_wait(&self, now: Instant, wants_frame: bool) -> Option<Duration> {
        let real = Instant::now();
        let paused = [self.collection.wait(real), self.caching.wait(real)];
        self.pumps
            .wait(real)
            .into_iter()
            .chain(paused.into_iter().flatten().filter(|_| !wants_frame))
            .chain(self.fragments_wait(now, wants_frame))
            .min()
    }

    /// Takes the maintenance that is due.
    pub fn maintenance(&mut self, now: Instant, wants_frame: bool) -> Vec<Maintenance> {
        let real = Instant::now();
        let fragments = self.fragments_wait(now, wants_frame) == Some(Duration::ZERO);
        let caching = self.caching.due(real).filter(|_| !wants_frame);
        let collect = !wants_frame && self.collection.take_due(real);
        caching
            .map(Maintenance::CacheCode)
            .into_iter()
            .chain(fragments.then_some(Maintenance::MakeFragments))
            .chain(collect.then_some(Maintenance::CollectGarbage))
            .chain(self.pumps.take_due(real).then_some(Maintenance::PumpV8))
            .collect()
    }

    /// Whether the module had new code, or nothing if there was no such module.
    pub fn cached_code(&mut self, grew: Option<bool>) {
        self.caching.looked(grew);
    }

    /// V8 can have posted work, as after each turn.
    pub fn v8_was_busy(&mut self) {
        self.pumps.busy_turn(Instant::now());
    }

    /// The maintenance ran what V8 had posted, if there was anything.
    pub fn pumped_v8(&mut self, ran_task: bool) {
        self.pumps.pumped(ran_task, Instant::now());
    }

    /// A turn is over. `active` says that the user or a frame gave it work.
    pub fn end_turn(&mut self, active: bool) {
        if active {
            self.v8_was_busy();
            self.collection = IdleCollection::after(Instant::now());
        } else {
            self.pumps.quiet_turn(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn an_idle_period_ends_at_the_first_thing_to_come() {
        let (mut schedule, start) = (Schedule::new(), Instant::now());
        assert_eq!(schedule.idle_period(start, false, None), ms(50));
        assert_eq!(schedule.idle_period(start, true, None), TASK_BUDGET);
        assert_eq!(schedule.idle_period(start, false, Some(ms(7))), ms(7));
        for key in [0, 150, 300] {
            schedule.typing.key(start + ms(key), "a");
        }
        // The next can come after two thirds of the shortest gap.
        assert_eq!(schedule.idle_period(start + ms(370), false, None), ms(30));
        // The key that was expected did not come.
        assert_eq!(schedule.idle_period(start + ms(420), false, None), ms(1));
    }

    #[test]
    fn timers_due_when_an_input_came_go_before_it() {
        let (mut schedule, start) = (Schedule::new(), Instant::now());
        let at = |time| start + ms(time);
        schedule.caught_up(at(10));
        let due = |schedule: &Schedule, came, now, real| {
            schedule.timers_before_input(at(came), at(now), at(real))
        };
        assert_eq!(due(&schedule, 20, 30, 30), at(20));
        // It came while the document was at work.
        assert_eq!(due(&schedule, 5, 30, 30), at(30));
        // The clock went ahead for a frame that was asked for after it.
        assert_eq!(due(&schedule, 5, 30, 7), at(7));
        // It had been ahead before.
        assert_eq!(due(&schedule, 9, 30, 7), at(9));
        schedule.ran_task();
        assert_eq!(due(&schedule, 20, 30, 30), at(30));
    }

    #[test]
    fn a_wanted_frame_holds_back_the_collection() {
        let (mut schedule, now) = (Schedule::new(), Instant::now());
        schedule.collection = IdleCollection::after(Instant::now() - Duration::from_secs(20));
        assert!(schedule.maintenance_wait(now, true) > Some(Duration::ZERO));
        assert_eq!(schedule.maintenance_wait(now, false), Some(Duration::ZERO));
        assert!(schedule.maintenance(now, true).is_empty());
        let due = schedule.maintenance(now, false);
        assert!(matches!(due[..], [Maintenance::CollectGarbage]));
        assert!(schedule.maintenance(now, false).is_empty());
    }

    #[test]
    fn fragments_are_made_when_no_frame_waits_and_no_key_can_come() {
        let (mut schedule, start) = (Schedule::new(), Instant::now());
        let makes = |schedule: &mut Schedule, time, wants_frame| {
            let due = schedule.maintenance(start + ms(time), wants_frame);
            due.iter()
                .any(|work| matches!(work, Maintenance::MakeFragments))
        };
        assert!(!makes(&mut schedule, 0, false));
        schedule.left_fragments(true);
        assert_eq!(schedule.maintenance_wait(start, false), Some(ms(0)));
        assert!(makes(&mut schedule, 0, false) && !makes(&mut schedule, 0, true));
        schedule.scrolled(start);
        assert!(makes(&mut schedule, 10, false));
        for key in [0, 150, 300] {
            schedule.typing.key(start + ms(key), "a");
        }
        // The key has yet to be shown.
        assert!(!makes(&mut schedule, 310, false));
        schedule.frame_shown(start + ms(315));
        assert!(makes(&mut schedule, 320, false));
        // The next one can come any moment.
        assert!(!makes(&mut schedule, 420, false));
        assert!(schedule.fragments_wait(start + ms(420), false) > Some(ms(0)));
    }
}
