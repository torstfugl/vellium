// SPDX-License-Identifier: MIT
//! Changes to the document's stylesheets that keep the ones that stayed.

use style::stylesheets::{DocumentStyleSheet, Origin};
use vellium_mirror::Document;

use super::{Cascade, Source, parse_sheet};

/// A source that only ever grows is parsed again as a whole after this many
/// additions.
const MAX_PARTS: usize = 32;

/// The parsed sheets of one source. Rules a page adds to a sheet at either end
/// become a sheet of their own beside it, which cascades the same.
pub(super) type Parts = Vec<DocumentStyleSheet>;

impl Cascade<'_> {
    /// Parses the sources that changed and takes over the sheets of the rest.
    /// Returns whether the selectors of the changed rules tell which elements
    /// they reach. Otherwise the whole document has to be restyled.
    pub(super) fn replace_sheets(
        &mut self,
        document: &Document,
        old: &[Source],
        new: &[Source],
    ) -> bool {
        let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let kept = self.author_sheets.split_off(old.len() - end);
        let mut changed = self.author_sheets.split_off(start);
        let next = kept.first().and_then(|parts| parts.first());
        let (old, new) = (&old[start..old.len() - end], &new[start..new.len() - end]);
        if let ([old], [new], [parts]) = (old, new, &mut changed[..])
            && parts.len() < MAX_PARTS
            && let Some((added, first)) = added_rules(old, new)
        {
            let source = Source {
                css: added.to_owned(),
                ..new.clone()
            };
            let next = if first { parts.first() } else { next };
            let sheet = self.add_sheet(document, &source, next);
            parts.insert(if first { 0 } else { parts.len() }, sheet);
            self.author_sheets.append(&mut changed);
            self.author_sheets.extend(kept);
            return has_local_effect(added);
        }
        self.remove_sheets(document, changed);
        for source in new {
            let sheet = self.add_sheet(document, source, next);
            self.author_sheets.push(vec![sheet]);
        }
        self.author_sheets.extend(kept);
        old.iter()
            .chain(new)
            .all(|source| has_local_effect(&source.css))
    }

    pub(super) fn remove_sheets(&mut self, document: &Document, sources: Vec<Parts>) {
        let guard = document.style_lock().read();
        for sheet in sources.into_iter().flatten() {
            self.stylist.remove_stylesheet(sheet, &guard);
        }
    }

    fn add_sheet(
        &mut self,
        document: &Document,
        source: &Source,
        next: Option<&DocumentStyleSheet>,
    ) -> DocumentStyleSheet {
        let sheet = parse_sheet(source, document, Origin::Author);
        self.resolve_sheet_media(document, &sheet, &source.url);
        let guard = document.style_lock().read();
        match next {
            Some(next) => {
                self.stylist
                    .insert_stylesheet_before(sheet.clone(), next.clone(), &guard);
            }
            None => self.stylist.append_stylesheet(sheet.clone(), &guard),
        }
        sheet
    }
}

/// The rules a page added to the start or the end of a sheet, and whether it
/// was the start. Text in a `<style>` can end inside a rule, so only sheets
/// that are lists of whole rules count.
fn added_rules<'a>(old: &Source, new: &'a Source) -> Option<(&'a str, bool)> {
    if !(old.whole_rules && new.whole_rules)
        || (&old.url, &old.media, old.owner) != (&new.url, &new.media, new.owner)
        || old.css.is_empty()
        // A namespace declared in one sheet says nothing in another.
        || new.css.contains("@namespace")
    {
        return None;
    }
    if let Some(added) = new.css.strip_prefix(&old.css) {
        return Some((added.strip_prefix('\n')?, false));
    }
    let added = new.css.strip_suffix(&old.css)?;
    Some((added.strip_suffix('\n')?, true))
}

/// Whether Stylo finds every element the rules reach from their selectors, and
/// nothing but computed styles depends on them.
fn has_local_effect(css: &str) -> bool {
    let at_rules = css.split('@').skip(1).all(|rest| {
        ["media", "supports", "container", "layer"]
            .iter()
            .any(|name| rest.starts_with(name))
    });
    let pseudos = css.split("::").skip(1).all(|rest| {
        ["before", "after"]
            .iter()
            .any(|name| rest.starts_with(name))
    });
    at_rules && pseudos && !css.contains(":host")
}
