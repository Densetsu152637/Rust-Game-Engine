//! The runtime localization resource, its counters and the resolver that data
//! bindings with a `message` key use.
use super::{MAX_ASSET_KEY_BYTES, TextRef, build_localizer, classify};
use crate::{
    Project, Result,
    ui_tree::{UiStringResolver, escape_markup, validate_markup},
};
use bevy_ecs::prelude::Resource;
use engine_locale::{Diagnostic, DiagnosticKind, LocaleArgs, Localizer, PseudoOptions};
use engine_project_core::localization::document::locale_error;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Entries kept in the static text cache of one generation.
const MAX_CACHE_ENTRIES: usize = 8192;

/// Counters and state of the runtime localization, for tests and telemetry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LocalizationStats {
    /// Fluent `format` calls made for UI, bindings and world text.
    pub resolutions: u64,
    /// Static references answered from the per-generation cache.
    pub cache_hits: u64,
    /// The localizer's generation.
    pub generation: u64,
    /// Occurrences of references to keys no locale defines.
    pub missing_messages: u64,
}

/// Bounded summary of the active localization for run reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LocalizationStatus {
    /// Active locale tag.
    pub locale: String,
    /// Default locale tag.
    pub default_locale: String,
    /// The localizer's generation.
    pub generation: u64,
    /// Whether pseudo-localization is on.
    pub pseudo: bool,
    /// Tags of the loaded locales.
    pub locales: Vec<String>,
    /// Messages resolved so far.
    pub resolutions: u64,
    /// Missing-message diagnostics, summed.
    pub missing_messages: u64,
}

#[derive(Default)]
struct Cache {
    generation: u64,
    texts: HashMap<String, String>,
    assets: HashMap<String, String>,
}

struct Shared {
    localizer: RwLock<Localizer>,
    cache: Mutex<Cache>,
    resolutions: AtomicU64,
    cache_hits: AtomicU64,
    /// Generation the UI last re-rendered its bindings at; `u64::MAX` before the first.
    ui_seen: AtomicU64,
    active: AtomicBool,
    has_assets: AtomicBool,
}

/// The runtime localization (resource): a shared [`Localizer`] plus a
/// per-generation cache of static references. Cheap to clone; clones share
/// state. Reads take a shared lock, mutations an exclusive one; both are short.
///
/// A default `Localization` has no catalogs and is *inactive*: UI text is left
/// as authored. It becomes active when a catalog is loaded, by the project's
/// `locale_config` or natively through [`Localization::load_ftl`].
#[derive(Clone, Resource)]
pub struct Localization {
    shared: Arc<Shared>,
}

impl Default for Localization {
    fn default() -> Self {
        Self::new(Localizer::default())
    }
}

impl std::fmt::Debug for Localization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Localization")
            .field("locale", &self.locale())
            .field("generation", &self.generation())
            .field("active", &self.active())
            .finish()
    }
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

impl Localization {
    /// Wrap `localizer` in a shared, cloneable runtime.
    pub fn new(localizer: Localizer) -> Self {
        let this = Self {
            shared: Arc::new(Shared {
                localizer: RwLock::new(localizer),
                cache: Mutex::new(Cache::default()),
                resolutions: AtomicU64::new(0),
                cache_hits: AtomicU64::new(0),
                ui_seen: AtomicU64::new(u64::MAX),
                active: AtomicBool::new(false),
                has_assets: AtomicBool::new(false),
            }),
        };
        this.refresh_flags();
        this
    }

    /// The localization a project's `locale_config` describes; `None` when the
    /// project declares none.
    ///
    /// # Errors
    ///
    /// The error of loading or validating what the `locale_config` names.
    pub fn from_project(project: &Project) -> Result<Option<Self>> {
        Ok(build_localizer(project)?.map(|(_, localizer)| Self::new(localizer)))
    }

    fn refresh_flags(&self) {
        let (active, assets) = {
            let localizer = read(&self.shared.localizer);
            (
                !localizer.locales().is_empty(),
                !localizer.assets().is_empty(),
            )
        };
        self.shared.active.store(active, Ordering::Release);
        self.shared.has_assets.store(assets, Ordering::Release);
    }

    /// Whether any catalog is loaded. Inactive localization never rewrites UI text.
    pub fn active(&self) -> bool {
        self.shared.active.load(Ordering::Acquire)
    }

    /// Whether any locale lists asset overrides or fonts.
    pub fn has_asset_overrides(&self) -> bool {
        self.shared.has_assets.load(Ordering::Acquire)
    }

    /// Run `f` with shared access to the localizer (key lists, reports, diagnostics).
    pub fn with<R>(&self, f: impl FnOnce(&Localizer) -> R) -> R {
        f(&read(&self.shared.localizer))
    }

    /// Run `f` with exclusive access to the localizer (loading, switching).
    /// Anything that changes the localizer bumps its generation, which the UI
    /// picks up on its next tick.
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut Localizer) -> R) -> R {
        let result = f(&mut self
            .shared
            .localizer
            .write()
            .unwrap_or_else(PoisonError::into_inner));
        self.refresh_flags();
        result
    }

    /// The active locale tag.
    pub fn locale(&self) -> String {
        self.with(|l| l.locale().to_string())
    }

    /// The default locale tag.
    pub fn default_locale(&self) -> String {
        self.with(|l| l.default_locale().to_string())
    }

    /// The localizer's generation.
    pub fn generation(&self) -> u64 {
        self.with(Localizer::generation)
    }

    /// Switch language. Nothing reloads; the generation changes, and every
    /// string re-resolves on the next UI tick. `locale.unavailable` when
    /// neither the locale nor its fallbacks have a catalog.
    ///
    /// # Errors
    ///
    /// The localizer's error, `locale.unavailable` when neither the locale nor its fallbacks have a catalog.
    pub fn set_locale(&self, locale: &str) -> Result<u64> {
        self.with_mut(|l| l.set_locale(locale))
            .map_err(locale_error)
    }

    /// Add `.ftl` source text to `locale`. Returns the entries added.
    ///
    /// # Errors
    ///
    /// The localizer's rejection of the locale or the source.
    pub fn load_ftl(&self, locale: &str, source: &str) -> Result<usize> {
        self.with_mut(|l| l.load_ftl(locale, source))
            .map_err(locale_error)
    }

    /// Atomically replace all of `locale`'s messages with `source` (hot reload).
    ///
    /// # Errors
    ///
    /// The localizer's rejection of the locale or the source.
    pub fn replace_ftl(&self, locale: &str, source: &str) -> Result<usize> {
        self.with_mut(|l| l.replace_ftl(locale, source))
            .map_err(locale_error)
    }

    /// The pseudo-localization options.
    pub fn pseudo(&self) -> PseudoOptions {
        self.with(|l| l.pseudo().clone())
    }

    /// Replace the pseudo-localization options.
    ///
    /// # Errors
    ///
    /// The localizer's rejection of the options.
    pub fn set_pseudo(&self, options: PseudoOptions) -> Result<()> {
        self.with_mut(|l| l.set_pseudo(options))
            .map_err(locale_error)
    }

    /// Toggle pseudo-localization, keeping the other options.
    ///
    /// # Errors
    ///
    /// The locale library's error when it rejects the pseudo-localization options.
    pub fn set_pseudo_enabled(&self, enabled: bool) -> Result<()> {
        let mut options = self.pseudo();
        if options.enabled == enabled {
            return Ok(());
        }
        options.enabled = enabled;
        self.set_pseudo(options)
    }

    /// Format `key` now, bypassing the cache. Counted in [`LocalizationStats`].
    pub fn format(&self, key: &str, args: &LocaleArgs) -> String {
        self.shared.resolutions.fetch_add(1, Ordering::Relaxed);
        self.with(|l| l.format(key, args))
    }

    /// Text of a static (argument-free) message key for the current locale,
    /// formatted once per generation.
    pub fn text(&self, key: &str) -> String {
        let localizer = read(&self.shared.localizer);
        let generation = localizer.generation();
        let mut cache = self
            .shared
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache.generation != generation {
            *cache = Cache {
                generation,
                ..Cache::default()
            };
        }
        if let Some(text) = cache.texts.get(key) {
            self.shared.cache_hits.fetch_add(1, Ordering::Relaxed);
            return text.clone();
        }
        self.shared.resolutions.fetch_add(1, Ordering::Relaxed);
        let text = localizer.format(key, &LocaleArgs::new());
        if cache.texts.len() < MAX_CACHE_ENTRIES {
            cache.texts.insert(key.to_owned(), text.clone());
        }
        text
    }

    /// The asset key to use for `key` in the current locale (`key` itself when
    /// no override applies); cached per generation.
    pub fn asset(&self, key: &str) -> String {
        if !self.has_asset_overrides() {
            return key.to_owned();
        }
        let localizer = read(&self.shared.localizer);
        let generation = localizer.generation();
        let mut cache = self
            .shared
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache.generation != generation {
            *cache = Cache {
                generation,
                ..Cache::default()
            };
        }
        if let Some(found) = cache.assets.get(key) {
            return found.clone();
        }
        let mut resolved = localizer.resolve_asset(key);
        // An over-long replacement would make every node using it invalid;
        // `parse_locale_config` rejects it, so this only guards settings that
        // were built in code.
        if resolved.len() > MAX_ASSET_KEY_BYTES {
            resolved = key.to_owned();
        }
        if cache.assets.len() < MAX_CACHE_ENTRIES {
            cache.assets.insert(key.to_owned(), resolved.clone());
        }
        resolved
    }

    /// Resolve authored text: a message reference (`@key`) becomes the
    /// localized text, an escaped literal (`@@...`) loses one `@`, anything else
    /// is `None` (leave as is). `markup` marks rich text: a translation whose
    /// markup the text engine rejects is shown literally (brackets escaped)
    /// instead of failing the frame. Inactive localization returns `None`.
    pub fn resolve_text(&self, text: &str, markup: bool) -> Option<String> {
        if !self.active() {
            return None;
        }
        match classify(text) {
            TextRef::Plain => None,
            TextRef::Escaped(rest) => Some(rest.to_owned()),
            TextRef::Key(key) => {
                let resolved = self.text(key);
                Some(if markup && validate_markup(&resolved).is_err() {
                    escape_markup(&resolved)
                } else {
                    resolved
                })
            }
        }
    }

    /// Diagnostics recorded by the localizer (missing messages, fallbacks, format errors).
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.with(Localizer::diagnostics)
    }

    /// A snapshot of the counters and the localizer state.
    pub fn stats(&self) -> LocalizationStats {
        let (generation, missing) = self.with(|l| {
            let missing = l
                .diagnostics()
                .iter()
                .filter(|d| d.kind == DiagnosticKind::MissingMessage)
                .map(|d| u64::from(d.count))
                .sum();
            (l.generation(), missing)
        });
        LocalizationStats {
            resolutions: self.shared.resolutions.load(Ordering::Relaxed),
            cache_hits: self.shared.cache_hits.load(Ordering::Relaxed),
            generation,
            missing_messages: missing,
        }
    }

    /// Bounded summary for run reports; `None` while inactive.
    pub fn status(&self) -> Option<LocalizationStatus> {
        if !self.active() {
            return None;
        }
        let stats = self.stats();
        Some(self.with(|l| {
            LocalizationStatus {
                locale: l.locale().to_string(),
                default_locale: l.default_locale().to_string(),
                generation: stats.generation,
                pseudo: l.pseudo().enabled,
                locales: l
                    .locales()
                    .iter()
                    .take(64)
                    .map(ToString::to_string)
                    .collect(),
                resolutions: stats.resolutions,
                missing_messages: stats.missing_messages,
            }
        }))
    }

    /// Whether the generation changed since the UI last asked; the UI then
    /// re-renders message bindings. The first call returns `true`.
    pub fn take_ui_dirty(&self) -> bool {
        let generation = self.generation();
        self.shared.ui_seen.swap(generation, Ordering::AcqRel) != generation
    }

    /// The string resolver for data bindings with a `message` key.
    pub fn resolver(&self) -> Arc<dyn UiStringResolver> {
        Arc::new(LocalizationResolver(self.clone()))
    }
}

struct LocalizationResolver(Localization);

fn locale_args(args: &BTreeMap<String, Value>) -> LocaleArgs {
    let mut out = LocaleArgs::new();
    for (name, value) in args {
        match value {
            Value::Number(n) => out = out.number(name, n.as_f64().unwrap_or(0.0)),
            Value::String(s) => out = out.text(name, s.clone()),
            Value::Bool(b) => out = out.text(name, b.to_string()),
            _ => {}
        }
    }
    out
}

impl UiStringResolver for LocalizationResolver {
    fn resolve(&self, key: &str, args: &BTreeMap<String, Value>) -> Option<String> {
        self.0
            .active()
            .then(|| self.0.format(key, &locale_args(args)))
    }
}
