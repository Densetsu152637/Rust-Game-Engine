//! Authored localization: `string_table` and `locale_config` assets, the runtime
//! [`Localization`] resource and its string resolver.
//!
//! A `string_table` asset is one Project Fluent `.ftl` file; several tables may
//! make up one locale. A project declares at most one `locale_config` asset (a
//! JSON document in the `engine_locale::LocalizationSettings` shape) that lists
//! which table files belong to which locale, the default locale, pseudo
//! localization and per-locale fonts and asset overrides. The runtime builds one
//! [`Localization`] resource from them; UI text, bindings with a `message` key
//! and `engine.WorldText` read it. See `docs/localization.md`.

pub use engine_project_core::localization::{
    LocaleConfigInfo, MAX_ASSET_KEY_BYTES, MAX_LOCALE_CONFIG_BYTES, MAX_STRING_TABLE_BYTES,
    StringTable, build_localizer, load_locale_config, load_string_table, locale_config,
    parse_locale_config, parse_string_table, validate_project,
};

/// The localization library, re-exported so tools need no second dependency.
pub use engine_locale;

pub mod ftl;
mod reference;
mod runtime;

pub use reference::{TextRef, classify, is_message_key};
pub use runtime::{Localization, LocalizationStats, LocalizationStatus};

/// Name of the engine event emitted when the active locale changes.
pub const LOCALE_CHANGED_EVENT: &str = "locale.changed";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_tree::escape_markup;

    #[test]
    fn classification_requires_the_whole_string_to_be_a_key() {
        assert_eq!(classify("@greeting"), TextRef::Key("greeting"));
        assert_eq!(classify("@menu.title"), TextRef::Key("menu.title"));
        assert_eq!(classify("@@greeting"), TextRef::Escaped("@greeting"));
        assert_eq!(classify("@@"), TextRef::Escaped("@"));
        for plain in [
            "greeting",
            "@",
            "@ greeting",
            "Hello @x",
            "@bob!",
            "@1x",
            "@a.b.c",
        ] {
            assert_eq!(classify(plain), TextRef::Plain, "{plain}");
        }
    }

    #[test]
    fn inactive_localization_leaves_text_alone() {
        let l = Localization::default();
        assert!(!l.active());
        assert_eq!(l.resolve_text("@greeting", false), None);
        assert_eq!(l.resolve_text("@@greeting", false), None);
        l.load_ftl("en", "greeting = Hi\n").unwrap();
        assert_eq!(l.resolve_text("@greeting", false).as_deref(), Some("Hi"));
        assert_eq!(
            l.resolve_text("@@greeting", false).as_deref(),
            Some("@greeting")
        );
    }

    #[test]
    fn static_text_is_cached_per_generation() {
        let l = Localization::default();
        l.load_ftl("en", "a = A\n").unwrap();
        l.load_ftl("fr", "a = Aa\n").unwrap();
        for _ in 0..5 {
            assert_eq!(l.text("a"), "A");
        }
        assert_eq!(l.stats().resolutions, 1);
        assert_eq!(l.stats().cache_hits, 4);
        l.set_locale("fr").unwrap();
        assert_eq!(l.text("a"), "Aa");
        assert_eq!(l.text("a"), "Aa");
        assert_eq!(l.stats().resolutions, 2);
    }

    #[test]
    fn invalid_translated_markup_is_shown_literally() {
        let l = Localization::default();
        l.load_ftl("en", "ok = [b]x[/b]\n").unwrap();
        assert_eq!(l.resolve_text("@ok", true).as_deref(), Some("[b]x[/b]"));
        assert_eq!(escape_markup("a[b]\\"), "a\\[b\\]\\\\");
    }

    #[test]
    fn locale_config_rejects_unknown_fields_and_bad_schema() {
        let ok = br#"{"schema":1,"default_locale":"en","available_locales":["en"],
            "resources":[{"locale":"en","paths":["a.ftl"]}]}"#;
        assert!(parse_locale_config(ok).is_ok());
        for (doc, code) in [
            (
                r#"{"default_locale":"en","colour":1}"#,
                "asset.locale_config.invalid",
            ),
            (r#"{"schema":2}"#, "asset.locale_config.invalid"),
            (r#"[]"#, "asset.locale_config.invalid"),
            (
                r#"{"resources":[{"locale":"en","paths":[],"x":1}]}"#,
                "asset.locale_config.invalid",
            ),
            (
                r#"{"default_locale":"fr","available_locales":["en"]}"#,
                "locale.default_unavailable",
            ),
        ] {
            let error = parse_locale_config(doc.as_bytes()).unwrap_err();
            assert_eq!(error.diagnostics[0].code, code, "{doc}");
        }
    }

    #[test]
    fn string_tables_report_typed_errors() {
        let error = parse_string_table(b"a = {").unwrap_err();
        assert_eq!(error.diagnostics[0].code, "locale.parse");
        let error = parse_string_table(&[0xff, 0xfe]).unwrap_err();
        assert_eq!(error.diagnostics[0].code, "locale.invalid_utf8");
        let error = parse_string_table(b"a = 1\na = 2\n").unwrap_err();
        assert_eq!(error.diagnostics[0].code, "locale.duplicate_message");
        assert_eq!(parse_string_table(b"a = 1\n-t = 2\n").unwrap().entries, 2);
    }
}
