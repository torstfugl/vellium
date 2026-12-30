// SPDX-License-Identifier: MIT

use std::{
    env,
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

use ring::digest::{Context, SHA256, digest};

pub(crate) const MIN_SOURCE_BYTES: usize = 64 * 1024;
/// Compiled code loads in about a fifth of the time that compiling it takes, at
/// any size, so this only bounds the disk and memory it takes.
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Making the data of a module stops the page, for about 40 ms at this size. Past
/// it only the start does that, not each pause.
pub(crate) const MAX_GROWING_BYTES: usize = 8 * 1024 * 1024;
const CHECKSUM_BYTES: usize = 32;
/// V8 drops code that has not run for this long when it collects garbage.
const CODE_LIFETIME: Duration = Duration::from_secs(180);
/// A write takes much less than this.
const STALE: Duration = Duration::from_secs(60);
const PENDING: &str = ".pending-";

pub(crate) fn root(override_root: Option<&Path>) -> Option<PathBuf> {
    let base = match override_root {
        Some(root) => root.to_owned(),
        None => cache_directory_with(|name| env::var_os(name))?.join("vellium"),
    };
    let version = v8::script_compiler::cached_data_version_tag();
    Some(base.join(format!("modules-v1-{version:08x}")))
}

fn cache_directory_with(
    mut get_env: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let xdg = absolute_env("XDG_CACHE_HOME", &mut get_env);
    #[cfg(target_os = "linux")]
    let base = xdg.or_else(|| absolute_env("HOME", &mut get_env).map(|home| home.join(".cache")));
    #[cfg(target_os = "macos")]
    let base =
        xdg.or_else(|| absolute_env("HOME", &mut get_env).map(|home| home.join("Library/Caches")));
    #[cfg(target_os = "windows")]
    let base = xdg.or_else(|| absolute_env("LOCALAPPDATA", &mut get_env));
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let base = xdg;
    base
}

fn absolute_env(
    name: &str,
    get_env: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    get_env(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(crate) fn entry(root: &Path, url: &str, source: &str) -> PathBuf {
    let mut hash = Context::new(&SHA256);
    hash.update(url.as_bytes());
    hash.update(b"\0");
    hash.update(source.as_bytes());
    let mut name = String::with_capacity(CHECKSUM_BYTES * 2);
    for byte in hash.finish().as_ref() {
        write!(name, "{byte:02x}").unwrap();
    }
    root.join(name)
}

/// The data of an entry, with nothing in it if that is too large to keep.
pub(crate) fn read(path: &Path) -> Option<Vec<u8>> {
    // Only consume data generated in the per-user cache. Packs provide source
    // text, never serialized V8 data.
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let mut file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let size = usize::try_from(metadata.len()).ok()?;
    if !(CHECKSUM_BYTES..=MAX_CACHE_BYTES + CHECKSUM_BYTES).contains(&size) {
        return None;
    }
    let mut checksum = [0; CHECKSUM_BYTES];
    file.read_exact(&mut checksum).ok()?;
    let size = size - CHECKSUM_BYTES;
    let mut bytes = Vec::with_capacity(size);
    file.take((size + 1) as u64).read_to_end(&mut bytes).ok()?;
    if bytes.len() != size {
        return None;
    }
    (digest(&SHA256, &bytes).as_ref() == checksum).then_some(bytes)
}

pub(crate) struct NewEntry {
    pub(crate) path: PathBuf,
    pub(crate) bytes: Vec<u8>,
    /// Even an entry with more code makes way, since V8 did not take it.
    pub(crate) replaces: bool,
}

pub(crate) fn fits(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_CACHE_BYTES
}

/// Whether V8 can have dropped code that ran at `start`. An entry made after
/// that would take the place of one that has it.
pub(crate) fn may_lack_code(start: Instant, collected: Option<Instant>) -> bool {
    collected.is_some_and(|at| at.saturating_duration_since(start) >= CODE_LIFETIME)
}

/// Writes entries on another thread, and waits for them when it is dropped, as
/// the process can end right after.
#[derive(Default)]
pub(crate) struct Writer(Option<JoinHandle<()>>);

impl Writer {
    pub(crate) fn write(&mut self, entries: Vec<NewEntry>) {
        let Some(first) = entries.first() else {
            return;
        };
        let directory = first.path.parent().map(Path::to_owned);
        let before = self.0.take();
        self.0 = std::thread::Builder::new()
            .name("vellium-module-cache".into())
            .spawn(move || {
                if let Some(before) = before {
                    let _ = before.join();
                } else if let Some(directory) = directory {
                    remove_stale(&directory, SystemTime::now() - STALE);
                }
                for entry in &entries {
                    let _ = write(entry);
                }
            })
            .ok();
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}

/// Removes what writers left behind that ended before their entry was in place.
fn remove_stale(directory: &Path, before: SystemTime) {
    for file in fs::read_dir(directory).into_iter().flatten().flatten() {
        let pending = file.file_name().to_string_lossy().starts_with(PENDING);
        let modified = || file.metadata().ok()?.modified().ok();
        if pending && modified().is_some_and(|at| at < before) {
            let _ = fs::remove_file(file.path());
        }
    }
}

fn write(entry: &NewEntry) -> io::Result<()> {
    let NewEntry { path, bytes, .. } = entry;
    // Another window of the app may have run more code than this one.
    let larger = || read(path).is_some_and(|other| other.len() >= bytes.len());
    if !entry.replaces && larger() {
        return Ok(());
    }
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    directory.mode(0o700);
    directory.create(parent)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temporary = parent.join(format!(
        "{PENDING}{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    let result = file
        .write_all(digest(&SHA256, bytes).as_ref())
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::*;

    #[test]
    fn an_entry_gives_way_only_to_more_code_or_when_it_is_no_use() {
        let root = env::temp_dir().join(format!("vellium-cache-entry-{}", std::process::id()));
        let path = root.join("entry");
        let put = |bytes: &[u8], replaces| {
            write(&NewEntry {
                path: path.clone(),
                bytes: bytes.to_vec(),
                replaces,
            })
            .unwrap();
            read(&path).unwrap()
        };
        assert_eq!(put(b"start", false), b"start");
        assert_eq!(put(b"start and key", false), b"start and key");
        assert_eq!(put(b"click", false), b"start and key");
        assert_eq!(put(b"click", true), b"click");
        std::fs::write(&path, [7; 100]).unwrap();
        assert_eq!(put(b"start", false), b"start");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_empty_entry_stands_for_data_over_the_limit() {
        let root = env::temp_dir().join(format!("vellium-cache-limit-{}", std::process::id()));
        let path = root.join("entry");
        let put = |bytes: Vec<u8>| {
            assert!(fits(&bytes));
            write(&NewEntry {
                path: path.clone(),
                bytes,
                replaces: false,
            })
            .unwrap();
            read(&path).unwrap().len()
        };
        assert_eq!(put(Vec::new()), 0);
        assert_eq!(put(vec![7; MAX_CACHE_BYTES]), MAX_CACHE_BYTES);
        assert_eq!(put(Vec::new()), MAX_CACHE_BYTES);
        assert!(!fits(&vec![7; MAX_CACHE_BYTES + 1]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_writer_ends_with_its_entries_in_place_and_what_a_crash_left_gone() {
        let root = env::temp_dir().join(format!("vellium-cache-writer-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (old, new) = (root.join(".pending-1-0"), root.join(".pending-2-0"));
        let ago = SystemTime::now() - 2 * STALE;
        std::fs::File::create(&old)
            .and_then(|file| file.set_modified(ago))
            .unwrap();
        std::fs::write(&new, b"another process writes this").unwrap();
        let entries = ["a", "b"].map(|name| NewEntry {
            path: root.join(name),
            bytes: vec![1; 9],
            replaces: false,
        });
        let mut writer = Writer::default();
        for entry in entries {
            writer.write(vec![entry]);
        }
        drop(writer);
        assert_eq!(
            ["a", "b"].map(|name| read(&root.join(name)).unwrap().len()),
            [9; 2]
        );
        assert_eq!([old.exists(), new.exists()], [false, true]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn code_can_be_gone_after_a_collection_long_after_the_start() {
        let start = Instant::now();
        let after = |seconds| Some(start + Duration::from_secs(seconds));
        assert!(!may_lack_code(start, None));
        assert!(!may_lack_code(start, after(179)));
        assert!(may_lack_code(start, after(180)));
    }

    #[test]
    fn cache_directory_uses_xdg_override() {
        let xdg = env::temp_dir().join("vellium-xdg-cache");
        let root = cache_directory_with(|name| match name {
            "XDG_CACHE_HOME" => Some(xdg.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(root, Some(xdg));
    }

    #[test]
    fn cache_directory_uses_platform_default() {
        let home = env::temp_dir().join("vellium-test-home");
        let local_appdata = env::temp_dir().join("vellium-test-local-appdata");
        let root = cache_directory_with(|name| match name {
            "HOME" => Some(home.clone().into_os_string()),
            "LOCALAPPDATA" => Some(local_appdata.clone().into_os_string()),
            _ => None,
        });

        #[cfg(target_os = "linux")]
        let expected = home.join(".cache");
        #[cfg(target_os = "macos")]
        let expected = home.join("Library/Caches");
        #[cfg(target_os = "windows")]
        let expected = local_appdata;

        assert_eq!(root, Some(expected));
    }
}
