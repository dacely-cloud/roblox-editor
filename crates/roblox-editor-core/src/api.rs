//! Roblox's API dump (app/api-dump.json: the Roblox Client Tracker's
//! API-Dump.json for 0.751.0.7511598, MaximumADHD/Roblox-Client-Tracker
//! commit b044d34a6e6a: 978 classes, 3947 properties, 3646 functions, 877
//! events, 682 enums), indexed for the gap telemetry and the coverage table:
//! which members exist, where they are declared, and what a game script may
//! touch (Security None).

use std::sync::LazyLock;

mod dump;
pub use dump::{AccessClass, AccessMember, Api, Class, Kind, Member, Param, ThreadSafety, parse};

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Property => "property",
            Kind::Function => "function",
            Kind::Event => "event",
            Kind::Callback => "callback",
        }
    }
}

impl Api {
    /// Expected class for a Class-typed (`Variant::Ref`) property on `class`
    /// (walking its superclass chain).
    pub fn prop_value_class(&self, class: &str, prop: &str) -> Option<&str> {
        let mut cur = Some(class);
        while let Some(name) = cur {
            let c = self.classes.get(name)?;
            if let Some(m) = c.members.get(prop) {
                if m.kind == Kind::Property {
                    return m.value_class.as_deref();
                }
            }
            cur = c.superclass.as_deref();
        }
        None
    }
}

fn dump_path() -> std::path::PathBuf {
    std::env::var_os("ROBLOX_EDITOR_API_DUMP")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::resource("api-dump.json"))
}

/// The workspace's api-dump.json as it was at build time (build.rs).
const BUILT_IN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/api-dump.json.gz"));

fn built_in() -> Option<String> {
    use std::io::Read as _;
    let mut out = String::new();
    flate2::read::GzDecoder::new(BUILT_IN).read_to_string(&mut out).ok()?;
    Some(out)
}

/// The dump at `path`, else the built-in copy. A binary whose source tree
/// is not on the machine it runs on (built on a build host or from a git
/// dependency, as roblox-editor-client is) had no dump before the built-in copy:
/// scripts then lost the dump's LegacyNames (`Enum.Font.GothamSemibold` is
/// GothamMedium) and the member check that makes `module.source` a child
/// named "source" rather than the Source property.
fn read_dump(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path).ok().or_else(built_in)
}

/// The dump's JSON text: `ROBLOX_EDITOR_API_DUMP`, else api-dump.json beside the
/// executable or in the source tree, else the copy built in.
pub fn dump_text() -> Option<String> {
    read_dump(&dump_path())
}

// A VM normally has only the built-in dump. A local or explicit dump
// always takes precedence if its contents differ, even at the same path.
// Keep lookup independent for each index, as with the original lazy loads.
fn load_index<T: serde::de::DeserializeOwned>(
    text: Option<String>,
    packed: &[u8],
    parse_text: fn(&str) -> Option<T>,
) -> Option<T> {
    if let Some(text) = text {
        if blake3::hash(text.as_bytes()).as_bytes() != include_bytes!(concat!(env!("OUT_DIR"), "/api-dump.hash")) {
            return parse_text(&text);
        }
    }
    // Only decode trusted, compile-time data. Fall back to the full dump
    // on a codec error so the rules can never silently disappear.
    lz4_flex::block::decompress_size_prepended(packed).ok()
        .and_then(|bytes| rmp_serde::from_slice(&bytes).ok())
        .or_else(|| parse_text(&built_in()?))
}

const API_INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/api.index"));
const ACCESS_INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/access.index"));

/// The dump, parsed once.
pub fn get() -> Option<&'static Api> {
    static API: LazyLock<Option<Api>> = LazyLock::new(|| {
        load_index(std::fs::read_to_string(dump_path()).ok(), API_INDEX, parse)
    });
    API.as_ref()
}

/// Raw access declarations. The engine owns the resulting policy cache.
pub fn access_classes() -> Option<Vec<AccessClass>> {
    load_index(std::fs::read_to_string(dump_path()).ok(), ACCESS_INDEX, dump::access)
}

impl Api {
    /// The member `name` of `class` or a superclass: (declaring class, member).
    pub fn lookup<'a>(&'a self, class: &str, name: &str) -> Option<(&'a str, &'a Member)> {
        let mut cur = Some(class);
        let mut guard = 0;
        while let Some(c) = cur {
            let (k, info) = self.classes.get_key_value(c)?;
            if let Some(m) = info.members.get(name) {
                return Some((k.as_str(), m));
            }
            cur = info.superclass.as_deref();
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        None
    }

    /// `lookup` with the member's name as the dump spells it: (declaring
    /// class, member name, member), all borrowed from the parsed dump.
    pub fn lookup_entry<'a>(&'a self, class: &str, name: &str) -> Option<(&'a str, &'a str, &'a Member)> {
        let mut cur = Some(class);
        let mut guard = 0;
        while let Some(c) = cur {
            let (k, info) = self.classes.get_key_value(c)?;
            if let Some((n, m)) = info.members.get_key_value(name) {
                return Some((k.as_str(), n.as_str(), m));
            }
            cur = info.superclass.as_deref();
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        None
    }

    /// Like `lookup`, with the dump's own strings: (declaring class, member
    /// name), borrowed from the parsed dump (no allocation on hot paths).
    pub fn lookup_names<'a>(&'a self, class: &str, name: &str) -> Option<(&'a str, &'a str)> {
        let mut cur = Some(class);
        let mut guard = 0;
        while let Some(c) = cur {
            let (k, info) = self.classes.get_key_value(c)?;
            if let Some((m, _)) = info.members.get_key_value(name) {
                return Some((k.as_str(), m.as_str()));
            }
            cur = info.superclass.as_deref();
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        None
    }

    /// Whether `class` is `base` or derives from it.
    pub fn is_a(&self, class: &str, base: &str) -> bool {
        let mut cur = Some(class);
        let mut guard = 0;
        while let Some(c) = cur {
            if c == base {
                return true;
            }
            cur = self.classes.get(c).and_then(|i| i.superclass.as_deref());
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        false
    }

    pub fn count(&self, kind: Kind, game_only: bool) -> usize {
        self.classes
            .values()
            .flat_map(|c| c.members.values())
            .filter(|m| m.kind == kind && (!game_only || m.security == "None"))
            .count()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_indexes_match_the_complete_dump() {
        use super::*;
        let text = built_in().unwrap();
        // Decode directly so a broken index cannot pass via the JSON fallback.
        let api: Api = rmp_serde::from_slice(&lz4_flex::block::decompress_size_prepended(API_INDEX).unwrap()).unwrap();
        let access: Vec<AccessClass> =
            rmp_serde::from_slice(&lz4_flex::block::decompress_size_prepended(ACCESS_INDEX).unwrap()).unwrap();
        assert_eq!(api, parse(&text).unwrap());
        assert_eq!(access, dump::access(&text).unwrap());
    }

    #[test]
    fn a_custom_dump_replaces_both_indexes() {
        use super::*;
        let text = r#"{"Classes":[{"Name":"Thing","Superclass":"Object","Members":[
            {"Name":"Test","MemberType":"Property","Tags":["NotScriptable"],
             "Security":{"Read":"PluginSecurity","Write":"RobloxSecurity"},
             "Capabilities":{"Read":["PluginOrOpenCloud"],"Write":["WritePlayer"]}},
            {"Name":"Test","MemberType":"Function","Security":"LocalUserSecurity","Capabilities":["Plugin"]}
        ]}]}"#;
        let api = load_index(Some(text.into()), API_INDEX, parse).unwrap();
        assert_eq!(api.class_order, ["Thing"]);
        assert_eq!(api.lookup("Thing", "Test").unwrap().1.kind, Kind::Function);
        let access = load_index(Some(text.into()), ACCESS_INDEX, dump::access).unwrap();
        assert_eq!(access.len(), 1);
        assert_eq!(access[0].superclass.as_deref(), Some("Object"));
        let members = &access[0].members;
        assert_eq!(members.len(), 2);
        assert!(members[0].not_scriptable);
        assert_eq!(members[0].read, "PluginSecurity");
        assert_eq!(members[0].write, "RobloxSecurity");
        assert_eq!(members[0].read_caps, ["PluginOrOpenCloud"]);
        assert_eq!(members[0].write_caps, ["WritePlayer"]);
        assert_eq!(members[1].read, "LocalUserSecurity");
        assert_eq!(members[1].write, members[1].read);
        assert_eq!(members[1].read_caps, ["Plugin"]);
        assert_eq!(members[1].write_caps, members[1].read_caps);
        assert!(load_index(Some("{}".into()), ACCESS_INDEX, dump::access).is_none());
    }

    #[test]
    fn dump_counts_match_studio() {
        let Some(api) = super::get() else { return };
        use super::Kind::*;
        // The Client Tracker's API-Dump.json for 0.751.0.7511598 (commit b044d34a6e6a).
        assert_eq!(api.classes.len(), 978);
        assert_eq!(api.count(Property, false), 3947);
        assert_eq!(api.count(Function, false), 3646);
        assert_eq!(api.count(Event, false), 877);
        let (decl, m) = api.lookup("Part", "Anchored").unwrap();
        assert_eq!(decl, "BasePart");
        assert_eq!(m.kind, Property);
        assert!(api.lookup("Part", "Destroy").is_some());
        assert_eq!(api.enums.len(), 682);
        assert!(api.lookup("UserInputService", "IsWindowFocused").is_none());
    }

    /// The flags the simulation-access rule reads (sim_access.rs in the
    /// engine), against this repo's dump.
    #[test]
    fn simulation_access_and_thread_safety() {
        let Some(api) = super::get() else { return };
        use super::ThreadSafety::*;
        let sa = |c: &str, m: &str| api.lookup(c, m).unwrap_or_else(|| panic!("{c}.{m}")).1.simulation_access;
        let ts = |c: &str, m: &str| api.lookup(c, m).unwrap_or_else(|| panic!("{c}.{m}")).1.thread_safety;
        for (c, m) in [
            ("Part", "CFrame"),
            ("Part", "FindFirstChild"),
            ("HingeConstraint", "AngularVelocity"),
            ("VehicleSeat", "ThrottleFloat"),
            ("PrismaticConstraint", "Velocity"),
            ("Player", "GetCameraState"),
        ] {
            assert!(sa(c, m), "{c}.{m}");
        }
        for (c, m) in [("Part", "Color"), ("Part", "Destroy"), ("Player", "Character"), ("Part", "FindFirstChildOfClass")] {
            assert!(!sa(c, m), "{c}.{m}");
        }
        for (c, m) in [
            ("Players", "GetPlayers"),
            ("Part", "IsA"),
            ("Part", "FindFirstChildOfClass"),
            ("CollectionService", "GetTagged"),
            ("RunService", "IsServer"),
        ] {
            assert_eq!(ts(c, m), Safe, "{c}.{m}");
        }
        for (c, m) in [
            ("DataModel", "GetService"),
            ("Part", "WaitForChild"),
            ("Part", "AddTag"),
            ("RunService", "SetPredictionMode"),
            ("Part", "Destroy"),
            ("Part", "ClearAllChildren"),
        ] {
            assert_eq!(ts(c, m), Unsafe, "{c}.{m}");
        }
        assert_eq!(api.lookup("Part", "Color").unwrap().0, "BasePart");
        assert_eq!(api.lookup("Part", "Name").unwrap().0, "Instance");
        assert_eq!(api.lookup("PrismaticConstraint", "Velocity").unwrap().0, "SlidingBallConstraint");
        assert_eq!(api.lookup("Part", "IsA").unwrap().0, "Object");
        // 450 members of the API dump carry SimulationAccess.
        let n: usize = api.classes.values().flat_map(|c| c.members.values()).filter(|m| m.simulation_access).count();
        assert_eq!(n, 450);
    }

    #[test]
    fn missing_dump_file_reads_the_built_in_copy() {
        let text = super::read_dump(std::path::Path::new("/nonexistent/api-dump.json")).unwrap();
        let api = super::parse(&text).unwrap();
        // [verified: version-7f4fdf0456f844a4-API-Dump.json and Studio
        // 0.744's: Font.GothamMedium = 18, LegacyNames GothamSemibold,
        // MontserratMedium]
        let key = ("Font".to_string(), "GothamSemibold".to_string());
        assert_eq!(api.legacy_enum_items.get(&key).map(String::as_str), Some("GothamMedium"));
        assert!(api.lookup("ModuleScript", "Source").is_some());
        assert!(api.lookup("ModuleScript", "source").is_none());
    }
}
