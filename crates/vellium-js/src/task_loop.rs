// SPDX-License-Identifier: MIT

//! Document-thread task turns for V8. The clock and frame deadlines are host inputs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt;
use std::rc::Rc;

use v8::{Function, Global, Local, Object, PinScope, Value};

use crate::context_slots::ContextSlots;

#[derive(Debug)]
pub enum TaskError {
    Setup(&'static str),
    JavaScript(String),
}

impl fmt::Display for TaskError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(message) => formatter.write_str(message),
            Self::JavaScript(message) => write!(formatter, "JavaScript task failed: {message}"),
        }
    }
}

impl std::error::Error for TaskError {}

#[derive(Debug)]
struct Posted {
    place: u64,
    callback: Global<Function>,
    after_microtasks: Option<Global<Function>>,
}

/// The ranks that `scheduler` gives its tasks, from 0. Other tasks and timers
/// have the one of `user-visible`. What is odd comes after its continuations.
const RANKS: u8 = 6;
const USUAL_RANK: u8 = 3;

/// The turn of a task of `scheduler`: its rank, its place, the deadline of one
/// that had a delay, and its own number.
#[derive(Clone, Copy, Debug)]
struct Turn {
    rank: u8,
    place: u64,
    due: f64,
    id: u64,
}

impl Ord for Turn {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.rank, self.place)
            .cmp(&(other.rank, other.place))
            .then(self.due.total_cmp(&other.due))
            .then(self.id.cmp(&other.id))
    }
}
impl PartialOrd for Turn {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Turn {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Turn {}

struct Queue {
    clock: Box<dyn Fn() -> f64>,
    id: u64,
    order: SharedOrder,
    posted: VecDeque<Posted>,
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.order
            .borrow_mut()
            .lines
            .retain(|line| line.id != self.id);
    }
}

/// Someone who types faster than the frames come holds timers up this long.
const LONGEST_HOLD_MS: f64 = 200.0;

/// What one document waits to run.
#[derive(Debug)]
struct Line {
    id: u64,
    /// The deadline of the next timer.
    timer: Option<f64>,
    /// Whether the timer can wait for the frame of a key.
    patient: bool,
    /// The place of the first posted task.
    posted: Option<u64>,
    /// The tasks of `scheduler` that can run.
    scheduled: BTreeMap<Turn, Global<Function>>,
    /// Those that wait for their deadline. They have no place yet.
    delayed: Vec<(Turn, Global<Function>)>,
}

impl Line {
    fn first_delayed(&self) -> f64 {
        let deadlines = self.delayed.iter().map(|(turn, _)| turn.due);
        deadlines.fold(f64::INFINITY, f64::min)
    }
}

/// The order of the tasks and timers of all documents in an isolate. An
/// editor in a frame may have its timers in the page around it.
#[derive(Debug, Default)]
pub(crate) struct TaskOrder {
    next: u64,
    /// The first place after the last posted task.
    after_posted: u64,
    /// When there was a look for due timers, and the place among the posted
    /// tasks of those it found.
    seen: VecDeque<(f64, u64)>,
    lines: Vec<Line>,
    /// Patient timers wait until then.
    held_until: f64,
    /// Since when they wait, with no frame in between.
    held_since: Option<f64>,
}

pub(crate) type SharedOrder = Rc<RefCell<TaskOrder>>;

enum Task {
    Timer,
    Posted(Posted),
    Scheduled(Global<Function>),
}

impl TaskOrder {
    fn place(&mut self) -> u64 {
        let place = self.next;
        self.next += 1;
        place
    }

    /// Gives the timers that are due their place, as Chromium does before each
    /// task. A timer that came due during a long task goes after what that
    /// task posted and before what the next one posts. An editor that checks
    /// the selection in a timer then gets the selectionchange first.
    pub(crate) fn see_due_timers(&mut self, now: f64) {
        let timers = self.lines.iter().filter_map(|line| self.timer(line));
        let first = timers.fold(f64::INFINITY, f64::min);
        self.seen.retain(|(time, _)| first <= *time);
        let delayed = self.lines.iter().any(|line| line.first_delayed() <= now);
        if now < first && !delayed {
            return;
        }
        let place = match self.seen.back_mut() {
            Some((time, place)) if *place >= self.after_posted => {
                *time = now;
                *place
            }
            _ => {
                let place = self.place();
                self.seen.push_back((now, place));
                place
            }
        };
        if !delayed {
            return;
        }
        for line in &mut self.lines {
            for (turn, callback) in line.delayed.extract_if(.., |(turn, _)| turn.due <= now) {
                line.scheduled.insert(Turn { place, ..turn }, callback);
            }
        }
    }

    /// Has the patient timers wait for the frame of a key, from now until a time.
    pub(crate) fn hold_timers(&mut self, hold: Option<(f64, f64)>) {
        self.held_since = hold.map(|(now, _)| self.held_since.unwrap_or(now));
        self.held_until = self
            .held_since
            .zip(hold)
            .map_or(0.0, |(since, (_, until))| {
                until.min(since + LONGEST_HOLD_MS)
            });
    }

    /// When the next timer of a document can run.
    fn timer(&self, line: &Line) -> Option<f64> {
        let held = if line.patient { self.held_until } else { 0.0 };
        line.timer.map(|deadline| deadline.max(held))
    }

    /// The turn of what a document runs first.
    fn first(&self, line: &Line) -> Option<Turn> {
        let usual = self.first_usual(line).map(|(place, due)| Turn {
            rank: USUAL_RANK,
            place,
            due,
            id: 0,
        });
        match line.scheduled.keys().next() {
            Some(scheduled) => usual.into_iter().chain([*scheduled]).min(),
            None => usual,
        }
    }

    /// The place of the first posted task or timer, and the deadline if it is a timer.
    fn first_usual(&self, line: &Line) -> Option<(u64, f64)> {
        let timer = self.timer(line).and_then(|deadline| {
            let (_, place) = self.seen.iter().find(|(time, _)| deadline <= *time)?;
            Some((*place, deadline))
        });
        match (timer, line.posted) {
            (Some(timer), Some(posted)) if posted < timer.0 => Some((posted, f64::NEG_INFINITY)),
            (None, Some(posted)) => Some((posted, f64::NEG_INFINITY)),
            (timer, _) => timer,
        }
    }

    /// The document whose turn it is, among those that `may_run` allows.
    pub(crate) fn turn(&mut self, now: f64, may_run: impl Fn(u64) -> bool) -> Option<u64> {
        self.see_due_timers(now);
        self.lines
            .iter()
            .filter(|line| may_run(line.id))
            .filter_map(|line| Some((self.first(line)?, line.id)))
            .min()
            .map(|(_, id)| id)
    }

    fn line(&mut self, id: u64) -> &mut Line {
        self.lines.iter_mut().find(|line| line.id == id).unwrap()
    }
}

impl Queue {
    fn next(&mut self, now: f64) -> Option<Task> {
        let mut order = self.order.borrow_mut();
        order.see_due_timers(now);
        let line = order.lines.iter().find(|line| line.id == self.id).unwrap();
        let turn = order.first(line)?;
        let line = order.line(self.id);
        // Posted tasks and timers have no number.
        if turn.id != 0 {
            return line.scheduled.remove(&turn).map(Task::Scheduled);
        }
        if turn.due.is_finite() {
            line.timer = None;
            return Some(Task::Timer);
        }
        let task = self.posted.pop_front();
        line.posted = self.posted.front().map(|posted| posted.place);
        task.map(Task::Posted)
    }

    fn post(&mut self, callback: Global<Function>, after_microtasks: Option<Global<Function>>) {
        let mut order = self.order.borrow_mut();
        let place = order.place();
        order.after_posted = order.next;
        order.line(self.id).posted.get_or_insert(place);
        self.posted.push_back(Posted {
            place,
            callback,
            after_microtasks,
        });
    }

    /// Adds a task of `scheduler` and returns its number.
    fn schedule(&mut self, callback: Global<Function>, rank: u8, delay: f64) -> u64 {
        let mut order = self.order.borrow_mut();
        let place = order.place();
        let id = place + 1;
        if delay > 0.0 {
            let due = (self.clock)() + delay;
            let turn = Turn {
                rank,
                place,
                due,
                id,
            };
            order.line(self.id).delayed.push((turn, callback));
        } else {
            order.after_posted = order.next;
            let due = f64::NEG_INFINITY;
            let turn = Turn {
                rank,
                place,
                due,
                id,
            };
            order.line(self.id).scheduled.insert(turn, callback);
        }
        id
    }

    /// Changes the rank of tasks that wait. They keep their place.
    fn move_scheduled(&mut self, ids: &HashSet<u64>, rank: u8) {
        let mut order = self.order.borrow_mut();
        let line = order.line(self.id);
        for (turn, _) in &mut line.delayed {
            if ids.contains(&turn.id) {
                turn.rank = rank;
            }
        }
        let moved: Vec<_> = line
            .scheduled
            .extract_if(.., |turn, _| ids.contains(&turn.id))
            .collect();
        for (turn, callback) in moved {
            line.scheduled.insert(Turn { rank, ..turn }, callback);
        }
    }

    fn timer(&self) -> Option<f64> {
        let order = self.order.borrow();
        let line = order.lines.iter().find(|line| line.id == self.id)?;
        let delayed = Some(line.first_delayed()).filter(|due| due.is_finite());
        order
            .timer(line)
            .into_iter()
            .chain(delayed)
            .reduce(f64::min)
    }

    /// Whether there is a task that needs no deadline to run.
    fn is_ready(&self) -> bool {
        !self.posted.is_empty()
            || self
                .order
                .borrow()
                .lines
                .iter()
                .any(|line| line.id == self.id && !line.scheduled.is_empty())
    }
}

/// Returns the private host object used by vellium-dom's timing module. Its
/// clock uses monotonic milliseconds from the realm origin.
pub fn install_task_host<'s>(
    scope: &mut PinScope<'s, '_>,
    clock: impl Fn() -> f64 + 'static,
) -> Result<Local<'s, Object>, TaskError> {
    if scope.context_slot::<Queue>().is_some() {
        return Err(TaskError::Setup("timing host already installed"));
    }
    scope.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
    let host = Object::new(scope);
    let bindings = [
        ("now", Function::new(scope, now)),
        ("armTimer", Function::new(scope, arm_timer)),
        ("queueMicrotask", Function::new(scope, queue_microtask)),
        ("postTask", Function::new(scope, post_task)),
        ("scheduleTask", Function::new(scope, schedule_task)),
        ("moveTasks", Function::new(scope, move_tasks)),
        ("cancelTasks", Function::new(scope, cancel_tasks)),
        ("taskState", Function::new(scope, task_state)),
        (
            "cloneMessage",
            Function::new(scope, crate::clone_value::clone_message),
        ),
    ];
    for (name, callback) in bindings {
        let key = v8::String::new(scope, name).ok_or(TaskError::Setup("timing binding name"))?;
        let callback = callback.ok_or(TaskError::Setup("timing binding callback"))?;
        if host.set(scope, key.into(), callback.into()) != Some(true) {
            return Err(TaskError::Setup("could not install timing binding"));
        }
    }
    let order = match scope.get_slot::<SharedOrder>() {
        Some(order) => Rc::clone(order),
        None => {
            let order = SharedOrder::default();
            scope.set_slot(Rc::clone(&order));
            order
        }
    };
    let id = order.borrow_mut().place();
    order.borrow_mut().lines.push(Line {
        id,
        timer: None,
        patient: false,
        posted: None,
        scheduled: BTreeMap::new(),
        delayed: Vec::new(),
    });
    scope.set_context_slot(Queue {
        clock: Box::new(clock),
        id,
        order,
        posted: VecDeque::new(),
    });
    Ok(host)
}

fn now(
    scope: &mut PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let value = (scope.context_slot::<Queue>().unwrap().clock)();
    result.set_double(value);
}

fn arm_timer(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let value = args.get(0);
    let deadline = if value.is_null() {
        None
    } else if let Ok(deadline) = Local::<v8::Number>::try_from(value)
        && deadline.value().is_finite()
        && deadline.value() >= 0.0
    {
        Some(deadline.value())
    } else {
        throw_type_error(
            scope,
            "Timer deadline must be a finite nonnegative number or null",
        );
        return;
    };
    let patient = args.get(1).is_true();
    let queue = scope.context_slot::<Queue>().unwrap();
    let mut order = queue.order.borrow_mut();
    let line = order.line(queue.id);
    line.timer = deadline;
    line.patient = patient;
}

fn queue_microtask(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    if let Ok(callback) = Local::<Function>::try_from(args.get(0)) {
        scope.enqueue_microtask(callback);
    } else {
        throw_type_error(scope, "queueMicrotask requires a function");
    }
}

fn post_task(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let Ok(callback) = Local::<Function>::try_from(args.get(0)) else {
        throw_type_error(scope, "postTask requires a function");
        return;
    };
    let callback = Global::new(scope, callback);
    let after_microtasks = Local::<Function>::try_from(args.get(1))
        .ok()
        .map(|function| Global::new(scope, function));
    enqueue_posted(scope, callback, after_microtasks);
}

/// The numbers that `schedule_task` gave.
fn task_numbers(scope: &mut PinScope<'_, '_>, list: Local<'_, Value>) -> Option<HashSet<u64>> {
    let list = Local::<v8::Array>::try_from(list).ok()?;
    (0..list.length())
        .map(|index| {
            let number = list.get_index(scope, index)?.number_value(scope)?;
            Some(number as u64)
        })
        .collect()
}

fn schedule_task(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let rank = args.get(1).uint32_value(scope).unwrap_or(RANKS.into());
    let delay = args.get(2).number_value(scope).unwrap_or(0.0);
    let (Ok(callback), true) = (
        Local::<Function>::try_from(args.get(0)),
        rank < RANKS.into(),
    ) else {
        throw_type_error(scope, "scheduleTask requires a function and a rank");
        return;
    };
    let callback = Global::new(scope, callback);
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    result.set_double(queue.schedule(callback, rank as u8, delay) as f64);
}

fn move_tasks(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let rank = args.get(1).uint32_value(scope).unwrap_or(RANKS.into());
    let (Some(ids), true) = (task_numbers(scope, args.get(0)), rank < RANKS.into()) else {
        throw_type_error(scope, "moveTasks requires numbers of tasks and a rank");
        return;
    };
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    queue.move_scheduled(&ids, rank as u8);
}

fn cancel_tasks(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let Some(ids) = task_numbers(scope, args.get(0)) else {
        throw_type_error(scope, "cancelTasks requires numbers of tasks");
        return;
    };
    let queue = scope.context_slot::<Queue>().unwrap();
    let mut order = queue.order.borrow_mut();
    let line = order.line(queue.id);
    line.delayed.retain(|(turn, _)| !ids.contains(&turn.id));
    line.scheduled.retain(|turn, _| !ids.contains(&turn.id));
}

/// Reads what `scheduler` keeps for the task that runs, and with an argument
/// sets it. V8 carries it to the promise reactions that the task leaves.
fn task_state(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    result.set(scope.get_continuation_preserved_embedder_data());
    if args.length() > 0 {
        scope.set_continuation_preserved_embedder_data(args.get(0));
    }
}

pub(crate) fn enqueue_posted(
    scope: &mut PinScope,
    callback: Global<Function>,
    after_microtasks: Option<Global<Function>>,
) {
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    queue.post(callback, after_microtasks);
}

fn throw_type_error(scope: &mut PinScope<'_, '_>, message: &str) {
    if let Some(message) = v8::String::new(scope, message) {
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
    }
}

/// A task that takes this long is one for the Long Tasks API.
pub(crate) const LONG_TASK: std::time::Duration = std::time::Duration::from_millis(50);

/// The longest idle period, as the requestIdleCallback standard bounds it.
pub const MAX_IDLE_PERIOD_MS: f64 = 50.0;

/// The JS functions that select a timer, the next callback in a frame's rAF
/// snapshot, or the next callback of an idle period.
#[derive(Debug)]
pub struct TaskLoop {
    /// The document's name in the shared order.
    pub(crate) id: u64,
    pub(crate) order: SharedOrder,
    fire_timer: Global<Function>,
    begin_frame: Global<Function>,
    has_animation: Global<Function>,
    next_animation: Global<Function>,
    idle_wakeup: Global<Function>,
    idle_timeout: Global<Function>,
    begin_idle: Global<Function>,
    next_idle: Global<Function>,
    long_task: Global<Function>,
    /// How long an idle callback can take, from those that ran, in ms.
    idle_cost: std::cell::Cell<f64>,
}

fn idle_time(scope: &mut PinScope<'_, '_>, read: &Global<Function>) -> Option<f64> {
    let read = Local::new(scope, read);
    let value = call(scope, read, &[]).ok()?;
    value
        .is_number()
        .then(|| value.number_value(scope))
        .flatten()
}

impl TaskLoop {
    /// Uses the callbacks returned by vellium-dom's installTiming in the document realm.
    pub fn new(scope: &mut PinScope<'_, '_>, timing: Local<'_, Object>) -> Result<Self, TaskError> {
        let Some(queue) = scope.context_slot::<Queue>() else {
            return Err(TaskError::Setup("install the timing host first"));
        };
        let (id, order) = (queue.id, Rc::clone(&queue.order));
        Ok(Self {
            id,
            order,
            fire_timer: binding(scope, timing, "fireTimer")?,
            begin_frame: binding(scope, timing, "beginFrame")?,
            has_animation: binding(scope, timing, "hasAnimationCallbacks")?,
            next_animation: binding(scope, timing, "nextAnimation")?,
            idle_wakeup: binding(scope, timing, "idleWakeup")?,
            idle_timeout: binding(scope, timing, "idleTimeout")?,
            begin_idle: binding(scope, timing, "beginIdle")?,
            next_idle: binding(scope, timing, "nextIdle")?,
            long_task: binding(scope, timing, "longTask")?,
            idle_cost: std::cell::Cell::new(0.0),
        })
    }

    pub fn checkpoint_after_startup(&self, scope: &mut PinScope<'_, '_>) {
        crate::rejections::checkpoint(scope);
    }

    /// The next wakeup for hosts with no immediate posted work.
    pub fn next_timer_deadline(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        scope.context_slot::<Queue>().unwrap().timer()
    }

    pub fn has_posted_tasks(&self, scope: &mut PinScope<'_, '_>) -> bool {
        scope.context_slot::<Queue>().unwrap().is_ready()
    }

    /// When the next idle period may start, while idle callbacks wait for one.
    pub fn idle_wakeup(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        idle_time(scope, &self.idle_wakeup)
    }

    /// When the first idle callback has to run, whatever else there is to do.
    pub(crate) fn idle_timeout(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        idle_time(scope, &self.idle_timeout)
    }

    /// Runs an idle period if one is due and no task is ready. The period ends
    /// at the next timer, after `budget_ms`, or after MAX_IDLE_PERIOD_MS.
    /// Each callback and its microtask checkpoint complete before the deadline
    /// is checked again, as for timers.
    pub fn run_idle(&self, scope: &mut PinScope<'_, '_>, budget_ms: f64) -> Result<(), TaskError> {
        self.run_idle_until(scope, budget_ms, &mut |_| false)
    }

    /// Like `run_idle`, but the period also ends once the host has something
    /// that goes first. It is told whether a callback of the period ran.
    pub(crate) fn run_idle_until(
        &self,
        scope: &mut PinScope<'_, '_>,
        budget_ms: f64,
        waiting: &mut dyn FnMut(bool) -> bool,
    ) -> Result<(), TaskError> {
        let Some(start) = self.idle_wakeup(scope) else {
            return Ok(());
        };
        let queue = scope.context_slot::<Queue>().unwrap();
        let now = (queue.clock)();
        let timer = queue.timer();
        if start > now
            || queue.is_ready()
            || timer.is_some_and(|deadline| deadline <= now)
            || waiting(false)
        {
            return Ok(());
        }
        let period = now + budget_ms.min(MAX_IDLE_PERIOD_MS);
        let deadline = timer.map_or(period, |timer| timer.min(period));
        let begin = Local::new(scope, &self.begin_idle);
        let deadline = v8::Number::new(scope, deadline);
        call(scope, begin, &[deadline.into()])?;
        let next = Local::new(scope, &self.next_idle);
        let mut ran = false;
        while scope.get_current_context().get_microtask_queue().is_some() {
            // As in Chromium, what a callback posted goes before the next one.
            let ready = ran && scope.context_slot::<Queue>().unwrap().is_ready();
            if ready || waiting(ran) {
                // The callbacks that are left need not wait for the deadline.
                let begin = Local::new(scope, &self.begin_idle);
                let now = v8::Number::new(scope, now);
                call(scope, begin, &[now.into()])?;
                break;
            }
            let Ok(callback) = Local::<Function>::try_from(call(scope, next, &[])?) else {
                break;
            };
            ran = true;
            let start = (scope.context_slot::<Queue>().unwrap().clock)();
            crate::errors::call_reporting(scope, callback, &[]);
            crate::rejections::checkpoint(scope);
            if scope.get_current_context().get_microtask_queue().is_some() {
                let took = (scope.context_slot::<Queue>().unwrap().clock)() - start;
                // A long one counts for a while, since they often differ.
                self.idle_cost.set(took.max(self.idle_cost.get() * 0.9));
                self.report_if_long(scope, start, "self");
            }
        }
        Ok(())
    }

    /// Tells PerformanceObserver of a task from `start` until now, if it was long.
    pub(crate) fn report_if_long(&self, scope: &mut PinScope<'_, '_>, start: f64, source: &str) {
        let took = (scope.context_slot::<Queue>().unwrap().clock)() - start;
        if took < LONG_TASK.as_secs_f64() * 1000.0
            || scope.get_current_context().get_microtask_queue().is_none()
        {
            return;
        }
        let report = Local::new(scope, &self.long_task);
        let start = v8::Number::new(scope, start);
        let took = v8::Number::new(scope, took);
        if let Some(source) = v8::String::new(scope, source) {
            let _ = call(scope, report, &[start.into(), took.into(), source.into()]);
        }
    }

    pub(crate) fn idle_cost(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f64(self.idle_cost.get().max(0.0) / 1000.0)
    }

    pub(crate) fn has_animation_callbacks(&self, scope: &mut PinScope<'_, '_>) -> bool {
        let has_animation = Local::new(scope, &self.has_animation);
        call(scope, has_animation, &[]).is_ok_and(|value| value.is_true())
    }

    /// Runs a bounded turn, including when no frame tick is pending.
    /// A callback and its checkpoint complete before checking the budget again.
    pub fn run_ready(
        &self,
        scope: &mut PinScope<'_, '_>,
        deadline_ms: f64,
        max_tasks: usize,
    ) -> Result<usize, TaskError> {
        Ok(self.run_ready_with(scope, deadline_ms, max_tasks, &mut report_failures()))
    }

    /// Like `run_ready`, but `invoke` calls each callback and reports its
    /// exception, returning whether it completed. A worker reports uncaught
    /// exceptions as ErrorEvents with their script location.
    pub(crate) fn run_ready_with(
        &self,
        scope: &mut PinScope<'_, '_>,
        deadline_ms: f64,
        max_tasks: usize,
        invoke: &mut Invoke<'_>,
    ) -> usize {
        let mut count = 0;
        while count < max_tasks {
            let now = (scope.context_slot::<Queue>().unwrap().clock)();
            if now >= deadline_ms || !self.run_one(scope, now, invoke) {
                break;
            }
            count += 1;
        }
        count
    }

    /// Runs the first task, unless none is ready or the document was removed.
    pub(crate) fn run_one(
        &self,
        scope: &mut PinScope<'_, '_>,
        now: f64,
        invoke: &mut Invoke<'_>,
    ) -> bool {
        if scope.get_current_context().get_microtask_queue().is_none() {
            return false;
        }
        let task = scope.context_slot_mut::<Queue>().unwrap().next(now);
        let (callback, after_microtasks) = match task {
            Some(Task::Timer) => (Local::new(scope, &self.fire_timer), None),
            Some(Task::Posted(posted)) => {
                (Local::new(scope, posted.callback), posted.after_microtasks)
            }
            Some(Task::Scheduled(callback)) => (Local::new(scope, callback), None),
            None => return false,
        };
        let completed = invoke(scope, callback, &[]);
        crate::rejections::checkpoint(scope);
        if completed
            && scope.get_current_context().get_microtask_queue().is_some()
            && let Some(after) = after_microtasks
        {
            let after = Local::new(scope, after);
            invoke(scope, after, &[]);
        }
        true
    }

    /// Runs the frame's task turn and then the rAF snapshot at the tick timestamp.
    pub fn run_frame(
        &self,
        scope: &mut PinScope<'_, '_>,
        vsync_ms: f64,
        deadline_ms: f64,
        max_tasks: usize,
    ) -> Result<(), TaskError> {
        let task_result = self.run_ready(scope, deadline_ms, max_tasks);
        let animation_result = self.run_animation(scope, vsync_ms);
        task_result.and(animation_result)
    }

    pub(crate) fn run_animation(
        &self,
        scope: &mut PinScope<'_, '_>,
        vsync_ms: f64,
    ) -> Result<(), TaskError> {
        self.run_animation_with(scope, vsync_ms, &mut report_failures())
    }

    /// Runs the rAF snapshot, calling each callback through `invoke`.
    pub(crate) fn run_animation_with(
        &self,
        scope: &mut PinScope<'_, '_>,
        vsync_ms: f64,
        invoke: &mut Invoke<'_>,
    ) -> Result<(), TaskError> {
        let begin = Local::new(scope, &self.begin_frame);
        let timestamp = v8::Number::new(scope, vsync_ms);
        call(scope, begin, &[timestamp.into()])?;
        // Animation events and promises settle before the frame's callbacks run.
        crate::rejections::checkpoint(scope);
        let next = Local::new(scope, &self.next_animation);
        while scope.get_current_context().get_microtask_queue().is_some()
            && let Ok(callback) = Local::<Function>::try_from(call(scope, next, &[])?)
        {
            invoke(scope, callback, &[timestamp.into()]);
            crate::rejections::checkpoint(scope);
        }
        crate::rejections::checkpoint(scope);
        Ok(())
    }
}

/// Calls a task callback with its arguments and returns whether it completed.
pub(crate) type Invoke<'a> =
    dyn for<'s> FnMut(&mut PinScope<'s, '_>, Local<'s, Function>, &[Local<'s, Value>]) -> bool + 'a;

/// Calls a task callback and reports each exception it throws, so a batch
/// reports every failure and not only the first.
pub(crate) fn report_failures()
-> impl for<'s> FnMut(&mut PinScope<'s, '_>, Local<'s, Function>, &[Local<'s, Value>]) -> bool {
    |scope, callback, args| crate::errors::call_reporting(scope, callback, args).is_some()
}

fn binding(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    name: &'static str,
) -> Result<Global<Function>, TaskError> {
    let key = v8::String::new(scope, name).ok_or(TaskError::Setup(name))?;
    let value = object
        .get(scope, key.into())
        .ok_or(TaskError::Setup(name))?;
    let function = Local::<Function>::try_from(value).map_err(|_| TaskError::Setup(name))?;
    Ok(Global::new(scope, function))
}

pub(crate) fn call<'s>(
    scope: &mut PinScope<'s, '_>,
    function: Local<'s, Function>,
    args: &[Local<'s, Value>],
) -> Result<Local<'s, Value>, TaskError> {
    let receiver = scope.get_current_context().global(scope);
    v8::tc_scope!(let scope, scope);
    function.call(scope, receiver.into(), args).ok_or_else(|| {
        TaskError::JavaScript(scope.exception().map_or_else(
            || "execution stopped".into(),
            |exception| exception.to_rust_string_lossy(scope),
        ))
    })
}
