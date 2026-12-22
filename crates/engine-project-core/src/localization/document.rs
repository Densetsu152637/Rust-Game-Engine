//! The `string_table` and `locale_config` assets: limits, parsing, loading and the
//! project checks.
use crate::{Error, Project, Result, confined_file, schema::read_bounded};
use engine_locale::{LocaleError, LocaleId, LocalizationSettings, Localizer, LocalizerConfig};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Largest accepted `string_table` file (the `engine-locale` resource limit).
pub const MAX_STRING_TABLE_BYTES: u64 = 1 << 20;
/// Largest accepted `locale_config` document.
pub const MAX_LOCALE_CONFIG_BYTES: u64 = 256 * 1024;

/// Longest asset key a UI texture or font reference may hold; an asset
/// override is a replacement key, so it obeys the same limit.
pub const MAX_ASSET_KEY_BYTES: usize = 128;

/// A project error from a locale error, keeping its code.
#[doc(hidden)]
pub fn locale_error(error: LocaleError) -> Error {
    Error::new(error.code(), error.to_string())
}

fn config_error(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

fn slash(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Project-relative spelling used to compare `locale_config` paths to assets.
fn normalize_path(path: &str) -> String {
    slash(Path::new(&path.replace('\\', "/")))
}

/// A validated `string_table` file.
#[derive(Clone, Debug)]
pub struct StringTable {
    /// Translated strings by key.
    pub text: String,
    /// Messages and terms defined.
    pub entries: usize,
}

/// Parse `.ftl` text for validation only (no locale is attached).
///
/// # Errors
/// Returns the `locale.*` error of `engine-locale` for an invalid table.
pub fn parse_string_table(bytes: &[u8]) -> Result<StringTable> {
    let mut scratch = Localizer::default();
    let entries = scratch.load_ftl_bytes("en", bytes).map_err(locale_error)?;
    let text = String::from_utf8_lossy(bytes).into_owned();
    Ok(StringTable { text, entries })
}

/// Load and validate a `string_table` (`.ftl`) file. Errors carry the stable
/// `locale.*` codes of `engine-locale` (`locale.parse`, `locale.resource_too_large`,
/// `locale.invalid_utf8`, `locale.duplicate_message`, ...) and the file path.
///
/// # Errors
/// Returns `asset.string_table.extension` when the path is not an `.ftl` file, otherwise the read
/// error or a `locale.*` error, with the file path.
pub fn load_string_table(path: &Path) -> Result<StringTable> {
    if path.extension().and_then(|e| e.to_str()) != Some("ftl") {
        return Err(Error::new(
            "asset.string_table.extension",
            "String tables must be .ftl files",
        )
        .at(path, ""));
    }
    let bytes = read_bounded(path, MAX_STRING_TABLE_BYTES).map_err(|error| {
        if error
            .diagnostics
            .first()
            .is_some_and(|d| d.code == "project.file.too_large")
        {
            Error::new(
                "locale.resource_too_large",
                format!("String table exceeds {MAX_STRING_TABLE_BYTES} bytes"),
            )
            .at(path, "")
        } else {
            error
        }
    })?;
    parse_string_table(&bytes).map_err(|error| {
        let first = error.diagnostics.first().cloned();
        match first {
            Some(d) => Error::new(&d.code, d.message).at(path, ""),
            None => error,
        }
    })
}

fn check_keys(scope: &str, map: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    if let Some(key) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(config_error(
            "asset.locale_config.invalid",
            format!(
                "Unknown field `{key}` in {scope}; allowed: {}",
                allowed.join(", ")
            ),
        ));
    }
    Ok(())
}

/// Parse a `locale_config` document. Unknown fields are rejected (the settings
/// type itself ignores them), `schema` must be 1 when present, and
/// `LocalizationSettings::validate` runs.
///
/// # Errors
/// Returns a locale configuration error when the document does not parse or validate.
pub fn parse_locale_config(bytes: &[u8]) -> Result<LocalizationSettings> {
    let invalid = |message: String| config_error("asset.locale_config.invalid", message);
    let mut value: Value =
        serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| invalid("The document must be a JSON object".into()))?;
    check_keys(
        "the document",
        root,
        &[
            "schema",
            "default_locale",
            "available_locales",
            "resources",
            "pseudo",
            "assets",
        ],
    )?;
    if let Some(schema) = root.remove("schema")
        && schema != 1
    {
        return Err(invalid("Only locale_config schema 1 is supported".into()));
    }
    for (name, allowed) in [
        ("resources", &["locale", "paths"][..]),
        ("assets", &["locale", "fonts", "asset_overrides"][..]),
    ] {
        for item in root
            .get(name)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(map) = item.as_object() {
                check_keys(name, map, allowed)?;
            }
        }
    }
    if let Some(map) = root.get("pseudo").and_then(Value::as_object) {
        check_keys(
            "pseudo",
            map,
            &[
                "enabled",
                "accents",
                "expansion_percent",
                "prefix",
                "suffix",
                "rtl",
            ],
        )?;
    }
    let settings: LocalizationSettings =
        serde_json::from_value(value).map_err(|error| invalid(error.to_string()))?;
    settings.validate().map_err(locale_error)?;
    for entry in &settings.assets {
        for (key, replacement) in &entry.asset_overrides {
            if replacement.len() > MAX_ASSET_KEY_BYTES {
                return Err(invalid(format!(
                    "Asset override `{key}` for locale `{}` is longer than {MAX_ASSET_KEY_BYTES} bytes",
                    entry.locale
                )));
            }
        }
    }
    Ok(settings)
}

/// Load a `locale_config` document (settings checks only; see
/// [`validate_project`] for the checks that need the project).
///
/// # Errors
/// Returns the read error or the errors of [`parse_locale_config`].
pub fn load_locale_config(path: &Path) -> Result<LocalizationSettings> {
    let bytes = read_bounded(path, MAX_LOCALE_CONFIG_BYTES)?;
    parse_locale_config(&bytes).map_err(|error| {
        let first = error.diagnostics.first().cloned();
        match first {
            Some(d) => Error::new(&d.code, d.message).at(path, ""),
            None => error,
        }
    })
}

/// The project's `locale_config` and where it lives.
#[derive(Clone, Debug)]
pub struct LocaleConfigInfo {
    /// Asset ID of the `locale_config`.
    pub asset: String,
    /// Project-relative path of the document.
    pub path: String,
    /// The localization settings.
    pub settings: LocalizationSettings,
}

impl LocaleConfigInfo {
    /// `string_table` paths of `locale` (compared in canonical form).
    pub fn tables_of(&self, locale: &str) -> Vec<String> {
        let Ok(wanted) = LocaleId::parse(locale) else {
            return vec![];
        };
        self.settings
            .resources
            .iter()
            .filter(|r| LocaleId::parse(&r.locale).is_ok_and(|id| id == wanted))
            .flat_map(|r| r.paths.iter().map(|p| normalize_path(p)))
            .collect()
    }
}

/// The project's `locale_config`, if it declares one (`None` otherwise).
/// More than one is `asset.locale_config.duplicate`.
///
/// # Errors
/// Returns `asset.locale_config.duplicate` for more than one, and the load errors.
pub fn locale_config(project: &Project) -> Result<Option<LocaleConfigInfo>> {
    let mut found = project
        .assets
        .values()
        .filter(|a| a.kind == "locale_config");
    let Some(asset) = found.next() else {
        return Ok(None);
    };
    if found.next().is_some() {
        return Err(config_error(
            "asset.locale_config.duplicate",
            "A project may declare at most one locale_config asset",
        ));
    }
    let file = project.resolve_asset(&asset.id)?;
    Ok(Some(LocaleConfigInfo {
        asset: asset.id.clone(),
        path: slash(&asset.path),
        settings: load_locale_config(&file)?,
    }))
}

/// Families the project's text engine knows: `font_face` asset IDs and the
/// logical families a `font_config` assigns them.
fn known_families(project: &Project) -> Result<BTreeSet<String>> {
    let faces: Vec<&str> = project
        .assets
        .values()
        .filter(|a| a.kind == "font_face")
        .map(|a| a.id.as_str())
        .collect();
    let config = project
        .assets
        .values()
        .find(|a| a.kind == "font_config")
        .map(|a| crate::content::load_font_config(&project.resolve_asset(&a.id)?))
        .transpose()?;
    let mut out = BTreeSet::new();
    for face in faces {
        out.insert(face.to_lowercase());
        if let Some(config) = &config {
            out.insert(config.family_of(face).to_lowercase());
        }
    }
    Ok(out)
}

/// Cross-check `info` against the project's assets and load every table.
fn check_against_project(project: &Project, info: &LocaleConfigInfo) -> Result<()> {
    let tables: BTreeMap<String, &str> = project
        .assets
        .values()
        .filter(|a| a.kind == "string_table")
        .map(|a| (slash(&a.path), a.id.as_str()))
        .collect();
    let at = |error: Error| error.at(&info.path, "");
    let mut listed = BTreeSet::new();
    for entry in &info.settings.resources {
        for path in &entry.paths {
            let normalized = normalize_path(path);
            if !tables.contains_key(&normalized) {
                return Err(at(config_error(
                    "asset.locale_config.unknown_table",
                    format!(
                        "resources of {} lists {path}, which is not a string_table asset",
                        entry.locale
                    ),
                )));
            }
            listed.insert(normalized);
        }
    }
    if let Some((path, id)) = tables.iter().find(|(path, _)| !listed.contains(*path)) {
        return Err(config_error(
            "asset.string_table.unlisted",
            format!("string_table {id} ({path}) is not listed in the locale_config resources"),
        ));
    }
    for locale in &info.settings.available_locales {
        if info.tables_of(locale).is_empty() {
            return Err(at(config_error(
                "asset.locale_config.no_strings",
                format!("Available locale {locale} lists no string_table in resources"),
            )));
        }
    }
    let families = known_families(project)?;
    let mut sources = project
        .assets
        .keys()
        .map(|id| id.to_lowercase())
        .collect::<BTreeSet<_>>();
    sources.extend(families.iter().cloned());
    for entry in &info.settings.assets {
        for font in &entry.fonts {
            if !families.contains(&font.to_lowercase()) {
                return Err(at(config_error(
                    "asset.locale_config.unknown_font",
                    format!(
                        "Locale {} lists font {font}, which is not a font_face asset or family",
                        entry.locale
                    ),
                )));
            }
        }
        for (from, to) in &entry.asset_overrides {
            let exists = |key: &String| sources.contains(&key.to_lowercase());
            if !exists(from) || !exists(to) {
                return Err(at(config_error(
                    "asset.locale_config.unknown_asset",
                    format!(
                        "Locale {} overrides {from} with {to}; both must be asset IDs or font families",
                        entry.locale
                    ),
                )));
            }
        }
    }
    Ok(())
}

/// Build the localizer a project describes, reading every table. File context
/// is attached to load errors.
///
/// # Errors
/// The configuration and string table load errors.
pub fn build_localizer(project: &Project) -> Result<Option<(LocaleConfigInfo, Localizer)>> {
    let Some(info) = locale_config(project)? else {
        return Ok(None);
    };
    check_against_project(project, &info)?;
    let settings = &info.settings;
    let mut localizer = Localizer::new(LocalizerConfig {
        default_locale: LocaleId::parse(&settings.default_locale).map_err(locale_error)?,
        ..LocalizerConfig::default()
    });
    for entry in &settings.resources {
        for path in &entry.paths {
            let file = confined_file(&project.root, Path::new(&normalize_path(path)))?;
            let bytes = read_bounded(&file, MAX_STRING_TABLE_BYTES)?;
            localizer
                .load_ftl_bytes(&entry.locale, &bytes)
                .map_err(|error| locale_error(error).at(path, ""))?;
        }
    }
    localizer
        .set_pseudo(settings.pseudo.clone())
        .map_err(locale_error)?;
    localizer.set_assets(settings.asset_map().map_err(locale_error)?);
    Ok(Some((info, localizer)))
}

/// Project-level validation of the localization assets (called by
/// `Project::validate`): the single `locale_config`, its references and a full
/// load of every table (duplicate message ids across a locale's tables).
///
/// # Errors
/// Returns a localization error when the configuration or a string table is invalid.
pub fn validate_project(project: &Project) -> Result<()> {
    let has_tables = project.assets.values().any(|a| a.kind == "string_table");
    if locale_config(project)?.is_none() {
        if has_tables {
            return Err(config_error(
                "asset.string_table.no_config",
                "string_table assets need a locale_config asset that lists them",
            ));
        }
        return Ok(());
    }
    build_localizer(project).map(|_| ())
}
