// SPDX-License-Identifier: MIT

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use url::Url;

use crate::{Allowlist, Event, Redirect, Request, Response, Transport};

const CREDIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

/// GETs a whole response on the calling thread. `cancelled` is polled while
/// the request runs.
pub fn fetch_blocking(
    policy: Allowlist,
    url: Url,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Response, Vec<u8>)> {
    let (sender, receiver) = mpsc::channel();
    let mut transport = Transport::new(policy, sender);
    transport.fetch(
        0,
        Request {
            url,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            redirect: Redirect::Follow,
            credentials: true,
        },
    );
    let deadline = Instant::now() + TIMEOUT;
    let mut response = None;
    let mut body = Vec::new();
    while Instant::now() < deadline && !cancelled() {
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok((_, Event::Headers(head))) => {
                response = Some(head);
                transport.credit(0, CREDIT);
            }
            Ok((_, Event::Chunk(bytes))) => {
                body.extend_from_slice(&bytes);
                transport.credit(0, CREDIT);
            }
            Ok((_, Event::End)) => return response.map(|response| (response, body)),
            Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}
