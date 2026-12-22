//! Text-input event model (UI contract 4). Platform layers translate typed
//! text, editing keys and IME events into [`UiTextEvent`]s and queue them with
//! `GameUi::push_text_event`; the next `GameUi` tick applies them to the
//! focused `TextInput`. Editing works on character indices.
use super::*;
use std::sync::Mutex;

/// Queued events per tick; pushing beyond it fails with `ui.text_event.overflow`.
pub const MAX_TEXT_EVENTS: usize = 256;
/// Bytes of text carried by one event.
pub const MAX_TEXT_EVENT_BYTES: usize = 1024;

/// An editing key or command of a text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEditKey {
    /// Delete backwards.
    Backspace,
    /// Delete forwards.
    Delete,
    /// Move the caret left.
    Left,
    /// Move the caret right.
    Right,
    /// Move the caret up.
    Up,
    /// Move the caret down.
    Down,
    /// Move to the start.
    Home,
    /// Move to the end.
    End,
    /// Select everything.
    SelectAll,
    /// Copy the selection.
    Copy,
    /// Cut the selection.
    Cut,
    /// Paste the clipboard.
    Paste,
    /// Newline in multiline inputs; submits single-line inputs.
    Enter,
    /// Leaves the input (focus is cleared, preedit discarded).
    Escape,
}

/// Modifiers of an editing key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiEditModifiers {
    /// Extend the selection instead of collapsing it.
    pub shift: bool,
    /// Move or delete by word (Ctrl on Windows/Linux, Option on macOS).
    pub word: bool,
}

/// IME composition shown at the caret but not yet part of the value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiPreedit {
    /// The composition text.
    pub text: String,
    /// Byte range of the IME cursor/selection inside `text`.
    pub cursor: Option<[usize; 2]>,
}

/// One text input event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiTextEvent {
    /// Committed typed characters (keyboard text). Control characters other
    /// than newline (multiline only) and tab are dropped.
    Insert(String),
    /// A key press.
    Key {
        /// The key.
        key: UiEditKey,
        /// Modifiers held with it.
        modifiers: UiEditModifiers,
    },
    /// Replace the IME composition; empty text clears it.
    Preedit(UiPreedit),
    /// IME commit: clears the composition and inserts the text.
    Commit(String),
}

impl UiTextEvent {
    /// A key event with no modifiers.
    pub fn key(key: UiEditKey) -> Self {
        Self::Key {
            key,
            modifiers: UiEditModifiers::default(),
        }
    }

    /// Checks the text length and preedit cursor.
    ///
    ///
    /// # Errors
    /// Returns `ui.text_event.invalid` when the text is too long or the preedit cursor is invalid.
    #[doc(hidden)]
    pub fn validate(&self) -> Result<()> {
        let text_ok = |t: &str| t.len() <= MAX_TEXT_EVENT_BYTES;
        let ok = match self {
            Self::Insert(t) | Self::Commit(t) => text_ok(t),
            Self::Preedit(p) => {
                text_ok(&p.text)
                    && p.cursor.is_none_or(|[a, b]| {
                        a <= b
                            && b <= p.text.len()
                            && p.text.is_char_boundary(a)
                            && p.text.is_char_boundary(b)
                    })
            }
            Self::Key { .. } => true,
        };
        if ok {
            Ok(())
        } else {
            Err(Error::new(
                "ui.text_event.invalid",
                "Text event exceeds 1024 bytes or has an invalid preedit cursor",
            ))
        }
    }
}

/// Clipboard used by copy/cut/paste. Implementations use interior mutability
/// so `GameUi` stays cloneable; the desktop runner can install the system
/// clipboard with `GameUi::set_clipboard`.
pub trait UiClipboard: Send + Sync {
    /// The clipboard text, if any.
    fn get(&self) -> Option<String>;
    /// Replaces the clipboard text.
    fn set(&self, text: &str);
}

/// Process-local clipboard (the default).
#[derive(Debug, Default)]
pub struct MemoryClipboard(Mutex<String>);

impl UiClipboard for MemoryClipboard {
    fn get(&self) -> Option<String> {
        let text = self.0.lock().ok()?.clone();
        (!text.is_empty()).then_some(text)
    }
    fn set(&self, text: &str) {
        if let Ok(mut slot) = self.0.lock() {
            text.clone_into(&mut slot);
        }
    }
}

/// Mutable view of a `TextInput`'s authored state.
#[doc(hidden)]
pub struct Edit<'a> {
    /// The text being edited.
    pub value: &'a mut String,
    /// Caret position, in characters.
    pub caret: &'a mut u32,
    /// Other end of the selection, in characters.
    pub anchor: &'a mut u32,
    /// Most characters the value may hold.
    pub max_length: u32,
    /// Most bytes the value may hold: the string limit, further capped by what
    /// is left of the root's text budget. `max_length` counts characters, so
    /// multi-byte text needs this second bound.
    pub max_bytes: usize,
    /// Whether newlines are allowed.
    pub multiline: bool,
    /// Whether the field is a password.
    pub password: bool,
}

/// What applying an event did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[doc(hidden)]
pub struct Outcome {
    /// The value changed.
    pub changed: bool,
    /// The field was submitted.
    pub submitted: bool,
    /// Editing was cancelled.
    pub cancelled: bool,
}

fn word_start(chars: &[char], mut at: usize) -> usize {
    while at > 0 && chars[at - 1].is_whitespace() {
        at -= 1;
    }
    while at > 0 && !chars[at - 1].is_whitespace() {
        at -= 1;
    }
    at
}

fn word_end(chars: &[char], mut at: usize) -> usize {
    while at < chars.len() && chars[at].is_whitespace() {
        at += 1;
    }
    while at < chars.len() && !chars[at].is_whitespace() {
        at += 1;
    }
    at
}

fn line_start(chars: &[char], at: usize) -> usize {
    chars[..at]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |p| p + 1)
}

fn line_end(chars: &[char], at: usize) -> usize {
    chars[at..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(chars.len(), |p| at + p)
}

impl Edit<'_> {
    fn selection(&self) -> (usize, usize) {
        let (a, b) = (*self.anchor as usize, *self.caret as usize);
        (a.min(b), a.max(b))
    }

    fn set(&mut self, chars: &[char], caret: usize, extend: bool) {
        *self.value = chars.iter().collect();
        *self.caret = caret as u32;
        if !extend {
            *self.anchor = caret as u32;
        }
    }

    /// Replace the selection with `text`, truncated to fit `max_length`
    /// characters and `max_bytes` bytes.
    fn replace(&mut self, chars: &mut Vec<char>, text: &str) -> bool {
        let (start, end) = self.selection();
        let room = (self.max_length as usize).saturating_sub(chars.len() - (end - start));
        let kept_bytes: usize = chars[..start]
            .iter()
            .chain(&chars[end..])
            .map(|c| c.len_utf8())
            .sum();
        let mut bytes_room = self.max_bytes.saturating_sub(kept_bytes);
        let mut inserted: Vec<char> = Vec::new();
        for c in text
            .chars()
            .filter(|c| !c.is_control() || *c == '\t' || (*c == '\n' && self.multiline))
        {
            if inserted.len() >= room || c.len_utf8() > bytes_room {
                break;
            }
            bytes_room -= c.len_utf8();
            inserted.push(c);
        }
        let inserted = &inserted[..];
        if start == end && inserted.is_empty() {
            return false;
        }
        chars.splice(start..end, inserted.iter().copied());
        self.set(chars, start + inserted.len(), false);
        true
    }

    /// Where a caret movement key leads.
    fn movement(&self, chars: &[char], key: UiEditKey, modifiers: UiEditModifiers) -> usize {
        let len = chars.len();
        let caret = *self.caret as usize;
        let (start, end) = self.selection();
        let shift = modifiers.shift;
        match key {
            UiEditKey::Left => {
                let to = if start != end && !shift {
                    start
                } else if modifiers.word {
                    word_start(&chars, caret)
                } else {
                    caret.saturating_sub(1)
                };
                to
            }
            UiEditKey::Right => {
                let to = if start != end && !shift {
                    end
                } else if modifiers.word {
                    word_end(&chars, caret)
                } else {
                    caret + 1
                };
                to
            }
            UiEditKey::Home => {
                let to = if self.multiline {
                    line_start(&chars, caret)
                } else {
                    0
                };
                to
            }
            UiEditKey::End => {
                let to = if self.multiline {
                    line_end(&chars, caret)
                } else {
                    len
                };
                to
            }
            UiEditKey::Up | UiEditKey::Down if !self.multiline => {
                if key == UiEditKey::Up {
                    0
                } else {
                    len
                }
            }
            UiEditKey::Up => {
                let here = line_start(&chars, caret);
                let column = caret - here;
                let to = if here == 0 {
                    0
                } else {
                    let previous = line_start(&chars, here - 1);
                    previous + column.min(here - 1 - previous)
                };
                to
            }
            UiEditKey::Down => {
                let here = line_start(&chars, caret);
                let column = caret - here;
                let this_end = line_end(&chars, caret);
                let to = if this_end == len {
                    len
                } else {
                    let next = this_end + 1;
                    next + column.min(line_end(&chars, next) - next)
                };
                to
            }
            _ => caret,
        }
    }

    /// Applies one event to the field, using `clipboard` for copy, cut and paste.
    pub fn apply(&mut self, event: &UiTextEvent, clipboard: &dyn UiClipboard) -> Outcome {
        let mut chars: Vec<char> = self.value.chars().collect();
        let len = chars.len();
        // Authored carets are validated, but clamp defensively.
        *self.caret = (*self.caret).min(len as u32);
        *self.anchor = (*self.anchor).min(len as u32);
        let caret = *self.caret as usize;
        let (start, end) = self.selection();
        let mut outcome = Outcome::default();
        let (key, modifiers) = match event {
            UiTextEvent::Insert(text) | UiTextEvent::Commit(text) => {
                outcome.changed = self.replace(&mut chars, text);
                return outcome;
            }
            UiTextEvent::Preedit(_) => return outcome,
            UiTextEvent::Key { key, modifiers } => (*key, *modifiers),
        };
        let shift = modifiers.shift;
        let moved = |edit: &mut Self, to: usize| {
            let to = to.min(len);
            *edit.caret = to as u32;
            if !shift {
                *edit.anchor = to as u32;
            }
        };
        match key {
            UiEditKey::Backspace | UiEditKey::Delete => {
                let range = if start != end {
                    start..end
                } else if key == UiEditKey::Backspace {
                    let from = if modifiers.word {
                        word_start(&chars, caret)
                    } else {
                        caret.saturating_sub(1)
                    };
                    from..caret
                } else {
                    let to = if modifiers.word {
                        word_end(&chars, caret)
                    } else {
                        (caret + 1).min(len)
                    };
                    caret..to
                };
                if !range.is_empty() {
                    let at = range.start;
                    chars.drain(range);
                    self.set(&chars, at, false);
                    outcome.changed = true;
                }
            }
            UiEditKey::Left
            | UiEditKey::Right
            | UiEditKey::Home
            | UiEditKey::End
            | UiEditKey::Up
            | UiEditKey::Down => {
                let to = self.movement(&chars, key, modifiers);
                moved(self, to);
            }
            UiEditKey::SelectAll => {
                *self.anchor = 0;
                *self.caret = len as u32;
            }
            UiEditKey::Copy | UiEditKey::Cut => {
                // Password values never leave the widget through the clipboard.
                if start != end && !self.password {
                    clipboard.set(&chars[start..end].iter().collect::<String>());
                    if key == UiEditKey::Cut {
                        chars.drain(start..end);
                        self.set(&chars, start, false);
                        outcome.changed = true;
                    }
                }
            }
            UiEditKey::Paste => {
                if let Some(text) = clipboard.get() {
                    let text = &text[..text.floor_char_boundary(MAX_TEXT_EVENT_BYTES)];
                    outcome.changed = self.replace(&mut chars, text);
                }
            }
            UiEditKey::Enter if self.multiline => outcome.changed = self.replace(&mut chars, "\n"),
            UiEditKey::Enter => outcome.submitted = true,
            UiEditKey::Escape => outcome.cancelled = true,
        }
        outcome
    }
}
