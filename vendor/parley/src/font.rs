// Copyright 2021 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use alloc::{string::String, vec::Vec};

use fontique::{Attributes, Collection, FamilyId, GenericFamily, SourceCache};

use crate::FontFamilyName;

/// A font database/cache (wrapper around a Fontique [`Collection`] and [`SourceCache`]).
///
/// This type is designed to be a global resource with only one per-application (or per-thread).
#[derive(Default, Clone)]
pub struct FontContext {
    pub collection: Collection,
    pub source_cache: SourceCache,
    /// Vellium: finds the family of a name for text with these attributes, in place of the
    /// collection.
    pub find_family: Option<FindFamily>,
}

/// See [`FontContext::find_family`].
#[derive(Clone)]
pub struct FindFamily {
    find: fn(&mut FontContext, &str, Attributes) -> Option<FamilyId>,
    /// The last lists of families, as each paragraph asks for the same ones.
    found: Vec<Found>,
}

#[derive(Clone)]
struct Found {
    names: Vec<FontFamilyName<'static>>,
    attributes: Attributes,
    families: Vec<FamilyId>,
    /// How many of them come before the first generic one.
    named: usize,
}

impl FindFamily {
    const KEPT: usize = 32;

    pub fn new(find: fn(&mut FontContext, &str, Attributes) -> Option<FamilyId>) -> Self {
        Self {
            find,
            found: Vec::new(),
        }
    }

    /// Asks again, after a font was registered.
    pub fn forget(&mut self) {
        self.found.clear();
    }

    pub(crate) fn found(
        &self,
        names: &[FontFamilyName<'_>],
        attributes: Attributes,
    ) -> Option<(&[FamilyId], usize)> {
        let same = |found: &&Found| found.attributes == attributes && found.names == names;
        let found = self.found.iter().find(same)?;
        Some((&found.families, found.named))
    }

    pub(crate) fn keep(
        &mut self,
        names: &[FontFamilyName<'_>],
        attributes: Attributes,
        families: &[FamilyId],
        named: usize,
    ) {
        if self.found.len() == Self::KEPT {
            self.found.clear();
        }
        self.found.push(Found {
            names: names.iter().map(|name| name.clone().into_owned()).collect(),
            attributes,
            families: families.to_vec(),
            named,
        });
    }
}

impl FontContext {
    /// Create a new `FontContext`, discovering system fonts if available.
    pub fn new() -> Self {
        Self::default()
    }

    /// The family with this name. The attributes are those of a whole style.
    pub(crate) fn named_family(
        &mut self,
        name: &str,
        attributes: Option<Attributes>,
    ) -> Option<FamilyId> {
        match (&self.find_family, attributes) {
            (Some(finds), Some(attributes)) => (finds.find)(self, name, attributes),
            _ => Some(self.collection.family_by_name(name)?.id()),
        }
    }

    /// The families for a generic one.
    pub(crate) fn generic_families(
        &mut self,
        generic: GenericFamily,
        attributes: Option<Attributes>,
        out: &mut Vec<FamilyId>,
    ) {
        let start = out.len();
        out.extend(self.collection.generic_families(generic));
        if self.find_family.is_none() || attributes.is_none() {
            return;
        }
        for id in &mut out[start..] {
            let name = self.collection.family_name(*id).map(String::from);
            let found = name.and_then(|name| self.named_family(&name, attributes));
            *id = found.unwrap_or(*id);
        }
    }
}
