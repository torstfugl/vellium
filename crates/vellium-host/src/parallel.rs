// SPDX-License-Identifier: MIT
//! Several threads for tests that compute for long, most of all when they are
//! built without optimization.

use std::{
    num::NonZero,
    sync::Mutex,
    thread::{self, ScopedJoinHandle},
};

/// How many threads there can be for work of which each part keeps `each` busy.
pub(crate) fn threads(each: usize) -> usize {
    let processors = thread::available_parallelism().map_or(1, NonZero::get);
    (processors / each).clamp(1, 8)
}

/// How many threads can draw at once. The software adapter has several threads of its
/// own, and the one of Windows crashes with more than one device in a process.
pub(crate) fn drawing_threads() -> usize {
    if cfg!(windows) { 1 } else { threads(2) }
}

/// Does the work for each item. The results are in no order.
pub(crate) fn map<T: Send, R: Send>(
    items: impl IntoIterator<Item = T, IntoIter: Send>,
    threads: usize,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let items = Mutex::new(items.into_iter());
    let next = || items.lock().unwrap().next();
    let share = || std::iter::from_fn(next).map(&work).collect::<Vec<_>>();
    thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(share)).collect();
        let results = threads.into_iter().map(ScopedJoinHandle::join);
        results.flat_map(Result::unwrap).collect()
    })
}
