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

/// Fonts for signs such as ↵, ✕ and ⚙, which most text fonts lack. The system
/// is only asked for a font by script, and signs have none.
const SYMBOLS: &[&str] = if cfg!(windows) {
    &["Cambria Math", "Segoe UI Symbol"]
} else if cfg!(target_os = "macos") {
    &["Apple Symbols", "Zapf Dingbats"]
} else {
    &[
        "Noto Sans Symbols",
        "Noto Sans Symbols 2",
        "Noto Sans Symbols2",
    ]
};
/// These also have signs that belong to other scripts, so they come last.
const MORE_SYMBOLS: &[&str] = if cfg!(windows) {
    &["Segoe UI Emoji"]
} else if cfg!(target_os = "macos") {
    &["STIX Two Math", "Menlo"]
} else {
    &["Noto Sans Math", "DejaVu Sans"]
};

/// The fonts with colored emoji.
pub(crate) const EMOJI: &[&str] = &["Noto Color Emoji", "Segoe UI Emoji", "Apple Color Emoji"];

fn read_with_symbols() -> Collection {
    let mut fonts = Collection::default();
    // Fontique falls back to the font for Han after that of any other script.
    let han = fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Hani"), None);
    let system: Vec<_> = fonts.fallback_families(han).collect();
    let mut named = |names: &[&str]| -> Vec<_> {
        let ids = names.iter().filter_map(|name| fonts.family_id(name));
        ids.collect()
    };
    let (first, last) = (named(SYMBOLS), named(MORE_SYMBOLS));
    fonts.set_fallbacks(han, first.into_iter().chain(system).chain(last));
    // Fontique can put a font with some drawings of emoji first.
    let generic = fontique::GenericFamily::Emoji;
    if let Some(emoji) = EMOJI.iter().find_map(|name| fonts.family_id(name)) {
        let others: Vec<_> = fonts.generic_families(generic).collect();
        let others = others.into_iter().filter(|&other| other != emoji);
        fonts.set_generic_families(generic, std::iter::once(emoji).chain(others));
    }
    fonts
}

/// Reads the installed fonts on another thread, for the next document.
pub fn read_installed_fonts_ahead() {
    let mut ahead = AHEAD.lock().unwrap_or_else(PoisonError::into_inner);
    if ahead.is_none() {
        *ahead = std::thread::Builder::new()
            .name("vellium-fonts".into())
            .spawn(read_with_symbols)
            .ok();
    }
}

fn read() -> Mutex<Collection> {
    let ahead = AHEAD.lock().unwrap_or_else(PoisonError::into_inner).take();
    let read = ahead.and_then(|thread| thread.join().ok());
    Mutex::new(read.unwrap_or_else(read_with_symbols))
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
            #[cfg(windows)]
            find_family: Some(parley::FindFamily::new(crate::windows_fonts::find_family)),
            #[cfg(not(windows))]
            find_family: None,
        }
    }

    pub(crate) fn lazy_context(&self) -> LazyFontContext {
        let installed = self.clone();
        LazyCell::new(Box::new(move || installed.context()))
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    /// Parley's `begin_segment` asks for the second in place of the first, as
    /// fontique keeps only that.
    #[test]
    fn a_language_without_fonts_of_its_own_has_those_of_the_script() {
        let mut fonts = InstalledFonts::default().context().collection;
        let mut untracked = 0;
        for script in [
            "Latn", "Cyrl", "Grek", "Arab", "Hebr", "Hani", "Deva", "Zyyy",
        ] {
            let script: fontique::Script = script.parse().unwrap();
            for language in [
                "en", "en-US", "nb", "de-CH", "ru", "ja", "he", "ar", "zh-TW",
            ] {
                let language = parley::Language::parse(language).unwrap();
                let key = fontique::FallbackKey::new(script, Some(&language));
                if key.is_tracked() {
                    continue;
                }
                untracked += 1;
                let asked: Vec<_> = fonts.fallback_families(key).collect();
                let kept: Vec<_> = fonts.fallback_families(script).collect();
                assert_eq!(asked, kept, "{script} in {language}");
            }
        }
        assert!(untracked > 40);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The family that shows a character in Latin text when its own fonts do
    /// not have it.
    fn shown_in(context: &mut FontContext, char: char) -> Option<String> {
        let mut query = context.collection.query(&mut context.source_cache);
        query.set_fallbacks(fontique::FallbackKey::new(
            fontique::Script::from_bytes(*b"Latn"),
            None,
        ));
        let mut found = None;
        query.matches_with(|font| {
            let covers = skrifa::FontRef::from_index(font.blob.as_ref(), font.index)
                .is_ok_and(|face| skrifa::MetadataProvider::charmap(&face).map(char).is_some());
            if covers {
                found = Some(font.family.0);
                return fontique::QueryStatus::Stop;
            }
            fontique::QueryStatus::Continue
        });
        drop(query);
        let family = context.collection.family(found?)?;
        Some(family.name().to_owned())
    }

    #[test]
    fn signs_that_text_fonts_lack_have_a_font() {
        let mut context = InstalledFonts::default().context();
        // Chromium's choices for each sign alone.
        for (family, signs) in [("Cambria Math", "↵⏎⌘⇧⌥⎋⇥𝑥"), ("Segoe UI Symbol", "⌫✓✕★⚙☰")]
        {
            for sign in signs.chars() {
                assert_eq!(
                    shown_in(&mut context, sign).as_deref(),
                    Some(family),
                    "{sign}"
                );
            }
        }
        let han = shown_in(&mut context, '漢').unwrap();
        assert!(!["Cambria Math", "Segoe UI Symbol"].contains(&han.as_str()));
    }
}
