//! Shared by the build script and the runtime override path. The embedded
//! indexes use exactly the same extraction rules as a custom API dump.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// Keep the embedded bytes deterministic without changing hash lookup at runtime.
fn ordered<K: Ord + Serialize, V: Serialize, S: serde::Serializer>(
    map: &HashMap<K, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    map.iter().collect::<std::collections::BTreeMap<_, _>>().serialize(serializer)
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Property,
    Function,
    Event,
    Callback,
}

/// A member's api-dump `ThreadSafety` (missing: Unsafe).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThreadSafety {
    #[default]
    Unsafe,
    ReadSafe,
    Safe,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub category: String,
    pub type_name: String,
    pub optional: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub kind: Kind,
    pub security: String,
    /// Saved in place files (Serialization.CanLoad): the value a script reads
    /// is the stored one. Not saved = the engine works it out at run time.
    pub can_load: bool,
    pub can_save: bool,
    pub read_only: bool,
    pub not_replicated: bool,
    pub deprecated: bool,
    /// The Properties panel's category ("Appearance", "Data"...).
    pub category: String,
    /// Tagged Hidden or NotBrowsable: never listed in Properties.
    pub hidden: bool,
    /// For Class-typed (`Variant::Ref`) properties, the expected Roblox class
    /// (e.g. "Attachment", "BasePart", "Instance").
    pub value_class: Option<String>,
    /// Raw `(Category, Name)` from `ValueType` in the API dump
    /// (e.g. `("DataType", "Color3")`, `("Primitive", "bool")`, `("Enum", "Material")`).
    pub value_type: Option<(String, String)>,
    /// For Function / Event / Callback members: `(param_name, type_name)` from `Parameters`.
    pub parameters: Vec<(String, String)>,
    /// For Function / Callback members: `(Category, Name)` from `ReturnType`.
    pub return_type: Option<(String, String)>,
    /// `"SimulationAccess": true`: usable inside BindToSimulation /
    /// BindToAnimation callbacks under Server Authority.
    pub simulation_access: bool,
    pub thread_safety: ThreadSafety,
    pub params: Vec<Param>,
}

#[derive(Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
pub struct Class {
    pub superclass: Option<String>,
    #[serde(serialize_with = "ordered")]
    pub members: HashMap<String, Member>,
    /// Declaration order, for stable listings.
    pub order: Vec<String>,
    pub creatable: bool,
    pub service: bool,
}

#[derive(Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
pub struct Api {
    #[serde(serialize_with = "ordered")]
    pub classes: HashMap<String, Class>,
    pub class_order: Vec<String>,
    /// (enum, legacy item name) → the item's name now: the dump's
    /// LegacyNames (Enum.ContextActionPriority.Default is Medium).
    #[serde(serialize_with = "ordered")]
    pub legacy_enum_items: HashMap<(String, String), String>,
    /// Every enum of the dump: name → (item, value). Enums Studio has that
    /// the reflection database lacks (ProjectionType, OrthographicMode…)
    /// come from here (ltypes::LEnumItem).
    #[serde(serialize_with = "ordered")]
    pub enums: HashMap<String, Vec<(String, u32)>>,
}

fn member_kind(member: &serde_json::Value) -> Option<Kind> {
    match member.get("MemberType")?.as_str()? {
        "Property" => Some(Kind::Property),
        "Function" => Some(Kind::Function),
        "Event" => Some(Kind::Event),
        "Callback" => Some(Kind::Callback),
        _ => None,
    }
}

pub fn parse(text: &str) -> Option<Api> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut api = Api::default();
    for c in v.get("Classes")?.as_array()? {
        let name = c.get("Name")?.as_str()?.to_string();
        let tags: Vec<&str> = c
            .get("Tags")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        let mut class = Class {
            superclass: c
                .get("Superclass")
                .and_then(|s| s.as_str())
                .filter(|s| *s != "<<<ROOT>>>")
                .map(str::to_string),
            creatable: !tags.contains(&"NotCreatable") && !tags.contains(&"Service"),
            service: tags.contains(&"Service"),
            ..Default::default()
        };
        for m in c.get("Members").and_then(|m| m.as_array()).into_iter().flatten() {
            let Some(mname) = m.get("Name").and_then(|n| n.as_str()) else {
                continue;
            };
            let Some(kind) = member_kind(m) else { continue };
            let security = match m.get("Security") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(o) => o
                    .get("Read")
                    .and_then(|r| r.as_str())
                    .unwrap_or("None")
                    .to_string(),
                None => "None".into(),
            };
            let mtags: Vec<&str> = m
                .get("Tags")
                .and_then(|t| t.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default();
            let can_load = m
                .get("Serialization")
                .and_then(|s| s.get("CanLoad"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            let can_save = m
                .get("Serialization")
                .and_then(|s| s.get("CanSave"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            class.order.push(mname.to_string());
            class.members.insert(
                mname.to_string(),
                Member {
                    kind,
                    security,
                    can_load,
                    can_save,
                    read_only: mtags.contains(&"ReadOnly"),
                    not_replicated: mtags.contains(&"NotReplicated"),
                    deprecated: mtags.contains(&"Deprecated"),
                    category: m
                        .get("Category")
                        .and_then(|c| c.as_str())
                        .unwrap_or("")
                        .to_string(),
                    hidden: mtags.contains(&"Hidden") || mtags.contains(&"NotBrowsable"),
                    value_class: m
                        .get("ValueType")
                        .filter(|vt| vt.get("Category").and_then(|c| c.as_str()) == Some("Class"))
                        .and_then(|vt| vt.get("Name"))
                        .and_then(|n| n.as_str())
                        .map(str::to_string),
                    value_type: m.get("ValueType").and_then(|vt| {
                        let cat = vt.get("Category").and_then(|c| c.as_str())?;
                        let name = vt.get("Name").and_then(|n| n.as_str())?;
                        Some((cat.to_string(), name.to_string()))
                    }),
                    parameters: m
                        .get("Parameters")
                        .and_then(|p| p.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|param| {
                                    let pname = param.get("Name")?.as_str()?.to_string();
                                    let ptype = param
                                        .get("Type")
                                        .and_then(|t| t.get("Name"))
                                        .and_then(|n| n.as_str())
                                        .unwrap_or("any")
                                        .to_string();
                                    Some((pname, ptype))
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    return_type: m.get("ReturnType").and_then(|rt| {
                        let obj = if rt.is_array() { rt.as_array()?.first()? } else { rt };
                        let cat = obj.get("Category").and_then(|c| c.as_str())?;
                        let name = obj.get("Name").and_then(|n| n.as_str())?;
                        Some((cat.to_string(), name.to_string()))
                    }),
                    simulation_access: m.get("SimulationAccess").and_then(|b| b.as_bool()).unwrap_or(false),
                    thread_safety: match m.get("ThreadSafety").and_then(|t| t.as_str()) {
                        Some("Safe") => ThreadSafety::Safe,
                        Some("ReadSafe") => ThreadSafety::ReadSafe,
                        _ => ThreadSafety::Unsafe,
                    },
                    params: m
                        .get("Parameters")
                        .and_then(|p| p.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|p| {
                                    let name = p.get("Name")?.as_str()?.to_string();
                                    let vt = p.get("Type")?;
                                    let category = vt.get("Category")?.as_str()?.to_string();
                                    let type_name = vt.get("Name")?.as_str()?.to_string();
                                    let optional = p.get("Default").is_some();
                                    Some(Param { name, category, type_name, optional })
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                },
            );
        }
        api.class_order.push(name.clone());
        api.classes.insert(name, class);
    }
    for e in v.get("Enums").and_then(|e| e.as_array()).into_iter().flatten() {
        let Some(en) = e.get("Name").and_then(|n| n.as_str()) else {
            continue;
        };
        // An enum with no items still exists (AudioCaptureMode in 0.744).
        api.enums.entry(en.to_string()).or_default();
        for it in e.get("Items").and_then(|i| i.as_array()).into_iter().flatten() {
            let Some(name) = it.get("Name").and_then(|n| n.as_str()) else {
                continue;
            };
            if let Some(v) = it.get("Value").and_then(|v| v.as_u64()) {
                api.enums.entry(en.to_string()).or_default().push((name.to_string(), v as u32));
            }
            for old in it.get("LegacyNames").and_then(|l| l.as_array()).into_iter().flatten() {
                if let Some(old) = old.as_str() {
                    api.legacy_enum_items
                        .insert((en.to_string(), old.to_string()), name.to_string());
                }
            }
        }
    }
    Some(api)
}


/// Keep declaration order and duplicate member names. The engine applies
/// its identity-specific policy and Studio overrides after loading these.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct AccessClass {
    pub name: String,
    pub superclass: Option<String>,
    pub members: Vec<AccessMember>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct AccessMember {
    pub name: String,
    pub kind: Kind,
    pub not_scriptable: bool,
    pub read: String,
    pub write: String,
    pub read_caps: Vec<String>,
    pub write_caps: Vec<String>,
}

pub fn access(text: &str) -> Option<Vec<AccessClass>> {
    use serde_json::Value;
    let root: Value = serde_json::from_str(text).ok()?;
    let mut classes = Vec::new();
    for c in root.get("Classes")?.as_array()? {
        let mut class = AccessClass {
            name: c.get("Name")?.as_str()?.to_owned(),
            superclass: c.get("Superclass").and_then(Value::as_str).filter(|s| *s != "<<<ROOT>>>").map(str::to_owned),
            members: Vec::new(),
        };
        for m in c.get("Members").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = m.get("Name").and_then(Value::as_str) else { continue };
            let Some(kind) = member_kind(m) else { continue };
            let security = |side: &str| match m.get("Security") {
                Some(Value::String(s)) => s.clone(),
                Some(o) => o.get(side).and_then(Value::as_str).unwrap_or("None").to_owned(),
                None => "None".to_owned(),
            };
            let capabilities = |side: &str| {
                let list = match m.get("Capabilities") {
                    Some(Value::Object(o)) => o.get(side),
                    other => other,
                };
                list.and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            };
            class.members.push(AccessMember {
                name: name.to_owned(),
                kind,
                not_scriptable: m.get("Tags").and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("NotScriptable"))),
                read: security("Read"),
                write: security("Write"),
                read_caps: capabilities("Read"),
                write_caps: capabilities("Write"),
            });
        }
        classes.push(class);
    }
    Some(classes)
}
