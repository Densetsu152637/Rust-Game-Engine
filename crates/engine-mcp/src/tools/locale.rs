//! Localization tools: inspect string tables, preview formatting and
//! pseudo-localization, and edit `.ftl` files (`docs/localization.md`).
//!
//! Reads never execute game code. Every write re-parses the whole locale with
//! the real Fluent parser before touching disk, goes through the confined,
//! atomic file helpers, reloads the project afterwards and restores the previous
//! bytes if the project no longer validates.
mod add;
mod edit;
mod read;

use self::{
    add::add_locale,
    edit::{remove_message, set_message},
    read::{list, messages, pseudo_preview},
};
use super::{Spec, slash, tool};
use crate::{
    config::AccessLevel,
    paths,
    registry::{Annotations, Tool, ToolContext, ToolFailure},
    schema::{self, Args},
};
use engine_project::{
    Project,
    localization::{
        self, LocaleConfigInfo, MAX_STRING_TABLE_BYTES,
        engine_locale::{LocaleArgs, LocaleError, LocaleId, PseudoOptions},
    },
};
use serde_json::{Value, json};
const MAX_PREVIEW_ARGS: usize = 16;
const MAX_SOURCE_CLIP: usize = 4096;
const CONFIG_ASSET: &str = "localization";
const CONFIG_PATH: &str = "localization.json";

#[expect(
    clippy::too_many_lines,
    reason = "data table: one literal registry entry per tool"
)]
pub(super) fn tools() -> Vec<Box<dyn Tool>> {
    vec![
        tool(
            Spec {
                name: "locale_list",
                title: "List locales",
                description: "List the project's localization: the locale_config asset, the default locale and, per locale, its string_table files (with content hash for expected_hash), key count, translation coverage against the default locale and the missing and extra keys. Keys are `message` or `message.attribute`. Read-only; parses every table with the Fluent parser.",
                input: schema::object(
                    vec![(
                        "max_missing",
                        schema::integer(
                            "Most missing and extra keys listed per locale (counts are always exact).",
                            0,
                            500,
                            Some(50),
                        ),
                    )],
                    &[],
                ),
                output: schema::output(vec![
                    (
                        "configured",
                        json!({"type":"boolean","description":"False when the project has no locale_config asset."}),
                    ),
                    (
                        "config",
                        json!({"type":"object","description":"The locale_config asset: id and path."}),
                    ),
                    ("default_locale", json!({"type":"string"})),
                    (
                        "pseudo",
                        json!({"type":"object","description":"The authored pseudo-localization options."}),
                    ),
                    (
                        "locales",
                        json!({"type":"array","items":{"type":"object"},"description":"One entry per locale: files, keys, translated, total, missing, extra, fonts."}),
                    ),
                ]),
                annotations: Annotations::READ_ONLY,
                access: AccessLevel::Read,
            },
            list,
        ),
        tool(
            Spec {
                name: "locale_messages",
                title: "Read string table messages",
                description: "Read the messages of one locale from its string_table files: id, file, line and the exact Fluent source (plural selectors, attributes, terms) so it can be edited and passed back to locale_set_message. Filter with `prefix`, or give `key` (`message` or `message.attribute`) to get that message plus a formatted preview in this locale (with fallback) using optional `args`. Paged.",
                input: schema::object(
                    vec![
                        (
                            "locale",
                            schema::string(
                                "Locale to read, for example `fr` or `pt-BR`. It must be an available locale of the locale_config.",
                            ),
                        ),
                        (
                            "key",
                            schema::string(
                                "Only this message (id or `id.attribute`); adds a formatted `preview`.",
                            ),
                        ),
                        (
                            "prefix",
                            schema::string(
                                "Only message ids starting with this text (terms start with `-`).",
                            ),
                        ),
                        (
                            "args",
                            json!({"type":"object","description":"Preview arguments for `key`: variable name to a string or number (numbers drive plural selectors).","additionalProperties":{"type":["string","number"]},"maxProperties":MAX_PREVIEW_ARGS}),
                        ),
                        (
                            "offset",
                            schema::integer("Messages to skip (paging).", 0, 100_000, Some(0)),
                        ),
                        (
                            "limit",
                            schema::integer("Most messages returned.", 1, 500, Some(100)),
                        ),
                    ],
                    &["locale"],
                ),
                output: schema::output(vec![
                    ("locale", json!({"type":"string"})),
                    (
                        "total",
                        json!({"type":"integer","description":"Matching messages and terms."}),
                    ),
                    ("returned", json!({"type":"integer"})),
                    ("offset", json!({"type":"integer"})),
                    ("truncated", json!({"type":"boolean"})),
                    ("next_offset", json!({"type":"integer"})),
                    (
                        "messages",
                        json!({"type":"array","items":{"type":"object"},"description":"id, file, line, source, optional comment."}),
                    ),
                    (
                        "preview",
                        json!({"type":"object","description":"Present with `key`: text, resolved_locale, fell_back, defined, format_errors."}),
                    ),
                ]),
                annotations: Annotations::READ_ONLY,
                access: AccessLevel::Read,
            },
            messages,
        ),
        tool(
            Spec {
                name: "locale_pseudo_preview",
                title: "Preview pseudo-localization",
                description: "Show how pseudo-localization transforms text so layouts can be checked without translating: accents, length expansion, markers and optional right-to-left mirroring. Placeables `{ $var }` and rich-text tags such as [b] are preserved. Give either raw `text`, or a message `key` (formatted in `locale` first). Options default to the locale_config's pseudo settings.",
                input: schema::object(
                    vec![
                        (
                            "text",
                            schema::string(
                                "Raw text or Fluent value to transform. Mutually exclusive with `key`.",
                            ),
                        ),
                        (
                            "key",
                            schema::string(
                                "Message key (`id` or `id.attribute`) to format and transform. Mutually exclusive with `text`.",
                            ),
                        ),
                        (
                            "locale",
                            schema::string(
                                "Locale used to format `key` (default: the default locale).",
                            ),
                        ),
                        (
                            "args",
                            json!({"type":"object","description":"Formatting arguments for `key`: name to string or number.","additionalProperties":{"type":["string","number"]},"maxProperties":MAX_PREVIEW_ARGS}),
                        ),
                        ("options", pseudo_schema()),
                    ],
                    &[],
                ),
                output: schema::output(vec![
                    ("original", json!({"type":"string"})),
                    ("pseudo", json!({"type":"string"})),
                    ("original_chars", json!({"type":"integer"})),
                    ("pseudo_chars", json!({"type":"integer"})),
                    (
                        "growth_percent",
                        json!({"type":"number","description":"Length growth of the transformed text over the original."}),
                    ),
                    (
                        "options",
                        json!({"type":"object","description":"The options that were applied."}),
                    ),
                ]),
                annotations: Annotations::READ_ONLY,
                access: AccessLevel::Read,
            },
            pseudo_preview,
        ),
        tool(
            Spec {
                name: "locale_set_message",
                title: "Set a string table message",
                description: "Add or replace one message or term in a locale's string_table (.ftl) file. `ftl` is exactly one Fluent entry, for example `greeting = Hello, { $name }!` or a plural selector spanning lines; an existing entry with the same id is replaced in place (its comment is kept unless `ftl` has its own) and everything else in the file stays byte for byte. The whole locale is re-parsed first: invalid Fluent, duplicate ids across the locale's files or a project that would stop validating are rejected and no file changes.",
                input: schema::object(
                    vec![
                        (
                            "locale",
                            schema::string("Locale whose file to edit, for example `fr`."),
                        ),
                        (
                            "ftl",
                            schema::string(
                                "One complete Fluent message or term: `id = value`, optional indented `.attribute = value` lines; may start with a `#` comment line.",
                            ),
                        ),
                        (
                            "file",
                            schema::string(
                                "string_table asset ID or project-relative path to edit when the locale has several files. Default: the file that defines the id, else the first file.",
                            ),
                        ),
                        (
                            "expected_hash",
                            schema::string(
                                "Optional hash of the target file from locale_list; the edit is refused if the file changed since.",
                            ),
                        ),
                    ],
                    &["locale", "ftl"],
                ),
                output: schema::output(vec![
                    ("path", json!({"type":"string"})),
                    ("asset", json!({"type":"string"})),
                    ("id", json!({"type":"string"})),
                    (
                        "action",
                        json!({"type":"string","enum":["created","replaced"]}),
                    ),
                    (
                        "previous",
                        json!({"type":"string","description":"The replaced source, when replaced."}),
                    ),
                    ("hash", json!({"type":"string"})),
                    ("previous_hash", json!({"type":"string"})),
                    (
                        "keys",
                        json!({"type":"integer","description":"Keys the locale defines afterwards."}),
                    ),
                    (
                        "missing_in",
                        json!({"type":"array","items":{"type":"string"},"description":"Other locales that still lack this key."}),
                    ),
                ]),
                annotations: Annotations::mutation(true, true),
                access: AccessLevel::Write,
            },
            set_message,
        ),
        tool(
            Spec {
                name: "locale_remove_message",
                title: "Remove a string table message",
                description: "Remove one message or term (and its attached `#` comment) from a locale's string_table file. The rest of the file is unchanged. Other locales keep their copy; the result lists them. Refused, with no change, if the edited file no longer parses or the project would stop validating.",
                input: schema::object(
                    vec![
                        ("locale", schema::string("Locale whose file to edit.")),
                        (
                            "id",
                            schema::string(
                                "Message id, or `-name` for a term. Attributes are removed with their message.",
                            ),
                        ),
                        (
                            "file",
                            schema::string(
                                "string_table asset ID or project-relative path when the locale has several files. Default: the file that defines the id.",
                            ),
                        ),
                        (
                            "expected_hash",
                            schema::string(
                                "Optional hash of the target file from locale_list; the edit is refused if the file changed since.",
                            ),
                        ),
                    ],
                    &["locale", "id"],
                ),
                output: schema::output(vec![
                    ("path", json!({"type":"string"})),
                    ("asset", json!({"type":"string"})),
                    ("id", json!({"type":"string"})),
                    (
                        "removed",
                        json!({"type":"string","description":"The removed Fluent source."}),
                    ),
                    ("hash", json!({"type":"string"})),
                    ("previous_hash", json!({"type":"string"})),
                    (
                        "still_defined_in",
                        json!({"type":"array","items":{"type":"string"},"description":"Other locales that still define this id."}),
                    ),
                ]),
                annotations: Annotations::mutation(true, false),
                access: AccessLevel::Write,
            },
            remove_message,
        ),
        tool(
            Spec {
                name: "locale_add_locale",
                title: "Add a locale",
                description: "Create a new string_table (.ftl) file for a locale and wire it into the project: registers the string_table asset in project.json and adds the locale to the locale_config's available_locales and resources (creating `localization.json` with this locale as the default when the project has none). `copy_from` seeds the file with another locale's messages as a translation starting point. Existing files are never overwritten; if the project would not validate afterwards every touched file is restored.",
                input: schema::object(
                    vec![
                        (
                            "locale",
                            schema::string("New locale, for example `de` or `pt-BR`."),
                        ),
                        (
                            "path",
                            schema::string(
                                "New project-relative .ftl file in an existing or new directory, for example `strings/de/ui.ftl`.",
                            ),
                        ),
                        (
                            "asset_id",
                            schema::string(
                                "ID for the new string_table asset. Default `strings-<locale>`.",
                            ),
                        ),
                        (
                            "copy_from",
                            schema::string(
                                "Existing locale whose messages seed the file. Default: an empty file with a header comment.",
                            ),
                        ),
                    ],
                    &["locale", "path"],
                ),
                output: schema::output(vec![
                    ("locale", json!({"type":"string"})),
                    ("path", json!({"type":"string"})),
                    (
                        "asset",
                        json!({"type":"object","description":"The registered asset entry: id, kind, path."}),
                    ),
                    (
                        "config",
                        json!({"type":"object","description":"The locale_config: asset, path and whether this call created it."}),
                    ),
                    (
                        "entries",
                        json!({"type":"integer","description":"Messages and terms seeded."}),
                    ),
                    ("hash", json!({"type":"string"})),
                ]),
                annotations: Annotations::mutation(false, false),
                access: AccessLevel::Write,
            },
            add_locale,
        ),
    ]
}

fn pseudo_schema() -> Value {
    let mut object = schema::object(
        vec![
            (
                "accents",
                schema::boolean("Replace ASCII letters with accented look-alikes.", true),
            ),
            (
                "expansion_percent",
                schema::integer(
                    "Extra length as a percentage of the translatable characters.",
                    0,
                    300,
                    Some(35),
                ),
            ),
            (
                "prefix",
                schema::string("Marker placed before the text (at most 8 characters)."),
            ),
            (
                "suffix",
                schema::string("Marker placed after the text (at most 8 characters)."),
            ),
            (
                "rtl",
                schema::boolean(
                    "Wrap the result in right-to-left override marks to check mirroring.",
                    false,
                ),
            ),
        ],
        &[],
    );
    object["description"] = json!(
        "Overrides of the pseudo-localization options; omitted fields use the locale_config's."
    );
    object
}
// ---- helpers ---------------------------------------------------------------

fn locale_failure(error: LocaleError) -> ToolFailure {
    let hint = match error {
        LocaleError::Parse { .. } => {
            "Fluent syntax: `id = text`, attributes as indented `.name = text`, selectors `{ $n -> [one] ... *[other] ... }`."
        }
        LocaleError::DuplicateMessage { .. } => {
            "Each id may be defined once per locale across all of its files; use locale_set_message to replace it."
        }
        LocaleError::UnknownLocale { .. } | LocaleError::Unavailable { .. } => {
            "List the locales with locale_list."
        }
        _ => "See docs/localization.md for the limits and error codes.",
    };
    ToolFailure::new(error.code(), error.to_string()).with_hint(hint)
}

fn io_failure(error: std::io::Error) -> ToolFailure {
    ToolFailure::new(
        "io_error",
        format!("the file could not be written: {}", error.kind()),
    )
}

fn parse_locale(text: &str, field: &str) -> Result<LocaleId, ToolFailure> {
    LocaleId::parse(text).map_err(|_| schema::invalid(field, "a locale such as `en` or `pt-BR`"))
}

struct Loaded {
    project: Project,
    info: LocaleConfigInfo,
}

fn configured(cx: &ToolContext<'_>) -> Result<Loaded, ToolFailure> {
    let project = cx.project()?;
    let info = localization::locale_config(&project)
        .map_err(ToolFailure::from)?
        .ok_or_else(|| {
            ToolFailure::new(
                "locale_not_configured",
                "the project has no locale_config asset",
            )
            .with_hint("Create one with locale_add_locale; it writes localization.json and registers the assets.")
        })?;
    Ok(Loaded { project, info })
}

/// One string_table file of a locale, read from disk.
struct Table {
    asset: String,
    path: String,
    text: String,
    hash: String,
}

fn read_table(cx: &ToolContext<'_>, project: &Project, path: &str) -> Result<Table, ToolFailure> {
    let asset = project
        .assets
        .values()
        .find(|a| a.kind == "string_table" && slash(&a.path) == path)
        .map(|a| a.id.clone())
        .ok_or_else(|| {
            ToolFailure::new(
                "locale_table_missing",
                format!("{path} is not a string_table asset"),
            )
        })?;
    let file = cx.existing_file("path", &json!(path))?;
    let bytes = paths::read_bounded(&file, MAX_STRING_TABLE_BYTES as usize)
        .map_err(|_| ToolFailure::new("file_too_large", "the string table is too large"))?;
    let text = paths::as_text(&bytes)
        .ok_or_else(|| ToolFailure::new("not_text", "the string table is not UTF-8 text"))?
        .to_owned();
    Ok(Table {
        asset,
        path: path.to_owned(),
        hash: paths::content_hash(&bytes),
        text,
    })
}

fn tables_of(
    cx: &ToolContext<'_>,
    loaded: &Loaded,
    locale: &LocaleId,
) -> Result<Vec<Table>, ToolFailure> {
    let paths = loaded.info.tables_of(locale.as_str());
    if paths.is_empty() {
        return Err(ToolFailure::new(
            "locale_unknown",
            format!("{locale} is not a locale of this project"),
        )
        .with_hint("List the locales with locale_list, or create one with locale_add_locale."));
    }
    paths
        .iter()
        .map(|path| read_table(cx, &loaded.project, path))
        .collect()
}

fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    format!("{}...", &text[..text.floor_char_boundary(limit)])
}

fn preview_args(args: &Args<'_>) -> Result<LocaleArgs, ToolFailure> {
    let mut out = LocaleArgs::new();
    for (name, value) in args.optional_object("args")?.into_iter().flatten() {
        match value {
            Value::Number(n) => out = out.number(name, n.as_f64().unwrap_or(0.0)),
            Value::String(s) => out = out.text(name, s.clone()),
            _ => {
                return Err(schema::invalid(
                    "args",
                    "variable names mapped to strings or numbers",
                ));
            }
        }
    }
    Ok(out)
}

fn pseudo_options(args: &Args<'_>, base: PseudoOptions) -> Result<PseudoOptions, ToolFailure> {
    let mut options = base;
    options.enabled = true;
    if let Some(given) = args.optional_object("options")? {
        let a = Args(given);
        options.accents = a.boolean("accents", options.accents)?;
        options.rtl = a.boolean("rtl", options.rtl)?;
        options.expansion_percent = a.integer(
            "expansion_percent",
            0,
            300,
            u64::from(options.expansion_percent),
        )? as u32;
        if let Some(prefix) = a.optional_string("prefix")? {
            options.prefix = prefix.to_owned();
        }
        if let Some(suffix) = a.optional_string("suffix")? {
            options.suffix = suffix.to_owned();
        }
    }
    options.validate().map_err(locale_failure)?;
    Ok(options)
}
