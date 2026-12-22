//! The shared data context: typed JSON values addressed by binding paths.
use crate::{
    Result,
    ui_tree::{MAX_DATA_BYTES, MAX_DATA_ITEMS, UiPathSegment, parse_path},
};
use bevy_ecs::prelude::Resource;
use engine_project_core::ui_tree::binding::component::{bind_error, measure, path_error};
use serde_json::{Map, Value};
use std::sync::Arc;

pub(super) fn walk<'a>(mut value: &'a Value, segments: &[UiPathSegment]) -> Option<&'a Value> {
    for segment in segments {
        value = match (segment, value) {
            (UiPathSegment::Key(k), Value::Object(o)) => o.get(k)?,
            (UiPathSegment::Index(i), Value::Array(a)) => a.get(*i)?,
            _ => return None,
        };
    }
    Some(value)
}

/// Shared typed data the bindings read and two-way bindings write (resource).
/// Values are JSON; paths use [`parse_path`]. Every effective change bumps
/// [`UiDataContext::version`], which bindings use for change detection.
#[derive(Clone, Debug, Resource)]
pub struct UiDataContext {
    pub(super) root: Arc<Value>,
    pub(super) version: u64,
    bytes: usize,
}

impl Default for UiDataContext {
    fn default() -> Self {
        Self {
            root: Arc::new(Value::Object(Map::new())),
            version: 0,
            bytes: 16,
        }
    }
}

impl UiDataContext {
    /// An empty context: an empty object.
    pub fn new() -> Self {
        Self::default()
    }

    /// Context holding `values` (must be a JSON object).
    ///
    /// # Errors
    ///
    /// `values` is not an object, nests too deeply, exceeds 16 MiB, or has a string over 64 KiB or
    /// an array or object with over 1,000,000 entries.
    pub fn from_value(values: Value) -> Result<Self> {
        if !values.is_object() {
            return Err(bind_error("A data context root must be an object"));
        }
        let bytes = measure(&values, 0)?;
        if bytes > MAX_DATA_BYTES {
            return Err(bind_error("Data context exceeds 16 MiB"));
        }
        Ok(Self {
            root: Arc::new(values),
            version: 1,
            bytes,
        })
    }

    /// Increases on every change; unchanged writes do not bump it.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The whole data tree.
    pub fn root(&self) -> &Value {
        &self.root
    }

    pub(in crate::ui_tree) fn snapshot(&self) -> Arc<Value> {
        self.root.clone()
    }

    /// The value at `path`, or `None` when nothing is there.
    ///
    /// # Errors
    ///
    /// A malformed path.
    pub fn get(&self, path: &str) -> Result<Option<&Value>> {
        Ok(walk(&self.root, &parse_path(path)?))
    }

    /// The number at `path`; `None` for a malformed or missing path or another type.
    pub fn get_f64(&self, path: &str) -> Option<f64> {
        self.get(path).ok().flatten().and_then(Value::as_f64)
    }

    /// The boolean at `path`; `None` for a malformed or missing path or another type.
    pub fn get_bool(&self, path: &str) -> Option<bool> {
        self.get(path).ok().flatten().and_then(Value::as_bool)
    }

    /// The string at `path`; `None` for a malformed or missing path or another type.
    pub fn get_str(&self, path: &str) -> Option<&str> {
        self.get(path).ok().flatten().and_then(Value::as_str)
    }

    /// Write `value` at `path`, creating objects along the way. An array
    /// index may address an existing element or the next free slot. Returns
    /// whether the context changed.
    ///
    /// # Errors
    ///
    /// A malformed path, a path that cannot be written, a value that nests too deeply or has a
    /// string over 64 KiB or an array or object with over 1,000,000 entries, or data past 16 MiB.
    pub fn set(&mut self, path: &str, value: Value) -> Result<bool> {
        let segments = parse_path(path)?;
        let added = measure(&value, segments.len())?;
        let removed = walk(&self.root, &segments).map_or(0, |v| measure(v, 0).unwrap_or(0));
        if self.bytes - removed.min(self.bytes) + added > MAX_DATA_BYTES {
            return Err(bind_error("Data context would exceed 16 MiB"));
        }
        check_set(&self.root, &segments, path)?;
        if walk(&self.root, &segments) == Some(&value) {
            return Ok(false);
        }
        set_at(Arc::make_mut(&mut self.root), &segments, value);
        self.bytes = self.bytes - removed.min(self.bytes) + added;
        self.version += 1;
        Ok(true)
    }

    /// Set every top-level key of `values`; returns whether anything changed.
    ///
    /// # Errors
    ///
    /// Any error of [`Self::set`]; keys set before the failing one stay set.
    pub fn merge(&mut self, values: &Map<String, Value>) -> Result<bool> {
        let mut changed = false;
        for (key, value) in values {
            changed |= self.set(key, value.clone())?;
        }
        Ok(changed)
    }

    /// Remove the value at `path` (an array element shifts later ones down).
    ///
    /// # Errors
    ///
    /// A malformed path.
    pub fn remove(&mut self, path: &str) -> Result<bool> {
        let segments = parse_path(path)?;
        // `parse_path` never yields an empty path.
        let Some((last, parent)) = segments.split_last() else {
            return Ok(false);
        };
        let Some(existing) = walk(&self.root, &segments) else {
            return Ok(false);
        };
        let removed = measure(existing, 0).unwrap_or(0);
        let root = Arc::make_mut(&mut self.root);
        let Some(container) = walk_mut(root, parent) else {
            return Ok(false);
        };
        match (last, container) {
            (UiPathSegment::Key(k), Value::Object(o)) => {
                o.remove(k);
            }
            (UiPathSegment::Index(i), Value::Array(a)) => {
                a.remove(*i);
            }
            _ => return Ok(false),
        }
        self.bytes = self.bytes.saturating_sub(removed);
        self.version += 1;
        Ok(true)
    }

    /// Empty the data tree. The version moves only if something changed.
    pub fn clear(&mut self) {
        if self.bytes > 16 || self.root.as_object().is_some_and(|o| !o.is_empty()) {
            self.root = Arc::new(Value::Object(Map::new()));
            self.bytes = 16;
            self.version += 1;
        }
    }
}

fn walk_mut<'a>(mut value: &'a mut Value, segments: &[UiPathSegment]) -> Option<&'a mut Value> {
    for segment in segments {
        value = match (segment, value) {
            (UiPathSegment::Key(k), Value::Object(o)) => o.get_mut(k)?,
            (UiPathSegment::Index(i), Value::Array(a)) => a.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(value)
}

/// Reject writes that would address through a value of the wrong type or past
/// the end of an array, before anything is modified.
fn check_set(root: &Value, segments: &[UiPathSegment], path: &str) -> Result<()> {
    let mut value = Some(root);
    for segment in segments {
        let Some(current) = value else {
            return Ok(());
        };
        value = match (segment, current) {
            (UiPathSegment::Key(k), Value::Object(o)) => {
                if o.len() >= MAX_DATA_ITEMS && !o.contains_key(k) {
                    return Err(path_error(path, "object has too many keys"));
                }
                o.get(k)
            }
            (UiPathSegment::Index(i), Value::Array(a)) => {
                if *i > a.len() || *i >= MAX_DATA_ITEMS {
                    return Err(path_error(path, "array index beyond the next free slot"));
                }
                a.get(*i)
            }
            (_, Value::Null) => None,
            _ => return Err(path_error(path, "crosses a value of the wrong type")),
        };
    }
    Ok(())
}

fn set_at(slot: &mut Value, segments: &[UiPathSegment], new: Value) {
    let Some((first, rest)) = segments.split_first() else {
        *slot = new;
        return;
    };
    match first {
        UiPathSegment::Key(k) => {
            if slot.is_null() {
                *slot = Value::Object(Map::new());
            }
            if let Value::Object(o) = slot {
                set_at(o.entry(k.clone()).or_insert(Value::Null), rest, new);
            }
        }
        UiPathSegment::Index(i) => {
            if slot.is_null() {
                *slot = Value::Array(vec![]);
            }
            if let Value::Array(a) = slot {
                if *i == a.len() {
                    a.push(Value::Null);
                }
                set_at(&mut a[*i], rest, new);
            }
        }
    }
}
