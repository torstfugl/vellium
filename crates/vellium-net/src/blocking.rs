// SPDX-License-Identifier: MIT

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use url::Url;

use crate::{Allowlist, Event, Redirect, Request, Response, Transport};

const CREDIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

/// How a request on the calling thread ended.
#[derive(Debug)]
pub enum Blocked {
    Done(Response, Vec<u8>),
    Failed,
    TimedOut,
}

/// GETs a whole response on the calling thread. `cancelled` is polled while
/// the request runs.
pub fn fetch_blocking(
    policy: Allowlist,
    url: Url,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Response, Vec<u8>)> {
    let request = Request {
        url,
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        redirect: Redirect::Follow,
        credentials: true,
        progress: false,
    };
    match request_blocking(policy, request, TIMEOUT, cancelled) {
        Blocked::Done(response, body) => Some((response, body)),
        Blocked::Failed | Blocked::TimedOut => None,
    }
}

/// Runs a request on the calling thread, for at most `timeout`.
pub fn request_blocking(
    policy: Allowlist,
    request: Request,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Blocked {
    let (sender, receiver) = mpsc::channel();
    let mut transport = Transport::new(policy, sender);
    transport.fetch(0, request);
    let started = Instant::now();
    let mut response = None;
    let mut body = Vec::new();
    while !cancelled() {
        let Some(left) = timeout.checked_sub(started.elapsed()) else {
            return Blocked::TimedOut;
        };
        match receiver.recv_timeout(left.min(Duration::from_millis(20))) {
            Ok((_, Event::Headers(head))) => {
                response = Some(head);
                transport.credit(0, CREDIT);
            }
            Ok((_, Event::Chunk(bytes))) => {
                body.extend_from_slice(&bytes);
                transport.credit(0, CREDIT);
            }
            Ok((_, Event::End)) => {
                return response.map_or(Blocked::Failed, |head| Blocked::Done(head, body));
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => return Blocked::Failed,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    Blocked::Failed
}
