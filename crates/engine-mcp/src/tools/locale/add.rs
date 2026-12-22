//! `locale_add_locale`: create a locale's string table, config entry and manifest assets.
use super::{CONFIG_ASSET, CONFIG_PATH, Loaded, io_failure, parse_locale, tables_of};
use crate::tools::slash;
use crate::{
    config::AccessLevel,
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_project::{
    Project,
    localization::{self, LocaleConfigInfo, MAX_STRING_TABLE_BYTES, engine_locale::LocaleId, ftl},
};
use serde_json::{Map, Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Byte range between the brackets of the top-level array `key` in JSON `text`.
fn top_level_array(text: &str, key: &str) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let skip_string = |mut i: usize| -> usize {
        // `i` is just past the opening quote.
        while i < b.len() && b[i] != b'"' {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        i + 1
    };
    let skip_space = |mut i: usize| -> usize {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    let (mut i, mut depth) = (0, 0usize);
    while i < b.len() {
        match b[i] {
            b'"' => {
                let start = i + 1;
                let end = skip_string(start);
                let name = text.get(start..end - 1)?;
                i = end;
                if depth == 1 && name == key {
                    let colon = skip_space(i);
                    if b.get(colon) == Some(&b':') {
                        let open = skip_space(colon + 1);
                        if b.get(open) == Some(&b'[') {
                            let (mut k, mut d) = (open, 0usize);
                            while k < b.len() {
                                match b[k] {
                                    b'"' => k = skip_string(k + 1) - 1,
                                    b'[' | b'{' => d += 1,
                                    b']' | b'}' => {
                                        d -= 1;
                                        if d == 0 {
                                            return Some((open + 1, k));
                                        }
                                    }
                                    _ => {}
                                }
                                k += 1;
                            }
                            return None;
                        }
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Append `item` (JSON text) to the top-level array `key`, matching the
/// indentation of the existing items, without reformatting anything else.
fn append_array_item(text: &str, key: &str, item: &str) -> Option<String> {
    let (start, end) = top_level_array(text, key)?;
    let inner = &text[start..end];
    if inner.trim().is_empty() {
        let close_indent = text[..start]
            .rfind('\n')
            .map(|n| {
                text[n + 1..]
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect::<String>()
            })
            .unwrap_or_default();
        return Some(format!(
            "{}\n{close_indent}  {item}\n{close_indent}{}",
            &text[..start],
            &text[end..]
        ));
    }
    let last = inner.trim_end().len();
    let first = start + inner.len() - inner.trim_start().len();
    let indent: String = text[..first]
        .rfind('\n')
        .map(|n| text[n + 1..first].to_owned())
        .filter(|s| s.chars().all(|c| c == ' ' || c == '\t'))
        .unwrap_or_else(|| " ".into());
    let at = start + last;
    let separator = if indent.trim().is_empty() && text[..first].contains('\n') {
        format!(",\n{indent}")
    } else {
        ", ".to_owned()
    };
    Some(format!("{}{separator}{item}{}", &text[..at], &text[at..]))
}

/// The config document the tools write: `schema` first, then the settings in
/// their declared order.
#[derive(serde::Serialize)]
struct ConfigDocument<'a> {
    schema: u32,
    #[serde(flatten)]
    settings: &'a localization::engine_locale::LocalizationSettings,
}

fn config_json(info: &LocaleConfigInfo) -> Result<String, ToolFailure> {
    serde_json::to_string_pretty(&ConfigDocument {
        schema: 1,
        settings: &info.settings,
    })
    .map(|mut text| {
        text.push('\n');
        text
    })
    .map_err(|e| ToolFailure::from(engine_project::Error::from(e)))
}

struct Restore {
    created: Vec<PathBuf>,
    replaced: Vec<(PathBuf, Vec<u8>)>,
    dirs: Vec<PathBuf>,
}

impl Restore {
    fn undo(self) {
        for (path, bytes) in self.replaced {
            let _ = paths::atomic_write(&path, &bytes);
        }
        for path in self.created {
            let _ = fs::remove_file(path);
        }
        for dir in self.dirs.into_iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// The new table's text, its copied entry count and the locale copied from.
fn seed_table(
    cx: &ToolContext<'_>,
    project: &Project,
    existing: Option<&LocaleConfigInfo>,
    locale: &LocaleId,
    copy_from: Option<&str>,
) -> Result<(String, usize, Option<String>), ToolFailure> {
    Ok(match copy_from {
        Some(from) => {
            let from = parse_locale(from, "copy_from")?;
            let loaded = Loaded {
                project: project.clone(),
                info: existing.cloned().ok_or_else(|| {
                    ToolFailure::new("locale_not_configured", "the project has no locale_config")
                })?,
            };
            let tables = tables_of(cx, &loaded, &from)?;
            let mut text =
                format!("# Strings for {locale}, seeded from {from}: translate each message.\n");
            let mut count = 0;
            for table in &tables {
                count += ftl::entries(&table.text).len();
                text.push('\n');
                text.push_str(table.text.trim_end());
                text.push('\n');
            }
            (text, count, Some(from.to_string()))
        }
        None => (format!("# Strings for {locale}.\n"), 0, None),
    })
}

/// The new manifest and locale config, computed before any file is touched.
struct Plan {
    manifest: PathBuf,
    manifest_text: String,
    manifest_next: String,
    config_path: String,
    config_text: String,
    config_created: bool,
}

fn plan_files(
    cx: &ToolContext<'_>,
    project: &Project,
    existing: Option<&LocaleConfigInfo>,
    locale: &LocaleId,
    asset_id: &str,
    relative: &str,
) -> Result<Plan, ToolFailure> {
    let manifest = cx.root.join("project.json");
    let manifest_text = fs::read_to_string(&manifest).map_err(io_failure)?;
    let asset_item = |id: &str, kind: &str, path: &str| {
        json!({"id": id, "kind": kind, "path": path}).to_string()
    };
    let mut manifest_next = append_array_item(
        &manifest_text,
        "assets",
        &asset_item(asset_id, "string_table", relative),
    )
    .ok_or_else(|| {
        ToolFailure::new(
            "manifest_unsupported",
            "project.json has no top-level `assets` array",
        )
    })?;
    let (config_path, config_text, config_created) = match existing {
        Some(info) => {
            let mut info = info.clone();
            info.settings.available_locales.push(locale.to_string());
            info.settings
                .resources
                .push(localization::engine_locale::LocaleResources {
                    locale: locale.to_string(),
                    paths: vec![relative.to_owned()],
                });
            (info.path.clone(), config_json(&info)?, false)
        }
        None => {
            if project.assets.contains_key(CONFIG_ASSET) || cx.root.join(CONFIG_PATH).exists() {
                return Err(ToolFailure::new(
                    "path_exists",
                    format!("{CONFIG_PATH} or an asset named {CONFIG_ASSET} already exists"),
                ));
            }
            let info = LocaleConfigInfo {
                asset: CONFIG_ASSET.into(),
                path: CONFIG_PATH.into(),
                settings: localization::engine_locale::LocalizationSettings {
                    default_locale: locale.to_string(),
                    available_locales: vec![locale.to_string()],
                    resources: vec![localization::engine_locale::LocaleResources {
                        locale: locale.to_string(),
                        paths: vec![relative.to_owned()],
                    }],
                    ..Default::default()
                },
            };
            manifest_next = append_array_item(
                &manifest_next,
                "assets",
                &asset_item(CONFIG_ASSET, "locale_config", CONFIG_PATH),
            )
            .ok_or_else(|| {
                ToolFailure::new("manifest_unsupported", "project.json cannot be extended")
            })?;
            (CONFIG_PATH.to_owned(), config_json(&info)?, true)
        }
    };
    serde_json::from_str::<Value>(&manifest_next).map_err(|_| {
        ToolFailure::new(
            "manifest_unsupported",
            "project.json could not be extended safely",
        )
    })?;
    Ok(Plan {
        manifest,
        manifest_text,
        manifest_next,
        config_path,
        config_text,
        config_created,
    })
}

/// Writes the table, the config and the manifest, recording each change in `undo`.
fn write_files(
    cx: &ToolContext<'_>,
    target: &paths::WriteTarget,
    seed: &str,
    plan: &Plan,
    undo: &mut Restore,
) -> Result<(), ToolFailure> {
    if target.needs_directories {
        let parent = target
            .path
            .parent()
            .ok_or_else(|| paths::invalid_path("path"))?;
        let mut missing = vec![];
        let mut cursor = parent;
        while !cursor.exists() {
            missing.push(cursor.to_path_buf());
            cursor = cursor.parent().ok_or_else(|| paths::invalid_path("path"))?;
        }
        fs::create_dir_all(parent).map_err(io_failure)?;
        undo.dirs.extend(missing);
        if !fs::canonicalize(parent).is_ok_and(|p| p.starts_with(cx.root)) {
            return Err(paths::invalid_path("path"));
        }
    }
    paths::atomic_write(&target.path, seed.as_bytes()).map_err(io_failure)?;
    undo.created.push(target.path.clone());
    let config_target = paths::resolve_write_target(cx.root, &plan.config_path, "config")?;
    if plan.config_created {
        paths::atomic_write(&config_target.path, plan.config_text.as_bytes())
            .map_err(io_failure)?;
        undo.created.push(config_target.path.clone());
    } else {
        undo.replaced.push((
            config_target.path.clone(),
            fs::read(&config_target.path).map_err(io_failure)?,
        ));
        paths::atomic_write(&config_target.path, plan.config_text.as_bytes())
            .map_err(io_failure)?;
    }
    undo.replaced.push((
        plan.manifest.clone(),
        plan.manifest_text.clone().into_bytes(),
    ));
    paths::atomic_write(&plan.manifest, plan.manifest_next.as_bytes()).map_err(io_failure)?;
    cx.project().map(|_| ())
}

pub(super) fn add_locale(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let locale = parse_locale(a.string("locale")?, "locale")?;
    let path = a.string("path")?;
    if !path.to_ascii_lowercase().ends_with(".ftl") {
        return Err(schema::invalid("path", "a new project-relative .ftl file"));
    }
    let project = cx.project()?;
    let existing = localization::locale_config(&project).map_err(ToolFailure::from)?;
    if let Some(info) = &existing
        && (!info.tables_of(locale.as_str()).is_empty()
            || info
                .settings
                .available_locales
                .iter()
                .any(|l| LocaleId::parse(l).is_ok_and(|id| id == locale)))
    {
        return Err(ToolFailure::new(
            "locale_exists",
            format!("{locale} is already a locale of this project"),
        )
        .with_hint("Edit its strings with locale_set_message."));
    }
    let target = paths::resolve_write_target(cx.root, path, "path")?;
    if target.exists {
        return Err(ToolFailure::new("path_exists", "the file already exists")
            .with_hint("Existing files are never overwritten; pick a new path."));
    }
    let asset_id = a
        .optional_string("asset_id")?
        .map_or_else(|| format!("strings-{locale}"), str::to_owned);
    if asset_id.is_empty() || asset_id.len() > 256 || asset_id.chars().any(char::is_control) {
        return Err(schema::invalid("asset_id", "a short printable asset ID"));
    }
    if project.assets.contains_key(&asset_id) {
        return Err(ToolFailure::new(
            "asset_exists",
            format!("the project already has an asset {asset_id}"),
        )
        .with_hint("Pass a different asset_id."));
    }
    let relative = slash(Path::new(path));
    let copy_from = a.optional_string("copy_from")?;
    let (seed, entries, copied) = seed_table(cx, &project, existing.as_ref(), &locale, copy_from)?;
    if seed.len() as u64 > MAX_STRING_TABLE_BYTES {
        return Err(ToolFailure::new(
            "content_too_large",
            "the seeded table would exceed 1 MiB",
        ));
    }

    // Plan every file before touching any.
    let plan = plan_files(
        cx,
        &project,
        existing.as_ref(),
        &locale,
        &asset_id,
        &relative,
    )?;

    // Apply, restoring everything if the result does not validate.
    let mut undo = Restore {
        created: vec![],
        replaced: vec![],
        dirs: vec![],
    };
    if let Err(mut failure) = write_files(cx, &target, &seed, &plan, &mut undo) {
        undo.undo();
        failure.details = Some(json!({"rolled_back": true}));
        failure.hint = Some("Nothing was changed: every touched file was restored.".into());
        return Err(failure);
    }
    Ok(ToolResult::new(json!({
        "locale": locale.as_str(), "path": relative,
        "asset": {"id": asset_id, "kind": "string_table", "path": relative},
        "config": {"asset": existing.as_ref().map_or(CONFIG_ASSET, |i| i.asset.as_str()),
            "path": plan.config_path, "created": plan.config_created},
        "entries": entries, "copied_from": copied,
        "hash": paths::content_hash(seed.as_bytes()),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_to_a_json_array_without_reformatting_the_rest() {
        let text = "{\n  \"schema\": 1,\n  \"assets\": [\n    {\"id\": \"a\"},\n    {\"id\": \"b\"}\n  ],\n  \"x\": [1]\n}\n";
        let next = append_array_item(text, "assets", "{\"id\":\"c\"}").unwrap();
        assert_eq!(
            next,
            "{\n  \"schema\": 1,\n  \"assets\": [\n    {\"id\": \"a\"},\n    {\"id\": \"b\"},\n    {\"id\":\"c\"}\n  ],\n  \"x\": [1]\n}\n"
        );
        assert!(serde_json::from_str::<Value>(&next).is_ok());
        let empty = "{\"assets\": []}";
        assert_eq!(
            append_array_item(empty, "assets", "1").unwrap(),
            "{\"assets\": [\n  1\n]}"
        );
        let inline = "{\"assets\":[{\"id\":\"a\"}]}";
        assert_eq!(
            append_array_item(inline, "assets", "{\"id\":\"b\"}").unwrap(),
            "{\"assets\":[{\"id\":\"a\"}, {\"id\":\"b\"}]}"
        );
        // Only the top-level key counts; strings that merely say `assets` do not.
        let tricky = "{\"name\": \"assets\", \"nested\": {\"assets\": [9]}, \"assets\": [1]}";
        assert_eq!(
            append_array_item(tricky, "assets", "2").unwrap(),
            "{\"name\": \"assets\", \"nested\": {\"assets\": [9]}, \"assets\": [1, 2]}"
        );
        assert!(append_array_item("{\"a\":1}", "assets", "2").is_none());
    }
}
