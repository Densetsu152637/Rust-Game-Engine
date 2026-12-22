//! Rich-text markup: parsing for validation and layout, escaping and cutting.
use crate::{Error, Result};
use engine_text::{MarkupOptions, RichText, TextError, UnknownTagPolicy};

/// A project error from a text-engine error, keeping its code.
#[doc(hidden)]
pub fn text_error(error: TextError) -> Error {
    Error::new(error.code(), error.to_string())
}

/// Parses rich-text markup.
///
/// # Errors
/// Returns the text engine's error for malformed markup.
#[doc(hidden)]
pub fn parse(text: &str, markup: bool) -> Result<RichText> {
    if !markup {
        return Ok(RichText::plain(text));
    }
    RichText::from_markup(
        text,
        &MarkupOptions {
            unknown_tags: UnknownTagPolicy::Literal,
            ..MarkupOptions::default()
        },
    )
    .map_err(text_error)
}

/// Validate rich-text markup without laying it out (authoring tools).
///
/// # Errors
/// Returns the text engine's error for malformed markup.
pub fn validate_markup(markup: &str) -> Result<()> {
    parse(markup, true).map(|_| ())
}

/// Escape `text` so rich-text markup shows it literally.
pub fn escape_markup(text: &str) -> String {
    escape_markup_within(text, usize::MAX)
}

/// [`escape_markup`], stopping before the output would pass `cap` bytes (an
/// escape pair is never split, so the result always parses).
fn escape_markup_within(text: &str, cap: usize) -> String {
    let mut out = String::with_capacity(text.len().min(cap) + 8);
    for c in text.chars() {
        let escaped = matches!(c, '\\' | '[' | ']');
        if out.len() + c.len_utf8() + usize::from(escaped) > cap {
            break;
        }
        if escaped {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `text` cut to at most `cap` bytes, as valid markup: kept as authored when
/// the text engine accepts the cut, otherwise shown literally (brackets
/// escaped, never partly cut). Cutting valid markup can leave a tag open, and
/// run-time text (data bindings, translations) is not checked by validation,
/// so every place that caps or stores such text goes through this.
#[doc(hidden)]
pub fn fit_markup(text: &str, cap: usize) -> String {
    let cut = &text[..text.floor_char_boundary(cap.min(text.len()))];
    if validate_markup(cut).is_ok() {
        cut.to_owned()
    } else {
        escape_markup_within(cut, cap)
    }
}
