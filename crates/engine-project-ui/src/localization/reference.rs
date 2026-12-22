//! Message references in authored text.

/// How authored text relates to message keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRef<'a> {
    /// Ordinary text.
    Plain,
    /// `@key` or `@key.attribute`: a message reference.
    Key(&'a str),
    /// `@@...`: literal text; the payload is the text with one `@` removed.
    Escaped(&'a str),
}

fn fluent_ident(part: &str) -> bool {
    let mut chars = part.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Whether `text` is a Fluent key: `message` or `message.attribute`.
pub fn is_message_key(text: &str) -> bool {
    text.len() <= 256
        && match text.split_once('.') {
            Some((id, attribute)) => fluent_ident(id) && fluent_ident(attribute),
            None => fluent_ident(text),
        }
}

/// Classify authored text. The whole string must be the reference: `@greeting`
/// is a reference, `@ greeting`, `Hello @greeting` and `@bob!` are plain text.
pub fn classify(text: &str) -> TextRef<'_> {
    match text.strip_prefix('@') {
        Some(rest) if rest.starts_with('@') => TextRef::Escaped(rest),
        Some(rest) if is_message_key(rest) => TextRef::Key(rest),
        _ => TextRef::Plain,
    }
}
