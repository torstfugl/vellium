// SPDX-License-Identifier: MIT
//! Waits for a message or a timer, as exactly as Chromium.
//!
//! On Windows a wait with a timeout ends on a tick of the system clock, which
//! is up to 16 ms late. `thread::sleep` has a timer of its own and is not. So a
//! second thread sleeps until the timer is due and then wakes this one.

use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Duration,
};

/// The clock of one thread that runs timers.
#[derive(Default)]
pub(crate) struct Alarm {
    #[cfg(windows)]
    sleeper: Option<sleeper::Sleeper>,
}

impl Alarm {
    pub fn recv_timeout<T>(
        &mut self,
        receiver: &Receiver<T>,
        wait: Duration,
    ) -> Result<T, RecvTimeoutError> {
        #[cfg(windows)]
        if !wait.is_zero() && wait < sleeper::EXACT_BELOW {
            let sleeper = self.sleeper.get_or_insert_with(sleeper::Sleeper::new);
            sleeper.set(Some(std::time::Instant::now() + wait));
            // Waking the thread early does not end this wait, so that it ends
            // at its deadline also if the other thread is late.
            let received = receiver.recv_timeout(wait);
            sleeper.set(None);
            return received;
        }
        receiver.recv_timeout(wait)
    }
}

#[cfg(windows)]
mod sleeper {
    use std::{
        sync::{Arc, Mutex, PoisonError},
        thread::{self, JoinHandle, Thread},
        time::{Duration, Instant},
    };

    /// Longer waits may be late, as in Chromium, which spares the battery.
    pub const EXACT_BELOW: Duration = Duration::from_millis(32);
    /// A sleep cannot be cut short, so this bounds how late a timer is that is
    /// set during the sleep for a later one.
    const STEP: Duration = Duration::from_millis(4);

    enum Order {
        Idle,
        Wake(Instant),
        Stop,
    }

    pub struct Sleeper {
        order: Arc<Mutex<Order>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Sleeper {
        /// Wakes the thread that calls this.
        pub fn new() -> Self {
            let order = Arc::new(Mutex::new(Order::Idle));
            let (orders, waiting) = (order.clone(), thread::current());
            let thread = thread::Builder::new()
                .name("vellium-timer".into())
                .stack_size(64 * 1024)
                .spawn(move || run(&orders, &waiting))
                // Without it, timers are as late as the system's clock.
                .ok();
            Self { order, thread }
        }

        pub fn set(&self, at: Option<Instant>) {
            self.tell(at.map_or(Order::Idle, Order::Wake));
        }

        fn tell(&self, order: Order) {
            let wake = !matches!(order, Order::Idle);
            *self.order.lock().unwrap_or_else(PoisonError::into_inner) = order;
            if let Some(thread) = self.thread.as_ref().filter(|_| wake) {
                thread.thread().unpark();
            }
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            self.tell(Order::Stop);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn run(orders: &Mutex<Order>, waiting: &Thread) {
        loop {
            let left = {
                let mut order = orders.lock().unwrap_or_else(PoisonError::into_inner);
                match *order {
                    Order::Stop => return,
                    Order::Idle => None,
                    Order::Wake(at) => {
                        let left = at.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            *order = Order::Idle;
                            waiting.unpark();
                        }
                        Some(left)
                    }
                }
            };
            match left {
                Some(left) => thread::sleep(left.min(STEP)),
                None => thread::park(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::channel, thread, time::Instant};

    /// How late the middle one of some waits ends. A busy machine can hold up
    /// some of them.
    fn middle_delay(wait: Duration, mut run: impl FnMut()) -> Duration {
        let mut late: Vec<_> = (0..15)
            .map(|_| {
                let start = Instant::now();
                run();
                start.elapsed().checked_sub(wait).expect("never early")
            })
            .collect();
        late.sort_unstable();
        late[7]
    }

    #[test]
    fn short_waits_end_on_time() {
        let (_send, receive) = channel::<()>();
        let mut alarm = Alarm::default();
        for wait in [1, 4, 10, 20].map(Duration::from_millis) {
            let mut seen = Vec::new();
            // It can also be too busy for a while. A wait that goes by the slow
            // clock of the system is late each time.
            let is_on_time = (0..20).any(|_| {
                let late = middle_delay(wait, || {
                    let ended = alarm.recv_timeout(&receive, wait);
                    assert_eq!(ended, Err(RecvTimeoutError::Timeout));
                });
                let mut limit = Duration::from_millis(5);
                if late >= limit && cfg!(not(windows)) {
                    // Some machines end every wait late. The alarm uses the wait of
                    // the system here and can be no better. Windows has its own.
                    limit += middle_delay(wait, || thread::sleep(wait));
                }
                seen.push((late, limit));
                late < limit
            });
            assert!(is_on_time, "{wait:?} {seen:?}");
        }
    }

    #[test]
    fn a_message_ends_a_wait_and_the_next_one_is_whole() {
        let (send, receive) = channel();
        let mut alarm = Alarm::default();
        let wait = Duration::from_millis(30);
        for round in 0..10 {
            let send = send.clone();
            let sender = thread::spawn(move || {
                thread::sleep(Duration::from_millis(2));
                send.send(round).unwrap();
            });
            // A busy machine can hold up the sender for longer than one wait.
            let received = loop {
                match alarm.recv_timeout(&receive, wait) {
                    Err(RecvTimeoutError::Timeout) => {}
                    received => break received,
                }
            };
            assert_eq!(received, Ok(round));
            sender.join().unwrap();
            // The alarm of the first wait is not taken for this one's.
            let start = Instant::now();
            assert!(alarm.recv_timeout(&receive, wait).is_err());
            assert!(start.elapsed() >= wait);
        }
        drop(send);
        assert_eq!(
            alarm.recv_timeout(&receive, wait),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
