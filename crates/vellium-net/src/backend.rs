// SPDX-License-Identifier: MIT

//! Lets the app answer the requests for its own origin inside the process, so
//! it needs no HTTP server and opens no port.

use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, PoisonError, RwLock},
};

use bytes::Bytes;
use reqwest::{
    Method, StatusCode,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use tokio::sync::{Notify, watch};
use url::{Origin, Url};

/// How much of a body waits for the page before its writer should pause.
const WINDOW: usize = 1024 * 1024;

#[derive(Debug)]
pub struct BackendRequest<'a> {
    pub method: &'a Method,
    pub url: &'a Url,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
}

/// Answers requests. It runs on one of the few I/O threads, so it has to
/// return at once and answer from a thread of its own.
pub trait Backend: Send + Sync {
    fn request(&self, request: BackendRequest<'_>, exchange: Exchange) -> Box<dyn Listener>;
}

/// The backend's side of one request. It is dropped once nobody waits for the
/// answer any more: after the last byte, or when the page cancels.
pub trait Listener: Send {
    /// There is room again after [`Exchange::write`] returned false.
    fn writable(&self);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExchangeError {
    /// The page has cancelled the request, or the answer is complete.
    Closed,
    /// The status or a header cannot be sent, or the calls are out of order.
    Invalid,
}

#[derive(Debug, Default)]
struct State {
    head: Option<(StatusCode, HeaderMap)>,
    responded: bool,
    chunks: VecDeque<Bytes>,
    queued: usize,
    full: bool,
    /// Whether the body is whole.
    finished: Option<bool>,
    closed: bool,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    changed: Notify,
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Takes the answer to one request, from any thread. Dropping it before
/// [`Exchange::finish`] breaks the answer off.
#[derive(Debug)]
pub struct Exchange(Arc<Shared>);

impl Exchange {
    /// Sends the status and headers. It comes first, once.
    pub fn respond<'a>(
        &self,
        status: u16,
        headers: impl IntoIterator<Item = (&'a [u8], &'a [u8])>,
    ) -> Result<(), ExchangeError> {
        let status = StatusCode::from_u16(status)
            .ok()
            .filter(|status| (200..600).contains(&status.as_u16()))
            .ok_or(ExchangeError::Invalid)?;
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let name = HeaderName::from_bytes(name).map_err(|_| ExchangeError::Invalid)?;
            let value = HeaderValue::from_bytes(value).map_err(|_| ExchangeError::Invalid)?;
            map.append(name, value);
        }
        self.change(|state| {
            if state.responded {
                return Err(ExchangeError::Invalid);
            }
            state.responded = true;
            state.head = Some((status, map));
            Ok(())
        })
    }

    /// Adds to the body. The bytes are always taken. False asks the writer to
    /// wait for [`Listener::writable`] before it sends more.
    pub fn write(&self, bytes: Vec<u8>) -> Result<bool, ExchangeError> {
        self.change(|state| {
            if !state.responded {
                return Err(ExchangeError::Invalid);
            }
            if !bytes.is_empty() {
                state.queued += bytes.len();
                state.chunks.push_back(bytes.into());
            }
            state.full = state.queued >= WINDOW;
            Ok(!state.full)
        })
    }

    /// Ends the answer. Unless it is `whole`, the page sees a failed request.
    pub fn finish(&self, whole: bool) -> Result<(), ExchangeError> {
        self.change(|state| {
            state.finished = Some(whole);
            Ok(())
        })
    }

    fn change<T>(
        &self,
        change: impl FnOnce(&mut State) -> Result<T, ExchangeError>,
    ) -> Result<T, ExchangeError> {
        let mut state = self.0.state();
        if state.closed || state.finished.is_some() {
            return Err(ExchangeError::Closed);
        }
        let result = change(&mut state)?;
        drop(state);
        self.0.changed.notify_one();
        Ok(result)
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        let _ = self.finish(false);
    }
}

struct Entry {
    origin: Origin,
    backend: Arc<dyn Backend>,
    open: Mutex<usize>,
    idle: Condvar,
    stop: watch::Sender<bool>,
}

static BACKENDS: RwLock<Vec<Arc<Entry>>> = RwLock::new(Vec::new());

/// Keeps a backend in place. Dropping it breaks off open requests and waits
/// until the backend has seen each of them close, so don't drop it in a call
/// from Vellium to the backend.
pub struct BackendGuard(Arc<Entry>);

impl std::fmt::Debug for BackendGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("BackendGuard").field(&self.0.origin).finish()
    }
}

/// Sends the requests that pages of `url`'s origin make to that origin to
/// `backend` instead of the network.
pub fn serve(url: &Url, backend: Arc<dyn Backend>) -> BackendGuard {
    let entry = Arc::new(Entry {
        origin: url.origin(),
        backend,
        open: Mutex::new(0),
        idle: Condvar::new(),
        stop: watch::Sender::new(false),
    });
    let mut backends = BACKENDS.write().unwrap_or_else(PoisonError::into_inner);
    backends.retain(|other| other.origin != entry.origin);
    backends.push(entry.clone());
    BackendGuard(entry)
}

impl Drop for BackendGuard {
    fn drop(&mut self) {
        BACKENDS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|entry| !Arc::ptr_eq(entry, &self.0));
        self.0.stop.send_replace(true);
        let mut open = self.0.open.lock().unwrap_or_else(PoisonError::into_inner);
        while *open > 0 {
            open = self
                .0
                .idle
                .wait(open)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// A request the backend has not seen yet.
pub(crate) struct Call(Open);

/// Counts as an open request until it is dropped.
struct Open(Arc<Entry>);

impl Drop for Open {
    fn drop(&mut self) {
        *self.0.open.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.idle.notify_all();
    }
}

pub(crate) fn find(url: &Url) -> Option<Call> {
    // Counted under the lock, so a guard that has removed its entry sees it.
    let backends = BACKENDS.read().unwrap_or_else(PoisonError::into_inner);
    let entry = backends.iter().find(|entry| entry.origin == url.origin())?;
    *entry.open.lock().unwrap_or_else(PoisonError::into_inner) += 1;
    Some(Call(Open(entry.clone())))
}

impl Call {
    pub(crate) async fn send(self, request: BackendRequest<'_>) -> Result<Answer, ()> {
        let shared = Arc::new(Shared::default());
        let stop = self.0.0.stop.subscribe();
        // From here on, dropping the answer closes the exchange.
        let mut answer = Answer {
            shared: shared.clone(),
            status: StatusCode::INTERNAL_SERVER_ERROR,
            headers: HeaderMap::new(),
            listener: None,
            stop,
            open: self.0,
        };
        let listener = answer.open.0.backend.request(request, Exchange(shared));
        answer.listener = Some(listener);
        let head = answer
            .next(|state| match state.head.take() {
                Some(head) => Some(Ok(Some(head))),
                None => Some(state.finished?.then_some(None).ok_or(())),
            })
            .await??;
        // An answer without a status is the app's mistake.
        if let Some((status, headers)) = head {
            answer.status = status;
            answer.headers = headers;
        }
        Ok(answer)
    }
}

/// What the backend answers. The fields drop in order: the backend hears that
/// the exchange is over before the request stops counting as open.
pub(crate) struct Answer {
    shared: Arc<Shared>,
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    listener: Option<Box<dyn Listener>>,
    stop: watch::Receiver<bool>,
    open: Open,
}

impl Answer {
    /// Waits until `take` finds something. Fails when the backend goes away.
    async fn next<T>(&mut self, take: impl Fn(&mut State) -> Option<T>) -> Result<T, ()> {
        loop {
            if let Some(value) = take(&mut self.shared.state()) {
                return Ok(value);
            }
            tokio::select! {
                () = self.shared.changed.notified() => {}
                () = stopped(&mut self.stop) => return Err(()),
            }
        }
    }

    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, ()> {
        let (chunk, resumed) = self
            .next(|state| {
                if let Some(chunk) = state.chunks.pop_front() {
                    state.queued -= chunk.len();
                    let resumed = state.full && state.queued <= WINDOW / 2;
                    state.full &= !resumed;
                    return Some((Ok(Some(chunk)), resumed));
                }
                let whole = state.finished?;
                Some((whole.then_some(None).ok_or(()), false))
            })
            .await?;
        if resumed && let Some(listener) = &self.listener {
            listener.writable();
        }
        chunk
    }

    /// Lets the backend finish an answer whose body nobody needs. To the
    /// backend that is not a cancelled request.
    pub(crate) fn discard(mut self) {
        tokio::spawn(async move { while let Ok(Some(_)) = self.chunk().await {} });
    }

    /// Resolves when the backend goes away.
    pub(crate) async fn stopped(&mut self) {
        stopped(&mut self.stop).await;
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    // The entry holds the sender and outlives the answer.
    let _ = stop.wait_for(|stop| *stop).await;
}

impl Drop for Answer {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.closed = true;
        state.chunks.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc::{Receiver, Sender, channel},
        time::Duration,
    };

    use super::*;
    use crate::{Allowlist, Event, Redirect, Request, Transport, fetch_blocking};

    const PATIENCE: Duration = Duration::from_secs(10);

    #[derive(Debug, PartialEq)]
    enum Seen {
        Writable,
        Closed,
    }

    struct Log(Sender<Seen>);

    impl Listener for Log {
        fn writable(&self) {
            self.0.send(Seen::Writable).unwrap();
        }
    }

    impl Drop for Log {
        fn drop(&mut self) {
            let _ = self.0.send(Seen::Closed);
        }
    }

    /// Hands each exchange to a function on a thread of its own.
    struct App<F>(F, Sender<Seen>);

    impl<F: Fn(String, Exchange) + Clone + Send + Sync + 'static> Backend for App<F> {
        fn request(&self, request: BackendRequest<'_>, exchange: Exchange) -> Box<dyn Listener> {
            let header = |name| {
                let value = request.headers.get(name);
                value.map_or("-", |value| value.to_str().unwrap())
            };
            let line = format!(
                "{} {} {} {} {}",
                request.method,
                request.url.path(),
                header("x-test"),
                header("cookie"),
                String::from_utf8_lossy(request.body),
            );
            let answer = self.0.clone();
            std::thread::spawn(move || answer(line, exchange));
            Box::new(Log(self.1.clone()))
        }
    }

    fn app(
        origin: &str,
        answer: impl Fn(String, Exchange) + Clone + Send + Sync + 'static,
    ) -> (Url, BackendGuard, Receiver<Seen>) {
        let url = Url::parse(origin).unwrap();
        let (sender, seen) = channel();
        let guard = serve(&url, Arc::new(App(answer, sender)));
        (url, guard, seen)
    }

    fn page(url: &Url) -> (Transport, Receiver<(u32, Event)>) {
        let (sender, events) = channel();
        let policy = Allowlist::new(&[], Some(url.clone()));
        (Transport::new(policy, sender), events)
    }

    fn request(url: &Url, method: &str, body: Option<&str>) -> Request {
        Request {
            url: url.clone(),
            method: method.into(),
            headers: vec![("X-Test".into(), "yes".into())],
            body: body.map(|body| body.as_bytes().to_vec().into()),
            redirect: Redirect::Follow,
            credentials: true,
            progress: false,
        }
    }

    fn head(events: &Receiver<(u32, Event)>) -> crate::Response {
        match events.recv_timeout(PATIENCE).unwrap().1 {
            Event::Headers(head) => head,
            event => panic!("{event:?}"),
        }
    }

    #[test]
    fn a_request_reaches_the_app_and_its_answer_the_page() {
        let (url, _guard, seen) = app("http://answers.test/", |line, exchange| {
            let headers: [(&[u8], &[u8]); 2] = [
                (b"Set-Cookie", b"token=42; HttpOnly; Path=/"),
                (b"X-Answer", b"b\xe5de"),
            ];
            exchange.respond(201, headers).unwrap();
            assert_eq!(exchange.respond(200, []), Err(ExchangeError::Invalid));
            assert_eq!(exchange.write(line.into_bytes()), Ok(true));
            exchange.finish(true).unwrap();
            assert_eq!(exchange.write(vec![1]), Err(ExchangeError::Closed));
        });
        let (mut transport, events) = page(&url);
        for (id, cookies) in [(1, "-"), (2, "token=42")] {
            let target = url.join("/notes?all#top").unwrap();
            transport.fetch(id, request(&target, "POST", Some("text")));
            let head = head(&events);
            assert_eq!(
                (head.status, head.status_text.as_str(), head.url.as_str()),
                (201, "Created", "http://answers.test/notes?all")
            );
            assert_eq!(head.headers, [("x-answer".into(), "både".into())]);
            transport.credit(id, 1024);
            let expected = format!("POST /notes yes {cookies} text");
            match events.recv_timeout(PATIENCE).unwrap().1 {
                Event::Chunk(bytes) => assert_eq!(String::from_utf8(bytes).unwrap(), expected),
                event => panic!("{event:?}"),
            }
            transport.credit(id, 1024);
            let event = events.recv_timeout(PATIENCE).unwrap().1;
            assert!(matches!(event, Event::End), "{event:?}");
            assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Closed);
        }
    }

    #[test]
    fn a_large_body_waits_for_its_reader() {
        let (url, _guard, seen) = app("http://large.test/", |_, exchange| {
            exchange.respond(200, []).unwrap();
            assert_eq!(exchange.write(vec![1; WINDOW]), Ok(false));
            exchange.write(vec![2; 1]).unwrap();
            exchange.finish(true).unwrap();
        });
        let policy = Allowlist::new(&[], Some(url.clone()));
        let (_, body) = fetch_blocking(policy, url, &|| false).unwrap();
        assert_eq!(body.len(), WINDOW + 1);
        assert_eq!(body.last(), Some(&2));
        assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Writable);
        assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Closed);
    }

    #[test]
    fn a_failed_answer_looks_like_a_failed_server() {
        let (url, _guard, _seen) = app("http://fails.test/", |line, exchange| {
            if line.contains("/late") {
                exchange.respond(200, []).unwrap();
            } else if line.contains("/empty") {
                exchange.finish(true).unwrap();
            }
        });
        let (mut transport, events) = page(&url);
        transport.fetch(1, request(&url.join("/empty").unwrap(), "HEAD", None));
        assert_eq!(head(&events).status, 500);
        let event = events.recv_timeout(PATIENCE).unwrap().1;
        assert!(matches!(event, Event::End), "{event:?}");
        transport.fetch(3, request(&url, "GET", None));
        let event = events.recv_timeout(PATIENCE).unwrap().1;
        assert!(matches!(event, Event::Error), "{event:?}");
        transport.fetch(2, request(&url.join("/late").unwrap(), "GET", None));
        assert_eq!(head(&events).status, 200);
        transport.credit(2, 1024);
        let event = events.recv_timeout(PATIENCE).unwrap().1;
        assert!(matches!(event, Event::Error), "{event:?}");
    }

    #[test]
    fn an_answer_without_a_body_is_not_a_cancelled_request() {
        let (sender, exchanges) = channel();
        let (url, _guard, seen) = app("http://bodiless.test/", move |line, exchange| {
            let location: [(&[u8], &[u8]); 1] = [(b"location", b"/moved")];
            if line.contains("/old") {
                exchange.respond(302, location).unwrap();
            } else {
                exchange.respond(204, []).unwrap();
            }
            sender.send(exchange).unwrap();
        });
        let (mut transport, events) = page(&url);
        transport.fetch(1, request(&url.join("/old").unwrap(), "GET", None));
        assert_eq!(head(&events).status, 204);
        let event = events.recv_timeout(PATIENCE).unwrap().1;
        assert!(matches!(event, Event::End), "{event:?}");
        for _ in 0..2 {
            let exchange = exchanges.recv_timeout(PATIENCE).unwrap();
            assert!(seen.recv_timeout(Duration::from_millis(50)).is_err());
            exchange.write(vec![1; WINDOW]).unwrap();
            assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Writable);
            exchange.finish(true).unwrap();
            assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Closed);
        }
    }

    #[test]
    fn a_cancelled_request_closes_its_exchange() {
        let (sender, exchanges) = channel();
        let (url, _guard, seen) = app("http://cancel.test/", move |_, exchange| {
            sender.send(exchange).unwrap();
        });
        let (mut transport, _events) = page(&url);
        transport.fetch(1, request(&url, "GET", None));
        let exchange = exchanges.recv_timeout(PATIENCE).unwrap();
        transport.cancel(1);
        assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Closed);
        assert_eq!(exchange.respond(200, []), Err(ExchangeError::Closed));
    }

    #[test]
    fn a_backend_that_goes_away_has_no_open_exchanges() {
        let (sender, exchanges) = channel();
        let (url, guard, seen) = app("http://gone.test/", move |line, exchange| {
            if line.contains("/stream") {
                exchange.respond(200, []).unwrap();
            }
            sender.send(exchange).unwrap();
        });
        let (mut transport, events) = page(&url);
        // One waits for the page to read, the other for its answer.
        transport.fetch(1, request(&url.join("/stream").unwrap(), "GET", None));
        assert_eq!(head(&events).status, 200);
        transport.fetch(2, request(&url, "GET", None));
        let open = [(); 2].map(|()| exchanges.recv_timeout(PATIENCE).unwrap());
        drop(guard);
        assert_eq!(
            [(); 2].map(|()| seen.try_recv().unwrap()),
            [Seen::Closed, Seen::Closed]
        );
        for exchange in open {
            assert_eq!(exchange.write(vec![1]), Err(ExchangeError::Closed));
        }
        for _ in 0..2 {
            let event = events.recv_timeout(PATIENCE).unwrap().1;
            assert!(matches!(event, Event::Error), "{event:?}");
        }
    }

    #[test]
    fn redirects_work_and_other_pages_do_not_reach_the_app() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}/", server.local_addr().unwrap());
        let (url, _guard, seen) = app(&origin, |line, exchange| {
            if line.contains("/old") {
                let headers: [(&[u8], &[u8]); 1] = [(b"location", b"/new")];
                exchange.respond(303, headers).unwrap();
            } else {
                exchange.respond(200, []).unwrap();
                exchange.write(line.into_bytes()).unwrap();
            }
            exchange.finish(true).unwrap();
        });
        let (mut transport, events) = page(&url);
        transport.fetch(1, request(&url.join("/old").unwrap(), "POST", Some("text")));
        let head = head(&events);
        assert!(head.redirected);
        assert_eq!(head.url, format!("{origin}new"));
        transport.credit(1, 1024);
        match events.recv_timeout(PATIENCE).unwrap().1 {
            Event::Chunk(bytes) => assert!(bytes.starts_with(b"GET /new yes ")),
            event => panic!("{event:?}"),
        }
        transport.credit(1, 1024);
        for _ in 0..2 {
            assert_eq!(seen.recv_timeout(PATIENCE).unwrap(), Seen::Closed);
        }

        // Allowed to connect there, but served by someone else.
        let visit = std::thread::spawn(move || drop(server.accept().unwrap()));
        let elsewhere = Url::parse("http://elsewhere.test/").unwrap();
        let policy = Allowlist::new(&["127.0.0.1".into()], Some(elsewhere));
        assert!(fetch_blocking(policy, url, &|| false).is_none());
        visit.join().unwrap();
        assert!(seen.try_recv().is_err());
    }
}
