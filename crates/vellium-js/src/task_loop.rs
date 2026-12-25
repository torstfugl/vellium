// SPDX-License-Identifier: MIT

//! Document-thread task turns for V8. The clock and frame deadlines are host inputs.

use std::collections::VecDeque;
use std::fmt;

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
    order: u64,
    callback: Global<Function>,
    after_microtasks: Option<Global<Function>>,
}

struct Queue {
    clock: Box<dyn Fn() -> f64>,
    next_order: u64,
    /// The deadline of the next timer.
    timer: Option<f64>,
    /// When the queue looked for due timers, and the place among the posted
    /// tasks of those it found.
    seen: VecDeque<(f64, u64)>,
    posted: VecDeque<Posted>,
}

impl Queue {
    fn order(&mut self) -> u64 {
        let order = self.next_order;
        self.next_order += 1;
        order
    }
}

enum Task {
    Timer,
    Posted(Posted),
}

impl Queue {
    /// Gives the timers that are due their place, as Chromium does before each
    /// task. A timer that came due during a long task goes after what that
    /// task posted and before what the next one posts. An editor that checks
    /// the selection in a timer then gets the selectionchange first.
    fn see_due_timers(&mut self, now: f64) {
        if self.timer.is_none_or(|deadline| now < deadline) {
            return;
        }
        let next_order = self.next_order;
        match self.seen.back_mut() {
            Some((time, order)) if *order + 1 == next_order => *time = now,
            _ => {
                let order = self.order();
                self.seen.push_back((now, order));
            }
        }
    }

    fn next(&mut self, now: f64) -> Option<Task> {
        self.see_due_timers(now);
        if let Some(deadline) = self.timer
            && let Some((_, order)) = self.seen.iter().find(|(time, _)| deadline <= *time)
            && self
                .posted
                .front()
                .is_none_or(|posted| *order < posted.order)
        {
            self.timer = None;
            return Some(Task::Timer);
        }
        self.posted.pop_front().map(Task::Posted)
    }

    fn arm(&mut self, deadline: Option<f64>) {
        self.timer = deadline;
        // No timer is due before the next one.
        self.seen
            .retain(|(time, _)| deadline.is_some_and(|deadline| deadline <= *time));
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
    scope.set_context_slot(Queue {
        clock: Box::new(clock),
        next_order: 0,
        timer: None,
        seen: VecDeque::new(),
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
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    queue.arm(deadline);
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

pub(crate) fn enqueue_posted(
    scope: &mut PinScope,
    callback: Global<Function>,
    after_microtasks: Option<Global<Function>>,
) {
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    let order = queue.order();
    queue.posted.push_back(Posted {
        order,
        callback,
        after_microtasks,
    });
}

fn throw_type_error(scope: &mut PinScope<'_, '_>, message: &str) {
    if let Some(message) = v8::String::new(scope, message) {
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
    }
}

/// The longest idle period, as the requestIdleCallback standard bounds it.
pub const MAX_IDLE_PERIOD_MS: f64 = 50.0;

/// The JS functions that select a timer, the next callback in a frame's rAF
/// snapshot, or the next callback of an idle period.
#[derive(Debug)]
pub struct TaskLoop {
    fire_timer: Global<Function>,
    begin_frame: Global<Function>,
    has_animation: Global<Function>,
    next_animation: Global<Function>,
    idle_wakeup: Global<Function>,
    begin_idle: Global<Function>,
    next_idle: Global<Function>,
    /// How long an idle callback can take, from those that ran, in ms.
    idle_cost: std::cell::Cell<f64>,
}

impl TaskLoop {
    /// Uses the callbacks returned by vellium-dom's installTiming in the document realm.
    pub fn new(scope: &mut PinScope<'_, '_>, timing: Local<'_, Object>) -> Result<Self, TaskError> {
        if scope.context_slot::<Queue>().is_none() {
            return Err(TaskError::Setup("install the timing host first"));
        }
        Ok(Self {
            fire_timer: binding(scope, timing, "fireTimer")?,
            begin_frame: binding(scope, timing, "beginFrame")?,
            has_animation: binding(scope, timing, "hasAnimationCallbacks")?,
            next_animation: binding(scope, timing, "nextAnimation")?,
            idle_wakeup: binding(scope, timing, "idleWakeup")?,
            begin_idle: binding(scope, timing, "beginIdle")?,
            next_idle: binding(scope, timing, "nextIdle")?,
            idle_cost: std::cell::Cell::new(0.0),
        })
    }

    pub fn checkpoint_after_startup(&self, scope: &mut PinScope<'_, '_>) {
        crate::rejections::checkpoint(scope);
    }

    /// The next wakeup for hosts with no immediate posted work.
    pub fn next_timer_deadline(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        scope.context_slot::<Queue>().unwrap().timer
    }

    /// Input runs before the tasks that wait. Timers that are due by then
    /// still go before what the input posts.
    pub(crate) fn before_input(&self, scope: &mut PinScope<'_, '_>) {
        let queue = scope.context_slot_mut::<Queue>().unwrap();
        let now = (queue.clock)();
        queue.see_due_timers(now);
    }

    pub fn has_posted_tasks(&self, scope: &mut PinScope<'_, '_>) -> bool {
        !scope.context_slot::<Queue>().unwrap().posted.is_empty()
    }

    /// When the next idle period may start, while idle callbacks wait for one.
    pub fn idle_wakeup(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        let wakeup = Local::new(scope, &self.idle_wakeup);
        let value = call(scope, wakeup, &[]).ok()?;
        value
            .is_number()
            .then(|| value.number_value(scope))
            .flatten()
    }

    /// Runs an idle period if one is due and no task is ready. The period ends
    /// at the next timer, after `budget_ms`, or after MAX_IDLE_PERIOD_MS.
    /// Each callback and its microtask checkpoint complete before the deadline
    /// is checked again, as for timers.
    pub fn run_idle(&self, scope: &mut PinScope<'_, '_>, budget_ms: f64) -> Result<(), TaskError> {
        self.run_idle_until(scope, budget_ms, &mut || false)
    }

    /// Like `run_idle`, but the period also ends once the host has something
    /// that goes first.
    pub(crate) fn run_idle_until(
        &self,
        scope: &mut PinScope<'_, '_>,
        budget_ms: f64,
        waiting: &mut dyn FnMut() -> bool,
    ) -> Result<(), TaskError> {
        let Some(start) = self.idle_wakeup(scope) else {
            return Ok(());
        };
        let queue = scope.context_slot::<Queue>().unwrap();
        let now = (queue.clock)();
        let timer = queue.timer;
        if start > now
            || !queue.posted.is_empty()
            || timer.is_some_and(|deadline| deadline <= now)
            || waiting()
        {
            return Ok(());
        }
        let period = now + budget_ms.min(MAX_IDLE_PERIOD_MS);
        let deadline = timer.map_or(period, |timer| timer.min(period));
        let begin = Local::new(scope, &self.begin_idle);
        let deadline = v8::Number::new(scope, deadline);
        call(scope, begin, &[deadline.into()])?;
        let next = Local::new(scope, &self.next_idle);
        while scope.get_current_context().get_microtask_queue().is_some() {
            if waiting() {
                // The callbacks that are left need not wait for the deadline.
                let begin = Local::new(scope, &self.begin_idle);
                let now = v8::Number::new(scope, now);
                call(scope, begin, &[now.into()])?;
                break;
            }
            let Ok(callback) = Local::<Function>::try_from(call(scope, next, &[])?) else {
                break;
            };
            let start = (scope.context_slot::<Queue>().unwrap().clock)();
            crate::errors::call_reporting(scope, callback, &[]);
            crate::rejections::checkpoint(scope);
            if scope.get_current_context().get_microtask_queue().is_some() {
                let took = (scope.context_slot::<Queue>().unwrap().clock)() - start;
                // A long one counts for a while, since they often differ.
                self.idle_cost.set(took.max(self.idle_cost.get() * 0.9));
            }
        }
        Ok(())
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
        self.run_ready_until(scope, deadline_ms, max_tasks, &mut || false)
    }

    /// Like `run_ready`, but stops between two tasks once the host has
    /// something that goes first.
    pub(crate) fn run_ready_until(
        &self,
        scope: &mut PinScope<'_, '_>,
        deadline_ms: f64,
        max_tasks: usize,
        waiting: &mut dyn FnMut() -> bool,
    ) -> Result<usize, TaskError> {
        let mut count = 0;
        while count < max_tasks
            && self.run_ready_with(scope, deadline_ms, 1, &mut report_failures()) != 0
        {
            count += 1;
            if waiting() {
                break;
            }
        }
        Ok(count)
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
        while count < max_tasks && scope.get_current_context().get_microtask_queue().is_some() {
            let queue = scope.context_slot_mut::<Queue>().unwrap();
            let now = (queue.clock)();
            if now >= deadline_ms {
                break;
            }
            let task = queue.next(now);
            let (callback, after_microtasks) = match task {
                Some(Task::Timer) => (Local::new(scope, &self.fire_timer), None),
                Some(Task::Posted(posted)) => {
                    (Local::new(scope, posted.callback), posted.after_microtasks)
                }
                None => break,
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
            count += 1;
        }
        count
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
fn report_failures()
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
