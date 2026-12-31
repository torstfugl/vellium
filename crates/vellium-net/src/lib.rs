// SPDX-License-Identifier: MIT

//! Asynchronous HTTP and WebSocket transport for a document. The app can
//! answer its own origin's HTTP requests itself, see [`serve`]. IO workers only
//! send owned messages and never access a V8 isolate.

mod backend;
mod blocking;
mod files;
mod socket;
pub mod updater;

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, mpsc::Sender},
    time::Duration,
};

pub use backend::{
    Backend, BackendGuard, BackendRequest, Exchange, ExchangeError, Listener, serve,
};
pub use blocking::{Blocked, fetch_blocking, request_blocking};
pub use files::Listed;
pub use reqwest::{Method, header::HeaderMap};

use reqwest::{
    Client, StatusCode,
    cookie::{CookieStore, Jar},
    header,
};
use tokio::{sync::mpsc, task::JoinHandle};
use url::Url;
use vellium_types::file::{BlobData, FileError};

const MAX_REDIRECTS: usize = 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default)]
pub struct Allowlist {
    hosts: Vec<(Url, Option<u16>)>,
    origins: Vec<Url>,
    served: Option<Url>,
}

impl Allowlist {
    /// `served` is the document's URL when a live HTTP server provides its
    /// resources. Its origin is always allowed and has a cookie jar.
    pub fn new(entries: &[String], served: Option<Url>) -> Self {
        let mut policy = Self {
            served,
            ..Self::default()
        };
        for entry in entries {
            if entry.contains("://") {
                if let Ok(url) = Url::parse(entry)
                    && valid(&url)
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                {
                    policy.origins.push(url);
                }
            } else if !entry.contains(['/', '?', '#', '@', '\\'])
                && let Ok(url) = Url::parse(&format!("http://{entry}/"))
                && valid(&url)
            {
                // URL parsing drops an explicit default port. Preserve that
                // constraint so an allowlist entry ending in :80 stays exact.
                let authority = entry
                    .rsplit_once(']')
                    .map_or(entry.as_str(), |(_, suffix)| suffix);
                let port = authority
                    .rsplit_once(':')
                    .and_then(|(_, port)| port.parse().ok());
                policy.hosts.push((url, port));
            }
        }
        policy
    }

    pub fn permits(&self, url: &Url) -> bool {
        valid(url)
            && (self.hosts.iter().any(|(host, port)| {
                host.host() == url.host()
                    && port.is_none_or(|port| url.port_or_known_default() == Some(port))
            }) || self
                .origins
                .iter()
                .any(|origin| origin.origin() == url.origin())
                || self.served.as_ref().is_some_and(|served| {
                    let scheme = match url.scheme() {
                        "ws" => "http",
                        "wss" => "https",
                        scheme => scheme,
                    };
                    served.scheme() == scheme
                        && served.host() == url.host()
                        && served.port_or_known_default() == url.port_or_known_default()
                }))
    }

    fn serves(&self, url: &Url) -> bool {
        self.served
            .as_ref()
            .is_some_and(|served| served.origin() == url.origin())
    }

    /// The cookies of the app's own server. Other origins get none.
    fn cookies(&self, url: &Url) -> Option<&'static Jar> {
        self.serves(url).then(cookies)
    }
}

fn cookies() -> &'static Jar {
    static COOKIES: OnceLock<Jar> = OnceLock::new();
    COOKIES.get_or_init(Jar::default)
}

/// Stores a `Set-Cookie` value as if a response from `url` had carried it.
pub fn store_cookie(url: &Url, value: &str) {
    cookies().add_cookie_str(value, url);
}

fn valid(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "ws" | "wss")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

pub type Headers = Vec<(String, String)>;

#[derive(Debug)]
pub struct Request {
    pub url: Url,
    pub method: String,
    pub headers: Headers,
    pub body: Option<BlobData>,
    pub redirect: Redirect,
    /// Whether the served origin's cookies are sent and stored.
    pub credentials: bool,
    /// Whether [`Event::Uploaded`] tells how much of the body has left.
    pub progress: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Redirect {
    Follow,
    SameOrigin,
    Error,
    Manual,
}

#[derive(Debug)]
pub struct Response {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Headers,
    pub redirected: bool,
}

#[derive(Debug)]
pub enum Data {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Debug)]
pub enum Event {
    /// So many bytes of the request's body have gone to the connection.
    Uploaded(u64),
    Headers(Response),
    Chunk(Vec<u8>),
    End,
    /// The bytes that [`Transport::read_file`] asked for.
    Read(Vec<u8>),
    /// Some of the files that a folder holds.
    Listed(Vec<Listed>),
    Unreadable(FileError),
    Open(String),
    Message(Data),
    Sent(usize),
    Close {
        code: u16,
        reason: String,
        clean: bool,
    },
    Error,
}

type EventWaker = dyn Fn() + Send + Sync;
type EventPacket = (u32, Event);

#[derive(Clone)]
struct Events {
    sender: Sender<EventPacket>,
    waker: Arc<OnceLock<Box<EventWaker>>>,
}

impl std::fmt::Debug for Events {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Events").finish_non_exhaustive()
    }
}

impl Events {
    fn send(&self, event: EventPacket) -> Result<(), std::sync::mpsc::SendError<EventPacket>> {
        self.sender.send(event)?;
        if let Some(wake) = self.waker.get() {
            wake();
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Command {
    Credit(usize),
    Send(Data),
    Close(u16, String),
}

#[derive(Debug)]
struct Transfer {
    commands: mpsc::UnboundedSender<Command>,
    worker: JoinHandle<()>,
}

#[derive(Debug)]
pub struct Transport {
    policy: Allowlist,
    events: Events,
    transfers: HashMap<u32, Transfer>,
}

impl Transport {
    pub fn new(policy: Allowlist, sender: Sender<(u32, Event)>) -> Self {
        Self {
            policy,
            events: Events {
                sender,
                waker: Arc::default(),
            },
            transfers: HashMap::new(),
        }
    }

    /// Wake the consumer after publishing a packet, including transfers
    /// started before the callback was registered.
    pub fn set_waker(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.events.waker.set(Box::new(wake));
    }

    pub fn active(&self) -> bool {
        !self.transfers.is_empty()
    }

    pub fn fetch(&mut self, id: u32, request: Request) {
        let policy = self.policy.clone();
        self.start(id, |events, commands| async move {
            if fetch(policy, request, &events, id, commands).await.is_err() {
                let _ = events.send((id, Event::Error));
            }
        });
    }

    pub fn socket(&mut self, id: u32, url: Url, origin: String, protocols: Vec<String>) {
        let policy = self.policy.clone();
        self.start(id, |events, commands| async move {
            if !policy.permits(&url)
                || socket::run(url, origin, protocols, &events, id, commands)
                    .await
                    .is_err()
            {
                let _ = events.send((id, Event::Error));
                let _ = events.send((
                    id,
                    Event::Close {
                        code: 1006,
                        reason: String::new(),
                        clean: false,
                    },
                ));
            }
        });
    }

    fn start<F>(&mut self, id: u32, run: impl FnOnce(Events, mpsc::UnboundedReceiver<Command>) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        if let Some(runtime) = shared_runtime() {
            let (commands, receiver) = mpsc::unbounded_channel();
            let worker = runtime.spawn(run(self.events.clone(), receiver));
            self.transfers.insert(id, Transfer { commands, worker });
        } else {
            let _ = self.events.send((id, Event::Error));
        }
    }

    pub fn credit(&self, id: u32, bytes: usize) {
        self.command(id, Command::Credit(bytes));
    }

    pub fn send(&self, id: u32, data: Data) {
        self.command(id, Command::Send(data));
    }

    pub fn close(&self, id: u32, code: u16, reason: String) {
        self.command(id, Command::Close(code, reason));
    }

    fn command(&self, id: u32, command: Command) {
        if let Some(transfer) = self.transfers.get(&id) {
            let _ = transfer.commands.send(command);
        }
    }

    pub fn cancel(&mut self, id: u32) {
        if let Some(transfer) = self.transfers.remove(&id) {
            transfer.worker.abort();
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        for transfer in self.transfers.values() {
            transfer.worker.abort();
        }
    }
}

/// The I/O runtime shared by the network transport and native modules.
pub fn shared_runtime() -> Option<tokio::runtime::Handle> {
    vellium_native::shared_runtime()
}

/// Reading the system's certificates takes a noticeable part of a start, so a
/// page that only talks to its own server over HTTP does without them.
fn client(tls: bool) -> Result<&'static Client, ()> {
    static PLAIN: OnceLock<Option<Client>> = OnceLock::new();
    static TLS: OnceLock<Option<Client>> = OnceLock::new();
    let client = if tls { &TLS } else { &PLAIN };
    client
        .get_or_init(|| {
            Client::builder()
                .tls_built_in_native_certs(tls)
                .no_proxy()
                .connect_timeout(CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
        .ok_or(())
}

/// A response whose head has arrived.
enum Answer {
    Network(reqwest::Response),
    Backend(backend::Answer),
}

impl Answer {
    fn status(&self) -> StatusCode {
        match self {
            Self::Network(response) => response.status(),
            Self::Backend(answer) => answer.status,
        }
    }

    fn headers(&self) -> &header::HeaderMap {
        match self {
            Self::Network(response) => response.headers(),
            Self::Backend(answer) => &answer.headers,
        }
    }

    async fn chunk(&mut self) -> Result<Option<bytes::Bytes>, ()> {
        match self {
            Self::Network(response) => response.chunk().await.map_err(|_| ()),
            Self::Backend(answer) => answer.chunk().await,
        }
    }

    /// Drops a response whose body the page does not get.
    fn discard(self) {
        if let Self::Backend(answer) = self {
            answer.discard();
        }
    }

    /// The page's next command. Fails when the backend goes away meanwhile.
    async fn command(
        &mut self,
        commands: &mut mpsc::UnboundedReceiver<Command>,
    ) -> Result<Option<Command>, ()> {
        match self {
            Self::Network(_) => Ok(commands.recv().await),
            Self::Backend(answer) => tokio::select! {
                command = commands.recv() => Ok(command),
                () = answer.stopped() => Err(()),
            },
        }
    }
}

async fn fetch(
    policy: Allowlist,
    request: Request,
    events: &Events,
    id: u32,
    mut commands: mpsc::UnboundedReceiver<Command>,
) -> Result<(), ()> {
    let mut method = Method::from_bytes(request.method.as_bytes()).map_err(|_| ())?;
    let mut body = request.body;
    let mut url = request.url;
    let mut headers = header::HeaderMap::new();
    for (name, value) in request.headers {
        let name = header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| ())?;
        if matches!(
            name,
            header::HOST
                | header::CONTENT_LENGTH
                | header::TRANSFER_ENCODING
                | header::CONNECTION
                | header::UPGRADE
                | header::PROXY_AUTHORIZATION
                | header::COOKIE
        ) {
            continue;
        }
        let bytes = value
            .chars()
            .map(|ch| u8::try_from(u32::from(ch)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ())?;
        headers.append(
            name,
            header::HeaderValue::from_bytes(&bytes).map_err(|_| ())?,
        );
    }
    for hop in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") || !policy.permits(&url) {
            return Err(());
        }
        url.set_fragment(None);
        let mut sent = headers.clone();
        let jar = policy.cookies(&url).filter(|_| request.credentials);
        if let Some(cookies) = jar.and_then(|jar| jar.cookies(&url)) {
            sent.insert(header::COOKIE, cookies);
        }
        let backend = policy.serves(&url).then(|| backend::find(&url)).flatten();
        let mut response = if let Some(call) = backend {
            sent.entry(header::ACCEPT)
                .or_insert(header::HeaderValue::from_static("*/*"));
            // The app's own code gets a body whole.
            let whole = match &body {
                Some(data) => files::whole(data.clone()).await.map_err(|_| ())?,
                None => Default::default(),
            };
            let answer = call.send(BackendRequest {
                method: &method,
                url: &url,
                headers: &sent,
                body: &whole,
            });
            if request.progress && body.is_some() {
                let sent = Event::Uploaded(whole.len() as u64);
                events.send((id, sent)).map_err(|_| ())?;
            }
            Answer::Backend(answer.await?)
        } else {
            let mut outgoing = client(url.scheme() != "http")?
                .request(method.clone(), url.clone())
                .headers(sent);
            if let Some(body) = &body {
                let follower = request.progress.then(|| (events.clone(), id));
                outgoing = outgoing.body(files::upload(body.clone(), follower));
            }
            Answer::Network(outgoing.send().await.map_err(|_| ())?)
        };
        if let Some(jar) = jar {
            let mut received = response.headers().get_all(header::SET_COOKIE).iter();
            jar.set_cookies(&mut received, &url);
        }
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
            && let Some(location) = response.headers().get(header::LOCATION)
        {
            match request.redirect {
                Redirect::Error => return Err(()),
                Redirect::Manual => {
                    events
                        .send((
                            id,
                            Event::Headers(Response {
                                url: String::new(),
                                status: 0,
                                status_text: String::new(),
                                headers: Vec::new(),
                                redirected: false,
                            }),
                        ))
                        .map_err(|_| ())?;
                    return events.send((id, Event::End)).map_err(|_| ());
                }
                Redirect::Follow | Redirect::SameOrigin => {}
            }
            let next = url
                .join(location.to_str().map_err(|_| ())?)
                .map_err(|_| ())?;
            if next.origin() != url.origin() {
                if request.redirect == Redirect::SameOrigin {
                    return Err(());
                }
                headers.remove(header::AUTHORIZATION);
                headers.remove(header::COOKIE);
            }
            if (matches!(status.as_u16(), 301 | 302) && method == Method::POST)
                || (status.as_u16() == 303 && !matches!(method, Method::GET | Method::HEAD))
            {
                method = Method::GET;
                body = None;
                for name in [
                    header::CONTENT_TYPE,
                    header::CONTENT_ENCODING,
                    header::CONTENT_LANGUAGE,
                    header::CONTENT_LOCATION,
                ] {
                    headers.remove(name);
                }
            }
            url = next;
            response.discard();
            continue;
        }
        let headers = response
            .headers()
            .iter()
            .filter(|(name, _)| !matches!(**name, header::SET_COOKIE))
            .map(|(name, value)| {
                (
                    name.to_string(),
                    value.as_bytes().iter().copied().map(char::from).collect(),
                )
            })
            .collect();
        events
            .send((
                id,
                Event::Headers(Response {
                    url: url.to_string(),
                    status: status.as_u16(),
                    status_text: status.canonical_reason().unwrap_or_default().to_owned(),
                    headers,
                    redirected: hop != 0,
                }),
            ))
            .map_err(|_| ())?;
        if method != Method::HEAD && !matches!(status.as_u16(), 204 | 205 | 304) {
            let mut chunk = Default::default();
            while let Some(Command::Credit(bytes)) = response.command(&mut commands).await? {
                if bytes == 0 {
                    continue;
                }
                if !send_chunk(&mut response, &mut chunk, bytes, events, id).await? {
                    break;
                }
            }
        } else {
            response.discard();
        }
        return events.send((id, Event::End)).map_err(|_| ());
    }
    Err(())
}

async fn send_chunk(
    response: &mut Answer,
    chunk: &mut bytes::Bytes,
    credit: usize,
    events: &Events,
    id: u32,
) -> Result<bool, ()> {
    while chunk.is_empty() {
        let Some(next) = response.chunk().await? else {
            return Ok(false);
        };
        *chunk = next;
    }
    let bytes = chunk.split_to(credit.min(chunk.len())).to_vec();
    events.send((id, Event::Chunk(bytes))).map_err(|_| ())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfers_run_on_the_native_io_runtime() {
        let (events, _receiver) = std::sync::mpsc::channel();
        let mut transport = Transport::new(Allowlist::default(), events);
        let (sender, receiver) = std::sync::mpsc::channel();
        transport.start(1, move |_, _| async move {
            sender.send(tokio::runtime::Handle::current().id()).unwrap();
        });
        let worker = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(worker, vellium_native::shared_runtime().unwrap().id());
        assert_eq!(worker, shared_runtime().unwrap().id());
    }

    #[test]
    fn egress_policy_requires_exact_hosts_and_respects_explicit_origins() {
        let dev = Url::parse("http://localhost:5173/index.html").unwrap();
        let policy = Allowlist::new(
            &[
                "api.acme.dev".into(),
                "wss://events.acme.dev".into(),
                "limited.acme.dev:80".into(),
            ],
            Some(dev),
        );
        for allowed in [
            "https://api.acme.dev/v1",
            "wss://events.acme.dev/stream",
            "http://limited.acme.dev/x",
            "ws://localhost:5173/socket",
        ] {
            assert!(policy.permits(&Url::parse(allowed).unwrap()), "{allowed}");
        }
        for denied in [
            "https://api.acme.dev.evil.test",
            "https://sub.api.acme.dev",
            "https://events.acme.dev",
            "wss://events.acme.dev:1234",
            "https://limited.acme.dev",
            "ws://localhost:5174",
            "http://user@api.acme.dev/",
            "ftp://api.acme.dev/file",
        ] {
            assert!(!policy.permits(&Url::parse(denied).unwrap()), "{denied}");
        }
    }

    /// Answers each request with a cookie and the cookies it carried.
    fn cookie_server() -> Url {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let cookie = BufReader::new(&stream)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|line| !line.is_empty())
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("cookie: ")
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                let head = "HTTP/1.1 200 OK\r\nset-cookie: token=42; HttpOnly; Path=/\r\nconnection: close";
                write!(
                    stream,
                    "{head}\r\ncontent-length: {}\r\n\r\n{cookie}",
                    cookie.len()
                )
                .unwrap();
            }
        });
        Url::parse(&format!("http://{address}/")).unwrap()
    }

    #[test]
    fn only_the_served_origin_keeps_cookies() {
        let get = |policy: &Allowlist, url: &Url| {
            let (head, body) = fetch_blocking(policy.clone(), url.clone(), &|| false).unwrap();
            assert!(head.headers.iter().all(|(name, _)| name != "set-cookie"));
            String::from_utf8(body).unwrap()
        };
        let page = cookie_server();
        let served = Allowlist::new(&[], Some(page.clone()));
        assert_eq!(get(&served, &page), "");
        assert_eq!(get(&served, &page.join("/image.png").unwrap()), "token=42");

        let stored = cookie_server();
        store_cookie(&stored, "given=1; HttpOnly; Path=/");
        let served = Allowlist::new(&[], Some(stored.clone()));
        assert!(get(&served, &stored).contains("given=1"));

        // An allowlisted host shares neither the page's cookies nor its own.
        let other = cookie_server();
        let allowed = Allowlist::new(&[other.origin().ascii_serialization()], Some(page));
        assert_eq!(get(&allowed, &other), "");
        assert_eq!(get(&allowed, &other), "");
    }
}
