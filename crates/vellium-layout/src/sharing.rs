// SPDX-License-Identifier: MIT
//! Work that the document's thread shares with idle ones of the worker pool.
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Instant,
};

/// How many threads can help the document's one.
fn most_helpers() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| {
        let processors = std::thread::available_parallelism().map_or(1, usize::from);
        rayon::current_num_threads().min(processors - 1)
    })
}

/// How many threads to wake for some parts with `size` bytes of text in them,
/// where `least` are worth a thread of their own.
pub(crate) fn helpers(parts: usize, size: usize, least: usize) -> usize {
    (size / least)
        .min(parts)
        .saturating_sub(1)
        .min(most_helpers())
}

/// The parts that a worker takes, each the next that no other took.
pub(crate) struct Share<R> {
    next: Arc<AtomicUsize>,
    count: usize,
    done: mpsc::Sender<(usize, R)>,
}

impl<R> Share<R> {
    /// Whether others did all before the worker got to it.
    pub fn is_empty(&self) -> bool {
        self.next.load(Ordering::Relaxed) >= self.count
    }

    pub fn work(self, mut work: impl FnMut(usize) -> R) {
        while let Some(index) = take(&self.next, self.count) {
            // Nobody waits any more for a part that took too long.
            let _ = self.done.send((index, work(index)));
        }
    }
}

fn take(next: &AtomicUsize, count: usize) -> Option<usize> {
    Some(next.fetch_add(1, Ordering::Relaxed)).filter(|&index| index < count)
}

/// Does `count` parts of some work on this thread and on workers, which get
/// their share from `help`. This thread never waits for a worker to start. A
/// part that a worker began and takes too long for is missing in the result.
pub(crate) fn share<R: Send + 'static>(
    count: usize,
    helpers: usize,
    help: impl Fn(Share<R>) -> Box<dyn FnOnce() + Send>,
    mut work: impl FnMut(usize) -> R,
) -> Vec<Option<R>> {
    let start = Instant::now();
    let next = Arc::new(AtomicUsize::new(0));
    let (done, others) = mpsc::channel();
    for _ in 0..helpers {
        rayon::spawn(help(Share {
            next: Arc::clone(&next),
            count,
            done: done.clone(),
        }));
    }
    drop(done);
    let mut results: Vec<_> = (0..count).map(|_| None).collect();
    let mut missing = count;
    while let Some(index) = take(&next, count) {
        results[index] = Some(work(index));
        missing -= 1;
    }
    // Each worker has at most one part left. One that the system stopped must
    // not stop this thread as well.
    let deadline = Instant::now() + start.elapsed();
    while missing > 0
        && let left = deadline.saturating_duration_since(Instant::now())
        && let Ok((index, result)) = others.recv_timeout(left)
    {
        results[index] = Some(result);
        missing -= 1;
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn every_part_is_done_once() {
        for helpers in [0, 1, 3] {
            let help = |share: Share<usize>| -> Box<dyn FnOnce() + Send> {
                Box::new(move || share.work(|index| index * 2))
            };
            let results = share(500, helpers, help, |index| index * 2);
            let expected: Vec<_> = (0..500).map(|index| Some(index * 2)).collect();
            assert_eq!(results, expected);
        }
    }

    #[test]
    fn a_stuck_worker_stops_nobody() {
        let help = |share: Share<u8>| -> Box<dyn FnOnce() + Send> {
            Box::new(move || {
                share.work(|_| {
                    std::thread::sleep(Duration::from_secs(5));
                    1
                });
            })
        };
        let start = Instant::now();
        let results = share(20, 1, help, |_| {
            std::thread::sleep(Duration::from_millis(5));
            0
        });
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(results.iter().flatten().count() >= 19);
    }
}
