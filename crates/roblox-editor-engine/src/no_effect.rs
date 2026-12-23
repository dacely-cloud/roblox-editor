//! Members that scripts may set or connect and that nothing here acts on.
//! A game leaning on one would fail without a word, so its first use in a
//! game script says so in Output. A member leaves the list with the change
//! that makes it work. Members that only place files, Studio's own panels or
//! Roblox's scripts use are not in it, nor are those that do nothing in
//! Studio's Play either.

use std::cell::RefCell;

use mlua::Lua;
use rustc_hash::FxHashSet;

use crate::runtime::{security, world, Level};
use roblox_editor_core::doc;

const PROPERTIES: &[(&str, &[&str])] = &[
    ("AudioEmitter", &["AcousticSimulationEnabled", "DiffractionEnabled", "OcclusionEnabled", "ReverbEnabled"]),
    ("AudioListener", &["AcousticSimulationEnabled", "DiffractionEnabled", "OcclusionEnabled", "ReverbEnabled"]),
    ("SoundService", &["AcousticSimulationEnabled", "DiffractionEnabled", "OcclusionEnabled", "ReverbEnabled"]),
    ("Sound", &["AcousticSimulationEnabled"]),
    ("CompressorSoundEffect", &["SideChain"]),
    ("ColorCorrectionEffect", &["ColorLutContent", "ColorLutIntensity"]),
    ("ParticleEmitter2D", PARTICLE_LAYERS),
    ("AvatarCollisionRules", &["HitboxSize", "TouchAndQueryDetectionMode"]),
    ("Dialog", &["BehaviorType", "ConversationDistance", "GoodbyeChoiceActive", "GoodbyeDialog", "InitialPrompt", "Purpose", "TriggerDistance", "TriggerOffset"]),
    ("DialogChoice", &["GoodbyeChoiceActive", "GoodbyeDialog", "ResponseDialog", "UserDialog"]),
    ("DragDetector", &["ActivatedCursorIcon", "GamepadModeSwitchKeyCode", "RunLocally", "TrackballRadialPullFactor", "TrackballRollFactor"]),
    ("UIDragDetector", &["ActivatedCursorIcon", "SelectionModeDragSpeed", "SelectionModeRotateSpeed", "UIDragSpeedAxisMapping"]),
    ("GuiButton", &["HoverHapticEffect", "PressHapticEffect"]),
    ("GuiService", &["AutoSelectGuiEnabled", "GuiNavigationEnabled"]),
    ("HandleAdornment", &["AdornCullingMode"]),
    ("Humanoid", &["AutomaticScalingEnabled"]),
    ("GroundController", &["AccelerationLean"]),
    ("InputBinding", &["PointerIndex", "PressedThreshold", "ReleasedThreshold"]),
    ("ProximityPrompt", &["MaxIndicatorDistance"]),
    ("ProximityPromptService", &["MaxIndicatorsVisible", "MaxPromptsVisible"]),
    ("StarterPlayer", &["CharacterBreakJointsOnDeath", "ClassicDeath", "UserEmotesEnabled"]),
    ("SurfaceGui", &["ToolPunchThroughDistance"]),
    ("TextChannelWindow", &["ShowAvatars"]),
    ("Tool", &["ToolTip"]),
    ("Workspace", &["AirTurbulenceIntensity"]),
];

const PARTICLE_LAYERS: &[&str] = &[
    "AlphaErosion", "BaseWarpStrength", "DetailContent", "DetailEnabled", "DetailRotSpeed", "DetailRotation",
    "DetailScrollSpeedX", "DetailScrollSpeedY", "DetailSize", "DetailSquash", "DetailWarpStrength", "WarpContent",
    "WarpEnabled", "WarpRotSpeed", "WarpRotation", "WarpScrollSpeedX", "WarpScrollSpeedY", "WarpSize", "WarpSquash",
];

const EVENTS: &[(&str, &[&str])] = &[
    ("AvatarCreationService", &["AvatarAssetModerationCompleted", "AvatarModerationCompleted", "AvatarOutfitModerationCompleted"]),
    ("CaptureService", &["CaptureBegan", "CaptureEnded", "CaptureSaved", "UserCaptureSaved"]),
    ("CommerceService", &["PromptCommerceProductPurchaseFinished"]),
    ("HopperBin", &["Deselected", "Selected"]),
    ("MarketplaceService", &["PromptBulkPurchaseFinished"]),
    ("SocialService", &["ShareSheetClosed"]),
    ("VideoFrame", &["SubtitlesChanged"]),
];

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

/// Says once per member and thread that the game script running now uses
/// something without effect.
pub fn tell(lua: &Lua, class: &str, member: &str, kind: Silent) {
    thread_local! {
        static TOLD: RefCell<FxHashSet<String>> = RefCell::default();
    }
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
    w.output.push((Level::Warn, format!("Roblox editor: {name} {what}")));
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

    #[test]
    fn a_member_without_effect_says_so_once() {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let s = d.dom.insert(sss, InstanceBuilder::new("Script").with_name("T").with_property("Source", r#"
            local a, b = Instance.new("ProximityPrompt"), Instance.new("ProximityPrompt")
            a.MaxIndicatorDistance = a.MaxIndicatorDistance
            print("same")
            a.MaxIndicatorDistance = 5
            b.MaxIndicatorDistance = 7
            game:GetService("MarketplaceService").PromptBulkPurchaseFinished:Connect(print)
            a.HoldDuration = 1
            print(a.MaxIndicatorDistance, b.MaxIndicatorDistance)
        "#.to_string()));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        let out: Vec<String> = rt.leave().output.into_iter().map(|(_, t)| t).collect();
        assert!(out[0].starts_with("same"), "{out:?}");
        assert_eq!(out[1], "Roblox editor: ProximityPrompt.MaxIndicatorDistance is kept but has no effect here", "{out:?}");
        assert_eq!(out[2], "Roblox editor: MarketplaceService.PromptBulkPurchaseFinished never fires here", "{out:?}");
        assert!(out[3].starts_with("5 7"), "{out:?}");
        assert_eq!(out.len(), 4, "{out:?}");
    }
}
