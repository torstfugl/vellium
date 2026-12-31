// SPDX-License-Identifier: MIT

//! One ES module registry per document, including the private vellium-dom prelude.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Instant,
};

use percent_encoding::percent_decode_str;
use url::Url;
use v8::{Local, PinScope};
use vellium_assets::{AssetBytes, Pack, PackError};
use vellium_types::pack::{ScriptKind, is_valid_pack_path};

use crate::{bootstrap::PackedDocument, context_slots::ContextSlots, module_cache};

pub(crate) const RUNTIME_ENTRY: &str = "vellium-runtime:///runtime.js";
pub(crate) const RUNTIME_JOURNAL: &str = "vellium-runtime:///journal.js";
pub(crate) const RUNTIME_WORKER: &str = "vellium-runtime:///worker-global.js";

type LookupFn = dyn Fn(&str) -> Option<(String, Vec<u8>)> + Send + Sync;
type EntryResult = Result<Option<(String, AssetBytes)>, PackError>;

pub(crate) enum PackLookup {
    Archive(Arc<Pack>),
    Callback(Box<LookupFn>),
}

impl PackLookup {
    pub(crate) fn entry(&self, path: &str) -> EntryResult {
        match self {
            Self::Archive(pack) => Ok(pack.read_entry(path)?.map(|a| (a.mime.to_owned(), a.bytes))),
            Self::Callback(f) => Ok(f(path).map(|(mime, bytes)| (mime, bytes.into()))),
        }
    }

    fn mime(&self, path: &str) -> Option<String> {
        match self {
            Self::Archive(pack) => pack.entry_mime(path).map(str::to_owned),
            Self::Callback(f) => f(path).map(|(mime, _)| mime),
        }
    }
}

/// A script that another thread read, and what the code cache has for it.
struct ReadScript {
    text: Result<Option<String>, String>,
    cache: Option<(PathBuf, Option<Vec<u8>>)>,
}
type ReadAhead = HashMap<Url, mpsc::Receiver<ReadScript>>;

type RuntimeLookup = dyn Fn(&str) -> Option<String> + Send + Sync;

/// The composition root adapts Pack::entry and the embedded, compiled DOM
/// modules to these lookups. Keys are absolute canonical paths. Workers read
/// the same lookups from their own threads.
pub struct ScriptSources {
    pub origins: crate::AppOrigins,
    pub(crate) inspector: Option<(crate::inspector::InspectorTarget, bool)>,
    inspector_registry: Option<crate::inspector::InspectorRegistry>,
    pub(crate) session: Arc<vellium_types::host::WindowSession>,
    /// Top-level window capabilities. Workers have no browsing context.
    pub window_context: Option<Arc<dyn vellium_types::host::WindowContext>>,
    pack: Arc<PackLookup>,
    runtime: Arc<RuntimeLookup>,
    /// The document's HTTP origin provides what the pack does not.
    pub(crate) served: bool,
    /// Write the page's console to stderr.
    pub(crate) console: bool,
    module_cache: bool,
    ahead: ReadAhead,
    pub(crate) blobs: crate::BlobRegistry,
    pub(crate) canvas: Option<Box<dyn crate::CanvasBackend>>,
    pub(crate) host_requests: Option<std::sync::mpsc::Sender<vellium_types::host::HostRequest>>,
    /// Whether the pack configures an application updater, so the page may see `updater`.
    pub(crate) updater: bool,
    pub(crate) storage_root: Option<std::path::PathBuf>,
    pub(crate) shutdown: crate::DocumentShutdown,
    pub(crate) native: Option<std::sync::Arc<dyn vellium_types::native::NativeDispatcher>>,
    pub(crate) error_observers: crate::ScriptErrorObservers,
    /// Records the window's top-level document for replay. A developer hook.
    pub(crate) journal_tap: Option<Arc<dyn vellium_journal::JournalTap>>,
    /// Warn when a layout read forces the engine to lay out. A developer hook.
    pub(crate) forced_layout: bool,
    /// Where the window is, if there is one.
    pub(crate) placement: Option<vellium_types::host::WindowPlacement>,
}

impl ScriptSources {
    pub fn new(
        pack: impl Fn(&str) -> Option<(String, Vec<u8>)> + Send + Sync + 'static,
        runtime: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self::with_lookup(PackLookup::Callback(Box::new(pack)), runtime)
    }

    pub fn from_pack(
        pack: Arc<Pack>,
        runtime: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self::with_lookup(PackLookup::Archive(pack), runtime)
    }

    fn with_lookup(
        pack: PackLookup,
        runtime: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            window_context: None,
            session: Default::default(),
            origins: Default::default(),
            inspector: None,
            inspector_registry: None,
            pack: Arc::new(pack),
            runtime: Arc::new(runtime),
            served: false,
            console: false,
            module_cache: true,
            ahead: ReadAhead::new(),
            blobs: Default::default(),
            canvas: None,
            host_requests: None,
            updater: false,
            storage_root: None,
            shutdown: Default::default(),
            native: None,
            error_observers: Default::default(),
            journal_tap: None,
            forced_layout: false,
            placement: None,
        }
    }

    /// Warn, through the page's console, when a layout read forces a layout.
    pub fn with_forced_layout_detection(mut self) -> Self {
        self.forced_layout = true;
        self
    }

    /// Record every journal flush and frame of the top-level document to `tap`.
    pub fn with_journal_tap(mut self, tap: Arc<dyn vellium_journal::JournalTap>) -> Self {
        self.journal_tap = Some(tap);
        self
    }

    /// Report every uncaught script failure of this document, its frames and
    /// its workers to `observer`.
    pub fn add_script_error_observer(&self, observer: Arc<dyn crate::ScriptErrorObserver>) {
        self.error_observers.add(observer);
    }

    /// Register this window and propagate its discovery service to workers.
    pub fn with_inspector(
        mut self,
        target: crate::inspector::InspectorTarget,
        break_on_start: bool,
    ) -> Self {
        self.inspector_registry = Some(target.registry());
        self.inspector = Some((target, break_on_start));
        self
    }

    pub(crate) fn inspector_maps(&self, url: &Url) -> Option<crate::inspector::maps::PackedMaps> {
        (!self.served).then(|| crate::inspector::maps::PackedMaps::new(url, self.pack.clone()))
    }

    /// Expose the app runtime's native modules to the document's JavaScript.
    pub fn with_native(
        mut self,
        dispatcher: std::sync::Arc<dyn vellium_types::native::NativeDispatcher>,
    ) -> Self {
        self.error_observers
            .add(Arc::new(crate::errors::NativeForwarder(dispatcher.clone())));
        self.native = Some(dispatcher);
        self
    }
    /// Load what the pack does not hold from the document's own HTTP origin.
    pub fn with_served_origin(mut self) -> Self {
        self.served = true;
        self
    }

    /// A development server is a served origin whose page logs to stderr.
    pub fn with_dev_server(mut self) -> Self {
        self.console = true;
        self.module_cache = false;
        self.with_served_origin()
    }

    /// Route clipboard and dialog requests to the host. Return results as
    /// DocumentTask::HostReply on this document's queue.
    pub fn with_host_requests(
        mut self,
        sender: std::sync::mpsc::Sender<vellium_types::host::HostRequest>,
    ) -> Self {
        self.host_requests = Some(sender);
        self
    }

    /// Expose the application updater to the page. Call this only when the
    /// pack configures one: its absence is how apps detect the feature.
    pub fn with_updater(mut self) -> Self {
        self.updater = true;
        self
    }

    /// Override the per-user storage base, for isolated document hosts and tests.
    pub fn with_storage_root(mut self, root: std::path::PathBuf) -> Self {
        self.storage_root = Some(root);
        self
    }

    /// Share the document's object URLs with a host asset resolver.
    pub fn with_blob_registry(mut self, blobs: crate::BlobRegistry) -> Self {
        self.blobs = blobs;
        self
    }

    /// Attach the canvas services supplied by the document host.
    pub fn with_canvas_backend(mut self, backend: impl crate::CanvasBackend + 'static) -> Self {
        self.canvas = Some(Box::new(backend));
        self
    }

    pub fn with_placement(
        mut self,
        placement: Option<vellium_types::host::WindowPlacement>,
    ) -> Self {
        self.placement = placement;
        self
    }

    /// Share the document's stop signal with the host that owns its services.
    pub fn with_shutdown(mut self, shutdown: crate::DocumentShutdown) -> Self {
        self.shutdown = shutdown;
        self
    }

    pub(crate) fn entry(&self, path: &str) -> EntryResult {
        self.pack.entry(path)
    }

    fn cache_root(&self) -> Option<PathBuf> {
        self.module_cache
            .then(|| module_cache::root(self.storage_root.as_deref()))?
    }

    /// Has another thread read the document's own scripts from the pack, in the
    /// order they run, while its thread starts the engine.
    pub(crate) fn read_ahead(&mut self, document: &str, packed: &[u8]) {
        let (Ok(document), Ok(packed)) = (Url::parse(document), PackedDocument::read(packed))
        else {
            return;
        };
        let mut scripts = Vec::new();
        for (entry, source, _) in packed.scripts() {
            let module = entry.kind == ScriptKind::ExternalModule;
            if !module && entry.kind != ScriptKind::ExternalClassic {
                continue;
            }
            let source: Vec<_> = source.units().collect();
            let Ok(url) = resolve_url(&document, &String::from_utf16_lossy(&source)) else {
                continue;
            };
            let Ok(path) = pack_path(&url) else { continue };
            if self.pack.mime(&path).is_some() && !self.ahead.contains_key(&url) {
                let (send, script) = mpsc::sync_channel(1);
                self.ahead.insert(url.clone(), script);
                scripts.push((url, path, module, send));
            }
        }
        if scripts.is_empty() {
            return;
        }
        let pack = Arc::clone(&self.pack);
        let root = self.cache_root();
        // Without the thread its senders are gone, and the document reads
        // each script when it runs.
        let _ = std::thread::Builder::new()
            .name("vellium-scripts".into())
            .spawn(move || {
                for (url, path, module, send) in scripts {
                    let text = packed_script(&pack, &path);
                    let cache = match (&root, &text) {
                        (Some(root), Ok(Some(text))) if module && cacheable(&url, text) => {
                            let path = module_cache::entry(root, url.as_str(), text);
                            let bytes = module_cache::read(&path);
                            Some((path, bytes))
                        }
                        _ => None,
                    };
                    let _ = send.send(ReadScript { text, cache });
                }
            });
    }

    /// The sources a worker thread loads its scripts from: the pack, the
    /// runtime modules, the served origin and the document's object URLs.
    pub(crate) fn share(&self) -> SharedSources {
        SharedSources {
            inspector_registry: self.inspector_registry.clone(),
            origins: self.origins.clone(),
            pack: Arc::clone(&self.pack),
            runtime: Arc::clone(&self.runtime),
            served: self.served,
            blobs: self.blobs.clone(),
            error_observers: self.error_observers.clone(),
        }
    }
}

/// The thread-safe part of a document's ScriptSources.
#[derive(Clone)]
pub(crate) struct SharedSources {
    pub(crate) inspector_registry: Option<crate::inspector::InspectorRegistry>,
    origins: crate::AppOrigins,
    pack: Arc<PackLookup>,
    runtime: Arc<RuntimeLookup>,
    served: bool,
    blobs: crate::BlobRegistry,
    error_observers: crate::ScriptErrorObservers,
}

impl From<SharedSources> for ScriptSources {
    /// A worker compiles its modules without the document's code cache.
    fn from(shared: SharedSources) -> Self {
        Self {
            window_context: None,
            session: Default::default(),
            pack: shared.pack,
            origins: shared.origins,
            inspector: None,
            inspector_registry: shared.inspector_registry,
            runtime: shared.runtime,
            served: shared.served,
            console: false,
            module_cache: false,
            ahead: ReadAhead::new(),
            blobs: shared.blobs,
            canvas: None,
            host_requests: None,
            updater: false,
            storage_root: None,
            shutdown: Default::default(),
            native: None,
            error_observers: shared.error_observers,
            journal_tap: None,
            forced_layout: false,
            placement: None,
        }
    }
}

impl std::fmt::Debug for ScriptSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptSources").finish_non_exhaustive()
    }
}

struct Entry {
    base: Url,
    module: v8::Global<v8::Module>,
    evaluation: Option<v8::Global<v8::Promise>>,
}

struct ServedImport {
    root: Url,
    frontier: VecDeque<Url>,
    seen: HashSet<Url>,
    resolver: v8::Global<v8::PromiseResolver>,
}

struct ServedModules {
    fetch: v8::Global<v8::Function>,
    sources: HashMap<Url, v8::Global<v8::Promise>>,
    pending: Vec<ServedImport>,
}

pub(crate) struct Loader {
    sources: ScriptSources,
    document: Url,
    modules: HashMap<String, Entry>,
    scripts: HashMap<i32, String>,
    imports: VecDeque<(Url, v8::Global<v8::PromiseResolver>)>,
    served: Option<ServedModules>,
    cache_root: Option<PathBuf>,
    cached: Vec<CachedModule>,
    start: Instant,
}

/// A module that the code cache can hold, and how many bytes it has for it, or
/// the greatest number if they were too many to keep.
struct CachedModule {
    path: PathBuf,
    module: v8::Global<v8::Module>,
    bytes: usize,
    /// V8 did not take what the cache has.
    rejected: bool,
}

/// Preserve the Window's DOM constructors when replacing its initial blank Document.
pub(crate) struct RuntimeModules(HashMap<String, Entry>);
pub(crate) fn take_runtime(scope: &mut PinScope) -> Option<RuntimeModules> {
    let loader = scope.remove_context_slot::<Loader>()?;
    Some(RuntimeModules(
        loader
            .modules
            .into_iter()
            .filter(|(url, _)| url.starts_with("vellium-runtime:"))
            .collect(),
    ))
}

pub(crate) fn install(scope: &mut PinScope<'_, '_>, document: Url, sources: ScriptSources) {
    let cache_root = sources.cache_root();
    if scope.get_slot::<crate::ScriptErrorObservers>().is_none() {
        scope.set_slot(sources.error_observers.clone());
    }
    scope.set_context_slot(Loader {
        document,
        sources,
        modules: HashMap::new(),
        scripts: HashMap::new(),
        imports: VecDeque::new(),
        served: None,
        cache_root,
        cached: Vec::new(),
        start: Instant::now(),
    });
    if let Some(RuntimeModules(modules)) = scope.remove_context_slot::<RuntimeModules>() {
        let scripts: Vec<_> = modules
            .iter()
            .filter_map(|(name, entry)| {
                Some((Local::new(scope, &entry.module).script_id()?, name.clone()))
            })
            .collect();
        let loader = scope.context_slot_mut::<Loader>().unwrap();
        loader.scripts.extend(scripts);
        loader.modules.extend(modules);
    }
    scope.set_host_import_module_dynamically_callback(dynamic_import);
    scope.set_host_initialize_import_meta_object_callback(import_meta);
}

pub(crate) fn install_module_fetch(scope: &mut PinScope<'_, '_>, fetch: Local<'_, v8::Function>) {
    if registry(scope).sources.served {
        let fetch = v8::Global::new(scope, fetch);
        scope.context_slot_mut::<Loader>().unwrap().served = Some(ServedModules {
            fetch,
            sources: HashMap::new(),
            pending: Vec::new(),
        });
    }
}

pub(crate) fn pack_entry(scope: &mut PinScope<'_, '_>, path: &str) -> EntryResult {
    registry(scope).sources.entry(path)
}

pub(crate) fn pack_has(scope: &PinScope<'_, '_>, path: &str) -> bool {
    registry(scope).sources.pack.mime(path).is_some()
}

/// The script error observers of the document or worker this realm belongs to.
///
/// A frame's context has no loader of its own; the isolate's observers, set
/// by the first install, belong to the same window.
pub(crate) fn error_observers(scope: &PinScope<'_, '_>) -> crate::ScriptErrorObservers {
    scope
        .context_slot::<Loader>()
        .map(|loader| loader.sources.error_observers.clone())
        .or_else(|| scope.get_slot::<crate::ScriptErrorObservers>().cloned())
        .unwrap_or_default()
}

fn registry<'a>(scope: &'a PinScope<'_, '_>) -> &'a Loader {
    scope
        .context_slot::<Loader>()
        .expect("module loader installed")
}

pub(crate) fn pack_path(url: &Url) -> Result<String, String> {
    let path = url.path();
    if path
        .as_bytes()
        .windows(3)
        .any(|part| part.eq_ignore_ascii_case(b"%2f") || part.eq_ignore_ascii_case(b"%5c"))
    {
        return Err(format!("encoded separator in script URL {url}"));
    }
    let path = percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| format!("invalid UTF-8 in script URL {url}"))?;
    if !is_valid_pack_path(&path) {
        return Err(format!("invalid script path {path}"));
    }
    Ok(path.into_owned())
}

fn resolve_url(base: &Url, specifier: &str) -> Result<Url, String> {
    if !(specifier.starts_with(['/', '?', '#'])
        || specifier.starts_with("./")
        || specifier.starts_with("../")
        || Url::parse(specifier).is_ok())
    {
        return Err(format!("unresolved bare specifier {specifier:?}"));
    }
    let url = base
        .join(specifier)
        .map_err(|error| format!("invalid module URL {specifier:?}: {error}"))?;
    let allowed = if base.scheme() == "vellium-runtime" {
        url.scheme() == "vellium-runtime" && url.host_str().is_none()
    } else {
        url.origin() == base.origin()
            && matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    };
    if !allowed {
        return Err(format!("module URL is outside its pack: {url}"));
    }
    Ok(url)
}

pub(crate) fn stylesheet_url(scope: &PinScope<'_, '_>, path: &str) -> Option<String> {
    let loader = registry(scope);
    let url = resolve_url(&loader.document, path).ok()?;
    let mime = loader.sources.pack.mime(&pack_path(&url).ok()?)?;
    mime.split(';')
        .next()?
        .trim()
        .eq_ignore_ascii_case("text/css")
        .then(|| url.into())
}

pub(crate) fn is_javascript(mime: &str) -> bool {
    let essence = mime.split(';').next().unwrap_or_default().trim();
    matches!(
        essence.to_ascii_lowercase().as_str(),
        "text/javascript" | "application/javascript" | "text/ecmascript" | "application/ecmascript"
    )
}

fn source_text(loader: &Loader, url: &Url) -> Result<Option<String>, String> {
    // Worker entries can be object URLs or data: URLs. A module's imports
    // still resolve only to its own origin's HTTP(S) URLs.
    match url.scheme() {
        "blob" => {
            return loader
                .sources
                .blobs
                .resolve(url.as_str())
                .and_then(|blob| blob.data.read_all().ok())
                .map(|bytes| Some(String::from_utf8_lossy(&bytes).into_owned()))
                .ok_or_else(|| format!("missing blob script {url}"));
        }
        "data" => {
            return data_url::DataUrl::process(url.as_str())
                .ok()
                .and_then(|data| data.decode_to_vec().ok())
                .map(|(bytes, _)| Some(String::from_utf8_lossy(&bytes).into_owned()))
                .ok_or_else(|| format!("invalid data script {url}"));
        }
        _ => {}
    }
    let path = pack_path(url)?;
    if url.scheme() == "vellium-runtime" {
        return (loader.sources.runtime)(&path)
            .map(Some)
            .ok_or_else(|| format!("missing vellium-dom runtime module {path}"));
    }
    packed_script(&loader.sources.pack, &path)
}

fn packed_script(pack: &PackLookup, path: &str) -> Result<Option<String>, String> {
    let Some((mime, bytes)) = pack
        .entry(path)
        .map_err(|error| format!("packed script {path}: {error}"))?
    else {
        return Ok(None);
    };
    if !is_javascript(&mime) {
        return Err(format!("packed script {path} has MIME {mime}"));
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    Ok(Some(String::from_utf8_lossy(bytes).into_owned()))
}

/// The script, from the thread that read it ahead if one did.
fn read_script(scope: &mut PinScope<'_, '_>, url: &Url) -> ReadScript {
    let loader = scope
        .context_slot_mut::<Loader>()
        .expect("module loader installed");
    let ahead = loader.sources.ahead.remove(url);
    if let Some(script) = ahead.and_then(|script| script.recv().ok()) {
        return script;
    }
    let text = source_text(loader, url);
    let cache = match &text {
        Ok(Some(text)) => cache_path(loader, url, text).map(|path| {
            let bytes = module_cache::read(&path);
            (path, bytes)
        }),
        _ => None,
    };
    ReadScript { text, cache }
}

/// Script text for V8, which keeps long ASCII text without a copy of its own.
fn script_string<'s>(scope: &mut PinScope<'s, '_>, text: String) -> Option<Local<'s, v8::String>> {
    if text.len() >= module_cache::MIN_SOURCE_BYTES && text.is_ascii() {
        v8::String::new_external_onebyte(scope, text.into_bytes().into_boxed_slice())
    } else {
        v8::String::new(scope, &text)
    }
}

fn origin<'s>(
    scope: &mut PinScope<'s, '_>,
    name: &str,
    module: bool,
) -> Option<v8::ScriptOrigin<'s>> {
    // V8 exposes exception objects only for scripts whose origin permits
    // error details. App-owned scripts in this realm meet that condition.
    let shared = crate::inspector::InspectorSession::current(scope).is_some()
        && Url::parse(name).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https" | "blob")
                && url.origin() == registry(scope).document.origin()
        });
    let name = v8::String::new(scope, name)?;
    Some(v8::ScriptOrigin::new(
        scope,
        name.into(),
        0,
        0,
        shared,
        -1,
        None,
        false,
        false,
        module,
        None,
    ))
}

fn compile<'s>(
    scope: &mut PinScope<'s, '_>,
    key: &str,
    base: Url,
    code: Local<'s, v8::String>,
    cache: Option<(PathBuf, Option<Vec<u8>>)>,
) -> Option<Local<'s, v8::Module>> {
    use v8::script_compiler::{self, CachedData, CompileOptions, NoCacheReason, Source};

    let origin = origin(scope, base.as_str(), true)?;
    let (cache_path, cached) = cache.unzip();
    let cached = cached.flatten();
    let too_large = cached.as_ref().is_some_and(Vec::is_empty);
    let cached = cached.filter(|_| !too_large);
    let (module, cache_hit) = if let Some(bytes) = &cached {
        let mut source = Source::new_with_cached_data(code, Some(&origin), CachedData::new(bytes));
        let module = script_compiler::compile_module2(
            scope,
            &mut source,
            CompileOptions::ConsumeCodeCache,
            NoCacheReason::NoReason,
        )?;
        (
            module,
            source
                .get_cached_data()
                .is_some_and(|data| !data.rejected()),
        )
    } else {
        let mut source = Source::new(code, Some(&origin));
        (script_compiler::compile_module(scope, &mut source)?, false)
    };
    let global = v8::Global::new(scope, module);
    let loader = scope.context_slot_mut::<Loader>().unwrap();
    if let Some(path) = cache_path {
        loader.cached.push(CachedModule {
            path,
            module: global.clone(),
            rejected: cached.is_some() && !cache_hit,
            bytes: match cached {
                Some(bytes) if cache_hit => bytes.len(),
                _ if too_large => usize::MAX,
                _ => 0,
            },
        });
    }
    loader.scripts.insert(module.script_id()?, key.into());
    loader.modules.insert(
        key.into(),
        Entry {
            base,
            module: global,
            evaluation: None,
        },
    );
    Some(module)
}

/// Caches the code that the start compiled, and lets go of what was read for
/// it and not used.
pub(crate) fn finish_startup(scope: &mut PinScope<'_, '_>) {
    let loader = scope.context_slot_mut::<Loader>().unwrap();
    loader.sources.ahead.clear();
    let entries = (0..loader.cached.len())
        .filter_map(|index| {
            let loader = scope.context_slot::<Loader>().unwrap();
            (loader.cached[index].bytes == 0).then(|| grown_code(scope, index))?
        })
        .collect();
    write_entries(scope, entries);
}

/// Caches the code of a module if more of its functions have run than before.
/// V8 compiles a function when it first runs, so the cache of the start has
/// none of those that a click or a key needs. Says whether there was more, and
/// nothing after the last module.
pub(crate) fn cache_used_code(scope: &mut PinScope<'_, '_>, index: usize) -> Option<bool> {
    let loader = scope.context_slot::<Loader>().unwrap();
    loader.cached.get(index)?;
    let entry = grown_code(scope, index);
    let grew = entry.is_some();
    write_entries(scope, entry.into_iter().collect());
    Some(grew)
}

/// The isolate keeps the writer, so that a document that goes does not wait.
fn write_entries(scope: &mut PinScope<'_, '_>, entries: Vec<module_cache::NewEntry>) {
    if scope.get_slot::<module_cache::Writer>().is_none() {
        scope.set_slot(module_cache::Writer::default());
    }
    if let Some(writer) = scope.get_slot_mut::<module_cache::Writer>() {
        writer.write(entries);
    }
}

fn grown_code(scope: &mut PinScope<'_, '_>, index: usize) -> Option<module_cache::NewEntry> {
    let loader = scope.context_slot::<Loader>().unwrap();
    let module = loader.cached[index].module.clone();
    let module = Local::new(scope, module);
    let kept = loader.cached[index].bytes;
    if module.get_status() != v8::ModuleStatus::Evaluated
        || kept > module_cache::MAX_GROWING_BYTES
        || module_cache::may_lack_code(loader.start, crate::document::last_full_collection())
    {
        return None;
    }
    let bytes = module
        .get_unbound_module_script(scope)
        .create_code_cache()?
        .to_vec();
    let loader = scope.context_slot_mut::<Loader>().unwrap();
    let cached = &mut loader.cached[index];
    // V8 drops code that has not run for long, so less is not newer.
    if bytes.len() <= cached.bytes {
        return None;
    }
    cached.bytes = bytes.len();
    let fits = module_cache::fits(&bytes);
    (fits || kept == 0).then(|| module_cache::NewEntry {
        path: cached.path.clone(),
        // The next start then does not make it again only to find it too large.
        bytes: if fits { bytes } else { Vec::new() },
        replaces: std::mem::take(&mut cached.rejected),
    })
}

fn cache_path(loader: &Loader, url: &Url, text: &str) -> Option<PathBuf> {
    cacheable(url, text)
        .then_some(loader.cache_root.as_deref()?)
        .map(|root| module_cache::entry(root, url.as_str(), text))
}

/// Every runtime module runs while the document starts, so even a small one
/// saves more than its cache entry costs to read.
fn cacheable(url: &Url, text: &str) -> bool {
    match url.scheme() {
        "vellium-runtime" => true,
        "http" | "https" => text.len() >= module_cache::MIN_SOURCE_BYTES,
        _ => false,
    }
}

pub(crate) fn load<'s>(scope: &mut PinScope<'s, '_>, url: Url) -> Option<Local<'s, v8::Module>> {
    let key = url.as_str().to_owned();
    if let Some(entry) = registry(scope).modules.get(&key) {
        let module = entry.module.clone();
        return Some(Local::new(scope, module));
    }
    let ReadScript { text, cache } = read_script(scope, &url);
    let text = match text {
        Ok(Some(code)) => code,
        Ok(None) => return throw(scope, &format!("missing packed script {url}")),
        Err(error) => return throw(scope, &error),
    };
    let code = script_string(scope, text)?;
    compile(scope, &key, url, code, cache)
}

pub(crate) fn evaluate<'s>(
    scope: &mut PinScope<'s, '_>,
    module: Local<'s, v8::Module>,
) -> Option<Local<'s, v8::Promise>> {
    if module.get_status() == v8::ModuleStatus::Errored {
        scope.throw_exception(module.get_exception());
        return None;
    }
    let key = registry(scope).scripts.get(&module.script_id()?)?.clone();
    if let Some(existing) = registry(scope).modules[&key].evaluation.clone() {
        return Some(Local::new(scope, existing));
    }
    if module.get_status() == v8::ModuleStatus::Uninstantiated
        && module.instantiate_module(scope, static_import) != Some(true)
    {
        return None;
    }
    if !key.starts_with("vellium-runtime:") {
        crate::inspector::InspectorSession::before_script(scope);
    }
    let promise = Local::<v8::Promise>::try_from(module.evaluate(scope)?).ok()?;
    let global = v8::Global::new(scope, promise);
    scope
        .context_slot_mut::<Loader>()
        .unwrap()
        .modules
        .get_mut(&key)?
        .evaluation = Some(global);
    Some(promise)
}

fn static_import<'s>(
    context: Local<'s, v8::Context>,
    specifier: Local<'s, v8::String>,
    attributes: Local<'s, v8::FixedArray>,
    referrer: Local<'s, v8::Module>,
) -> Option<Local<'s, v8::Module>> {
    // SAFETY: V8 invokes the resolver with this entered context.
    v8::callback_scope!(unsafe scope, context);
    if attributes.length() != 0 {
        return throw(
            scope,
            "packed JavaScript modules do not accept import attributes",
        );
    }
    let specifier = specifier.to_rust_string_lossy(scope);
    let loader = registry(scope);
    let key = loader.scripts.get(&referrer.script_id()?)?;
    match resolve_url(&loader.modules[key].base, &specifier) {
        Ok(url) => load(scope, url),
        Err(error) => throw(scope, &error),
    }
}

extern "C" fn import_meta(
    context: Local<v8::Context>,
    module: Local<v8::Module>,
    meta: Local<v8::Object>,
) {
    // SAFETY: V8 invokes the callback with this entered context.
    v8::callback_scope!(unsafe scope, context);
    let Some(loader) = scope.context_slot::<Loader>() else {
        return;
    };
    if let Some(key) = module.script_id().and_then(|id| loader.scripts.get(&id)) {
        let url = loader.modules[key].base.as_str().to_owned();
        if let (Some(key), Some(value)) =
            (v8::String::new(scope, "url"), v8::String::new(scope, &url))
        {
            meta.create_data_property(scope, key.into(), value.into());
        }
    }
}

fn dynamic_import<'s>(
    scope: &mut PinScope<'s, '_>,
    _: Local<'s, v8::Data>,
    name: Local<'s, v8::Value>,
    specifier: Local<'s, v8::String>,
    attributes: Local<'s, v8::FixedArray>,
) -> Option<Local<'s, v8::Promise>> {
    if scope.context_slot::<Loader>().is_none() {
        return throw(scope, "document has been removed");
    }
    let name = name.to_rust_string_lossy(scope);
    let specifier = specifier.to_rust_string_lossy(scope);
    let loader = registry(scope);
    let base = loader
        .modules
        .get(&name)
        .map(|entry| entry.base.clone())
        .or_else(|| Url::parse(&name).ok())
        .unwrap_or_else(|| loader.document.clone());
    let url = if attributes.length() == 0 {
        resolve_url(&base, &specifier)
    } else {
        Err("packed JavaScript modules do not accept import attributes".into())
    };
    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    match url {
        Ok(url) => {
            // Evaluate after the active module has returned and its promise is registered.
            let callback = v8::Function::new(scope, run_import)?;
            let resolver = v8::Global::new(scope, resolver);
            scope
                .context_slot_mut::<Loader>()?
                .imports
                .push_back((url, resolver));
            scope.enqueue_microtask(callback);
        }
        Err(error) => {
            let error = v8::String::new(scope, &error)?;
            let exception = v8::Exception::type_error(scope, error);
            resolver.reject(scope, exception)?;
        }
    }
    Some(promise)
}

fn run_import(scope: &mut PinScope<'_, '_>, _: v8::FunctionCallbackArguments, _: v8::ReturnValue) {
    let (url, resolver) = scope
        .context_slot_mut::<Loader>()
        .unwrap()
        .imports
        .pop_front()
        .unwrap();
    let resolver = Local::new(scope, resolver);
    if registry(scope).served.is_some() && url.scheme() != "vellium-runtime" {
        queue_served_import(scope, url, resolver);
        return;
    }
    let result = import_evaluation(scope, url);
    if let Some(result) = result {
        match result {
            Ok(promise) => {
                resolver.resolve(scope, promise.into());
            }
            Err(exception) => {
                resolver.reject(scope, exception);
            }
        }
    }
}

fn import_evaluation<'s>(
    scope: &mut PinScope<'s, '_>,
    url: Url,
) -> Option<Result<Local<'s, v8::Promise>, Local<'s, v8::Value>>> {
    v8::tc_scope!(let scope, scope);
    let loaded = load(scope, url).and_then(|module| evaluate_namespace(scope, module));
    match loaded {
        Some(promise) => Some(Ok(promise)),
        None => scope.exception().map(Err),
    }
}

fn evaluate_namespace<'s>(
    scope: &mut PinScope<'s, '_>,
    module: Local<'s, v8::Module>,
) -> Option<Local<'s, v8::Promise>> {
    let promise = evaluate(scope, module)?;
    let callback = v8::Function::builder(module_namespace)
        .data(module.get_module_namespace())
        .build(scope)?;
    promise.then(scope, callback)
}

fn queue_served_import(
    scope: &mut PinScope<'_, '_>,
    root: Url,
    resolver: Local<v8::PromiseResolver>,
) {
    let resolver = v8::Global::new(scope, resolver);
    scope
        .context_slot_mut::<Loader>()
        .unwrap()
        .served
        .as_mut()
        .unwrap()
        .pending
        .push(ServedImport {
            frontier: VecDeque::from([root.clone()]),
            seen: HashSet::from([root.clone()]),
            root,
            resolver,
        });
    advance_served(scope);
}

/// Drive module graphs after the network and its promise reactions have run.
/// V8's synchronous linker only sees the graph after it has been compiled.
pub(crate) fn advance_served(scope: &mut PinScope<'_, '_>) -> bool {
    let Some(served) = scope
        .context_slot_mut::<Loader>()
        .and_then(|loader| loader.served.as_mut())
    else {
        return false;
    };
    let mut completed = false;
    for mut job in std::mem::take(&mut served.pending) {
        v8::tc_scope!(let scope, scope);
        let result = match prefetch(scope, &mut job) {
            Some(false) => {
                scope
                    .context_slot_mut::<Loader>()
                    .unwrap()
                    .served
                    .as_mut()
                    .unwrap()
                    .pending
                    .push(job);
                continue;
            }
            Some(true) => {
                load(scope, job.root).and_then(|module| evaluate_namespace(scope, module))
            }
            None => None,
        };
        let resolver = Local::new(scope, job.resolver);
        if let Some(promise) = result {
            resolver.resolve(scope, promise.into());
        } else if let Some(error) = scope.exception().or_else(|| {
            let message = v8::String::new(scope, "could not prepare module")?;
            Some(v8::Exception::type_error(scope, message))
        }) {
            resolver.reject(scope, error);
        }
        completed = true;
    }
    completed
}

fn prefetch(scope: &mut PinScope<'_, '_>, job: &mut ServedImport) -> Option<bool> {
    let mut waiting = VecDeque::new();
    while let Some(url) = job.frontier.pop_front() {
        let Some(module) = served_module(scope, &url)? else {
            waiting.push_back(url);
            continue;
        };
        let base = registry(scope).modules[url.as_str()].base.clone();
        let requests = module.get_module_requests();
        for index in 0..requests.length() {
            let request = Local::<v8::ModuleRequest>::try_from(requests.get(scope, index)?).ok()?;
            if request.get_import_attributes().length() != 0 {
                return throw(scope, "JavaScript modules do not accept import attributes");
            }
            let specifier = request.get_specifier().to_rust_string_lossy(scope);
            let dependency = match resolve_url(&base, &specifier) {
                Ok(url) => url,
                Err(error) => return throw(scope, &error),
            };
            if job.seen.insert(dependency.clone()) {
                job.frontier.push_back(dependency);
            }
        }
    }
    job.frontier = waiting;
    Some(job.frontier.is_empty())
}

fn served_module<'s>(
    scope: &mut PinScope<'s, '_>,
    url: &Url,
) -> Option<Option<Local<'s, v8::Module>>> {
    let key = url.as_str();
    let loader = registry(scope);
    if let Some(entry) = loader.modules.get(key) {
        return Some(Some(Local::new(scope, &entry.module)));
    }
    // The archive has path keys. A Vite query selects a separate revision.
    let packed = if url.query().is_some() {
        Ok(None)
    } else {
        source_text(loader, url)
    };
    let code = match packed {
        Ok(Some(text)) => v8::String::new(scope, &text)?,
        Ok(None) => {
            if url.origin() != loader.document.origin() {
                return throw(
                    scope,
                    &format!("module URL is outside the document origin: {url}"),
                );
            }
            let Some(code) = fetched_code(scope, url)? else {
                return Some(None);
            };
            code
        }
        Err(error) => return throw(scope, &error),
    };
    let cache = match registry(scope).cache_root {
        Some(_) => {
            let text = code.to_rust_string_lossy(scope);
            cache_path(registry(scope), url, &text).map(|path| {
                let bytes = module_cache::read(&path);
                (path, bytes)
            })
        }
        None => None,
    };
    let module = compile(scope, key, url.clone(), code, cache)?;
    scope
        .context_slot_mut::<Loader>()
        .unwrap()
        .served
        .as_mut()
        .unwrap()
        .sources
        .remove(url);
    Some(Some(module))
}

fn fetched_code<'s>(
    scope: &mut PinScope<'s, '_>,
    url: &Url,
) -> Option<Option<Local<'s, v8::String>>> {
    let served = registry(scope).served.as_ref().unwrap();
    let promise = if let Some(source) = served.sources.get(url) {
        Local::new(scope, source)
    } else {
        let fetch = Local::new(scope, &served.fetch);
        let address = v8::String::new(scope, url.as_str())?;
        let receiver = v8::undefined(scope);
        let value = fetch.call(scope, receiver.into(), &[address.into()])?;
        let promise = Local::<v8::Promise>::try_from(value).ok()?;
        promise.mark_as_handled();
        let stored = v8::Global::new(scope, promise);
        scope
            .context_slot_mut::<Loader>()
            .unwrap()
            .served
            .as_mut()
            .unwrap()
            .sources
            .insert(url.clone(), stored);
        promise
    };
    match promise.state() {
        v8::PromiseState::Pending => Some(None),
        v8::PromiseState::Rejected => {
            let error = promise.result(scope);
            scope.throw_exception(error);
            None
        }
        v8::PromiseState::Fulfilled => {
            let response = Local::<v8::Array>::try_from(promise.result(scope)).ok()?;
            let mime = response.get_index(scope, 0)?.to_rust_string_lossy(scope);
            if !is_javascript(&mime) {
                return throw(scope, &format!("module {url} has MIME {mime}"));
            }
            Some(Some(
                Local::<v8::String>::try_from(response.get_index(scope, 1)?).ok()?,
            ))
        }
    }
}

fn module_namespace(
    _: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    result.set(args.data());
}

pub(crate) fn has_packed_script(scope: &PinScope<'_, '_>, payload: &[u16]) -> bool {
    let loader = registry(scope);
    resolve_url(&loader.document, &String::from_utf16_lossy(payload))
        .ok()
        .and_then(|url| pack_path(&url).ok())
        .is_some_and(|path| loader.sources.pack.mime(&path).is_some())
}

pub(crate) fn can_fetch_script(scope: &PinScope<'_, '_>, payload: &[u16]) -> bool {
    let loader = registry(scope);
    loader.served.is_some()
        && resolve_url(&loader.document, &String::from_utf16_lossy(payload)).is_ok()
}

/// Whether the module at `url` started evaluating, which tells a module
/// worker's evaluation errors from its fetch, parse and link failures.
pub(crate) fn module_evaluated(scope: &PinScope<'_, '_>, url: &Url) -> bool {
    registry(scope)
        .modules
        .get(url.as_str())
        .is_some_and(|entry| entry.evaluation.is_some())
}

pub(crate) fn evaluate_entry<'s>(
    scope: &mut PinScope<'s, '_>,
    url: Url,
) -> Option<Local<'s, v8::Promise>> {
    if registry(scope).served.is_some() {
        let resolver = v8::PromiseResolver::new(scope)?;
        let promise = resolver.get_promise(scope);
        queue_served_import(scope, url, resolver);
        Some(promise)
    } else {
        let module = load(scope, url)?;
        evaluate(scope, module)
    }
}

pub(crate) fn execute<'s>(
    scope: &mut PinScope<'s, '_>,
    kind: ScriptKind,
    node: u32,
    payload: &[u16],
    base_url: &str,
) -> Option<Option<Local<'s, v8::Promise>>> {
    let document = registry(scope).document.clone();
    let base = match document.join(base_url) {
        Ok(url) => url,
        Err(error) => return throw(scope, &format!("invalid script base URL: {error}")),
    };
    match kind {
        ScriptKind::ExternalModule | ScriptKind::ExternalClassic => {
            let specifier = String::from_utf16_lossy(payload);
            let url = match resolve_url(&document, &specifier) {
                Ok(url) => url,
                Err(error) => return throw(scope, &error),
            };
            if kind == ScriptKind::ExternalModule {
                Some(Some(evaluate_entry(scope, url)?))
            } else {
                let source = match read_script(scope, &url).text {
                    Ok(Some(code)) => script_string(scope, code)?,
                    Ok(None) => return throw(scope, &format!("missing packed script {url}")),
                    Err(error) => return throw(scope, &error),
                };
                classic(scope, source, url.as_str())?;
                Some(None)
            }
        }
        ScriptKind::InlineModule | ScriptKind::InlineClassic => {
            let source = v8::String::new_from_two_byte(scope, payload, v8::NewStringType::Normal)?;
            if kind == ScriptKind::InlineModule {
                let key = Url::parse(&format!("vellium-inline:{node}")).ok()?;
                compile(scope, key.as_str(), base, source, None)?;
                Some(Some(evaluate_entry(scope, key)?))
            } else {
                classic(scope, source, base.as_str())?;
                Some(None)
            }
        }
        ScriptKind::ExternalStylesheet => Some(None),
    }
}

pub(crate) fn classic<'s>(
    scope: &mut PinScope<'s, '_>,
    code: Local<'s, v8::String>,
    name: &str,
) -> Option<Local<'s, v8::Value>> {
    let origin = origin(scope, name, false)?;
    let script = v8::Script::compile(scope, code, Some(&origin))?;
    crate::inspector::InspectorSession::before_script(scope);
    script.run(scope)
}

fn throw<T>(scope: &mut PinScope<'_, '_>, error: &str) -> Option<T> {
    if let Some(error) = v8::String::new(scope, error) {
        let exception = v8::Exception::type_error(scope, error);
        scope.throw_exception(exception);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_modules_are_cached_at_any_size_and_app_modules_only_when_large() {
        let small = "export {};";
        let large = "x".repeat(module_cache::MIN_SOURCE_BYTES);
        let url = |text: &str| Url::parse(text).unwrap();
        assert!(cacheable(&url("vellium-runtime:///runtime.js"), small));
        assert!(!cacheable(&url("http://vellium.invalid/entry.js"), small));
        assert!(cacheable(&url("http://vellium.invalid/entry.js"), &large));
        assert!(cacheable(&url("https://app.example/entry.js"), &large));
        assert!(!cacheable(&url("blob:http://vellium.invalid/id"), &large));
    }

    #[test]
    fn worker_lookup_shares_a_verified_entry_owner() {
        let pack = Arc::new(
            Pack::embedded(include_bytes!(
                "../../../tests/fixtures/pack/lazy-v2.velpak"
            ))
            .unwrap(),
        );
        let sources = ScriptSources::from_pack(pack, |_| None);
        let worker = sources.share();
        drop(sources);
        let bytes = std::thread::spawn(move || {
            let sources = ScriptSources::from(worker);
            assert!(sources.entry("/absent").unwrap().is_none());
            sources.entry("/last").unwrap().unwrap().1
        })
        .join()
        .unwrap();
        assert_eq!(bytes.as_ref(), b"last bytes");
    }

    #[test]
    fn imports_use_the_registry_of_the_executing_context() {
        crate::initialize_test_v8();
        let isolate = &mut v8::Isolate::new(Default::default());
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        v8::scope!(let scope, isolate);
        let contexts = [
            v8::Context::new(scope, Default::default()),
            v8::Context::new(scope, Default::default()),
        ];
        let url = Url::parse("http://vellium.invalid/entry.js").unwrap();
        for (index, context) in contexts.iter().enumerate() {
            let scope = &mut v8::ContextScope::new(scope, *context);
            let sources = ScriptSources::new(
                |path| {
                    let code = match path {
                        "/entry.js" => {
                            "import { tag } from './dep.js'; globalThis.tags = [tag]; import('./dep.js').then(m => tags.push(m.tag));"
                        }
                        "/dep.js" => "export const tag = globalThis.tag; globalThis.runs++;",
                        _ => return None,
                    };
                    Some(("text/javascript".into(), code.as_bytes().into()))
                },
                |_| None,
            );
            install(scope, url.clone(), sources);
            let init = v8::String::new(
                scope,
                &format!("globalThis.tag = {index}; globalThis.runs = 0"),
            )
            .unwrap();
            classic(scope, init, url.as_str()).unwrap();
            evaluate_entry(scope, url.clone()).unwrap();
        }
        // Both dynamic imports are pending when the common microtask queue drains.
        scope.perform_microtask_checkpoint();
        for (index, context) in contexts.into_iter().enumerate() {
            let scope = &mut v8::ContextScope::new(scope, context);
            evaluate_entry(scope, url.clone()).unwrap();
            let check = v8::String::new(
                scope,
                "runs === 1 && tags.length === 2 && tags.every(t => t === tag)",
            )
            .unwrap();
            assert!(
                classic(scope, check, url.as_str()).unwrap().is_true(),
                "context {index}"
            );
        }
    }
}
