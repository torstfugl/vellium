// SPDX-License-Identifier: MIT
//! The installed fonts. Reading their list takes milliseconds, so a document
//! reads it once, and the host can start that before there is a document.

use std::{
    cell::LazyCell,
    sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError},
    thread::JoinHandle,
};

use parley::{FontContext, fontique};

type Collection = fontique::Collection;

/// A font context that reads the installed fonts when it is first used.
pub type LazyFontContext = LazyCell<FontContext, Box<dyn FnOnce() -> FontContext>>;

static AHEAD: Mutex<Option<JoinHandle<Collection>>> = Mutex::new(None);

/// Reads the installed fonts on another thread, for the next document.
pub fn read_installed_fonts_ahead() {
    let mut ahead = AHEAD.lock().unwrap_or_else(PoisonError::into_inner);
    if ahead.is_none() {
        *ahead = std::thread::Builder::new()
            .name("vellium-fonts".into())
            .spawn(Collection::default)
            .ok();
    }
}

fn read() -> Mutex<Collection> {
    let ahead = AHEAD.lock().unwrap_or_else(PoisonError::into_inner).take();
    let read = ahead.and_then(|thread| thread.join().ok());
    Mutex::new(read.unwrap_or_default())
}

/// The installed fonts of one document. Collections made from them share the
/// list, and each has its own registered fonts.
#[derive(Clone)]
pub(crate) struct InstalledFonts(Arc<LazyLock<Mutex<Collection>>>);

impl Default for InstalledFonts {
    fn default() -> Self {
        Self(Arc::new(LazyLock::new(read)))
    }
}

impl InstalledFonts {
    /// A font context with no registered fonts. Parley prunes its local source
    /// cache during shaping; contexts share one cache, so fontique can still
    /// recover a font's mapping while a font instance holds its blob.
    pub(crate) fn context(&self) -> FontContext {
        static SOURCES: OnceLock<fontique::SourceCache> = OnceLock::new();
        FontContext {
            collection: self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            source_cache: SOURCES
                .get_or_init(fontique::SourceCache::new_shared)
                .clone(),
        }
    }

    pub(crate) fn lazy_context(&self) -> LazyFontContext {
        let installed = self.clone();
        LazyCell::new(Box::new(move || installed.context()))
    }
}
