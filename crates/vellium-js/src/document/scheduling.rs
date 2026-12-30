// SPDX-License-Identifier: MIT

use super::{
    ChildDocumentId, DocumentEngine, DocumentError, DocumentRunner, DocumentTask, Duration,
    FramePainter, FrameTick, InitialViewport, Instant, Local, MAX_TASKS, Ordering, PinScope, Realm,
    RealmInit, ScriptSources, Sender, TASK_BUDGET, call, js_error, millis, native, network,
    report_message, wasm, worker,
};
use crate::task_loop::{LONG_TASK, report_failures};
use std::sync::Arc;

/// The window's own document, and its frames after it.
fn realm_at<'a>(main: &'a mut Realm, children: &'a mut [Realm], index: usize) -> &'a mut Realm {
    if index == 0 {
        main
    } else {
        &mut children[index - 1]
    }
}

impl<'engine> DocumentRunner<'engine> {
    /// Start a packed child on the window thread. Its clock and redraw requests
    /// belong to this window, and its engine has replayed its own packed bytes.
    pub fn add_child_document(
        &mut self,
        url: String,
        packed: &[u8],
        mut sources: ScriptSources,
        engine: Box<dyn DocumentEngine + 'engine>,
        painter: Box<dyn FramePainter + 'engine>,
        initial: InitialViewport,
    ) -> Result<ChildDocumentId, DocumentError> {
        self.shutdown.check()?;
        sources.origins = self.origins.clone();
        sources.blobs = self.blobs.clone();
        sources.session = self.session.clone();
        sources.native = None;
        sources.host_requests = None;
        sources.updater = false;
        sources.shutdown = self.shutdown.clone();
        let mut child = self.isolate.bootstrap_child(RealmInit {
            options: super::DocumentOptions {
                url,
                initial_tick: initial.tick,
                time_origin: self.realm.origin,
                frame_demand: self.realm.demand.clone(),
                test_control: self.realm.test_control,
            },
            packed,
            sources,
            engine,
            painter,
            clock: self.realm.clock.clone(),
            initial_media: initial.media,
        })?;
        let id = ChildDocumentId(child.key);
        let startup = self.isolate.enter(&mut child, |scope, realm| {
            if let Some(sender) = &self.wake_sender {
                realm.set_wakers(scope, sender, Some(id));
            }
            realm.advance_startup(scope)?;
            realm.request_frame_if_needed(scope);
            Ok(())
        });
        if let Err(error) = startup.and_then(|()| self.shutdown.check()) {
            self.isolate.retire(child);
            return Err(error);
        }
        self.children.push(child);
        Ok(id)
    }

    /// Resolve a live scheduling generation to the document used for input and paint.
    /// Resolve on the owning window's document thread when delivering queued host work.
    pub fn child_document_id(&self, child: ChildDocumentId) -> Option<vellium_types::DocumentId> {
        self.children
            .iter()
            .find(|realm| realm.key == child.0)
            .map(|realm| realm.document_id)
    }

    /// Cancel the child's tasks and discard its engine and backend inboxes.
    pub fn remove_child_document(&mut self, id: ChildDocumentId) -> bool {
        let Some(index) = self.children.iter().position(|realm| realm.key == id.0) else {
            return false;
        };
        let child = self.children.remove(index);
        self.pointer_documents
            .retain(|_, doc| *doc != child.document_id);
        if self.drop_document == Some(child.document_id) {
            self.drop_document = None;
        }
        self.isolate.retire(child);
        true
    }

    fn pump_v8(&mut self, deadline: Instant) -> bool {
        self.with_realm(|scope, realm| {
            let platform = v8::V8::get_current_platform();
            let mut ran_task = false;
            for _ in 0..MAX_TASKS {
                if !v8::Platform::pump_message_loop(&platform, scope, false) {
                    break;
                }
                ran_task = true;
                crate::rejections::checkpoint(scope);
                if (realm.clock)() >= deadline {
                    break;
                }
            }
            ran_task
        })
    }

    /// Whether idle callbacks wait for an idle period.
    pub(super) fn wants_idle(&mut self) -> bool {
        std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .any(|realm| {
                self.isolate
                    .enter(realm, |scope, realm| realm.tasks.idle_wakeup(scope))
                    .is_some()
            })
    }

    /// Whether V8 had posted a task that could run.
    pub(super) fn pump_idle_v8(&mut self) -> Result<bool, DocumentError> {
        self.shutdown.check()?;
        let ran_task = self.pump_v8((self.realm.clock)() + TASK_BUDGET);
        if ran_task {
            // A finalizer or microtask may have journalled a DOM mutation.
            // Only request a frame for an actual change.
            for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
                self.isolate.enter(realm, |scope, realm| {
                    realm.request_frame_if_needed(scope);
                });
            }
        }
        self.shutdown.check()?;
        Ok(ran_task)
    }

    pub(super) fn run_tasks(
        &mut self,
        deadline: Instant,
        waiting: &mut dyn FnMut() -> bool,
    ) -> Result<(), DocumentError> {
        self.shutdown.check()?;
        let shutdown = self.shutdown.clone();
        let waiting = &mut || shutdown.is_closed() || waiting();
        if !self.schedule.defers_v8(|| (self.realm.clock)()) {
            self.pump_v8(deadline);
        }
        let count = 1 + self.children.len();
        let limit = (MAX_TASKS / count).max(1);
        let first = self.next_turn % count;
        for offset in 0..count.min(MAX_TASKS) {
            let index = (first + offset) % count;
            self.isolate.enter(
                realm_at(&mut self.realm, &mut self.children, index),
                |scope, realm| realm.receive(scope, deadline, limit),
            )?;
            self.shutdown.check()?;
            self.next_turn = (index + 1) % count;
            if count > 1 && (self.realm.clock)() >= deadline {
                break;
            }
        }
        self.run_posted(deadline, waiting)?;
        for index in 0..count {
            self.isolate.enter(
                realm_at(&mut self.realm, &mut self.children, index),
                |scope, realm| realm.after_tasks(scope),
            )?;
            self.shutdown.check()?;
        }
        Ok(())
    }

    /// Has timers let the frame of the last key go first, if there is to be one.
    pub(super) fn hold_timers(&self, frame: bool) {
        let until = self.schedule.holds_timers().filter(|_| frame);
        let hold = until
            .map(|until| ((self.realm.clock)(), until))
            .filter(|(now, until)| now < until)
            .map(|(now, until)| {
                let origin = self.realm.origin;
                (millis(now, origin), millis(until, origin))
            });
        self.realm.tasks.order.borrow_mut().hold_timers(hold);
    }

    /// Runs the posted tasks and timers of all documents in one order.
    fn run_posted(
        &mut self,
        deadline: Instant,
        waiting: &mut dyn FnMut() -> bool,
    ) -> Result<(), DocumentError> {
        // Documents that were removed, whose tasks never run.
        let mut removed = Vec::new();
        let clock = self.realm.clock.clone();
        let mut start = clock();
        for _ in 0..MAX_TASKS {
            if start >= deadline {
                break;
            }
            let now = millis(start, self.realm.origin);
            let mut order = self.realm.tasks.order.borrow_mut();
            let Some(turn) = order.turn(now, |id| !removed.contains(&id)) else {
                break;
            };
            drop(order);
            let ran = std::iter::once(&mut self.realm)
                .chain(&mut self.children)
                .find(|realm| realm.tasks.id == turn)
                .is_some_and(|realm| {
                    self.isolate.enter(realm, |scope, realm| {
                        let mut invoke = report_failures();
                        let ran =
                            realm.is_active(scope) && realm.tasks.run_one(scope, now, &mut invoke);
                        // One look at the clock ends this task and starts the next.
                        let task = std::mem::replace(&mut start, clock());
                        if ran && start - task >= LONG_TASK {
                            realm.tasks.report_if_long(scope, now, "self");
                        }
                        ran
                    })
                });
            self.shutdown.check()?;
            if ran {
                self.schedule.ran_task();
            } else {
                removed.push(turn);
            }
            if waiting() {
                break;
            }
        }
        Ok(())
    }

    /// Tells of an input or a frame that began at `start`, if it took long.
    /// Beside frames, it may be the work of any of the documents.
    pub(super) fn report_if_long(&mut self, start: Instant) {
        let source = if self.children.is_empty() {
            "self"
        } else {
            "unknown"
        };
        let start = millis(start, self.realm.origin);
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            self.isolate.enter(realm, |scope, realm| {
                if realm.is_active(scope) {
                    realm.tasks.report_if_long(scope, start, source);
                }
            });
        }
    }

    /// How long idle callbacks wait at `now` because someone types or scrolls.
    pub(super) fn idle_pause(&mut self, now: Instant) -> Option<Duration> {
        if !self.schedule.is_busy(now) {
            return None;
        }
        let latest = std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .filter_map(|realm| {
                self.isolate
                    .enter(realm, |scope, realm| realm.tasks.idle_timeout(scope))
            })
            .min_by(f64::total_cmp)
            .and_then(|latest| Duration::try_from_secs_f64(latest / 1000.0).ok())
            .map(|latest| self.realm.origin + latest);
        self.schedule.idle_pause(now, self.idle_cost(), latest)
    }

    /// How long an idle callback of this window can take.
    fn idle_cost(&self) -> Duration {
        std::iter::once(&self.realm)
            .chain(&self.children)
            .map(|realm| realm.tasks.idle_cost())
            .max()
            .unwrap_or_default()
    }

    /// Input runs before the tasks that wait, but timers that are due by then
    /// still go before what the input posts.
    pub(super) fn before_input(&self, came: Instant) {
        let due = self
            .schedule
            .timers_before_input(came, (self.realm.clock)(), Instant::now());
        let now = millis(due, self.realm.origin);
        self.realm.tasks.order.borrow_mut().see_due_timers(now);
    }

    /// When a realm next has something to run. Idle callbacks count from
    /// `idle` on, or not at all.
    pub(super) fn realms_wakeup(&mut self, idle: Option<Duration>) -> Option<Duration> {
        self.sync_frame_tree();
        std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .filter_map(|realm| {
                self.isolate
                    .enter(realm, |scope, realm| realm.wakeup(scope, idle))
            })
            .min()
    }

    pub(super) fn run_idle(
        &mut self,
        waiting: &mut dyn FnMut() -> bool,
    ) -> Result<(), DocumentError> {
        self.sync_frame_tree();
        // What the tasks changed needs its frame, whether or not idle callbacks
        // have to wait.
        let mut wants_frame = false;
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            self.isolate.enter(realm, |scope, realm| {
                if !realm.is_active(scope) {
                    return Ok(());
                }
                realm.dispatch_media(scope)?;
                wants_frame |= realm.request_frame_if_needed(scope);
                Ok(())
            })?;
        }
        let now = (self.realm.clock)();
        if self.idle_pause(now).is_some() {
            if self.wants_idle() {
                self.schedule.idle_deferred(now);
            }
            return Ok(());
        }
        let next = self.realms_wakeup(None);
        let deadline = (self.realm.clock)() + self.schedule.idle_period(now, wants_frame, next);
        let schedule = &self.schedule;
        let clock = self.realm.clock.clone();
        let mut started = false;
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            let remaining = deadline.saturating_duration_since((realm.clock)());
            if remaining.is_zero() {
                break;
            }
            self.isolate.enter(realm, |scope, realm| {
                if !realm.is_active(scope) {
                    return;
                }
                // The first one was found to fit. The next can start too late.
                let waiting = &mut |ran| {
                    started |= ran;
                    waiting()
                        || started
                            && schedule
                                .idle_pause(clock(), realm.tasks.idle_cost(), None)
                                .is_some()
                };
                if let Err(error) =
                    realm
                        .tasks
                        .run_idle_until(scope, remaining.as_secs_f64() * 1000.0, waiting)
                {
                    report_message(scope, &error.to_string());
                }
                realm.request_frame_if_needed(scope);
            });
        }
        self.schedule.ran_idle();
        self.shutdown.check()
    }

    pub(super) fn animation_callbacks(&mut self, tick: FrameTick) -> Result<(), DocumentError> {
        self.sync_frame_tree();
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            self.isolate
                .enter(realm, |scope, realm| realm.animation_callbacks(scope, tick))?;
            self.shutdown.check()?;
        }
        Ok(())
    }
}

impl Realm {
    pub(super) fn set_wakers(
        &self,
        scope: &mut PinScope<'_, '_>,
        sender: &Sender<DocumentTask>,
        child: Option<ChildDocumentId>,
    ) {
        let queued = Arc::clone(&self.network_queued);
        let broadcasts = sender.clone();
        crate::broadcast::set_waker(scope, move || {
            let _ =
                broadcasts.send(child.map_or(DocumentTask::NetworkReady, DocumentTask::ChildReady));
        });
        let network_sender = sender.clone();
        network::set_waker(scope, move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let _ = network_sender
                    .send(child.map_or(DocumentTask::NetworkReady, DocumentTask::ChildReady));
            }
        });
        let queued = Arc::clone(&self.native_queued);
        let native_sender = sender.clone();
        native::set_waker(scope, move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let _ = native_sender
                    .send(child.map_or(DocumentTask::NativeReady, DocumentTask::ChildReady));
            }
        });
        let queued = Arc::clone(&self.worker_queued);
        let sender = sender.clone();
        worker::set_waker(scope, move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let _ =
                    sender.send(child.map_or(DocumentTask::WorkerReady, DocumentTask::ChildReady));
            }
        });
    }

    fn wakeup(&self, scope: &mut PinScope<'_, '_>, idle: Option<Duration>) -> Option<Duration> {
        if crate::broadcast::pending(scope) || self.tasks.has_posted_tasks(scope) {
            return Some(Duration::ZERO);
        }
        let now = millis((self.clock)(), self.origin);
        let until =
            |deadline: f64| Duration::try_from_secs_f64((deadline - now).max(0.0) / 1000.0).ok();
        let timer = self.tasks.next_timer_deadline(scope).and_then(until);
        let idle = idle.and_then(|earliest| {
            let wakeup = self.tasks.idle_wakeup(scope).and_then(until)?;
            Some(wakeup.max(earliest))
        });
        timer
            .into_iter()
            .chain(idle)
            .chain(network::wakeup(scope))
            .chain(native::wakeup(scope))
            .chain(worker::wakeup(scope))
            .chain(wasm::wakeup(scope))
            .min()
    }

    fn animation_callbacks(
        &mut self,
        scope: &mut PinScope<'_, '_>,
        tick: FrameTick,
    ) -> Result<(), DocumentError> {
        if !self.is_active(scope) {
            return Ok(());
        }
        if std::mem::take(&mut self.viewport_changed) {
            let global = scope.get_current_context().global(scope);
            let resize = Local::new(scope, &self.resize);
            call(scope, resize, &[global.into()]).map_err(js_error)?;
            self.tasks.checkpoint_after_startup(scope);
        }
        self.deliver_scroll_offsets(scope)?;
        let scroll = Local::new(scope, &self.dispatch_scroll);
        call(scope, scroll, &[]).map_err(js_error)?;
        self.tasks.checkpoint_after_startup(scope);
        self.dispatch_media(scope)?;
        let time = millis(tick.vsync, self.origin);
        if let Err(error) = self.tasks.run_animation(scope, time) {
            report_message(scope, &error.to_string());
        }
        self.advance_startup(scope)?;

        Ok(())
    }
}
