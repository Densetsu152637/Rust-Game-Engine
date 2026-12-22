//! The `string_table` and `locale_config` assets.
#[doc(hidden)]
pub mod document;

pub use document::{
    LocaleConfigInfo, MAX_ASSET_KEY_BYTES, MAX_LOCALE_CONFIG_BYTES, MAX_STRING_TABLE_BYTES,
    StringTable, build_localizer, load_locale_config, load_string_table, locale_config,
    parse_locale_config, parse_string_table, validate_project,
};
