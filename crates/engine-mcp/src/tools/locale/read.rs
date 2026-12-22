//! `locale_list`, `locale_messages` and `locale_pseudo_preview`.
use super::{
    Loaded, MAX_SOURCE_CLIP, clip, configured, locale_failure, parse_locale, preview_args,
    pseudo_options, tables_of,
};
use crate::{
    registry::{ToolContext, ToolFailure, ToolOutcome, ToolResult},
    schema::{self, Args},
};
use engine_project::localization::{
    self,
    engine_locale::{LocaleId, PseudoOptions, pseudo_localize},
    ftl,
};
use serde_json::{Map, Value, json};

pub(super) fn list(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    let max = Args(args).integer("max_missing", 0, 500, 50)? as usize;
    let project = cx.project()?;
    let Some((info, localizer)) =
        localization::build_localizer(&project).map_err(ToolFailure::from)?
    else {
        return Ok(ToolResult::new(json!({
            "configured": false, "locales": [],
            "hint": "The project has no locale_config asset; locale_add_locale creates one."
        })));
    };
    let loaded = Loaded {
        project,
        info: info.clone(),
    };
    let default = localizer.default_locale().clone();
    let mut locales = Vec::new();
    for locale in localizer.locales() {
        let files: Vec<Value> = tables_of(cx, &loaded, &locale)?
            .iter()
            .map(|t| {
                json!({"asset": t.asset, "path": t.path, "bytes": t.text.len(),
                    "hash": t.hash, "entries": ftl::entries(&t.text).len()})
            })
            .collect();
        let keys = localizer.keys(locale.as_str()).map_err(locale_failure)?;
        let mut entry = json!({
            "locale": locale.as_str(), "is_default": locale == default,
            "rtl": locale.is_rtl(), "files": files, "keys": keys.len(),
        });
        match localizer.missing_report(locale.as_str()) {
            Ok(report) if locale != default => {
                let cut =
                    |list: &[String]| -> Vec<String> { list.iter().take(max).cloned().collect() };
                entry["total"] = json!(report.total);
                entry["translated"] = json!(report.translated);
                entry["coverage"] = json!(if report.total == 0 {
                    1.0
                } else {
                    report.translated as f64 / report.total as f64
                });
                entry["missing_count"] = json!(report.missing.len());
                entry["missing"] = json!(cut(&report.missing));
                entry["missing_truncated"] = json!(report.missing.len() > max);
                entry["extra_count"] = json!(report.extra.len());
                entry["extra"] = json!(cut(&report.extra));
            }
            _ => {
                entry["total"] = json!(keys.len());
                entry["translated"] = json!(keys.len());
                entry["coverage"] = json!(1.0);
                entry["missing_count"] = json!(0);
            }
        }
        if let Some(assets) = info
            .settings
            .assets
            .iter()
            .find(|a| LocaleId::parse(&a.locale).is_ok_and(|id| id == locale))
        {
            entry["fonts"] = json!(assets.fonts);
            entry["asset_overrides"] = json!(assets.asset_overrides.len());
        }
        locales.push(entry);
    }
    Ok(ToolResult::new(json!({
        "configured": true,
        "config": {"asset": info.asset, "path": info.path},
        "default_locale": default.as_str(),
        "pseudo": info.settings.pseudo,
        "locales": locales,
    })))
}

pub(super) fn messages(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    let a = Args(args);
    let locale = parse_locale(a.string("locale")?, "locale")?;
    let key = a.optional_string("key")?;
    let prefix = a.optional_string("prefix")?;
    let offset = a.integer("offset", 0, 100_000, 0)? as usize;
    let limit = a.integer("limit", 1, cx.limits.max_page_size.min(500) as u64, 100)? as usize;
    let preview = preview_args(&a)?;
    let loaded = configured(cx)?;
    let tables = tables_of(cx, &loaded, &locale)?;
    let wanted_id = key.map(|k| k.split('.').next().unwrap_or(k));
    let mut matching = Vec::new();
    for table in &tables {
        for entry in ftl::entries(&table.text) {
            if wanted_id.is_some_and(|id| entry.id != id)
                || prefix.is_some_and(|p| !entry.id.starts_with(p))
            {
                continue;
            }
            matching.push((table.path.clone(), entry));
        }
    }
    let page: Vec<Value> = matching
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(path, entry)| {
            let mut message = json!({"id": entry.id, "file": path, "line": entry.line,
                "term": entry.is_term, "source": clip(&entry.source, MAX_SOURCE_CLIP)});
            if let Some(comment) = &entry.comment {
                message["comment"] = json!(comment);
            }
            message
        })
        .collect();
    let end = offset + page.len();
    let mut result = json!({
        "locale": locale.as_str(), "total": matching.len(), "returned": page.len(),
        "offset": offset, "truncated": end < matching.len(), "messages": page,
    });
    if end < matching.len() {
        result["next_offset"] = json!(end);
    }
    if let Some(key) = key {
        #[allow(clippy::expect_used)] // Invariant: `configured` found a config.
        let (_, mut localizer) = localization::build_localizer(&loaded.project)
            .map_err(ToolFailure::from)?
            .expect("configured");
        localizer
            .set_locale_id(locale.clone())
            .map_err(locale_failure)?;
        let defined = localizer.contains(key);
        let resolved = localizer.resolve(key, &preview);
        result["preview"] = json!({
            "text": resolved.text, "defined": defined,
            "resolved_locale": resolved.locale.as_str(),
            "fell_back": defined && resolved.locale != locale,
            "format_errors": resolved.format_errors,
        });
    }
    Ok(ToolResult::new(result).verbatim())
}

pub(super) fn pseudo_preview(cx: &ToolContext<'_>, args: &Map<String, Value>) -> ToolOutcome {
    let a = Args(args);
    let text = a.optional_string("text")?;
    let key = a.optional_string("key")?;
    if text.is_some() == key.is_some() {
        return Err(schema::invalid(
            "text",
            "set exactly one of `text` and `key`",
        ));
    }
    let mut base = PseudoOptions::default();
    let mut original = text.map(str::to_owned);
    if let Ok(project) = cx.project()
        && let Ok(Some(info)) = localization::locale_config(&project)
    {
        base = info.settings.pseudo.clone();
    }
    if let Some(key) = key {
        let loaded = configured(cx)?;
        #[allow(clippy::expect_used)] // Invariant: `configured` found a config.
        let (_, mut localizer) = localization::build_localizer(&loaded.project)
            .map_err(ToolFailure::from)?
            .expect("configured");
        if let Some(locale) = a.optional_string("locale")? {
            localizer
                .set_locale_id(parse_locale(locale, "locale")?)
                .map_err(locale_failure)?;
        }
        localizer
            .set_pseudo(PseudoOptions::default())
            .map_err(locale_failure)?;
        let formatted = localizer
            .try_format(key, &preview_args(&a)?)
            .map_err(locale_failure)?;
        original = Some(formatted);
    }
    #[allow(clippy::expect_used)] // Invariant: `text` or `key` set.
    let original = original.expect("one source");
    if original.len() > MAX_SOURCE_CLIP * 4 {
        return Err(schema::invalid("text", "at most 16 KiB"));
    }
    let options = pseudo_options(&a, base)?;
    let pseudo = pseudo_localize(&original, &options);
    let (before, after) = (original.chars().count(), pseudo.chars().count());
    Ok(ToolResult::new(json!({
        "original": original, "pseudo": pseudo,
        "original_chars": before, "pseudo_chars": after,
        "growth_percent": if before == 0 { 0.0 } else { (after as f64 / before as f64 - 1.0) * 100.0 },
        "options": options,
    }))
    .verbatim())
}

// ---- write tools -----------------------------------------------------------
