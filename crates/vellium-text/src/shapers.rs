// SPDX-License-Identifier: MIT
//! The font and layout contexts of the threads that help to shape text.
use std::sync::{Arc, Mutex, PoisonError};

use parley::{
    FontContext, LayoutContext,
    fontique::{Collection, CollectionOptions, SourceCache},
};

use crate::TextBrush;

/// The contexts that no thread uses now. Their caches make the next text
/// cheaper, and they go with the document.
type Kept = Arc<Mutex<Vec<Shaper>>>;

struct Shaper {
    fonts: FontContext,
    layout: LayoutContext<TextBrush>,
    revision: u64,
}

/// Lends contexts with the fonts of one document. Clones share them.
#[derive(Clone)]
pub struct Shapers {
    fonts: Arc<FontContext>,
    pub(crate) revision: u64,
    kept: Kept,
}

impl std::fmt::Debug for Shapers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shapers").finish_non_exhaustive()
    }
}

impl Default for Shapers {
    fn default() -> Self {
        let fonts = FontContext {
            collection: Collection::new(CollectionOptions {
                shared: false,
                system_fonts: false,
            }),
            source_cache: SourceCache::default(),
            find_family: None,
        };
        Self {
            fonts: Arc::new(fonts),
            revision: 0,
            kept: Kept::default(),
        }
    }
}

impl Shapers {
    /// The same with these fonts in place of the older ones.
    pub(crate) fn renewed(self, fonts: &FontContext, revision: u64) -> Self {
        Self {
            fonts: Arc::new(fonts.clone()),
            revision,
            ..self
        }
    }

    pub fn with(self, shape: impl FnOnce(&mut LayoutContext<TextBrush>, &mut FontContext)) {
        let kept = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let mut shaper = kept().pop().unwrap_or_else(|| Shaper {
            fonts: (*self.fonts).clone(),
            layout: LayoutContext::new(),
            revision: self.revision,
        });
        if shaper.revision != self.revision {
            shaper.fonts = (*self.fonts).clone();
            shaper.revision = self.revision;
        }
        shape(&mut shaper.layout, &mut shaper.fonts);
        kept().push(shaper);
    }
}
