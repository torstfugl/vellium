// SPDX-License-Identifier: MIT
//! Work that the document's thread shares with idle ones of the worker pool.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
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

/// Work for idle workers while the document's thread is at something else. It
/// can also take parts that no worker began.
pub(crate) struct Queue<T, R> {
    parts: Arc<Mutex<Parts<T>>>,
    send: mpsc::Sender<R>,
    done: mpsc::Receiver<R>,
    /// The parts with workers, and their results on the way.
    out: usize,
    start: Instant,
    /// Whether a worker took too long for one.
    stuck: bool,
}

struct Parts<T> {
    waiting: VecDeque<T>,
    workers: usize,
}

fn locked<T>(parts: &Mutex<Parts<T>>) -> MutexGuard<'_, Parts<T>> {
    parts.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a worker does of a [`Queue`].
pub(crate) struct Worker<T, R> {
    parts: Arc<Mutex<Parts<T>>>,
    done: mpsc::Sender<R>,
}

impl<T, R> Worker<T, R> {
    pub fn work(self, mut work: impl FnMut(T) -> R) {
        loop {
            let mut parts = locked(&self.parts);
            let Some(part) = parts.waiting.pop_front() else {
                parts.workers -= 1;
                return;
            };
            drop(parts);
            // Nobody waits any more for a part that took too long.
            let _ = self.done.send(work(part));
        }
    }
}

impl<T: Send + 'static, R: Send + 'static> Queue<T, R> {
    pub fn new() -> Self {
        let (send, done) = mpsc::channel();
        let parts = Parts {
            waiting: VecDeque::new(),
            workers: 0,
        };
        Self {
            parts: Arc::new(Mutex::new(parts)),
            send,
            done,
            out: 0,
            start: Instant::now(),
            stuck: false,
        }
    }

    /// Whether another thread is there to do anything.
    pub fn has_helpers() -> bool {
        most_helpers() > 0
    }

    /// Adds a part, and wakes one more thread for it if that can help. `help`
    /// has it work.
    pub fn push(&mut self, part: T, help: impl FnOnce(Worker<T, R>) -> Box<dyn FnOnce() + Send>) {
        self.out += 1;
        let mut parts = locked(&self.parts);
        parts.waiting.push_back(part);
        if parts.workers < most_helpers() {
            parts.workers += 1;
            drop(parts);
            rayon::spawn(help(Worker {
                parts: Arc::clone(&self.parts),
                done: self.send.clone(),
            }));
        }
    }

    /// The first part that no worker began.
    pub fn take(&mut self) -> Option<T> {
        let part = locked(&self.parts).waiting.pop_front()?;
        self.out -= 1;
        Some(part)
    }

    /// A result that is there.
    pub fn ready(&mut self) -> Option<R> {
        let result = self.done.try_recv().ok()?;
        self.out -= 1;
        Some(result)
    }

    /// The next result. One that the system stopped a worker at does not stop
    /// this thread for longer than it worked itself.
    pub fn wait(&mut self) -> Option<R> {
        if self.out == 0 || self.stuck {
            return None;
        }
        match self.done.recv_timeout(self.start.elapsed()) {
            Ok(result) => {
                self.out -= 1;
                Some(result)
            }
            Err(_) => {
                self.stuck = true;
                None
            }
        }
    }
}

impl<T, R> Drop for Queue<T, R> {
    fn drop(&mut self) {
        locked(&self.parts).waiting.clear();
    }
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
            assert_eq!(results.len(), 500);
            // Each worker can be stopped at one part, and the rest took no time to wait for.
            let missing = results.iter().filter(|result| result.is_none()).count();
            assert!(missing <= helpers, "{missing} parts are missing");
            let done = results.iter().enumerate();
            assert!(
                done.into_iter()
                    .all(|(index, result)| result.is_none_or(|result| result == index * 2))
            );
        }
    }

    fn doubling(worker: Worker<usize, usize>) -> Box<dyn FnOnce() + Send> {
        Box::new(move || worker.work(|part| part * 2))
    }

    #[test]
    fn a_queue_gives_each_result_once() {
        for pause in [0, 50] {
            let mut queue = Queue::new();
            let mut results = Vec::new();
            for part in 0..500 {
                queue.push(part, doubling);
                if part % 100 == 0 {
                    std::thread::sleep(Duration::from_micros(pause));
                    results.extend(queue.ready());
                }
            }
            while let Some(part) = queue.take() {
                results.push(part * 2);
                results.extend(queue.ready());
            }
            results.extend(std::iter::from_fn(|| queue.wait()));
            results.sort_unstable();
            assert!(results.into_iter().eq((0..500).map(|part| part * 2)));
        }
    }

    #[test]
    fn a_worker_stuck_with_a_part_of_a_queue_stops_nobody() {
        let mut queue = Queue::<u8, u8>::new();
        let start = Instant::now();
        for part in 0..5 {
            queue.push(part, |worker| {
                Box::new(move || {
                    worker.work(|part| {
                        std::thread::sleep(Duration::from_secs(5));
                        part
                    });
                })
            });
        }
        std::thread::sleep(Duration::from_millis(20));
        while queue.take().is_some() {}
        while queue.wait().is_some() {}
        assert!(start.elapsed() < Duration::from_secs(3));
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
