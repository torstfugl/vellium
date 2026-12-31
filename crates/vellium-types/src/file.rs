// SPDX-License-Identifier: MIT
//! Files of the user that a page holds. A page gets no paths, and a file is
//! read only when a script asks for its contents.

use std::{
    borrow::Cow,
    ffi::OsString,
    fs, io,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Why a file cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// It is not there any more, or it is a folder.
    NotFound,
    /// It changed after the page got it, or the user may not read it.
    NotReadable,
}

impl FileError {
    /// The name of the `DOMException` that a page gets.
    pub fn name(self) -> &'static str {
        match self {
            Self::NotFound => "NotFoundError",
            Self::NotReadable => "NotReadableError",
        }
    }
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::NotFound
        } else {
            Self::NotReadable
        }
    }
}

/// The MIME type that the name of a file stands for, or nothing.
pub fn mime_type(path: &Path) -> &'static str {
    let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
    // What Chromium itself knows by another name than the table.
    match extension.to_str() {
        Some("mjs") => "text/javascript",
        Some("m4a") => "audio/x-m4a",
        Some("m4v") => "video/mp4",
        Some("woff") => "font/woff",
        _ => mime_guess::from_path(path).first_raw().unwrap_or_default(),
    }
}

/// A file or folder that the user gave to a page, with the size and time it
/// had then. One that a page only saw in a listing has neither yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskFile {
    dir: Arc<Path>,
    name: OsString,
    folder: bool,
    size: u64,
    modified: Option<SystemTime>,
}

impl DiskFile {
    /// Follows a link, as the user chose it.
    pub fn new(path: &Path) -> io::Result<Self> {
        let (dir, name) = match (path.parent(), path.file_name()) {
            (Some(dir), Some(name)) => (Arc::from(dir), name.to_owned()),
            // The root of a file system has no name of its own.
            _ => (Arc::from(path), OsString::new()),
        };
        Self::with_metadata(dir, name, &fs::metadata(path)?)
    }

    fn with_metadata(dir: Arc<Path>, name: OsString, metadata: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            dir,
            name,
            folder: metadata.is_dir(),
            size: metadata.len(),
            modified: Some(metadata.modified()?),
        })
    }

    pub fn path(&self) -> PathBuf {
        if self.name.is_empty() {
            self.dir.to_path_buf()
        } else {
            self.dir.join(&self.name)
        }
    }

    pub fn name(&self) -> Cow<'_, str> {
        self.name.to_string_lossy()
    }

    pub fn mime(&self) -> &'static str {
        mime_type(Path::new(&self.name))
    }

    pub fn is_folder(&self) -> bool {
        self.folder
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn last_modified_ms(&self) -> f64 {
        let Some(modified) = self.modified else {
            return 0.0;
        };
        match modified.duration_since(UNIX_EPOCH) {
            Ok(after) => after.as_millis() as f64,
            Err(before) => -(before.duration().as_millis() as f64),
        }
    }

    /// The same file as it is now.
    pub fn again(&self) -> Result<Self, FileError> {
        let metadata = fs::metadata(self.path())?;
        if metadata.is_dir() != self.folder {
            return Err(FileError::NotFound);
        }
        Ok(Self::with_metadata(
            self.dir.clone(),
            self.name.clone(),
            &metadata,
        )?)
    }

    /// Reads up to `limit` bytes from `start`, unless the file changed.
    pub fn read(&self, start: u64, limit: u64) -> Result<Vec<u8>, FileError> {
        let path = self.path();
        // A look before opening, which would wait for a writer on a pipe.
        let metadata = fs::metadata(&path)?;
        if self.folder || metadata.is_dir() {
            return Err(FileError::NotFound);
        }
        if !metadata.is_file()
            || metadata.len() != self.size
            || metadata.modified().ok() != self.modified
        {
            return Err(FileError::NotReadable);
        }
        let length = limit.min(self.size.saturating_sub(start));
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(usize::try_from(length).map_err(|_| FileError::NotReadable)?)
            .map_err(|_| FileError::NotReadable)?;
        let mut file = fs::File::open(&path)?;
        file.seek(SeekFrom::Start(start))?;
        file.take(length).read_to_end(&mut bytes)?;
        if bytes.len() as u64 == length {
            Ok(bytes)
        } else {
            Err(FileError::NotReadable)
        }
    }

    /// What a folder holds, in the order of the file system and without links,
    /// which could lead out of what the user gave.
    pub fn entries(&self) -> Result<Vec<Self>, FileError> {
        let mut entries = Vec::new();
        self.each_entry(|entry, link| {
            if !link {
                entries.push(entry);
            }
            true
        })?;
        Ok(entries)
    }

    /// Gives `each` what a folder holds and whether it is a link, until it
    /// is false.
    fn each_entry(&self, mut each: impl FnMut(Self, bool) -> bool) -> Result<(), FileError> {
        let dir: Arc<Path> = self.path().into();
        for entry in fs::read_dir(&dir)?.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let link = kind.is_symlink();
            let folder = kind.is_dir() || link && entry.path().is_dir();
            if !folder && !link && !kind.is_file() {
                continue;
            }
            let entry = Self {
                dir: dir.clone(),
                name: entry.file_name(),
                folder,
                size: 0,
                modified: None,
            };
            if !each(entry, link) {
                break;
            }
        }
        Ok(())
    }

    /// Gives `found` every file below a folder with its path from there, in
    /// Chromium's order: the files of a folder come before those of its
    /// folders, and the last folder comes first. Stops when `found` is false.
    pub fn walk(&self, mut found: impl FnMut(Self, String) -> bool) -> Result<(), FileError> {
        let path = self.path();
        if !fs::metadata(&path)?.is_dir() {
            return Err(FileError::NotFound);
        }
        // Chromium finds nothing in a folder that is itself a link.
        if fs::symlink_metadata(&path)?.is_symlink() {
            return Ok(());
        }
        let mut seen = Seen::new(&path);
        let mut folders = vec![(self.clone(), Some(self.name().into_owned()))];
        let mut wanted = true;
        while wanted && let Some((folder, prefix)) = folders.pop() {
            // One that may not be read is left out.
            let _ = folder.each_entry(|entry, link| {
                if entry.folder {
                    // Chromium goes through a folder once, and gives nothing
                    // that it finds by a link.
                    if seen.first(&entry, link) {
                        let prefix = prefix.as_ref().filter(|_| !link);
                        let path = prefix.map(|prefix| format!("{prefix}/{}", entry.name()));
                        folders.push((entry, path));
                    }
                } else if let Some(prefix) = prefix.as_ref().filter(|_| !link)
                    && let Ok(file) = entry.again()
                {
                    let path = format!("{prefix}/{}", file.name());
                    wanted = found(file, path);
                }
                wanted
            });
        }
        Ok(())
    }
}

/// The folders that a walk came upon.
#[cfg(unix)]
struct Seen {
    root: Option<PathBuf>,
    folders: std::collections::HashSet<(u64, u64)>,
}
#[cfg(not(unix))]
struct Seen;

impl Seen {
    #[cfg(unix)]
    fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().ok(),
            folders: std::collections::HashSet::new(),
        }
    }

    #[cfg(not(unix))]
    fn new(_: &Path) -> Self {
        Self
    }

    /// Whether to go through a folder. A link is followed only to a folder in
    /// the one that the user chose.
    #[cfg(unix)]
    fn first(&mut self, folder: &DiskFile, link: bool) -> bool {
        use std::os::unix::fs::MetadataExt;
        let path = folder.path();
        let inside = |root: &PathBuf| path.canonicalize().is_ok_and(|path| path.starts_with(root));
        if link && !self.root.as_ref().is_some_and(inside) {
            return false;
        }
        fs::metadata(&path).is_ok_and(|folder| self.folders.insert((folder.dev(), folder.ino())))
    }

    #[cfg(not(unix))]
    fn first(&mut self, _: &DiskFile, link: bool) -> bool {
        !link
    }
}

/// A piece of a `Blob`: bytes in memory, or a range of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobPart {
    Bytes(Arc<[u8]>),
    File {
        file: Arc<DiskFile>,
        start: u64,
        end: u64,
    },
}

impl BlobPart {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::File { start, end, .. } => end.saturating_sub(*start),
        }
    }
}

/// The contents of a `Blob`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlobData(pub Vec<BlobPart>);

impl From<Vec<u8>> for BlobData {
    fn from(bytes: Vec<u8>) -> Self {
        Self(vec![BlobPart::Bytes(bytes.into())])
    }
}

impl BlobData {
    pub fn len(&self) -> u64 {
        self.0.iter().map(BlobPart::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether all of it is in memory.
    pub fn in_memory(&self) -> bool {
        self.0.iter().all(|part| matches!(part, BlobPart::Bytes(_)))
    }

    /// The files that it reads.
    pub fn files(&self) -> impl Iterator<Item = &DiskFile> {
        self.0.iter().filter_map(|part| match part {
            BlobPart::File { file, .. } => Some(&**file),
            BlobPart::Bytes(_) => None,
        })
    }

    pub fn read_all(&self) -> Result<Arc<[u8]>, FileError> {
        if let [BlobPart::Bytes(bytes)] = &self.0[..] {
            return Ok(bytes.clone());
        }
        let mut all = Vec::new();
        for chunk in BlobReader::new(self.clone(), u64::MAX) {
            all.extend(chunk?);
        }
        Ok(all.into())
    }
}

/// Reads the contents of a `Blob` in chunks.
#[derive(Debug)]
pub struct BlobReader {
    data: BlobData,
    part: usize,
    offset: u64,
    /// The size of the next chunks.
    pub limit: u64,
}

impl BlobReader {
    pub fn new(data: BlobData, limit: u64) -> Self {
        Self {
            data,
            part: 0,
            offset: 0,
            limit,
        }
    }
}

impl Iterator for BlobReader {
    type Item = Result<Vec<u8>, FileError>;

    /// Never an empty chunk.
    fn next(&mut self) -> Option<Self::Item> {
        let part = loop {
            let part = self.data.0.get(self.part)?;
            if self.offset < part.len() {
                break part;
            }
            self.part += 1;
            self.offset = 0;
        };
        let length = self.limit.max(1).min(part.len() - self.offset);
        let chunk =
            match part {
                BlobPart::Bytes(bytes) => {
                    let start = self.offset as usize;
                    Ok(bytes[start..start + length as usize].to_vec())
                }
                BlobPart::File { file, start, .. } => file
                    .read(start + self.offset, length)
                    .and_then(|bytes| match bytes.len() as u64 == length {
                        true => Ok(bytes),
                        false => Err(FileError::NotReadable),
                    }),
            };
        match &chunk {
            Ok(_) => self.offset += length,
            Err(_) => self.part = self.data.0.len(),
        }
        Some(chunk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vellium-file-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_file_is_read_in_ranges_until_it_changes_or_goes() {
        let root = folder("read");
        let path = root.join("note.txt");
        fs::write(&path, "hello world").unwrap();
        let file = DiskFile::new(&path).unwrap();
        assert_eq!(
            (file.name().as_ref(), file.mime()),
            ("note.txt", "text/plain")
        );
        assert_eq!(
            ["x.unknownext", "x", "x.MJS", "x.JPG"].map(|name| mime_type(Path::new(name))),
            ["", "", "text/javascript", "image/jpeg"]
        );
        assert_eq!(file.read(6, 3).unwrap(), b"wor");
        assert_eq!(file.read(6, 99).unwrap(), b"world");
        assert_eq!(file.read(99, 1).unwrap(), b"");

        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        fs::write(&path, "HELLO WORLD").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(file.read(0, 5), Err(FileError::NotReadable));
        assert_eq!(file.again().unwrap().read(0, 5).unwrap(), b"HELLO");
        fs::remove_file(&path).unwrap();
        assert_eq!(file.read(0, 5), Err(FileError::NotFound));
        assert_eq!(file.again(), Err(FileError::NotFound));
        let whole = DiskFile::new(&root).unwrap();
        assert!(whole.is_folder());
        assert_eq!(whole.read(0, 5), Err(FileError::NotFound));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_walk_gives_the_files_of_a_folder_before_those_below_it_and_no_links() {
        let root = folder("walk");
        fs::create_dir_all(root.join("sub/deep")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        for name in ["a.txt", ".hidden", "sub/b.txt", "sub/deep/c.txt"] {
            fs::write(root.join(name), name).unwrap();
        }
        let outside = folder("walk-outside");
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside, root.join("sub/out")).unwrap();
            symlink(outside.join("secret.txt"), root.join("out.txt")).unwrap();
            symlink("..", root.join("sub/loop")).unwrap();
        }
        let given = DiskFile::new(&root).unwrap();
        let mut found = Vec::new();
        given
            .walk(|file, path| {
                assert_eq!(
                    file.read(0, 99).unwrap(),
                    path.split_once('/').unwrap().1.as_bytes()
                );
                found.push(path);
                true
            })
            .unwrap();
        let name = given.name().into_owned();
        found[..2].sort();
        assert_eq!(
            found,
            [".hidden", "a.txt", "sub/b.txt", "sub/deep/c.txt"]
                .map(|path| format!("{name}/{path}"))
        );
        let mut entries: Vec<_> = given
            .entries()
            .unwrap()
            .iter()
            .map(|entry| (entry.name().into_owned(), entry.is_folder()))
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            [
                (".hidden", false),
                ("a.txt", false),
                ("empty", true),
                ("sub", true)
            ]
            .map(|(name, folder)| (name.to_owned(), folder))
        );
        let mut count = 0;
        given
            .walk(|_, _| {
                count += 1;
                false
            })
            .unwrap();
        assert_eq!(count, 1);
        let file = DiskFile::new(&root.join("a.txt")).unwrap();
        assert_eq!(file.walk(|_, _| true), Err(FileError::NotFound));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn blob_data_joins_memory_and_ranges_of_files() {
        let root = folder("blob");
        let path = root.join("digits");
        fs::write(&path, "0123456789").unwrap();
        let file = Arc::new(DiskFile::new(&path).unwrap());
        let range = |start, end| BlobPart::File {
            file: file.clone(),
            start,
            end,
        };
        let data = BlobData(vec![
            BlobPart::Bytes(b"<"[..].into()),
            range(2, 7),
            range(4, 4),
            BlobPart::Bytes(b">"[..].into()),
        ]);
        assert_eq!((data.len(), data.in_memory()), (7, false));
        assert_eq!(&*data.read_all().unwrap(), b"<23456>");
        let chunks: Vec<_> = BlobReader::new(data.clone(), 2)
            .map(Result::unwrap)
            .collect();
        assert_eq!(chunks, [&b"<"[..], b"23", b"45", b"6", b">"]);
        fs::remove_file(&path).unwrap();
        let chunks: Vec<_> = BlobReader::new(data, 2).collect();
        assert_eq!(chunks, [Ok(b"<".to_vec()), Err(FileError::NotFound)]);
        fs::remove_dir_all(root).unwrap();
    }
}
