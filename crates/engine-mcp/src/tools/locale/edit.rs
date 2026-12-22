//! `locale_set_message` and `locale_remove_message`.
use super::{
    Loaded, MAX_SOURCE_CLIP, Table, clip, configured, io_failure, locale_failure, parse_locale,
    tables_of,
};
use crate::{
    config::AccessLevel,
    paths,
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_project::localization::{
    self, MAX_STRING_TABLE_BYTES,
    engine_locale::{LocaleId, Localizer},
    ftl,
};
use serde_json::{Map, Value, json};

/// Pick the table to edit: an explicit `file`, else the table defining `id`,
/// else the first.
fn pick(tables: &[Table], file: Option<&str>, id: Option<&str>) -> Result<usize, ToolFailure> {
    if let Some(file) = file {
        let wanted = file.replace('\\', "/");
        return tables
            .iter()
            .position(|t| t.asset == file || t.path == wanted)
            .ok_or_else(|| {
                ToolFailure::new(
                    "locale_table_missing",
                    format!("{file} is not one of this locale's string tables"),
                )
                .with_hint("Use an asset ID or path from locale_list `files`.")
            });
    }
    if let Some(id) = id
        && let Some(index) = tables
            .iter()
            .position(|t| ftl::entries(&t.text).iter().any(|e| e.id == id))
    {
        return Ok(index);
    }
    Ok(0)
}

/// Parse the locale as it would be after replacing `tables[index]` with `text`.
fn validate_locale(
    locale: &LocaleId,
    tables: &[Table],
    index: usize,
    text: &str,
) -> Result<Localizer, ToolFailure> {
    let mut scratch = Localizer::default();
    for (i, table) in tables.iter().enumerate() {
        let source = if i == index { text } else { &table.text };
        scratch
            .load_ftl(locale.as_str(), source)
            .map_err(locale_failure)?;
    }
    Ok(scratch)
}

/// Locales other than `locale` that do (`wanted`) or do not define `key`
/// (a message id or `id.attribute`).
fn locales_where(loaded: &Loaded, locale: &LocaleId, wanted: bool, key: &str) -> Vec<String> {
    let Ok(Some((_, localizer))) = localization::build_localizer(&loaded.project) else {
        return vec![];
    };
    let prefix = format!("{key}.");
    localizer
        .locales()
        .into_iter()
        .filter(|l| l != locale)
        .filter(|l| {
            localizer
                .keys(l.as_str())
                .is_ok_and(|keys| keys.iter().any(|k| k == key || k.starts_with(&prefix)) == wanted)
        })
        .map(|l| l.to_string())
        .collect()
}

/// Write `new_text` over `table`, reload the project and restore the old bytes
/// when it no longer validates.
fn commit(cx: &ToolContext<'_>, table: &Table, new_text: &str) -> Result<String, ToolFailure> {
    if new_text.len() as u64 > MAX_STRING_TABLE_BYTES {
        return Err(
            ToolFailure::new("content_too_large", "the string table would exceed 1 MiB")
                .with_hint("Split the strings across several string_table files."),
        );
    }
    let target = paths::resolve_write_target(cx.root, &table.path, "file")?;
    paths::atomic_write(&target.path, new_text.as_bytes()).map_err(io_failure)?;
    if let Err(failure) = cx.project() {
        paths::atomic_write(&target.path, table.text.as_bytes()).map_err(io_failure)?;
        let mut failure = failure;
        failure.details = Some(json!({"rolled_back": true}));
        failure.hint = Some(
            "The edit would have invalidated the project, so the previous content was restored."
                .into(),
        );
        return Err(failure);
    }
    Ok(paths::content_hash(new_text.as_bytes()))
}

fn check_expected(table: &Table, expected: Option<&str>) -> Result<(), ToolFailure> {
    if let Some(expected) = expected
        && expected != table.hash
    {
        return Err(ToolFailure::new(
            "revision_conflict",
            "the string table changed since the supplied expected_hash",
        )
        .with_hint("Re-read it with locale_list and retry."));
    }
    Ok(())
}

pub(super) fn set_message(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let locale = parse_locale(a.string("locale")?, "locale")?;
    let block = a.string("ftl")?;
    if block.len() > MAX_SOURCE_CLIP * 4 {
        return Err(schema::invalid("ftl", "at most 16 KiB"));
    }
    let loaded = configured(cx)?;
    let tables = tables_of(cx, &loaded, &locale)?;
    // The id decides which file is edited, so parse the block first.
    let probe = ftl::set_entry("", block).map_err(ToolFailure::from)?;
    let index = pick(&tables, a.optional_string("file")?, Some(&probe.id))?;
    let table = &tables[index];
    check_expected(table, a.optional_string("expected_hash")?)?;
    // A message defined in another file of this locale is a duplicate, not an add.
    if let Some(other) = tables
        .iter()
        .enumerate()
        .find(|(i, t)| *i != index && ftl::entries(&t.text).iter().any(|e| e.id == probe.id))
    {
        return Err(ToolFailure::new(
            "locale.duplicate_message",
            format!("{} is defined in {}", probe.id, other.1.path),
        )
        .with_hint("Pass `file` to edit the file that defines it."));
    }
    let edited = ftl::set_entry(&table.text, block).map_err(ToolFailure::from)?;
    let scratch = validate_locale(&locale, &tables, index, &edited.source)?;
    // The line-level edit and the real parser must agree on what was written.
    let key = probe.id.trim_start_matches('-');
    let defined = if probe.id.starts_with('-') {
        true
    } else {
        scratch.keys(locale.as_str()).is_ok_and(|keys| {
            keys.iter()
                .any(|k| k == key || k.starts_with(&format!("{key}.")))
        })
    };
    if !defined {
        return Err(ToolFailure::new(
            "locale.ftl.shape",
            format!(
                "{} did not parse as a message with a value or attributes",
                probe.id
            ),
        ));
    }
    let entries = scratch.keys(locale.as_str()).map(|k| k.len()).unwrap_or(0);
    let hash = commit(cx, table, &edited.source)?;
    let mut result = json!({
        "path": table.path, "asset": table.asset, "id": edited.id,
        "action": if edited.previous.is_some() { "replaced" } else { "created" },
        "hash": hash, "previous_hash": table.hash, "keys": entries,
        "missing_in": locales_where(&loaded, &locale, false, &edited.id),
    });
    if let Some(previous) = edited.previous {
        result["previous"] = json!(clip(&previous, MAX_SOURCE_CLIP));
    }
    Ok(ToolResult::new(result))
}

pub(super) fn remove_message(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    cx.require(AccessLevel::Write)?;
    let a = Args(args);
    let locale = parse_locale(a.string("locale")?, "locale")?;
    let id = a.string("id")?;
    let loaded = configured(cx)?;
    let tables = tables_of(cx, &loaded, &locale)?;
    let index = pick(&tables, a.optional_string("file")?, Some(id))?;
    let table = &tables[index];
    check_expected(table, a.optional_string("expected_hash")?)?;
    let Some((new_text, removed)) = ftl::remove_entry(&table.text, id) else {
        return Err(ToolFailure::new(
            "locale_message_not_found",
            format!("{} has no message or term {id} in {}", locale, table.path),
        )
        .with_hint("List ids with locale_messages (terms are named `-name`)."));
    };
    let scratch = validate_locale(&locale, &tables, index, &new_text)?;
    if scratch.keys(locale.as_str()).is_ok_and(|keys| {
        keys.iter()
            .any(|k| k == id || k.starts_with(&format!("{id}.")))
    }) && !id.starts_with('-')
    {
        return Err(ToolFailure::new(
            "locale_message_not_found",
            format!("{id} is still defined after the edit; it lives in another file of {locale}"),
        )
        .with_hint("Pass `file` to pick the file that defines it."));
    }
    let hash = commit(cx, table, &new_text)?;
    Ok(ToolResult::new(json!({
        "path": table.path, "asset": table.asset, "id": id,
        "removed": clip(&removed, MAX_SOURCE_CLIP),
        "hash": hash, "previous_hash": table.hash,
        "still_defined_in": locales_where(&loaded, &locale, true, id),
    })))
}
