// SPDX-License-Identifier: MIT
//! Static UA and author cascade. Stylesheet metadata preserves tree order.

mod imports;
mod media;
mod sheets;
pub mod support;
pub use imports::references as imported_sheets;
pub use support::{Consumer, CssWarning};

use std::collections::{BTreeMap, HashSet};

use vellium_types::{
    NodeId,
    engine::{MediaState, RegistrationError},
};

use cssparser::Parser;
use style::context::QuirksMode;
use style::device::Device;
use style::device::servo::{FontMetricsProvider, MediaData};
use style::font_metrics::FontMetrics;
use style::media_queries::{MediaList, MediaType};
use style::parser::ParserContext;
use style::properties::{ComputedValues, style_structs::Font};
use style::queries::values::PrefersColorScheme;
use style::servo_arc::Arc;
use style::shared_lock::{SharedRwLock, StylesheetGuards, ToCssWithGuard};
use style::stylesheets::scope_rule::ImplicitScopeRoot;
use style::stylesheets::{
    AllRules, AllowImportRules, CssRule, CssRuleType, CustomMediaEvaluator, CustomMediaMap,
    DocumentStyleSheet, InsertRuleContext, Origin, Stylesheet, StylesheetLoader,
};
use style::stylist::Stylist;
use style::values::computed::font::{GenericFontFamily, QueryFontMetricsFlags};
use style::values::computed::{CSSPixelLength, Length};
use style_traits::{ParsingMode, ToCss};
use url::Url;
use vellium_assets::{Pack, ScriptKind};
use vellium_journal::BatchDecoder;
use vellium_mirror::Document;

#[derive(Debug)]
pub enum LoadError {
    Pack(vellium_assets::PackError),
    Replay(vellium_mirror::ReplayError),
    Journal(vellium_journal::JournalError),
}

impl From<vellium_assets::PackError> for LoadError {
    fn from(error: vellium_assets::PackError) -> Self {
        Self::Pack(error)
    }
}

impl From<vellium_mirror::ReplayError> for LoadError {
    fn from(error: vellium_mirror::ReplayError) -> Self {
        Self::Replay(error)
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pack(error) => error.fmt(f),
            Self::Replay(error) => error.fmt(f),
            Self::Journal(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for LoadError {}

/// Each update cascades against the mirror's existing style data unless the
/// device or stylesheet set changed.
pub struct Cascade<'a> {
    pack: &'a Pack,
    packed_links: BTreeMap<NodeId, vellium_assets::Script<'a>>,
    /// The sheets of the packed links that no update has used yet.
    ahead: BTreeMap<NodeId, std::thread::JoinHandle<(Source, DocumentStyleSheet)>>,
    blob_resolver: Option<std::sync::Arc<vellium_assets::BlobResolver>>,
    /// The imported sheets that the page fetched from its server.
    fetched_imports: imports::Imports,
    document_url: Url,
    media: MediaData,
    stylist: Stylist,
    /// What each of `sources` was parsed into.
    author_sheets: Vec<sheets::Parts>,
    sources: Vec<Source>,
    /// Each connected shadow root's stylesheets, in its tree order and then
    /// its adopted order.
    shadow_sources: BTreeMap<NodeId, Vec<Source>>,
    sheets_revision: u64,
    reported: HashSet<WarningLocation>,
    device_changed: bool,
    /// The viewport has another size, which no more than its units show.
    viewport_resized: bool,
    /// Media queries have other answers for that size, which reach only what
    /// their rules match.
    media_flipped: bool,
    preferences: media::Preferences,
    preferences_changed: bool,
    font_metrics: Option<MetricsProvider>,
}

/// The provider Stylo asks for the metrics of the primary font, which
/// font-relative units (`ex`, `ch`, `cap`, `ic`) resolve against.
pub type MetricsProvider = std::sync::Arc<dyn FontMetricsProvider + Send>;

impl std::fmt::Debug for Cascade<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cascade")
            .field("document_url", &self.document_url)
            .field("media", &self.media)
            .field("author_sheet_count", &self.author_sheets.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct WarningLocation {
    stylesheet: Url,
    inline_owner: Option<NodeId>,
    style_attribute: bool,
    line: u32,
    column: u32,
    property: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Source {
    css: String,
    url: Url,
    media: String,
    inline_owner: Option<NodeId>,
    owner: Option<NodeId>,
    /// The text is a list of rules that script edits one by one.
    whole_rules: bool,
    /// What the text imports, or `None` where `@import` is not allowed.
    imports: Option<imports::Imports>,
    /// For a text with `@scope`, the element that a rule without a start is about.
    scope: Option<ImplicitScopeRoot>,
}

impl Source {
    /// The text of the sheet and of each that it imports.
    fn texts(&self) -> impl Iterator<Item = &str> {
        let imports = self.imports.iter().flat_map(BTreeMap::values);
        std::iter::once(&self.css)
            .chain(imports)
            .map(String::as_str)
    }
}

struct AuthorSources {
    document: Vec<Source>,
    shadows: BTreeMap<NodeId, Vec<Source>>,
    inline_styles: Vec<(NodeId, String)>,
}

impl<'a> Cascade<'a> {
    pub fn highlight_style(
        &self,
        document: &Document,
        node: NodeId,
        name: style::selector_parser::HighlightName,
    ) -> Option<Arc<ComputedValues>> {
        document.highlight_style(node, name, &self.stylist)
    }

    pub fn selection_style(
        &self,
        document: &Document,
        node: NodeId,
    ) -> Option<Arc<ComputedValues>> {
        document.selection_style(node, &self.stylist)
    }

    /// The style in which all properties have their initial values.
    pub fn initial_style(&self) -> &ComputedValues {
        self.stylist.device().default_computed_values()
    }

    /// See [`Document::style_inside`].
    pub fn style_inside(
        &self,
        document: &Document,
        node: NodeId,
        top: NodeId,
        around: &ComputedValues,
    ) -> Option<Arc<ComputedValues>> {
        document.style_inside(node, top, around, &self.stylist)
    }

    /// The style of an element, also of one in which nothing is displayed.
    pub fn any_style(&self, document: &Document, node: NodeId) -> Option<Arc<ComputedValues>> {
        document.queried_style(node, None, &self.stylist)
    }

    pub fn keyframes(
        &self,
        document: &Document,
        owner: NodeId,
        name: &style::Atom,
    ) -> Option<style::stylesheets::keyframes_rule::KeyframesAnimation> {
        document.keyframes(&self.stylist, owner, name)
    }

    /// Replay the startup journal without starting a JS runtime.
    pub fn from_pack(
        pack: &'a Pack,
        document_url: Url,
        media: MediaData,
    ) -> Result<(Document, BatchDecoder, Self), LoadError> {
        let initial = pack.document()?;
        let (mut document, mut cascade) =
            Self::empty(pack, document_url, media, initial.id, initial.quirks)?;
        let mut decoder = BatchDecoder::new(initial.id).map_err(LoadError::Journal)?;
        for bytes in initial.batches() {
            document.apply_journal(&mut decoder, bytes)?;
        }
        cascade.packed_links = initial
            .scripts()
            .filter(|entry| entry.kind == ScriptKind::ExternalStylesheet)
            .map(|entry| (entry.node, entry))
            .collect();
        cascade.parse_ahead(&document);
        Ok((document, decoder, cascade))
    }

    /// Create a fresh mirror and UA cascade. The pack supplies resources for
    /// URLs in this document, including URLs relative to an inherited base.
    pub fn empty(
        pack: &'a Pack,
        document_url: Url,
        media: MediaData,
        root: NodeId,
        quirks: vellium_assets::QuirksMode,
    ) -> Result<(Document, Self), LoadError> {
        enable_preferences();
        let quirks = match quirks {
            vellium_assets::QuirksMode::Standards => QuirksMode::NoQuirks,
            vellium_assets::QuirksMode::LimitedQuirks => QuirksMode::LimitedQuirks,
            vellium_assets::QuirksMode::Quirks => QuirksMode::Quirks,
        };
        let document = Document::new(root, quirks)?;
        let mut media = media;
        media.quirks_mode = quirks;
        let mut stylist = Stylist::new(device(media.clone(), None), quirks);
        let ua = Source {
            css: concat!(include_str!("ua.css"), include_str!("pickers.css")).into(),
            media: String::new(),
            inline_owner: None,
            owner: None,
            whole_rules: false,
            imports: None,
            scope: None,
            url: document_url.clone(),
        };
        stylist.append_stylesheet(
            parse_sheet(&ua, &document, Origin::UserAgent),
            &document.style_lock().read(),
        );
        Ok((
            document,
            Self {
                pack,
                packed_links: BTreeMap::new(),
                ahead: BTreeMap::new(),
                blob_resolver: None,
                fetched_imports: BTreeMap::new(),
                document_url,
                media,
                stylist,
                author_sheets: Vec::new(),
                sources: Vec::new(),
                shadow_sources: BTreeMap::new(),
                sheets_revision: 0,
                reported: HashSet::new(),
                device_changed: false,
                viewport_resized: false,
                media_flipped: false,
                preferences: Default::default(),
                preferences_changed: false,
                font_metrics: None,
            },
        ))
    }

    pub fn update(&mut self, document: &mut Document, media: MediaData) -> Result<(), LoadError> {
        self.set_media(document, media);
        if std::mem::take(&mut self.viewport_resized) {
            document.restyle_viewport_units();
        }
        let changed = document.take_style_sources();
        // Reading every sheet costs far more than a small restyle, so only a
        // change to one of them does.
        let read = changed.sheets.then(|| self.sources(document));
        let sheets_changed = read
            .as_ref()
            .is_some_and(|read| read.document != self.sources);
        // A shadow tree without sheets changes no rules, and the document knows
        // which nodes it moves.
        let shadows_changed = read
            .as_ref()
            .is_some_and(|read| !with_sheets(&read.shadows).eq(with_sheets(&self.shadow_sources)));
        let media_flipped = std::mem::take(&mut self.media_flipped);
        if self.device_changed
            || sheets_changed
            || shadows_changed
            || self.preferences_changed
            || media_flipped
        {
            let everything = shadows_changed || self.device_changed || self.preferences_changed;
            let mut old = std::mem::take(&mut self.sources);
            let shadows = std::mem::take(&mut self.shadow_sources);
            let (sources, shadows) = match read {
                Some(read) => (read.document, read.shadows),
                None => (old.clone(), shadows),
            };
            // A shadow root's cascade data evaluates its media queries against
            // the device, so a new device rebuilds it too.
            if everything {
                self.build_shadow_styles(document, &shadows);
            }
            if self.preferences_changed {
                let sheets = std::mem::take(&mut self.author_sheets);
                self.remove_sheets(document, sheets);
                old.clear();
            }
            if sheets_changed || self.preferences_changed {
                self.sheets_revision += 1;
            }
            let local = self.replace_sheets(document, &old, &sources);
            let url = self.document_url.clone().into();
            if local && !everything {
                document.restyle(&mut self.stylist, &url);
            } else {
                document.cascade(&mut self.stylist, &url);
            }
            document.note_counter_styles(&self.stylist);
            document.note_position_tries(&self.stylist);
            self.sources = sources;
            self.shadow_sources = shadows;
            self.device_changed = false;
            self.preferences_changed = false;
        } else {
            if let Some(read) = read {
                self.shadow_sources = read.shadows;
            }
            document.restyle(&mut self.stylist, &self.document_url.clone().into());
        }
        if cfg!(debug_assertions) && (changed.sheets || changed.attributes) {
            self.report_warnings(document);
        }
        Ok(())
    }

    fn build_shadow_styles(
        &mut self,
        document: &mut Document,
        shadows: &BTreeMap<NodeId, Vec<Source>>,
    ) {
        use style::author_styles::AuthorStyles;
        let parsed: Vec<_> = shadows
            .iter()
            .map(|(&root, sources)| {
                let sheets: Vec<_> = sources
                    .iter()
                    .map(|source| {
                        let sheet = parse_sheet(source, document, Origin::Author);
                        self.resolve_sheet_media(document, &sheet, &source.url);
                        sheet
                    })
                    .collect();
                (root, sheets)
            })
            .collect();
        let mut styles = BTreeMap::new();
        {
            let guard = document.style_lock().read();
            for (root, sheets) in parsed {
                let mut author = AuthorStyles::<DocumentStyleSheet>::new();
                for sheet in sheets {
                    author.stylesheets.append_stylesheet(sheet, &guard);
                }
                author.flush(&mut self.stylist, &guard);
                styles.insert(root, author.data.clone());
            }
        }
        let scoped_slots = shadows
            .iter()
            .filter(|(_, sources)| {
                sources
                    .iter()
                    .flat_map(Source::texts)
                    .any(|css| mentions(css, "@scope") && mentions(css, "::slotted"))
            })
            .map(|(&root, _)| root);
        document.set_shadow_styles(styles, scoped_slots.collect());
    }

    pub fn restyle(&mut self, document: &mut Document) -> Result<(), LoadError> {
        self.update(document, self.media.clone())
    }

    /// Update the reference size for viewport units after cascading the root.
    pub fn set_viewport_scrollbars(&mut self, document: &mut Document, size: vellium_types::Size) {
        if self
            .stylist
            .device_mut()
            .set_viewport_scrollbars(euclid::Size2D::new(size.width, size.height))
        {
            document.cascade(&mut self.stylist, &self.document_url.clone().into());
        }
    }

    /// Takes over the sizes that layout gave the containers, and returns whether
    /// that leaves anything to restyle.
    pub fn resize_containers(
        &self,
        document: &mut Document,
        measured: impl IntoIterator<Item = (NodeId, vellium_mirror::ContainerSize)>,
    ) -> bool {
        document.resize_containers(&self.stylist, measured)
    }

    pub fn sample_animations(&mut self, document: &mut Document) {
        document.restyle(&mut self.stylist, &self.document_url.clone().into());
    }

    /// Resolves font-relative units against `provider` from the next
    /// update on. Without one they use the CSS fallbacks, such as 0.5em
    /// for `ch` and `ex`.
    pub fn set_font_metrics(&mut self, document: &Document, provider: MetricsProvider) {
        self.font_metrics = Some(provider);
        let guard = document.style_lock().read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        let affected = self.stylist.set_device(
            device(self.media.clone(), self.font_metrics.clone()),
            &guards,
        );
        self.stylist.force_stylesheet_origins_dirty(affected);
        self.device_changed = true;
    }

    /// The primary fonts behind font-relative units changed, as when a web
    /// font loads: the next update computes every style again.
    pub fn invalidate_font_metrics(&mut self) {
        self.device_changed = true;
    }

    pub fn set_preferences(&mut self, state: &MediaState) -> bool {
        let preferences = media::Preferences::from(state);
        if preferences == self.preferences {
            return false;
        }
        self.preferences = preferences;
        self.preferences_changed = true;
        true
    }

    fn resolve_sheet_media(&self, document: &Document, sheet: &DocumentStyleSheet, url: &Url) {
        let lock = document.style_lock();
        let lists = {
            let guard = lock.read();
            let contents = sheet.0.contents.read_with(&guard);
            let custom = CustomMediaMap::default();
            std::iter::once(sheet.0.media.clone())
                .chain(
                    contents
                        .iter_rules::<AllRules, _>(self.stylist.device(), &custom, &guard)
                        .filter_map(|rule| match rule {
                            CssRule::Media(media) => Some(media.media_queries.clone()),
                            CssRule::Import(import) => {
                                let sheet = import.read_with(&guard).stylesheet.as_sheet()?;
                                Some(sheet.media.clone())
                            }
                            _ => None,
                        }),
                )
                .collect::<Vec<_>>()
        };
        let url = url.clone().into();
        let mut context = media_context(&url, document.quirks());
        let mut guard = lock.write();
        for list in lists {
            self.preferences
                .resolve(list.write_with(&mut guard), &mut context);
        }
    }

    pub fn set_media(&mut self, document: &Document, mut media: MediaData) -> bool {
        media.quirks_mode = document.quirks();
        if self.media == media {
            return false;
        }
        let guard = document.style_lock().read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        // Another device would not know the font size of the root element, which
        // stays as it is.
        self.stylist.device_mut().set_media_data(media.clone());
        let resized = MediaData {
            viewport_size: media.viewport_size,
            device_size: media.device_size,
            ..self.media.clone()
        };
        if resized == media
            && self.shadow_sources.values().all(Vec::is_empty)
            // Keyframes can use units of the viewport that the style does not.
            && !document.has_animations()
        {
            self.media_flipped |= self.stylist.media_features_changed(&guards);
            self.viewport_resized |= self.stylist.device().used_viewport_size();
            self.media = media;
            return true;
        }
        let device = self.stylist.device();
        let affected = (self.stylist).media_features_change_changed_style(&guards, device);
        self.stylist.force_stylesheet_origins_dirty(affected);
        self.media = media;
        self.device_changed = true;
        true
    }

    pub fn evaluate_media(&self, query: &[u16]) -> (Vec<u16>, bool) {
        let url = self.document_url.clone().into();
        let mut context = media_context(&url, self.media.quirks_mode);
        let mut query = MediaList::parse(
            &mut context,
            &mut Parser::new(&String::from_utf16_lossy(query)),
        );
        let serialized = query.to_css_string().encode_utf16().collect();
        self.preferences.resolve(&mut query, &mut context);
        let matches = query.evaluate(
            self.stylist.device(),
            self.media.quirks_mode,
            &mut CustomMediaEvaluator::none(),
        );
        (serialized, matches)
    }

    pub fn parse_rule(&self, document: &Document, text: &[u16]) -> Option<Vec<u16>> {
        let source = Source {
            css: String::new(),
            url: self.document_url.clone(),
            media: String::new(),
            inline_owner: None,
            owner: None,
            whole_rules: false,
            imports: Some(BTreeMap::new()),
            scope: None,
        };
        let sheet = parse_sheet(&source, document, Origin::Author);
        let lock = document.style_lock();
        let guard = lock.read();
        let context = InsertRuleContext {
            rule_list: &[],
            index: 0,
            containing_rule_types: Default::default(),
            parse_relative_rule_type: None,
        };
        let imports = BTreeMap::new();
        let loader = imports::Loader {
            imports: &imports,
            around: vec![self.document_url.clone()],
            quirks: document.quirks(),
        };
        let rule = CssRule::parse(
            &String::from_utf16_lossy(text),
            context,
            sheet.0.contents.read_with(&guard),
            lock,
            Some(&loader),
            AllowImportRules::Yes,
        )
        .ok()?;
        Some(rule.to_css_string(&guard).encode_utf16().collect())
    }

    pub fn css_supports(&self, condition: &[u16]) -> bool {
        evaluate_supports(
            &String::from_utf16_lossy(condition),
            &self.document_url,
            self.media.quirks_mode,
        )
    }

    /// Gives a custom property a type, as an `@property` rule does.
    pub fn register_property(
        &mut self,
        name: &str,
        syntax: &str,
        inherits: bool,
        initial: Option<&str>,
    ) -> Result<(), RegistrationError> {
        use style::stylist::RegisterCustomPropertyResult as Outcome;
        let url = self.document_url.clone().into();
        let outcome = self
            .stylist
            .register_custom_property(&url, name, syntax, inherits, initial);
        Err(match outcome {
            Outcome::SuccessfullyRegistered => {
                self.device_changed = true;
                return Ok(());
            }
            Outcome::InvalidName => RegistrationError::Name,
            Outcome::AlreadyRegistered => RegistrationError::Registered,
            Outcome::InvalidSyntax => RegistrationError::Syntax,
            Outcome::NoInitialValue => RegistrationError::NoInitialValue,
            Outcome::InvalidInitialValue => RegistrationError::InitialValue,
            Outcome::InitialValueNotComputationallyIndependent => {
                RegistrationError::DependentInitialValue
            }
        })
    }

    /// Every author stylesheet source: the document's, then each shadow root's.
    fn all_sources(&self) -> impl Iterator<Item = &Source> {
        self.sources
            .iter()
            .chain(self.shadow_sources.values().flatten())
    }

    pub fn has_sheet(&self, owner: NodeId) -> bool {
        self.all_sources().any(|source| source.owner == Some(owner))
    }

    pub fn sheet_rules(&self, document: &Document, owner: NodeId) -> Vec<String> {
        let source = self
            .all_sources()
            .find(|source| source.owner == Some(owner));
        // A constructed stylesheet that nothing adopts still has rules.
        let unadopted = source
            .is_none()
            .then(|| sheet_text(document, owner))
            .flatten()
            .map(|css| Source {
                css,
                url: self.document_url.clone(),
                media: String::new(),
                inline_owner: None,
                owner: Some(owner),
                whole_rules: true,
                imports: None,
                scope: None,
            });
        source
            .or(unadopted.as_ref())
            .map(|source| self.rule_texts(document, source))
            .unwrap_or_default()
    }

    fn rule_texts(&self, document: &Document, source: &Source) -> Vec<String> {
        let sheet = parse_sheet(source, document, Origin::Author);
        let guard = document.style_lock().read();
        // An import whose `supports()` does not hold is not a rule of the sheet.
        let holds = |rule: &&CssRule| match rule {
            CssRule::Import(import) => {
                let supports = &import.read_with(&guard).supports;
                supports.as_ref().is_none_or(|supports| supports.enabled)
            }
            _ => true,
        };
        let contents = sheet.0.contents.read_with(&guard);
        let rules = contents.rules(&guard).iter().filter(holds);
        rules.map(|rule| rule.to_css_string(&guard)).collect()
    }

    /// Prints each warning the first time it appears.
    fn report_warnings(&mut self, document: &Document) {
        for warning in self.css_warnings(document) {
            if self.reported.insert(WarningLocation {
                stylesheet: warning.stylesheet.clone(),
                inline_owner: warning.inline_owner,
                style_attribute: warning.style_attribute,
                line: warning.line,
                column: warning.column,
                property: warning.property.clone(),
            }) {
                eprintln!("CSS warning: {warning}");
            }
        }
    }

    /// Counts the changes to the document's own style sheets.
    pub fn sheets_revision(&self) -> u64 {
        self.sheets_revision
    }

    /// The descriptors of the @font-face rules in effect, in cascade order.
    /// `src` URLs resolve against their stylesheet.
    pub fn font_faces(&self, document: &Document) -> Vec<style::font_face::Descriptors> {
        let guard = document.style_lock().read();
        self.stylist
            .iter_extra_data_origins()
            .flat_map(|(data, _)| data.font_faces.iter())
            .map(|(rule, _)| rule.read_with(&guard).descriptors.clone())
            .collect()
    }

    /// Unsupported declarations in the current author stylesheet set.
    pub fn css_warnings(&self, document: &Document) -> Vec<CssWarning> {
        let AuthorSources {
            document: sources,
            inline_styles,
            ..
        } = self.sources(document);
        sources
            .iter()
            .flat_map(|source| {
                let own = support::stylesheet(&source.css, &source.url, source.inline_owner);
                let imports = source.imports.iter().flatten();
                own.into_iter()
                    .chain(imports.flat_map(|(url, css)| support::stylesheet(css, url, None)))
            })
            .chain(
                inline_styles
                    .iter()
                    .flat_map(|(owner, css)| support::attribute(css, &self.document_url, *owner)),
            )
            .collect()
    }

    /// The cascade for a scrollbar part with the given interaction and axis states.
    pub fn scrollbar_style(
        &self,
        document: &Document,
        node: NodeId,
        part: &style::selector_parser::PseudoElement,
        states: &[style::selector_parser::ScrollbarState],
    ) -> Option<Arc<ComputedValues>> {
        if !document.is_connected(node) {
            return None;
        }
        document.scrollbar_style(node, part, states, &self.stylist)
    }

    pub fn computed_style(
        &self,
        document: &Document,
        node: NodeId,
        pseudo: Option<&style::selector_parser::PseudoElement>,
    ) -> Option<Arc<ComputedValues>> {
        if !document.is_connected(node) {
            return None;
        }
        document.queried_style(node, pseudo, &self.stylist)
    }

    /// The style of the first letter of a block, which is in the element `around`.
    pub fn first_letter_style(
        &self,
        document: &Document,
        block: NodeId,
        around: NodeId,
    ) -> Option<Arc<ComputedValues>> {
        document.first_letter_style(block, around, &self.stylist)
    }

    /// The style of the marker of a list item.
    pub fn marker_style(&self, document: &Document, item: NodeId) -> Option<Arc<ComputedValues>> {
        document.marker_style(item, &self.stylist)
    }

    /// The styles that `position-try-fallbacks` gives a box in place of its own.
    pub fn position_fallbacks(
        &self,
        document: &Document,
        node: NodeId,
        style: &ComputedValues,
    ) -> Vec<Arc<ComputedValues>> {
        document.position_fallbacks(node, style, &self.stylist)
    }

    /// The style of canvas text with a `font` and a letter spacing from
    /// [`Self::canvas_letter_spacing`], where an empty one is none.
    pub fn canvas_font(
        &self,
        document: &Document,
        environment: Option<NodeId>,
        font: &str,
        letter_spacing: &str,
    ) -> Option<Arc<ComputedValues>> {
        let spacing =
            canvas_length(letter_spacing).map_or_else(|| "0px".into(), |l| l.for_own_font());
        self.canvas_declarations(
            document,
            environment,
            &[("font", font), ("letter-spacing", &spacing)],
        )
    }

    /// Parses a canvas's `letterSpacing` and writes it as Chromium does.
    pub fn canvas_letter_spacing(&self, text: &[u16]) -> Option<Vec<u16>> {
        let CanvasLength { value, unit } = canvas_length(&String::from_utf16_lossy(text))?;
        // Six significant digits, and an exponent keeps all of them.
        let digits = format!("{value:.5e}");
        let (mantissa, exponent) = digits.split_once('e')?;
        let number = match exponent.parse::<i32>().ok()? {
            -6..=5 => digits.parse::<f64>().ok()?.to_string(),
            exponent => format!("{mantissa}e{exponent:+}"),
        };
        Some(format!("{number}{unit}").encode_utf16().collect())
    }

    pub fn canvas_font_css(
        &self,
        document: &Document,
        canvas: NodeId,
        text: &[u16],
    ) -> Option<Vec<u16>> {
        use style::values::computed::font::{FontFamilyNameSyntax, SingleFontFamily};
        use style::values::computed::{FontStyle, FontWeight, FontWidth};
        let css = self.canvas_font(document, Some(canvas), &String::from_utf16_lossy(text), "")?;
        let font = css.get_font();
        let mut parts = Vec::new();
        if font.font_style != FontStyle::NORMAL {
            parts.push(font.font_style.to_css_string());
        }
        if font.font_variant_caps.to_css_string() == "small-caps" {
            parts.push("small-caps".into());
        }
        if font.font_weight == FontWeight::BOLD {
            parts.push("bold".into());
        } else if font.font_weight != FontWeight::NORMAL {
            parts.push(font.font_weight.to_css_string());
        }
        if font.font_width != FontWidth::NORMAL {
            parts.push(font.font_width.to_css_string());
        }
        parts.push(font.font_size.used_size.0.to_css_string());
        let families: Vec<_> = font
            .font_family
            .families
            .iter()
            .map(|family| match family {
                SingleFontFamily::FamilyName(name)
                    if name.name.contains(' ') || name.name.starts_with("--") =>
                {
                    let mut name = name.clone();
                    name.syntax = FontFamilyNameSyntax::Quoted;
                    name.to_css_string()
                }
                _ => family.to_css_string(),
            })
            .collect();
        parts.push(families.join(", "));
        Some(parts.join(" ").encode_utf16().collect())
    }

    pub fn canvas_filter(
        &self,
        document: &Document,
        environment: Option<NodeId>,
        filter: &[u16],
    ) -> Option<Arc<ComputedValues>> {
        self.canvas_declarations(
            document,
            environment,
            &[("filter", &String::from_utf16_lossy(filter))],
        )
    }

    pub fn canvas_filter_uses_url(&self, document: &Document, filter: &[u16]) -> bool {
        use style::{parser::Parse, values::specified::effects::SpecifiedFilter};
        let url = self.document_url.clone().into();
        let context = author_context(&url, document);
        let filter = String::from_utf16_lossy(filter);
        let mut input = Parser::new(&filter);
        let mut has_url = false;
        while !input.is_exhausted() {
            // Stylo's Servo branch skips SVG URL filters. Recognize the
            // unsupported operation in the Canvas list and let Stylo check
            // that every other operation uses a valid filter function.
            if input.try_parse(|input| input.expect_url()).is_ok() {
                has_url = true;
            } else if SpecifiedFilter::parse(&context, &mut input).is_err() {
                return false;
            }
        }
        has_url
    }

    pub fn canvas_color(
        &self,
        document: &Document,
        canvas: NodeId,
        text: &[u16],
    ) -> Option<[u8; 4]> {
        use style::{color::AbsoluteColor, values::specified::Color};
        let url = self.document_url.clone().into();
        let context = author_context(&url, document);
        let current = document.awaited_style(canvas, &self.stylist);
        let current = current
            .as_ref()
            .map_or(&AbsoluteColor::BLACK, |css| css.get_color());
        let text = String::from_utf16_lossy(text);
        let color = Color::parse_and_compute(
            &context,
            &mut Parser::new(&text),
            Some(self.stylist.device()),
        )
        .ok()?
        .resolve_to_absolute(current);
        Some(canvas_rgba8(&color))
    }

    fn declaration(
        &self,
        document: &Document,
        name: &str,
        value: &str,
    ) -> Option<(
        style::properties::PropertyId,
        style::properties::PropertyDeclarationBlock,
    )> {
        use style::properties::{
            Importance, PropertyDeclarationBlock, PropertyId, SourcePropertyDeclaration,
            parse_one_declaration_into,
        };
        let mut declarations = SourcePropertyDeclaration::default();
        let id = PropertyId::parse_enabled_for_all_content(name).ok()?;
        parse_one_declaration_into(
            &mut declarations,
            id.clone(),
            value,
            Origin::Author,
            &self.document_url.clone().into(),
            None,
            ParsingMode::DEFAULT,
            document.quirks(),
            CssRuleType::Style,
        )
        .ok()?;
        let mut block = PropertyDeclarationBlock::default();
        block.extend(declarations.drain(), Importance::Normal);
        Some((id, block))
    }

    pub fn specified_value(&self, document: &Document, name: &str, value: &str) -> Option<String> {
        let (id, block) = self.declaration(document, name, value)?;
        let mut result = String::new();
        block.property_value_to_css(&id, &mut result).ok()?;
        Some(result)
    }

    /// How many pixels a computed length comes to, with its percentages of
    /// `whole`.
    pub fn length(&self, document: &Document, css: &str, whole: f32) -> Option<f32> {
        let css = self.canvas_declarations(document, None, &[("animation-range-start", css)])?;
        let length = css.get_ui().animation_range_start_at(0).0.lp;
        let whole = style::values::computed::CSSPixelLength::new(whole);
        Some(length.resolve(whole).px())
    }

    fn canvas_declarations(
        &self,
        document: &Document,
        environment: Option<NodeId>,
        declarations: &[(&str, &str)],
    ) -> Option<Arc<ComputedValues>> {
        use style::properties::{Importance, PropertyDeclaration, PropertyDeclarationBlock};
        let mut block = PropertyDeclarationBlock::default();
        for (name, value) in declarations {
            let (_, parsed) = self.declaration(document, name, value)?;
            for declaration in parsed.declarations() {
                block.push(declaration.clone(), Importance::Normal);
            }
        }
        if block.declarations().iter().any(|declaration| {
            matches!(
                declaration,
                PropertyDeclaration::CSSWideKeyword(_) | PropertyDeclaration::WithVariables(_)
            )
        }) {
            return None;
        }
        Some(document.compute_declarations(&self.stylist, environment, block))
    }

    pub fn device_pixel_ratio(&self) -> f32 {
        self.media.device_pixel_ratio.0
    }

    /// The style of an anonymous box, such as a table wrapper that layout
    /// generates around misparented table parts: inherited properties come
    /// from the parent box and the rest take their initial values.
    pub fn anonymous_style(
        &self,
        parent: &ComputedValues,
        display: style::values::computed::Display,
    ) -> Arc<ComputedValues> {
        let mut builder = style::properties::StyleBuilder::for_inheritance(
            self.stylist.device(),
            Some(&self.stylist),
            Some(parent),
            None,
        );
        builder.mutate_box().set_display(display);
        builder.build()
    }

    pub fn set_blob_resolver(&mut self, resolver: std::sync::Arc<vellium_assets::BlobResolver>) {
        self.blob_resolver = Some(resolver);
    }

    pub fn face_descriptors(
        &self,
        document: &Document,
        base: &Url,
        declarations: &[(style::font_face::DescriptorId, &str)],
    ) -> Option<style::font_face::Descriptors> {
        let url = base.clone().into();
        let context = ParserContext::new(
            Origin::Author,
            &url,
            Some(CssRuleType::FontFace),
            ParsingMode::DEFAULT,
            document.quirks(),
            Default::default(),
            None,
            None,
            Default::default(),
        );
        let mut descriptors = style::font_face::Descriptors::default();
        for &(id, value) in declarations {
            descriptors
                .set(id, &context, &mut Parser::new(value))
                .ok()?;
        }
        Some(descriptors)
    }

    pub fn resources(&self) -> vellium_assets::Resources<'_> {
        vellium_assets::Resources {
            pack: Some(self.pack),
            blob_resolver: self.blob_resolver.as_deref(),
            document_url: &self.document_url,
        }
    }

    /// What a sheet imports from the pack, a blob or a `data:` address.
    fn imports(&self, css: &str, url: &Url) -> imports::Imports {
        let read = |url: &Url| {
            if let Some(css) = self.fetched_imports.get(url) {
                return Some(css.clone());
            }
            let sheet = self.resources().get(url)?;
            sheet
                .mime
                .to_ascii_lowercase()
                .starts_with("text/css")
                .then(|| asset_text(&sheet.bytes))
        };
        let mut imports = BTreeMap::new();
        imports::collect(css, url, &read, &mut imports);
        imports
    }

    /// The rules of a sheet that others import, if it could be loaded.
    pub fn imported_rules(&self, document: &Document, url: &str) -> Option<Vec<String>> {
        let url = Url::parse(url).ok()?;
        let source = self
            .all_sources()
            .find_map(|source| source.imports.as_ref()?.get(&url))?;
        Some(self.rule_texts(
            document,
            &Source {
                css: source.clone(),
                url,
                media: String::new(),
                inline_owner: None,
                owner: None,
                whole_rules: false,
                imports: Some(BTreeMap::new()),
                scope: None,
            },
        ))
    }

    /// The addresses that the sheet of an element imports and that could not be
    /// read, with or without what its imports import.
    pub fn missing_imports(&self, owner: NodeId, nested: bool) -> Vec<String> {
        let source = self
            .all_sources()
            .find(|source| source.owner == Some(owner));
        let Some((source, known)) = source.and_then(|it| Some((it, it.imports.as_ref()?))) else {
            return Vec::new();
        };
        std::iter::once((&source.url, source.css.as_str()))
            .chain(
                known
                    .iter()
                    .filter(|_| nested)
                    .map(|(url, css)| (url, css.as_str())),
            )
            .flat_map(|(base, css)| {
                let urls = imports::references(css).into_iter();
                urls.filter_map(|reference| base.join(&reference).ok())
            })
            .filter(|url| !known.contains_key(url))
            .map(String::from)
            .collect()
    }

    /// Takes the text of a sheet that the page fetched because another imports it.
    pub fn add_import(&mut self, url: &str, css: String) {
        if let Ok(url) = Url::parse(url) {
            self.fetched_imports.insert(url, css);
        }
    }

    fn sources(&self, document: &Document) -> AuthorSources {
        let mut sheets = Vec::new();
        let mut shadows: BTreeMap<NodeId, Vec<Source>> = BTreeMap::new();
        let mut inline_styles = Vec::new();
        let root = document.root();
        // Each node walks with the root of its tree: the document, or the
        // shadow root whose stylesheets style it.
        let mut pending = vec![(root, root)];
        while let Some((id, scope)) = pending.pop() {
            let attr = |name| document.attribute(id, name).map(String::from_utf16_lossy);
            let children = document.children(id).unwrap_or_default();
            if let Some(shadow) = document.shadow_root(id) {
                shadows.entry(shadow).or_default();
                pending.push((shadow, shadow));
            }
            pending.extend(children.iter().rev().map(|&child| (child, scope)));
            if let Some(style) = attr("style") {
                inline_styles.push((id, style));
            }
            let (css, url) = match document.sheet_element(id) {
                Some("style") => {
                    if attr("type").is_some_and(|mime| {
                        !mime.is_empty() && !mime.eq_ignore_ascii_case("text/css")
                    }) {
                        continue;
                    }
                    let css = if let Some(rules) = document.sheet_rules(id.raw()) {
                        rules_text(rules)
                    } else {
                        let units: Vec<u16> = children
                            .iter()
                            .filter(|&&child| document.is_text(child))
                            .filter_map(|&child| document.text(child))
                            .flatten()
                            .copied()
                            .collect();
                        String::from_utf16_lossy(&units)
                    };
                    (css, self.document_url.clone())
                }
                Some("link") => {
                    let rel = attr("rel").unwrap_or_default();
                    let has_rel = |name| {
                        rel.split_ascii_whitespace()
                            .any(|part| part.eq_ignore_ascii_case(name))
                    };
                    if !has_rel("stylesheet") || has_rel("alternate") || attr("disabled").is_some()
                    {
                        continue;
                    }
                    // A sheet fetched from the document's server, or rules the
                    // page edited, stand in for the packed file.
                    let edited = document
                        .sheet_rules(id.raw())
                        .filter(|rules| !rules.is_empty());
                    if let Some(rules) = edited {
                        let url = attr("href").and_then(|href| self.document_url.join(&href).ok());
                        (
                            rules_text(rules),
                            url.unwrap_or_else(|| self.document_url.clone()),
                        )
                    } else {
                        let (asset, url) = if let Some(entry) = self.packed_links.get(&id) {
                            let Some(packed) = self.packed_sheet(entry) else {
                                continue;
                            };
                            packed
                        } else {
                            // A link inserted after load: same-origin hrefs read the pack,
                            // as same-origin fetches do. Anything else does not load.
                            let Some((asset, url)) = attr("href")
                                .and_then(|href| self.document_url.join(&href).ok())
                                .filter(|url| url.origin() == self.document_url.origin())
                                .and_then(|url| {
                                    let path = percent_decode_path(url.path())?;
                                    Some((self.pack.entry(&path)?, url))
                                })
                            else {
                                continue;
                            };
                            (asset, url)
                        };
                        (asset_text(&asset.bytes), url)
                    }
                }
                _ => continue,
            };
            let imports = self.imports(&css, &url);
            let source = Source {
                scope: scope_root(document, id, &css, &imports),
                imports: Some(imports),
                css,
                url,
                media: attr("media").unwrap_or_default(),
                inline_owner: (document.sheet_element(id) == Some("style")).then_some(id),
                owner: Some(id),
                whole_rules: document.sheet_rules(id.raw()).is_some(),
            };
            if scope == root {
                sheets.push(source);
            } else {
                shadows.entry(scope).or_default().push(source);
            }
        }
        // Adopted stylesheets follow the tree's own, in adoption order.
        let adopted = |scope| {
            document.adopted_sheets(scope).iter().filter_map(|&sheet| {
                Some(Source {
                    css: sheet_text(document, sheet)?,
                    url: self.document_url.clone(),
                    media: String::from_utf16_lossy(document.sheet_media(sheet)?),
                    inline_owner: None,
                    owner: Some(sheet),
                    whole_rules: true,
                    imports: None,
                    scope: None,
                })
            })
        };
        sheets.extend(adopted(root));
        for (&shadow, sources) in &mut shadows {
            sources.extend(adopted(shadow));
        }
        AuthorSources {
            document: sheets,
            shadows,
            inline_styles,
        }
    }
}

fn with_sheets(
    shadows: &BTreeMap<NodeId, Vec<Source>>,
) -> impl Iterator<Item = (&NodeId, &Vec<Source>)> {
    shadows.iter().filter(|(_, sources)| !sources.is_empty())
}

fn scope_root(
    document: &Document,
    owner: NodeId,
    css: &str,
    imports: &imports::Imports,
) -> Option<ImplicitScopeRoot> {
    std::iter::once(css)
        .chain(imports.values().map(String::as_str))
        .any(|css| mentions(css, "@scope"))
        .then(|| document.scope_root(owner))
        .flatten()
}

/// Whether a text has a word of CSS syntax somewhere, in any case.
fn mentions(css: &str, word: &str) -> bool {
    css.match_indices(&word[..1]).any(|(at, _)| {
        css.as_bytes()[at..]
            .get(..word.len())
            .is_some_and(|text| text.eq_ignore_ascii_case(word.as_bytes()))
    })
}

fn asset_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_start_matches('\u{feff}')
        .to_owned()
}

/// A constructed stylesheet's rule text.
fn sheet_text(document: &Document, sheet: NodeId) -> Option<String> {
    document.sheet_media(sheet)?;
    Some(rules_text(
        document.sheet_rules(sheet.raw()).unwrap_or_default(),
    ))
}

fn rules_text(rules: &[Box<[u16]>]) -> String {
    rules
        .iter()
        .map(|rule| String::from_utf16_lossy(rule))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Turns on the Stylo preferences for the features layout and paint honour.
/// Stylo drops a declaration whose property's preference is off, so
/// `CSS.supports` reports it unsupported.
pub(crate) fn enable_preferences() {
    stylo_static_prefs::set_pref!("layout.css.has-selector.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.nth-child-of.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.appearance.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.text-overflow.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.scrollbar-styling.enabled", true);
    // Layout sizes, lays out and clips contained boxes.
    stylo_static_prefs::set_pref!("layout.css.contain.enabled", true);
    // The document restyles what is in a container once layout knows its size.
    stylo_static_prefs::set_pref!("layout.css.container-queries.enabled", true);
    // Script moves these animations by the scrolls.
    stylo_static_prefs::set_pref!("layout.css.scroll-driven-animations.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.grid-template-subgrid-value.enabled", true);
    // Layout finds the anchors of out-of-flow boxes and tries their fallbacks.
    stylo_static_prefs::set_pref!("layout.css.anchor-positioning.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.style-queries.enabled", true);
    // Paint and the GPU renderer filter what lies behind the box.
    stylo_static_prefs::set_pref!("layout.css.backdrop-filter.enabled", true);
    // Paint cuts backgrounds out to the shape of the text on them.
    stylo_static_prefs::set_pref!("layout.css.background-clip.text.enabled", true);
    // Paint draws masks over the group of the box.
    stylo_static_prefs::set_pref!("layout.css.masking.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.hyphens.enabled", true);
    // Paint clips to any path.
    stylo_static_prefs::set_pref!("layout.css.basic-shape-shape.enabled", true);
    // Text is painted in its fill color.
    stylo_static_prefs::set_pref!("layout.css.webkit-text-fill-color.enabled", true);
    // Text shaping sets the variation axes and the optical size.
    stylo_static_prefs::set_pref!("layout.css.font-variations.enabled", true);
    // Text shaping asks the font for each kind of small capitals, and makes
    // them from its capitals if it has none.
    stylo_static_prefs::set_pref!("layout.css.font-variant-caps.all-values.enabled", true);
    // Glyph rasterization synthesizes bold and italic, and shaping small
    // capitals, unless `font-synthesis` turns them off. Positions are never
    // synthesized, so `none` holds for those too.
    stylo_static_prefs::set_pref!("layout.css.font-synthesis.enabled", true);
    // The line breaker indents by all keywords of `text-indent`.
    stylo_static_prefs::set_pref!("layout.css.text-indent-keywords.enabled", true);
    // Layout sizes the first letter of a block by lines and puts it beside them.
    stylo_static_prefs::set_pref!("layout.css.initial-letter.enabled", true);
    // The line breaker takes it for `overflow-wrap: anywhere`.
    stylo_static_prefs::set_pref!("layout.css.word-break.break-word.enabled", true);
    // The line breaker balances lines and avoids a last word on its own.
    stylo_static_prefs::set_pref!("layout.css.text-wrap-style.balance.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.text-wrap-style.pretty.enabled", true);
    // The compositor stops scroll chaining at a box that contains its
    // overscroll.
    stylo_static_prefs::set_pref!("layout.css.overscroll-behavior.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.starting-style-at-rules.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.display-animations.enabled", true);
    stylo_static_prefs::set_pref!("layout.css.at-scope.enabled", true);
}

fn author_context<'a>(
    url: &'a style::stylesheets::UrlExtraData,
    document: &Document,
) -> ParserContext<'a> {
    ParserContext::new(
        Origin::Author,
        url,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        document.quirks(),
        Default::default(),
        None,
        None,
        Default::default(),
    )
}

struct CanvasLength {
    value: f32,
    /// In lowercase.
    unit: String,
}

/// Chromium takes a single dimension for a canvas's letter spacing, without
/// space around it, and no math function.
fn canvas_length(text: &str) -> Option<CanvasLength> {
    let mut input = Parser::new(text);
    let Ok(&cssparser::Token::Dimension {
        value, ref unit, ..
    }) = input.next_including_whitespace()
    else {
        return None;
    };
    let unit = unit.to_ascii_lowercase();
    // Adding zero leaves no negative one.
    let value = value.clamp(f32::MIN, f32::MAX) + 0.0;
    let length = CanvasLength { value, unit };
    (input.next_including_whitespace().is_err() && length.own_unit().is_some()).then_some(length)
}

impl CanvasLength {
    /// Chromium resolves the spacing against the font of the canvas alone.
    /// That font stands in for the root element's, and viewports, containers
    /// and lines have no size, which gives an empty unit here. `None` if the
    /// unit is not one of a length.
    fn own_unit(&self) -> Option<&str> {
        Some(match &*self.unit {
            "rem" => "em",
            "rex" => "ex",
            "rch" => "ch",
            "rcap" => "cap",
            "ric" => "ic",
            unit @ ("em" | "ex" | "ch" | "cap" | "ic") => unit,
            unit @ ("px" | "in" | "cm" | "mm" | "q" | "pt" | "pc") => unit,
            "lh" | "rlh" => "",
            "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax" => "",
            unit => {
                let side = unit.strip_prefix(['s', 'l', 'd']).unwrap_or(unit);
                matches!(side, "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax").then_some("")?
            }
        })
    }

    fn for_own_font(&self) -> String {
        match self.own_unit() {
            None | Some("") => "0px".into(),
            Some(unit) => format!("{}{unit}", self.value),
        }
    }
}

/// Canvas stream colours are unpremultiplied, sRGB, and stored as RGBA8.
pub fn canvas_rgba8(value: &style::color::AbsoluteColor) -> [u8; 4] {
    let color = value.to_color_space(style::color::ColorSpace::Srgb);
    [
        color.components.0,
        color.components.1,
        color.components.2,
        color.alpha,
    ]
    .map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// What `CSS.supports(condition)` answers in a document at `url`: the same
/// as an `@supports` rule with that condition.
fn evaluate_supports(condition: &str, url: &Url, quirks_mode: QuirksMode) -> bool {
    let url = url.clone().into();
    let mut context = support::supports_context(&url, quirks_mode);
    Parser::new(&control_parts(condition))
        .parse_entirely(style::stylesheets::supports_rule::parse_condition_or_declaration)
        .is_ok_and(|condition| support::condition_holds(&condition, &mut context))
}

/// How many top-level rules Stylo keeps from author CSS, parsed as the
/// cascade parses a stylesheet.
fn author_rule_count(css: &str, url: Url) -> usize {
    let Some(root) = NodeId::new(1, 0) else {
        return 0;
    };
    let Ok(document) = Document::new(root, QuirksMode::NoQuirks) else {
        return 0;
    };
    let source = Source {
        css: css.into(),
        url,
        media: String::new(),
        inline_owner: None,
        owner: None,
        whole_rules: false,
        imports: Some(BTreeMap::new()),
        scope: None,
    };
    let sheet = parse_sheet(&source, &document, Origin::Author);
    let guard = document.style_lock().read();
    sheet.0.contents.read_with(&guard).rules(&guard).len()
}

/// The parts of a range, date, color or file input, a progress bar and a meter
/// are real elements in its shadow tree, so the pseudo-elements that name them
/// select those parts.
fn control_parts(css: &str) -> std::borrow::Cow<'_, str> {
    const PARTS: [&str; 25] = [
        "slider-runnable-track",
        "slider-thumb",
        "progress-inner-element",
        "progress-bar",
        "progress-value",
        "meter-inner-element",
        "meter-bar",
        "meter-optimum-value",
        "meter-suboptimum-value",
        "meter-even-less-good-value",
        // The longer names come before those that they start with.
        "datetime-edit-fields-wrapper",
        "datetime-edit-text",
        "datetime-edit-year-field",
        "datetime-edit-month-field",
        "datetime-edit-week-field",
        "datetime-edit-day-field",
        "datetime-edit-hour-field",
        "datetime-edit-minute-field",
        "datetime-edit-second-field",
        "datetime-edit-millisecond-field",
        "datetime-edit-ampm-field",
        "datetime-edit",
        "calendar-picker-indicator",
        "color-swatch-wrapper",
        "color-swatch",
    ];
    let groups = [
        "slider-",
        "progress-",
        "meter-",
        "datetime-",
        "calendar-",
        "color-swatch",
    ];
    let file = ["::file-selector-button", "::-webkit-file-upload-button"];
    let named = groups
        .iter()
        .any(|group| css.contains(&format!("::-webkit-{group}")));
    if !named && !file.iter().any(|name| css.contains(name)) {
        return css.into();
    }
    let css = file.iter().fold(css.to_owned(), |css, name| {
        css.replace(name, "::part(-webkit-file-upload-button)")
    });
    PARTS
        .iter()
        .fold(css, |css, part| {
            let selector = format!("::part(-webkit-{part})");
            css.replace(&format!("::-webkit-{part}"), &selector)
        })
        .into()
}

fn parse_sheet(source: &Source, document: &Document, origin: Origin) -> DocumentStyleSheet {
    let sheet = parse_rules(source, document.style_lock(), document.quirks(), origin);
    judge_supports(source, &sheet);
    sheet
}

/// Parses a sheet without taking the lock, which the document's thread can hold.
fn parse_rules(
    source: &Source,
    lock: &SharedRwLock,
    quirks: QuirksMode,
    origin: Origin,
) -> DocumentStyleSheet {
    let url = source.url.clone().into();
    let mut context = ParserContext::new(
        origin,
        &url,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        quirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let media = MediaList::parse(&mut context, &mut Parser::new(&source.media));
    let css = control_parts(&source.css);
    let loader = source.imports.as_ref().map(|imports| imports::Loader {
        imports,
        around: vec![source.url.clone()],
        quirks,
    });
    let mut sheet = Stylesheet::from_str(
        &css,
        url,
        origin,
        Arc::new(lock.wrap(media)),
        lock.clone(),
        loader
            .as_ref()
            .map(|loader| loader as &dyn StylesheetLoader),
        None,
        quirks,
        if loader.is_some() {
            AllowImportRules::Yes
        } else {
            AllowImportRules::No
        },
    );
    if let Some(root) = source.scope {
        sheet.scope_root = root;
    }
    DocumentStyleSheet(Arc::new(sheet))
}

fn judge_supports(source: &Source, sheet: &DocumentStyleSheet) {
    if source.texts().any(|css| mentions(css, "@supports")) {
        support::judge_supports_rules(&sheet.0);
    }
}

fn media_context(url: &style::stylesheets::UrlExtraData, quirks: QuirksMode) -> ParserContext<'_> {
    ParserContext::new(
        Origin::Author,
        url,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        quirks,
        Default::default(),
        None,
        None,
        Default::default(),
    )
}

/// Screen media for a CSS viewport at a given device scale.
pub fn screen(width: f32, height: f32, scale: f32) -> MediaData {
    MediaData {
        media_type: MediaType::screen(),
        viewport_size: euclid::Size2D::new(width, height),
        device_size: euclid::Size2D::new(width * scale, height * scale),
        device_pixel_ratio: euclid::Scale::new(scale),
        quirks_mode: QuirksMode::NoQuirks,
        prefers_color_scheme: PrefersColorScheme::Light,
        primary_pointer_capabilities: Default::default(),
        all_pointer_capabilities: Default::default(),
    }
}

fn device(media: MediaData, font_metrics: Option<MetricsProvider>) -> Device {
    let provider: Box<dyn FontMetricsProvider> = match font_metrics {
        Some(provider) => Box::new(SharedFontMetrics(provider)),
        None => Box::new(DefaultFontMetrics),
    };
    Device::new(
        ComputedValues::initial_values_with_font_override(Font::initial_values()),
        provider,
        "Submit".into(),
        media,
    )
}

/// Each device the cascade creates asks the same provider.
#[derive(Debug)]
struct SharedFontMetrics(MetricsProvider);

impl FontMetricsProvider for SharedFontMetrics {
    fn query_font_metrics(
        &self,
        vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        self.0.query_font_metrics(vertical, font, base_size, flags)
    }

    fn base_size_for_generic(&self, family: GenericFontFamily) -> Length {
        self.0.base_size_for_generic(family)
    }
}

#[derive(Debug)]
struct DefaultFontMetrics;

impl FontMetricsProvider for DefaultFontMetrics {
    fn query_font_metrics(
        &self,
        _: bool,
        _: &Font,
        _: CSSPixelLength,
        _: QueryFontMetricsFlags,
    ) -> FontMetrics {
        FontMetrics::default()
    }

    fn base_size_for_generic(&self, family: GenericFontFamily) -> Length {
        Length::new(if family == GenericFontFamily::Monospace {
            13.0
        } else {
            16.0
        })
    }
}

/// A URL path as a pack path: percent escapes decoded, which must yield UTF-8.
fn percent_decode_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}
