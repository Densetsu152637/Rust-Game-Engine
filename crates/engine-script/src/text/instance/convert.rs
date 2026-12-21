//! Conversions between script values, JSON and Rhai `Dynamic`, with the bridge's
//! size and depth limits.
use crate::{Trap, Value, ValueType, codes, validate_value};
use rhai::{Array, Dynamic, ImmutableString, Map};

fn argument(message: impl Into<String>) -> Trap {
    Trap::host(codes::HOST_ARGUMENT, message)
}

pub(super) fn dynamic_to_value(ty: ValueType, value: &Dynamic) -> Result<Value, Trap> {
    if value.is_shared() {
        return Err(Trap::Memory);
    }
    let found = match ty {
        ValueType::Bool => value.clone().try_cast::<bool>().map(Value::Bool),
        ValueType::Int => value.clone().try_cast::<i64>().map(Value::Int),
        ValueType::Float => value.clone().try_cast::<f64>().map(Value::Float),
        ValueType::Str => value
            .clone()
            .try_cast::<ImmutableString>()
            .map(|v| Value::str(v.as_str())),
        // `()` is the null entity handle (no target), for example an `engine::emit`
        // broadcast. A script cannot build any other handle.
        ValueType::Entity if value.is_unit() => Some(Value::Entity(crate::EntityRef(0))),
        ValueType::Entity => value
            .clone()
            .try_cast::<crate::EntityRef>()
            .map(Value::Entity),
        ValueType::Vec3 => value.read_lock::<Array>().and_then(|items| {
            if items.len() != 3 {
                return None;
            }
            let mut out = [0.0f32; 3];
            for (slot, item) in out.iter_mut().zip(items.iter()) {
                *slot = item.clone().try_cast::<f64>()? as f32;
            }
            Some(Value::Vec3(out))
        }),
        ValueType::Json => Some(Value::json(dynamic_to_json(value, 0, &mut 0)?)),
    }
    .ok_or_else(|| argument(format!("expected {}", ty.name())))?;
    validate_value(ty, &found).map_err(argument)?;
    Ok(found)
}

pub(super) fn value_to_dynamic(value: &Value) -> Result<Dynamic, Trap> {
    match value {
        Value::Unit => Ok(Dynamic::UNIT),
        Value::Bool(v) => Ok(Dynamic::from(*v)),
        Value::Int(v) => Ok(Dynamic::from(*v)),
        Value::Float(v) if v.is_finite() => Ok(Dynamic::from(*v)),
        Value::Float(_) => Err(Trap::NonFinite),
        Value::Str(v) => Ok(Dynamic::from(v.to_string())),
        Value::Vec3(v) if v.iter().all(|n| n.is_finite()) => Ok(Dynamic::from_array(
            v.iter().map(|n| Dynamic::from(f64::from(*n))).collect(),
        )),
        Value::Vec3(_) => Err(Trap::NonFinite),
        Value::Entity(v) => Ok(Dynamic::from(*v)),
        Value::Json(v) => json_to_dynamic(v, 0, &mut 0),
    }
}

pub(super) fn json_to_dynamic(
    value: &serde_json::Value,
    depth: usize,
    nodes: &mut usize,
) -> Result<Dynamic, Trap> {
    *nodes = nodes.saturating_add(1);
    if depth > 8 || *nodes > 512 {
        return Err(Trap::Memory);
    }
    match value {
        serde_json::Value::Null => Ok(Dynamic::UNIT),
        serde_json::Value::Bool(v) => Ok(Dynamic::from(*v)),
        serde_json::Value::Number(v) => v
            .as_i64()
            .map(Dynamic::from)
            .or_else(|| v.as_f64().filter(|n| n.is_finite()).map(Dynamic::from))
            .ok_or(Trap::NonFinite),
        serde_json::Value::String(v) if v.len() <= crate::MAX_STRING_BYTES => {
            Ok(Dynamic::from(v.clone()))
        }
        serde_json::Value::String(_) => Err(Trap::Memory),
        serde_json::Value::Array(v) if v.len() <= 512 => Ok(Dynamic::from_array(
            v.iter()
                .map(|item| json_to_dynamic(item, depth + 1, nodes))
                .collect::<Result<Array, _>>()?,
        )),
        serde_json::Value::Array(_) => Err(Trap::Memory),
        serde_json::Value::Object(v) if v.len() <= 512 => {
            let mut map = Map::new();
            for (name, item) in v {
                map.insert(
                    name.clone().into(),
                    json_to_dynamic(item, depth + 1, nodes)?,
                );
            }
            Ok(Dynamic::from_map(map))
        }
        serde_json::Value::Object(_) => Err(Trap::Memory),
    }
}

pub(super) fn dynamic_to_json(
    value: &Dynamic,
    depth: usize,
    nodes: &mut usize,
) -> Result<serde_json::Value, Trap> {
    *nodes = nodes.saturating_add(1);
    if depth > 8 || *nodes > 512 {
        return Err(Trap::Memory);
    }
    if value.is_shared() {
        return Err(Trap::Memory);
    }
    if value.is_unit() {
        return Ok(serde_json::Value::Null);
    }
    if let Some(v) = value.clone().try_cast::<bool>() {
        return Ok(v.into());
    }
    if let Some(v) = value.clone().try_cast::<i64>() {
        return Ok(v.into());
    }
    if let Some(v) = value.clone().try_cast::<f64>() {
        return serde_json::Number::from_f64(v)
            .map(serde_json::Value::Number)
            .ok_or(Trap::NonFinite);
    }
    if let Some(v) = value.clone().try_cast::<ImmutableString>() {
        if v.len() > crate::MAX_STRING_BYTES {
            return Err(Trap::Memory);
        }
        return Ok(v.to_string().into());
    }
    if let Some(v) = value.read_lock::<Array>() {
        if v.len() > 512 {
            return Err(Trap::Memory);
        }
        return Ok(serde_json::Value::Array(
            v.iter()
                .map(|item| dynamic_to_json(item, depth + 1, nodes))
                .collect::<Result<Vec<_>, _>>()?,
        ));
    }
    if let Some(v) = value.read_lock::<Map>() {
        if v.len() > 512 {
            return Err(Trap::Memory);
        }
        let mut map = serde_json::Map::new();
        for (key, item) in v.iter() {
            map.insert(key.to_string(), dynamic_to_json(item, depth + 1, nodes)?);
        }
        return Ok(serde_json::Value::Object(map));
    }
    Err(argument("unsupported JSON value"))
}

pub(super) fn dynamic_size(
    value: &Dynamic,
    depth: usize,
    nodes: &mut usize,
) -> Result<usize, Trap> {
    *nodes = nodes.saturating_add(1);
    if depth > 8 || *nodes > 512 || value.is_shared() {
        return Err(Trap::Memory);
    }
    if let Some(v) = value.read_lock::<ImmutableString>() {
        return Ok(16 + v.len());
    }
    if let Some(v) = value.read_lock::<Array>() {
        return v.iter().try_fold(16usize, |size, item| {
            size.checked_add(dynamic_size(item, depth + 1, nodes)?)
                .ok_or(Trap::Memory)
        });
    }
    if let Some(v) = value.read_lock::<Map>() {
        return v.iter().try_fold(16usize, |size, (key, item)| {
            let item_size = dynamic_size(item, depth + 1, nodes)?;
            size.checked_add(key.len())
                .and_then(|size| size.checked_add(item_size))
                .ok_or(Trap::Memory)
        });
    }
    if value.is_unit()
        || value.read_lock::<bool>().is_some()
        || value.read_lock::<i64>().is_some()
        || value.read_lock::<f64>().is_some()
        || value.read_lock::<crate::EntityRef>().is_some()
    {
        Ok(16)
    } else {
        Err(Trap::Memory)
    }
}
