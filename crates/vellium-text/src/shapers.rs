// SPDX-License-Identifier: MIT
//! The font and layout contexts of the threads that help to shape text.
use std::sync::{Arc, Mutex, PoisonError};

use parley::{FontContext, LayoutContext};

use crate::TextBrush;

/// The contexts that no thread uses now. Their caches make the next text
/// cheaper, and they go with the document.
pub(crate) type Kept = Arc<Mutex<Vec<Shaper>>>;

pub(crate) struct Shaper {
    fonts: FontContext,
    layout: LayoutContext<TextBrush>,
    revision: u64,
}

/// Lends contexts with the fonts of one document.
#[derive(Clone)]
pub struct Shapers {
    fonts: FontContext,
    revision: u64,
    kept: Kept,
}

impl std::fmt::Debug for Shapers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shapers").finish_non_exhaustive()
    }
}

impl Shapers {
    pub(crate) fn new(fonts: &FontContext, revision: u64, kept: &Kept) -> Self {
        Self {
            fonts: fonts.clone(),
            revision,
            kept: Arc::clone(kept),
        }
    }

    pub fn with(self, shape: impl FnOnce(&mut LayoutContext<TextBrush>, &mut FontContext)) {
        let kept = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let mut shaper = kept().pop().unwrap_or_else(|| Shaper {
            fonts: self.fonts.clone(),
            layout: LayoutContext::new(),
            revision: self.revision,
        });
        if shaper.revision != self.revision {
            shaper.fonts = self.fonts.clone();
            shaper.revision = self.revision;
        }
        shape(&mut shaper.layout, &mut shaper.fonts);
        kept().push(shaper);
    }
}
