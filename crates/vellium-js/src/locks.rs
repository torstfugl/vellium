// SPDX-License-Identifier: MIT

//! The queues of `navigator.locks`, by name. All windows, frames and workers of
//! an origin share them, and what a realm holds or waits for goes with it.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

use crate::{
    bindings::{array, set, two_byte, unsigned, utf16},
    broadcast::Signal,
    context_slots::ContextSlots,
};

#[derive(Clone, Default, Debug)]
pub(crate) struct Locks(Arc<Mutex<HashMap<Vec<u16>, Vec<Request>>>>);

#[derive(Debug)]
struct Request {
    signal: Signal,
    /// The number that its realm gave it.
    number: u32,
    is_exclusive: bool,
    is_held: bool,
}

impl Request {
    fn is(&self, owner: u32, number: u32) -> bool {
        (self.signal.id, self.number) == (owner, number)
    }
}

/// Gives the lock to those at the front that can have it together.
fn grant(name: &[u16], queue: &mut [Request]) {
    let mut is_first = true;
    for request in queue {
        if !is_first && request.is_exclusive {
            return;
        }
        if !request.is_held {
            request.is_held = true;
            request.signal.send("grant", name, request.number, None);
        }
        if request.is_exclusive {
            return;
        }
        is_first = false;
    }
}

struct Port {
    locks: Locks,
    signal: Signal,
}

impl Port {
    fn change(&self, name: Vec<u16>, change: impl FnOnce(&mut Vec<Request>)) {
        let mut all = self.locks.0.lock().unwrap();
        let queue = all.entry(name.clone()).or_default();
        change(queue);
        grant(&name, queue);
        if queue.is_empty() {
            all.remove(&name);
        }
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        let owner = self.signal.id;
        self.locks.0.lock().unwrap().retain(|name, queue| {
            queue.retain(|request| request.signal.id != owner);
            grant(name, queue);
            !queue.is_empty()
        });
    }
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    locks: Locks,
) -> Option<()> {
    scope.set_context_slot(locks);
    for (name, function) in [
        ("lockWatch", Function::new(scope, watch)),
        ("lockRequest", Function::new(scope, request)),
        ("lockRelease", Function::new(scope, release)),
        ("lockQuery", Function::new(scope, query)),
    ] {
        set(scope, host, name, function?.into())?;
    }
    Some(())
}

/// Takes the function that hears what becomes of requests, before the first.
fn watch(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Ok(callback) = Local::<Function>::try_from(args.get(0)) else {
        return;
    };
    let Some(locks) = scope.remove_context_slot::<Locks>() else {
        return;
    };
    let signal = crate::broadcast::signal(scope, callback);
    scope.set_context_slot(Port { locks, signal });
}

/// `(number, name, isExclusive, how)`, where `how` is "steal", "ifAvailable" or
/// "wait". The answer is false for a lock that is not available.
fn request(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let (Some(number), Some(name)) = (unsigned(args.get(0)), utf16(scope, args.get(1))) else {
        return;
    };
    let is_exclusive = args.get(2).is_true();
    let how = crate::bindings::string(scope, args.get(3)).unwrap_or_default();
    let Some(port) = scope.context_slot::<Port>() else {
        return;
    };
    let mut is_queued = true;
    port.change(name.clone(), |queue| {
        let request = Request {
            signal: port.signal.clone(),
            number,
            is_exclusive,
            is_held: false,
        };
        match how.as_str() {
            "steal" => {
                queue.retain(|held| {
                    if held.is_held {
                        held.signal.send("stolen", &name, held.number, None);
                    }
                    !held.is_held
                });
                queue.insert(0, request);
            }
            "ifAvailable" => {
                let shares = |other: &Request| other.is_held && !other.is_exclusive;
                is_queued = queue.is_empty() || !is_exclusive && queue.iter().all(shares);
                if is_queued {
                    queue.push(request);
                }
            }
            _ => queue.push(request),
        }
    });
    result.set_bool(is_queued);
}

/// Gives up a lock or stops waiting for it.
fn release(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let (Some(number), Some(name)) = (unsigned(args.get(0)), utf16(scope, args.get(1))) else {
        return;
    };
    let Some(port) = scope.context_slot::<Port>() else {
        return;
    };
    let owner = port.signal.id;
    port.change(name, |queue| {
        queue.retain(|request| !request.is(owner, number))
    });
}

/// Each request as `[name, isExclusive, isHeld, client]`.
fn query(
    scope: &mut PinScope<'_, '_>,
    _: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let Some(port) = scope.context_slot::<Port>() else {
        return;
    };
    let all = port.locks.0.lock().unwrap();
    let each = all.iter().flat_map(|(name, queue)| {
        let each = queue.iter();
        each.map(|one| (name.clone(), one.is_exclusive, one.is_held, one.signal.id))
    });
    let each: Vec<_> = each.collect();
    drop(all);
    let list = array(
        scope,
        each,
        |scope, (name, is_exclusive, is_held, client)| {
            let name = two_byte(scope, &name)?.into();
            let is_exclusive = v8::Boolean::new(scope, is_exclusive).into();
            let is_held = v8::Boolean::new(scope, is_held).into();
            let client = v8::Integer::new_from_unsigned(scope, client).into();
            let entry = [name, is_exclusive, is_held, client];
            Some(v8::Array::new_with_elements(scope, &entry).into())
        },
    );
    if let Some(list) = list {
        result.set(list.into());
    }
}
