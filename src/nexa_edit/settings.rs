//! Typed edits use the same project reflection and document batch as MCP set_properties.
//! Never turn a JSON key or value into Luau.
use rbx_dom_weak::{
    types::{Enum, Ref, Variant, VariantType},
    ustr,
};
use rbx_reflection::{DataType, PropertyKind, PropertySerialization, PropertyTag};
use rustudio_core::{
    doc::{db, Document},
    mech, project_values,
};
use serde_json::{Map, Value};
use std::collections::HashSet;

fn serializable(class: &str, name: &str) -> bool {
    let mut current = db().classes.get(class);
    while let Some(desc) = current {
        if let Some(p) = desc.properties.get(name) {
            return !p.tags.contains(&PropertyTag::ReadOnly)
                && !matches!(
                    p.kind,
                    PropertyKind::Canonical {
                        serialization: PropertySerialization::DoesNotSerialize
                    }
                );
        }
        current = desc.superclass.and_then(|parent| db().classes.get(parent));
    }
    false
}

fn bounded(value: &Value, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    match value {
        Value::Number(n) => n
            .as_f64()
            .is_some_and(|x| x.is_finite() && x.abs() <= 9_007_199_254_740_991.0),
        Value::Array(a) => a.len() <= 256 && a.iter().all(|item| bounded(item, depth + 1)),
        Value::Object(o) => o.len() <= 64 && o.values().all(|item| bounded(item, depth + 1)),
        Value::String(s) => s.len() <= 16384 && !s.contains('\0'),
        Value::Bool(_) => true,
        Value::Null => false,
    }
}

/// Accept named components only for the reflected type. Keep the existing
/// bounds, byte normalization and conversion shared with array inputs.
fn named_components(kind: &DataType, value: &Value) -> Result<Option<Value>, String> {
    let Some(map) = value.as_object() else {
        return Ok(None);
    };
    let (tag, keys, example): (&str, &[&str], &str) = match kind {
        DataType::Value(VariantType::Color3 | VariantType::Color3uint8) => (
            "Color3",
            &["R", "G", "B"],
            "use [r,g,b] or {r,g,b} with normalized components or integer RGB bytes",
        ),
        DataType::Value(VariantType::Vector3) => (
            "Vector3",
            &["X", "Y", "Z"],
            "use [x,y,z] or {x,y,z} for Vector3",
        ),
        DataType::Value(VariantType::Vector2) => {
            ("Vector2", &["X", "Y"], "use [x,y] or {x,y} for Vector2")
        }
        _ => return Ok(None),
    };
    if map.len() == 1 {
        if let Some(array) = map.get(tag).and_then(Value::as_array) {
            if array.len() == keys.len() && array.iter().all(Value::is_number) {
                return Ok(Some(Value::Array(array.clone())));
            }
        }
    }
    if map.len() != keys.len() {
        return Err(example.into());
    }
    let mut components = Vec::with_capacity(keys.len());
    for key in keys {
        let number = map
            .get(*key)
            .or_else(|| map.get(&key.to_ascii_lowercase()))
            .filter(|n| n.is_number())
            .ok_or(example)?;
        components.push(number.clone());
    }
    Ok(Some(Value::Array(components)))
}

fn property(class: &str, key: &str, value: &Value) -> Result<(String, Variant), String> {
    let (canonical, kind) = project_values::descriptor(class, key).ok_or("unknown property")?;
    if matches!(
        canonical.as_str(),
        "Source"
            | "Parent"
            | "ClassName"
            | "Name"
            | "UniqueId"
            | "HistoryId"
            | "ScriptGuid"
            | "Capabilities"
            | "Sandboxed"
            | "RobloxLocked"
    ) || !serializable(class, &canonical)
    {
        return Err("expected a saved property, use dedicated script or hierarchy operations for structural edits".into());
    }
    if !bounded(value, 0) {
        return Err("invalid or oversized property value".into());
    }
    let components = named_components(&kind, value)?;
    let value = components.as_ref().unwrap_or(value);
    // MCP project values can carry explicit types for otherwise unknown fields.
    // Place edits must instead match the actual property's declared type.
    if value.is_object()
        && !matches!(
            kind,
            DataType::Value(VariantType::CFrame | VariantType::OptionalCFrame)
        )
    {
        return Err("use the property's native JSON value".into());
    }
    match &kind {
        DataType::Enum(_) if !value.is_string() => return Err("use an enum item name".into()),
        DataType::Value(VariantType::Int32)
            if value.as_i64().and_then(|i| i32::try_from(i).ok()).is_none() =>
        {
            return Err("expected a 32-bit integer".into())
        }
        DataType::Value(VariantType::Int64) if value.as_i64().is_none() => {
            return Err("expected a safe integer".into())
        }
        DataType::Value(VariantType::Color3 | VariantType::Color3uint8) => {
            let rgb = value.as_array().ok_or("expected an RGB array")?;
            if rgb.len() != 3
                || !rgb
                    .iter()
                    .all(|x| x.as_f64().is_some_and(|n| (0.0..=255.0).contains(&n)))
            {
                return Err("expected three RGB components within 0..255".into());
            }
            if rgb.iter().any(|x| x.as_f64().is_some_and(|n| n > 1.0)) {
                if !rgb.iter().all(|x| x.as_u64().is_some()) {
                    return Err("use integer RGB bytes or normalized RGB".into());
                }
                let normalized = Value::Array(
                    rgb.iter()
                        .map(|x| Value::from(x.as_f64().unwrap_or_default() / 255.0))
                        .collect(),
                );
                return project_values::resolve(class, key, &normalized);
            }
        }
        _ => {}
    }
    if value.is_object()
        && (!value.get("position").is_some_and(Value::is_array)
            || !value.get("orientation").is_some_and(Value::is_array))
    {
        return Err("expected position and orientation for CFrame".into());
    }
    project_values::resolve(class, key, value)
}

pub(super) fn technology(doc: &Document) -> Option<(Ref, u32)> {
    let r = doc.find_child(doc.dom.root_ref(), "Lighting")?;
    let Variant::Enum(tech) = doc.prop(r, "Technology")? else {
        return None;
    };
    Some((r, tech.to_u32()))
}

/// Modern Studio consumes the two unified lighting fields. Explicit JSON takes priority.
pub(super) fn apply(
    doc: &mut Document,
    settings: Option<Map<String, Value>>,
    old: Option<(Ref, u32)>,
) -> Result<usize, String> {
    let mut touched = HashSet::new();
    let mut edits = Vec::new();
    if let Some(paths) = settings {
        if paths.is_empty() || paths.len() > 64 {
            return Err("Use 1–64 settings paths".into());
        }
        for (path, props) in paths {
            if path.is_empty() || path.len() > 1024 {
                return Err("Invalid settings path".into());
            }
            let target = super::unique_path(doc, &path)?;
            if target == doc.dom.root_ref() {
                return Err("Choose a service or instance".into());
            }
            let class = doc.class_of(target).ok_or("Missing settings target")?;
            let values = props
                .as_object()
                .filter(|p| !p.is_empty())
                .ok_or("Expected a nonempty property map")?;
            if edits.len() + values.len() > 256 {
                return Err("Use at most 256 property values".into());
            }
            for (key, value) in values {
                let (name, v) = property(class.as_str(), key, value)
                    .map_err(|e| format!("{path}.{key}: {e}"))?;
                if !touched.insert((target, ustr(&name))) {
                    return Err(format!("Duplicate setting {path}.{key}"));
                }
                edits.push((target, ustr(&name), v));
            }
        }
    }
    let count = edits.len();
    if count > 0 {
        doc.set_props("Nexa place settings", edits, None);
    }
    if let Some((r, tech)) = technology(doc) {
        if Some((r, tech)) != old || touched.contains(&(r, ustr("Technology"))) {
            let style = u32::from(mech::TECHNOLOGY_SOFT.contains(&tech));
            let quality = mech::TECHNOLOGY_QUALITY.contains(&tech);
            let updates = [
                ("LightingStyle", Variant::Enum(Enum::from_u32(style))),
                ("PrioritizeLightingQuality", Variant::Bool(quality)),
            ];
            for (key, value) in updates {
                if !touched.contains(&(r, ustr(key))) {
                    doc.set_prop_live(r, ustr(key), value);
                }
            }
        }
    }
    Ok(count)
}
