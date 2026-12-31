// SPDX-License-Identifier: MIT
//! Reads files of the user on IO workers, for scripts and for uploads.

use std::{
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
};

use bytes::Bytes;
use http_body::{Frame, SizeHint};
use tokio::sync::{Semaphore, mpsc};
use vellium_types::file::{BlobData, BlobPart, BlobReader, DiskFile, FileError};

use crate::{Command, Event, Events, Response, Transport};

/// How much of a file an upload holds in memory at once, twice.
const UPLOAD_CHUNK: u64 = 256 * 1024;
/// The same where a page shows how the upload goes.
const FOLLOWED_CHUNK: u64 = 64 * 1024;
/// How many files of a folder come in one event.
const LISTED: usize = 512;
/// How many reads run at once. A page may ask for thousands of files.
const READS: usize = 8;

/// A file in a folder.
#[derive(Debug)]
pub struct Listed {
    pub file: Arc<DiskFile>,
    /// Its path from the folder that the user chose, when it was asked for.
    pub path: String,
}

/// Runs work that waits for the disk.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
) -> Result<T, FileError> {
    static TURNS: OnceLock<Semaphore> = OnceLock::new();
    let _turn = TURNS.get_or_init(|| Semaphore::new(READS)).acquire().await;
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or(Err(FileError::NotReadable))
}

pub(crate) async fn whole(data: BlobData) -> Result<Arc<[u8]>, FileError> {
    if data.in_memory() {
        return data.read_all();
    }
    on_disk(move || data.read_all()).await
}

/// A request body that reads its files while it is sent.
struct Upload {
    chunks: mpsc::Receiver<Result<Vec<u8>, FileError>>,
    size: u64,
    left: u64,
    /// Who hears how much of it has gone to the connection.
    follower: Option<(Events, u32)>,
    told: u64,
}

pub(crate) fn upload(data: BlobData, follower: Option<(Events, u32)>) -> reqwest::Body {
    if let ([BlobPart::Bytes(bytes)], None) = (&data.0[..], &follower) {
        return Bytes::from_owner(bytes.clone()).into();
    }
    let size = data.len();
    let chunk = match follower {
        Some(_) => FOLLOWED_CHUNK,
        None => UPLOAD_CHUNK,
    };
    let (sender, chunks) = mpsc::channel(1);
    tokio::task::spawn_blocking(move || {
        for chunk in BlobReader::new(data, chunk) {
            if sender.blocking_send(chunk).is_err() {
                break;
            }
        }
    });
    reqwest::Body::wrap(Upload {
        chunks,
        size,
        left: size,
        follower,
        told: 0,
    })
}

impl Upload {
    fn tell(&mut self) {
        let sent = self.size - self.left;
        if let Some((events, id)) = &self.follower
            && sent > self.told
        {
            self.told = sent;
            let _ = events.send((*id, Event::Uploaded(sent)));
        }
    }
}

/// The connection drops a body once it has written all of it.
impl Drop for Upload {
    fn drop(&mut self) {
        if self.left == 0 {
            self.tell();
        }
    }
}

impl http_body::Body for Upload {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        // The connection asks for a part when it has room, so all before it left.
        if self.left != 0 {
            self.tell();
        }
        self.chunks.poll_recv(context).map(|chunk| {
            Some(match chunk? {
                Ok(chunk) => {
                    self.left = self.left.saturating_sub(chunk.len() as u64);
                    Ok(Frame::data(chunk.into()))
                }
                Err(error) => Err(std::io::Error::other(error.name())),
            })
        })
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

impl Transport {
    /// Sends the bytes of a file from `start` to `end` as one event.
    pub fn read_file(&mut self, id: u32, file: Arc<DiskFile>, start: u64, end: u64) {
        self.start(id, move |events, _| async move {
            let bytes = on_disk(move || {
                let length = end.saturating_sub(start);
                let bytes = file.read(start, length)?;
                (bytes.len() as u64 == length)
                    .then_some(bytes)
                    .ok_or(FileError::NotReadable)
            });
            let _ = events.send((id, bytes.await.map_or_else(Event::Unreadable, Event::Read)));
        });
    }

    /// Sends a file again as it is now.
    pub fn renew_file(&mut self, id: u32, file: Arc<DiskFile>) {
        self.start(id, move |events, _| async move {
            let event = match on_disk(move || file.again()).await {
                Ok(file) => Event::Listed(vec![Listed {
                    file: file.into(),
                    path: String::new(),
                }]),
                Err(error) => Event::Unreadable(error),
            };
            let _ = events.send((id, event));
            let _ = events.send((id, Event::End));
        });
    }

    /// Sends what a folder holds, or with `deep` every file below it, in
    /// several events, as there can be very many. Each further one waits until
    /// the page asks for it with a credit, so it can do other things between.
    pub fn list_folder(&mut self, id: u32, folder: Arc<DiskFile>, deep: bool) {
        self.start(id, move |events, mut commands| async move {
            let sender = events.clone();
            let listed = on_disk(move || {
                let mut batch = Vec::new();
                let mut found = |file: DiskFile, path| {
                    batch.push(Listed {
                        file: file.into(),
                        path,
                    });
                    batch.len() < LISTED || {
                        let files = std::mem::take(&mut batch);
                        sender.send((id, Event::Listed(files))).is_ok()
                            && commands.blocking_recv().is_some()
                    }
                };
                if deep {
                    folder.walk(found)?;
                } else {
                    for entry in folder.entries()? {
                        if !found(entry, String::new()) {
                            break;
                        }
                    }
                }
                if !batch.is_empty() {
                    let _ = sender.send((id, Event::Listed(batch)));
                }
                Ok(())
            });
            let end = listed.await.map_or_else(Event::Unreadable, |()| Event::End);
            let _ = events.send((id, end));
        });
    }

    /// Answers a request with data that has to be read from disk.
    pub fn answer(&mut self, id: u32, response: Response, data: BlobData) {
        self.start(id, move |events, mut commands| async move {
            if events.send((id, Event::Headers(response))).is_err() {
                return;
            }
            let mut reader = BlobReader::new(data, 0);
            while let Some(Command::Credit(limit)) = commands.recv().await {
                reader.limit = limit as u64;
                let read = on_disk(move || {
                    let chunk = reader.next().transpose()?;
                    Ok((reader, chunk))
                });
                let event = match read.await {
                    Ok((rest, Some(chunk))) => {
                        reader = rest;
                        Event::Chunk(chunk)
                    }
                    Ok((_, None)) => break,
                    Err(_) => {
                        let _ = events.send((id, Event::Error));
                        return;
                    }
                };
                if events.send((id, event)).is_err() {
                    return;
                }
            }
            let _ = events.send((id, Event::End));
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Read, path::PathBuf, sync::mpsc, time::Duration};

    use url::Url;

    use super::*;
    use crate::{Allowlist, Redirect, Request};

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vellium-net-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn next(events: &mpsc::Receiver<(u32, Event)>) -> Event {
        events.recv_timeout(Duration::from_secs(10)).unwrap().1
    }

    #[test]
    fn files_are_read_and_folders_listed_on_workers() {
        let root = folder("list");
        for index in 0..LISTED + 3 {
            fs::write(root.join(format!("{index}.txt")), index.to_string()).unwrap();
        }
        let (sender, events) = mpsc::channel();
        let mut transport = Transport::new(Allowlist::default(), sender);
        let given = Arc::new(DiskFile::new(&root).unwrap());
        for deep in [false, true] {
            transport.list_folder(1, given.clone(), deep);
            let mut sizes = Vec::new();
            loop {
                match next(&events) {
                    Event::Listed(files) => {
                        assert!(files.iter().all(|listed| listed.path.is_empty() != deep));
                        sizes.push(files.len());
                        if files.len() == LISTED {
                            let next = events.recv_timeout(Duration::from_millis(20));
                            assert!(next.is_err(), "the next batch waits");
                            transport.credit(1, 1);
                        }
                    }
                    Event::End => break,
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(sizes, [LISTED, 3]);
        }

        let path = root.join("2.txt");
        fs::write(&path, "0123456789").unwrap();
        let file = Arc::new(DiskFile::new(&path).unwrap());
        transport.read_file(2, file.clone(), 3, 6);
        assert!(matches!(next(&events), Event::Read(bytes) if bytes == b"345"));
        transport.read_file(3, file.clone(), 3, 60);
        assert!(matches!(
            next(&events),
            Event::Unreadable(FileError::NotReadable)
        ));

        let head = Response {
            url: String::new(),
            status: 200,
            status_text: "OK".into(),
            headers: Vec::new(),
            redirected: false,
        };
        let data = BlobData(vec![BlobPart::File {
            file: file.clone(),
            start: 1,
            end: 8,
        }]);
        transport.answer(4, head, data);
        assert!(matches!(next(&events), Event::Headers(_)));
        let mut body = Vec::new();
        loop {
            transport.credit(4, 3);
            match next(&events) {
                Event::Chunk(bytes) => {
                    assert!(bytes.len() <= 3);
                    body.extend(bytes);
                }
                Event::End => break,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(body, b"1234567");

        fs::remove_file(&path).unwrap();
        transport.renew_file(5, file);
        assert!(matches!(
            next(&events),
            Event::Unreadable(FileError::NotFound)
        ));
        fs::remove_dir_all(root).unwrap();
    }

    /// Takes one request and gives back its head and body.
    fn receiver() -> (Url, std::thread::JoinHandle<(String, Vec<u8>)>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            // A request whose file is gone can end before it says anything.
            while !head.ends_with("\r\n\r\n") && reader.read_line(&mut head).unwrap_or(0) != 0 {}
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .and_then(|length| length.parse().ok())
                .unwrap_or(0);
            let mut body = Vec::new();
            let _ = reader.take(length).read_to_end(&mut body);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
            (head, body)
        });
        (url, server)
    }

    #[test]
    fn an_upload_streams_its_files_with_their_length() {
        let root = folder("upload");
        let path = root.join("big.bin");
        let contents: Vec<u8> = (0..700_000u32).map(|index| index as u8).collect();
        fs::write(&path, &contents).unwrap();
        let file = Arc::new(DiskFile::new(&path).unwrap());
        let data = BlobData(vec![
            BlobPart::Bytes(b"start"[..].into()),
            BlobPart::File {
                file,
                start: 0,
                end: contents.len() as u64,
            },
        ]);
        let send = |url: &Url, data: BlobData, progress| {
            let (sender, events) = mpsc::channel();
            let mut transport = Transport::new(Allowlist::new(&[], Some(url.clone())), sender);
            let request = Request {
                url: url.clone(),
                method: "POST".into(),
                headers: Vec::new(),
                body: Some(data),
                redirect: Redirect::Follow,
                credentials: false,
                progress,
            };
            transport.fetch(1, request);
            let mut sent = Vec::new();
            loop {
                match next(&events) {
                    Event::Uploaded(bytes) => sent.push(bytes),
                    event => return (event, sent),
                }
            }
        };
        for progress in [false, true] {
            let (url, server) = receiver();
            let (event, sent) = send(&url, data.clone(), progress);
            assert!(matches!(event, Event::Headers(_)));
            assert_eq!(sent.last(), progress.then_some(&700_005));
            assert!(sent.is_sorted_by(|a, b| a < b), "{sent:?}");
            let (head, body) = server.join().unwrap();
            assert!(head.contains("content-length: 700005\r\n"), "{head}");
            assert_eq!(body, [b"start", &contents[..]].concat());
        }

        fs::remove_file(&path).unwrap();
        let (url, server) = receiver();
        assert!(matches!(send(&url, data, true).0, Event::Error));
        server.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_page_hears_how_much_of_a_body_has_left() {
        const SIZE: usize = 3 * 1024 * 1024;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", server.local_addr().unwrap())).unwrap();
        let reader = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut received = Vec::new();
            let mut part = vec![0; 64 * 1024];
            loop {
                let count = stream.read(&mut part).unwrap();
                received.extend_from_slice(&part[..count]);
                let head = received.windows(4).position(|end| end == b"\r\n\r\n");
                if head.is_some_and(|head| received.len() == head + 4 + SIZE) {
                    let head = String::from_utf8_lossy(&received[..head.unwrap()]).to_lowercase();
                    std::io::Write::write_all(&mut stream, b"HTTP/1.1 204 No Content\r\n\r\n")
                        .unwrap();
                    return head;
                }
            }
        });
        let (sender, events) = mpsc::channel();
        let mut transport = Transport::new(Allowlist::new(&[], Some(url.clone())), sender);
        transport.fetch(
            1,
            Request {
                url,
                method: "POST".into(),
                headers: Vec::new(),
                body: Some(BlobData(vec![BlobPart::Bytes(vec![7; SIZE].into())])),
                redirect: Redirect::Follow,
                credentials: true,
                progress: true,
            },
        );
        let mut sent = Vec::new();
        let status = loop {
            match events.recv_timeout(Duration::from_secs(10)).unwrap().1 {
                Event::Uploaded(bytes) => sent.push(bytes),
                Event::Headers(response) => break response.status,
                event => panic!("{event:?}"),
            }
        };
        assert_eq!(status, 204);
        assert!(
            sent.len() > 10 && sent.is_sorted_by(|a, b| a < b),
            "{sent:?}"
        );
        assert_eq!(sent.last(), Some(&(SIZE as u64)));
        // The size is known, so servers that refuse chunked bodies take it.
        let head = reader.join().unwrap();
        assert!(head.contains(&format!("content-length: {SIZE}")), "{head}");
    }
}
