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
/// had then.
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
