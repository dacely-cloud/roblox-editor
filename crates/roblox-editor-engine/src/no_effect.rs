//! Members that scripts may set or connect and that nothing here acts on.
//! A game leaning on one would fail without a word, so its first use in a
//! game script says so in Output. A member leaves the list with the change
//! that makes it work. Members that only place files, Studio's own panels or
//! Roblox's scripts use are not in it, nor are those that do nothing in
//! Studio's Play either.

use std::cell::RefCell;

use mlua::Lua;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{ustr, Ustr};
use rustc_hash::FxHashSet;

use crate::runtime::{security, world, Level};
use roblox_editor_core::doc;

const PROPERTIES: &[(&str, &[&str])] = &[
    ("AudioDeviceInput", &["AccessType"]),
    ("AudioTextToSpeech", &["VoiceId"]),
    ("BodyPartDescription", &["HeadShape"]),
    ("Camera", &["VRTiltAndRollEnabled"]),
    ("ColorCorrectionEffect", &["ColorLutContent", "ColorLutIntensity"]),
    ("DragDetector", &["VRSwitchKeyCode"]),
    ("FloorWire", &["CycleOffset", "StudsBetweenTextures", "Texture", "TextureSize", "Velocity"]),
    ("GroundController", &["AccelerationLean"]),
    ("HopperBin", &["BinType"]),
    ("InputBinding", &["PointerIndex"]),
    ("Lighting", &["LightAttenuationMode"]),
    ("MakeupDescription", &["MakeupType"]),
    ("Model", &["LevelOfDetail"]),
    ("NavigationGenerator", &["GenerationScope"]),
    ("NavigationLink", &["Bidirectional", "EndAttachment", "StartAttachment", "TraversalType"]),
    ("NavigationMeshConfiguration", &["AgentHeight", "AgentMaxSlopeAngle", "AgentMaxStepHeight", "AgentRadius", "SupportedMaterials"]),
    ("NavigationModifier", &["ClearanceScale"]),
    ("RocketPropulsion", &["ThrustD", "ThrustP"]),
    ("StarterGui", &["InteractionMode", "VirtualCursorMode"]),
    ("TeleportOptions", &["ForcePublicServer"]),
    ("TextChannelWindow", &["ShowAvatars", "UseDefaultFont"]),
    ("VRService", &["ControllerModels"]),
    ("VideoDeviceInput", &["CameraId", "CaptureQuality"]),
    ("Workspace", &["StreamingAdaptiveRadius"]),
];

const EVENTS: &[(&str, &[&str])] = &[
    ("AvatarCreationService", &["AvatarAssetModerationCompleted", "AvatarModerationCompleted", "AvatarOutfitModerationCompleted"]),
    ("CaptureService", &["CaptureSaved", "UserCaptureSaved"]),
    ("DataModel", &["ClientMemoryPressureChanged", "GraphicsQualityChangeRequest"]),
    ("HopperBin", &["Deselected", "Selected"]),
    ("SocialService", &["CallInviteStateChanged", "ShareSheetClosed"]),
    ("VideoFrame", &["SubtitlesChanged"]),
];

/// What does the same here, for members that have such a thing.
const INSTEAD: &[(&str, &str)] = &[
    ("FloorWire.", "a Beam"),
    ("HopperBin.", "a Tool"),
    ("Lighting.LightAttenuationMode", "each light's Range and Brightness"),
    ("NavigationGenerator.", "PathfindingService"),
    ("NavigationLink.", "a PathfindingLink"),
    ("NavigationMeshConfiguration.", "the agent settings of PathfindingService:CreatePath"),
    ("NavigationModifier.", "a PathfindingModifier"),
    ("RocketPropulsion.", "MaxThrust and MaxSpeed"),
    ("StarterGui.VirtualCursorMode", "GamepadService:EnableGamepadCursor"),
    ("Workspace.StreamingAdaptiveRadius", "StreamingTargetRadius"),
];

/// "; use ... instead" for `name` ("Class.Member"), or nothing.
fn instead(name: &str) -> String {
    INSTEAD
        .iter()
        .find(|(start, _)| name.starts_with(start))
        .map_or_else(String::new, |(_, other)| format!("; use {other} instead"))
}

/// What a member that does nothing says of itself.
#[derive(Clone, Copy)]
pub enum Silent {
    Property,
    Event,
    Callback,
}

/// Whether property `canon` of `class` is kept without effect.
pub fn property(class: &str, canon: &str) -> bool {
    listed(PROPERTIES, class, canon)
}

fn listed(list: &[(&str, &[&str])], class: &str, member: &str) -> bool {
    list.iter().any(|(c, members)| members.contains(&member) && doc::is_a(class, c))
}

/// Whether some class has an event `name` that never fires.
pub fn event(name: &str) -> bool {
    EVENTS.iter().any(|(_, names)| names.contains(&name))
}

/// A connection to event `name` of an instance of `class`.
pub fn connected(lua: &Lua, class: &str, name: &str) {
    if listed(EVENTS, class, name) {
        tell(lua, class, name, Silent::Event);
    }
}

thread_local! {
    /// The members told of on this thread.
    static TOLD: RefCell<FxHashSet<String>> = RefCell::default();
}

/// A new Play tells again.
pub fn forget() {
    TOLD.with(|t| t.borrow_mut().clear());
}

/// Says in one message what a place's own instances set, other than the class
/// default, that nothing here acts on, each with one that sets it. One look
/// at each instance.
pub fn of_place(lua: &Lua) {
    let Ok(mut w) = world(lua) else { return };
    let mut classes: rustc_hash::FxHashMap<Ustr, Vec<&'static str>> = Default::default();
    let mut found: Vec<(String, Ref, usize)> = Vec::new();
    for inst in w.d().dom.descendants() {
        let members = classes.entry(inst.class).or_insert_with(|| {
            PROPERTIES.iter().filter(|(c, _)| doc::is_a(&inst.class, c)).flat_map(|(_, m)| m.iter().copied()).collect()
        });
        for m in members.iter() {
            let Some(v) = inst.properties.get(&ustr(m)) else { continue };
            if is_default(&inst.class, m, v) {
                continue;
            }
            let name = format!("{}.{m}", inst.class);
            match found.iter_mut().find(|(n, _, _)| *n == name) {
                Some((_, _, more)) => *more += 1,
                None => found.push((name, inst.referent(), 0)),
            }
        }
    }
    let mut lines = Vec::new();
    for (name, first, more) in found {
        if !TOLD.with(|t| t.borrow_mut().insert(name.clone())) {
            continue;
        }
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        lines.push(format!("{name} ({}{more}{})", w.full_name(first), instead(&name)));
    }
    if !lines.is_empty() {
        w.output.push((Level::Warn, format!("Roblox editor: set in this place but without effect here: {}", lines.join(", "))));
    }
}

/// Whether `v` is what a new `class` has, so that a write of it asks nothing.
pub fn is_default(class: &str, member: &str, v: &Variant) -> bool {
    match doc::class_default(class, member) {
        Some(d) => d == *v,
        None => match v {
            Variant::Bool(b) => !b,
            Variant::String(s) => s.is_empty(),
            Variant::Ref(r) => r.is_none(),
            Variant::Enum(e) => e.to_u32() == 0,
            Variant::Float32(f) => *f == 0.0,
            Variant::Int32(i) => *i == 0,
            Variant::Content(c) => c.as_uri().is_none_or(str::is_empty) && c.as_object().is_none(),
            _ => true,
        },
    }
}

/// Says once per member and thread that the game script running now uses
/// something without effect.
pub fn tell(lua: &Lua, class: &str, member: &str, kind: Silent) {
    if security::current(lua) > security::GAME || security::internal(lua) {
        return;
    }
    let name = format!("{class}.{member}");
    if TOLD.with(|t| t.borrow().contains(&name)) {
        return;
    }
    let Ok(mut w) = world(lua) else { return };
    let what = match kind {
        Silent::Property => "is kept but has no effect here",
        Silent::Event => "never fires here",
        Silent::Callback => "is never called here",
    };
    w.output.push((Level::Warn, format!("Roblox editor: {name} {what}{}", instead(&name))));
    TOLD.with(|t| t.borrow_mut().insert(name));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RunMode, Runtime, World};
    use rbx_dom_weak::InstanceBuilder;
    use roblox_editor_core::api::Kind;
    use roblox_editor_core::doc::Document;

    #[test]
    fn the_listed_members_exist() {
        let api = roblox_editor_core::api::get().unwrap();
        for (list, kind) in [(PROPERTIES, Kind::Property), (EVENTS, Kind::Event)] {
            for (class, members) in list {
                for m in *members {
                    assert!(api.lookup(class, m).is_some_and(|(_, i)| i.kind == kind), "{class}.{m}");
                }
            }
        }
    }

    /// Members no source names that need no word: why they are left out.
    const QUIET: &[(&str, &str)] = &[
        ("AdGui.AdShape", "no advertisement is ever shown here"),
        ("AdPlacement.", "no advertisement is ever shown here"),
        ("AssetDeliveryProxy.", "Studio's own servers"),
        ("AudioRecorder.IsRecording", "scripts lack the capability to make one"),
        ("AvatarAccessoryRules.", "read by built names (avatar_place_rules.luau)"),
        ("AvatarAnimationRules.", "read by built names"),
        ("AvatarBodyRules.", "read by built names"),
        ("AvatarClothingRules.", "read by built names"),
        ("BaseImportData.", "Studio's importer"),
        ("CoreGuiConfiguration.", "Roblox's own scripts"),
        ("DebuggerManager.", "Studio's debugger"),
        ("DigitsRigDescription.", "read by built names (anim_retarget_robust.rs)"),
        ("DraggerService.", "Studio's drag tools"),
        ("ExperienceInviteOptions.", "the invite prompt says that it needs Roblox"),
        ("Follow", "scripts lack the capability to make one"),
        ("HumanoidRigDescription.", "read by built names"),
        ("ImportSession.", "Studio's importer"),
        ("IncrementalPatchBuilder.", "Studio's publishing"),
        ("Lighting.ExtendLightRangeTo120", "unused in Roblox too: the most is always 120"),
        ("LinkedInstanceService.", "Studio's packages"),
        ("LiveSyncService.", "Studio's Team Create"),
        ("NetworkClient.ConnectionAccepted", "Roblox's own scripts"),
        ("ParticleEmitter", "read by built names (Detail, Warp)"),
        ("RealtimeMedia.", "scripts lack the capability to make one"),
        ("ReflectionMetadata", "Studio's Explorer"),
        ("RenderingTest.", "Roblox's own tests"),
        ("RuntimeContentService.", "Roblox's own scripts"),
        ("Skin.SkinColor", "deprecated; BodyColors carries the colours"),
        ("SoundService.CharacterSoundsUseNewApi", "the default character sounds are Sounds either way"),
        ("StarterGui.ClipsDescendantsSupportsRotation", "always on"),
        ("StarterGui.RtlTextSupport", "always on"),
        ("StarterPlayer.EnableDynamicHeads", "always on"),
        ("StarterPlayer.LoadCharacterLayeredClothing", "always on"),
        ("Studio.", "Studio itself"),
        ("StudioAttachment.", "Studio's windows"),
        ("StudioService.", "Studio itself"),
        ("TestService.", "Studio's test runner"),
        ("TextGenerator.TopP", "text generation says that it needs Roblox"),
        ("UserGameSettings.", "Roblox's own servers"),
        ("VelocityMotor.Hole", "deprecated; no effect documented"),
        ("VideoPlayer.AutoLoadInStudio", "Studio's edit mode"),
        ("VideoPlayer.AutoPlayInStudio", "Studio's edit mode"),
        ("Workspace.AllowThirdPartySales", "sales are never real here"),
        ("Workspace.AvatarUnificationMode", "a rollout switch"),
        ("Workspace.EnableSLIMAvatars", "always in full detail here"),
        ("Workspace.ExpandedTerrain", "a rollout switch"),
        ("Workspace.ImprovedPhysicsReplication", "a rollout switch"),
        ("Workspace.LayeredClothingCacheOptimizations", "a rollout switch"),
        ("Workspace.LuauTypeCheckMode", "Studio's script editor"),
        ("Workspace.MapTVRemoteToGamepadKeycodes", "no TV remote is ever connected"),
        ("Workspace.MeshPartHeadsAndAccessories", "always on"),
        ("Workspace.MeshStreamingAndImprovedLods", "a rollout switch"),
        ("Workspace.ParticlesUseDynamicWind", "a rollout switch"),
        ("Workspace.PathfindingUseImprovedSearch", "a rollout switch"),
        ("Workspace.RejectCharacterDeletions", "a rollout switch"),
        ("Workspace.RenderingCacheOptimizations", "a rollout switch"),
        ("Workspace.SandboxedInstanceMode", "script capabilities always work"),
        ("Workspace.UseNewLuauTypeSolver", "Studio's script editor"),
    ];

    /// A property a game can set or an event it can connect that no source of
    /// the engine names is a silent gap: it works, it is listed above, or
    /// QUIET says why it needs no word.
    #[test]
    fn no_member_is_silent() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut words: FxHashSet<String> = FxHashSet::default();
        let mut dirs = vec![crates.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
                if path.is_dir() {
                    if !matches!(name.as_str(), "target" | "tests" | "node_modules") {
                        dirs.push(path);
                    }
                } else if (name.ends_with(".rs") || name.ends_with(".luau"))
                    && !name.contains("test") && !matches!(name.as_str(), "api_stubs.rs" | "newer_api.rs" | "no_effect.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    words.extend(text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| w.starts_with(char::is_uppercase)).map(str::to_owned));
                }
            }
        }
        let api = roblox_editor_core::api::get().unwrap();
        let mut silent = Vec::new();
        for (class, c) in &api.classes {
            if !c.creatable && !c.service && class != "DataModel" {
                continue;
            }
            for (name, m) in &c.members {
                let (list, used) = match m.kind {
                    Kind::Property => (PROPERTIES, !m.read_only),
                    Kind::Event => (EVENTS, true),
                    _ => continue,
                };
                let full = format!("{class}.{name}");
                if used && !m.deprecated && !m.hidden && m.security == "None" && !words.contains(name)
                    && !listed(list, class, name) && !QUIET.iter().any(|(q, _)| full.starts_with(q))
                {
                    silent.push(full);
                }
            }
        }
        silent.sort();
        assert!(silent.is_empty(), "neither working nor listed: {silent:#?}");
    }

    #[test]
    fn what_a_place_sets_is_told_with_where() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        for (name, lod) in [("A", 1), ("B", 1), ("C", 0)] {
            d.dom.insert(ws, InstanceBuilder::new("Model").with_name(name).with_property("LevelOfDetail", Variant::Enum(rbx_dom_weak::types::Enum::from_u32(lod))));
        }
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        of_place(&rt.lua);
        let out: Vec<String> = rt.leave().output.into_iter().map(|(_, t)| t).collect();
        assert_eq!(out, ["Roblox editor: set in this place but without effect here: Model.LevelOfDetail (Workspace.A and 1 more)"]);
    }

    #[test]
    fn a_member_without_effect_says_so_once() {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let s = d.dom.insert(sss, InstanceBuilder::new("Script").with_name("T").with_property("Source", r#"
            local a, b = Instance.new("RocketPropulsion"), Instance.new("RocketPropulsion")
            a.ThrustP = a.ThrustP
            print("same")
            a.ThrustP = 0.5
            b.ThrustP = 0.25
            game:GetService("SocialService").ShareSheetClosed:Connect(print)
            a.MaxSpeed = 1
            print(a.ThrustP, b.ThrustP)
        "#.to_string()));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        let out: Vec<String> = rt.leave().output.into_iter().map(|(_, t)| t).collect();
        assert!(out[0].starts_with("same"), "{out:?}");
        assert_eq!(out[1], "Roblox editor: RocketPropulsion.ThrustP is kept but has no effect here; use MaxThrust and MaxSpeed instead", "{out:?}");
        assert_eq!(out[2], "Roblox editor: SocialService.ShareSheetClosed never fires here", "{out:?}");
        assert!(out[3].starts_with("0.5 0.25"), "{out:?}");
        assert_eq!(out.len(), 4, "{out:?}");
    }
}
