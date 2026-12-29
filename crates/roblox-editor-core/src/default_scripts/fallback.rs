//! Built-in controllers used when Studio content is unavailable.
use super::{child_named, script, Document, InstanceBuilder, Variant};

/// Both controllers run the same Luau camera, with the engine's query
/// limits and Studio measurements supplied once when constructing the script.
fn client_script(controller: &str) -> String {
    use crate::mech::*;
    let settings = format!(
        "local initialZoom, initialPitch, pitchLimit = {PLAY_CAMERA_ZOOM}, math.rad({PLAY_CAMERA_PITCH_DEG}), math.rad({PLAY_CAMERA_PITCH_LIMIT_DEG})\n\
         local springHz, transparencyLimit, focusHeight = {PLAY_CAMERA_SPRING_HZ}, {PLAY_CAMERA_TRANSPARENCY}, {PLAY_CAMERA_FOCUS_HEIGHT}\n\
         local maxCast, maxSize = {SHAPECAST_MAX_DISTANCE}, {SHAPECAST_MAX_SIZE}\n\
         local degreesPerPixel, verticalScale, wheelScale = {PLAY_CAMERA_LOOK_DEG}, {PLAY_CAMERA_VERTICAL_SCALE}, {POINTER_ACTION_WHEEL_PER_NOTCH}\n\
         local firstZoom, firstThreshold = {PLAY_CAMERA_FIRST_PERSON}, {PLAY_CAMERA_FIRST_PERSON_THRESHOLD}\n\
         local stickDeadzone, stickDegreesPerSecond = {PLAY_STICK_DEADZONE}, {PLAY_CAMERA_STICK_DEG_S}\n"
    );
    [settings.as_str(), include_str!("gamepad_controls.luau"), include_str!("follow_camera.luau"), include_str!("touch_controls.luau"), controller].concat()
}

/// Built-in fallback player scripts for classic places when `studio_dir()` is
/// `None` (mobile / offline). Ensures `PlayerScripts.PlayerModule` always
/// exists with `:GetControls()` / `:GetCameras()`, basic movement + touch
/// controls, and follow camera so Playtest and cutscene scripts never soft-lock.
pub fn insert_fallback_player_scripts(doc: &mut Document) -> Vec<&'static str> {
    let root = doc.dom.root_ref();
    let sp = doc.find_child(root, "StarterPlayer").unwrap_or_else(|| {
        doc.dom.insert(
            root,
            InstanceBuilder::new("StarterPlayer").with_name("StarterPlayer"),
        )
    });
    let sps = doc
        .find_child(sp, "StarterPlayerScripts")
        .unwrap_or_else(|| {
            doc.dom.insert(
                sp,
                InstanceBuilder::new("StarterPlayerScripts").with_name("StarterPlayerScripts"),
            )
        });
    let mut added = Vec::new();
    let create_default = doc.prop(sp, "CreateDefaultPlayerModule") != Some(Variant::Bool(false));
    if create_default
        && child_named(doc, sps, "PlayerModule").is_none()
        && child_named(doc, sp, "PlayerModule").is_none()
    {
        let r = doc.dom.insert(
            sps,
            script("ModuleScript", "PlayerModule", client_script(include_str!("player_module.luau"))),
        );
        doc.mark_tree(r);
        added.push("PlayerModule");
    }
    if child_named(doc, sps, "PlayerModule").is_some()
        && child_named(doc, sps, "PlayerScriptsLoader").is_none()
    {
        let r = doc.dom.insert(
            sps,
            script("LocalScript", "PlayerScriptsLoader", PLAYER_SCRIPTS_LOADER.to_string()),
        );
        doc.mark_tree(r);
        added.push("PlayerScriptsLoader");
    }
    added
}

/// Roblox's PlayerScriptsLoader in Roblox editor's words: the client puts this
/// LocalScript next to PlayerModule, and all it does is require the module
/// once, which starts its CameraModule and ControlModule. Used when Studio's
/// content (the real loader) isn't at hand but a PlayerModule is: a place
/// with its own fork of the module in StarterPlayerScripts got no loader at
/// all without the content, nothing required the fork, and its camera and
/// controls never ran while the engine's keyboard stand-in moved the character.
pub const PLAYER_SCRIPTS_LOADER: &str = "\
-- Roblox editor: stands in for Roblox's PlayerScriptsLoader, which the client\n\
-- adds beside PlayerModule. Requiring the module once starts its camera\n\
-- and control modules.\n\
local playerModule = script.Parent:WaitForChild(\"PlayerModule\")\n\
require(playerModule)\n";

/// Without Studio's content: the loader for a place's own PlayerModule in
/// StarterPlayerScripts (the names Roblox's client checks), when none is
/// there. A place without a module gets nothing (the stand-in controls).
pub(super) fn insert_own_loader(doc: &mut Document) -> Vec<&'static str> {
    let root = doc.dom.root_ref();
    let Some(sps) = doc
        .find_child(root, "StarterPlayer")
        .and_then(|sp| doc.find_child(sp, "StarterPlayerScripts"))
    else {
        return Vec::new();
    };
    if child_named(doc, sps, "PlayerModule").is_none() || child_named(doc, sps, "PlayerScriptsLoader").is_some() {
        return Vec::new();
    }
    let r = doc.dom.insert(sps, script("LocalScript", "PlayerScriptsLoader", PLAYER_SCRIPTS_LOADER.to_string()));
    doc.mark_tree(r);
    vec!["PlayerScriptsLoader"]
}

const SA_FALLBACK_PLAYER_MODULE: &str = "\
-- Roblox editor built-in fallback PlayerModule when Studio content is unavailable
-- in an AuthorityMode = Server place (mobile / standalone desktop).
local PlayerModule = {}
local Controls = {}
function Controls:GetMoveVector() return Vector3.zero end
function Controls:Enable() end
function Controls:Disable() end
local Cameras = {}
function Cameras:GetActiveCameraController() return nil end
function PlayerModule.new()
\treturn setmetatable({ controls = Controls, cameras = Cameras }, { __index = PlayerModule })
end
function PlayerModule:GetControls() return self.controls end
function PlayerModule:GetCameras() return self.cameras end
return PlayerModule.new()
";

const SA_FALLBACK_INPUT_SETUP: &str = "\
local Players = game:GetService(\"Players\")
local template = script.Parent:FindFirstChild(\"InputContexts\")
if not template then return end
local function setup(player)
\tif not player:FindFirstChild(\"InputContexts\") then
\t\tlocal copy = template:Clone()
\t\tcopy.Parent = player
\tend
end
Players.PlayerAdded:Connect(setup)
for _, p in Players:GetPlayers() do
\tsetup(p)
end
";

const SA_FALLBACK_SERVER: &str = "\
local Players = game:GetService(\"Players\")
local RunService = game:GetService(\"RunService\")

local function declareFields(cs)
\tcs:AddVector3Field(\"Move\", Vector3.zero, 1)
\tcs:AddBoolField(\"Jump\", false)
\tcs:AddBoolField(\"RotateToLookDirection\", false)
\tcs:AddUnitVector3Field(\"LookDirection\", Vector3.new(0, 0, -1))
end

local function attachCharacter(player, character)
\tif not character then return end
\tlocal cs = character:FindFirstChildWhichIsA(\"ControlState\")
\tif not cs then
\t\tcs = Instance.new(\"ControlState\")
\t\tcs.Name = \"ControlState\"
\t\tcs.Owner = player
\t\tdeclareFields(cs)
\t\tcs.Parent = character
\telse
\t\tif cs.Owner ~= player then
\t\t\tcs.Owner = player
\t\tend
\t\tdeclareFields(cs)
\tend
end

local function setupPlayer(player)
\tplayer.CharacterAdded:Connect(function(ch)
\t\tattachCharacter(player, ch)
\tend)
\tif player.Character then
\t\tattachCharacter(player, player.Character)
\tend
end

Players.PlayerAdded:Connect(setupPlayer)
for _, p in Players:GetPlayers() do
\tsetupPlayer(p)
end

RunService:BindToAnimation(function()
\tfor _, player in Players:GetPlayers() do
\t\tlocal ch = player.Character
\t\tif not ch then continue end
\t\tlocal cs = ch:FindFirstChildWhichIsA(\"ControlState\")
\t\tlocal hum = ch:FindFirstChildOfClass(\"Humanoid\")
\t\tif not (cs and hum) then continue end
\t\tlocal st = cs:GetState()
\t\tlocal move = st.Move
\t\tif typeof(move) == \"Vector3\" then
\t\t\thum:Move(move, false)
\t\tend
\t\tif st.Jump == true then
\t\t\thum.Jump = true
\t\tend
\tend
end, Enum.StepFrequency.Hz60, 100)
";

/// Built-in Server Authority `StarterPlayer.PlayerModule` fallback used when
/// `studio_dir()` is `None` (mobile / standalone desktop without Studio content).
/// Creates `InputContexts`, `ServerAuthorityServer`, and `ServerAuthorityClient`
/// so `ControlState` creation, client->server input streaming, and server-side
/// character control work cleanly without Roblox Studio installed.
pub fn insert_server_authority_fallback(doc: &mut Document) -> Vec<&'static str> {
    let root = doc.dom.root_ref();
    let sp = doc.find_child(root, "StarterPlayer").unwrap_or_else(|| {
        doc.dom.insert(root, InstanceBuilder::new("StarterPlayer").with_name("StarterPlayer"))
    });
    if doc.prop(sp, "CreateDefaultPlayerModule") == Some(Variant::Bool(false))
        || child_named(doc, sp, "PlayerModule").is_some()
    {
        return Vec::new();
    }
    let enum_val = |ty: &str, name: &str| {
        Variant::Enum(rbx_dom_weak::types::Enum::from_u32(
            crate::doc::enum_item_value(ty, name).unwrap_or(0),
        ))
    };
    let run_ctx = |v: u32| Variant::Enum(rbx_dom_weak::types::Enum::from_u32(v));

    let move_action = InstanceBuilder::new("InputAction")
        .with_name("MoveAction")
        .with_property("Type", enum_val("InputActionType", "Direction2D"))
        .with_property("Enabled", true)
        .with_child(
            InstanceBuilder::new("InputBinding")
                .with_name("KeyboardPrimaryBinding")
                .with_property("Up", enum_val("KeyCode", "W"))
                .with_property("Down", enum_val("KeyCode", "S"))
                .with_property("Left", enum_val("KeyCode", "A"))
                .with_property("Right", enum_val("KeyCode", "D")),
        )
        .with_child(
            InstanceBuilder::new("InputBinding")
                .with_name("KeyboardSecondaryBinding")
                .with_property("Up", enum_val("KeyCode", "Up"))
                .with_property("Down", enum_val("KeyCode", "Down"))
                .with_property("Left", enum_val("KeyCode", "Left"))
                .with_property("Right", enum_val("KeyCode", "Right")),
        )
        .with_child(
            InstanceBuilder::new("InputBinding")
                .with_name("GamepadBinding")
                .with_property("KeyCode", enum_val("KeyCode", "Thumbstick1")),
        );

    let jump_action = InstanceBuilder::new("InputAction")
        .with_name("JumpAction")
        .with_property("Type", enum_val("InputActionType", "Bool"))
        .with_property("Enabled", true)
        .with_child(
            InstanceBuilder::new("InputBinding")
                .with_name("KeyboardBinding")
                .with_property("KeyCode", enum_val("KeyCode", "Space")),
        )
        .with_child(
            InstanceBuilder::new("InputBinding")
                .with_name("GamepadBinding")
                .with_property("KeyCode", enum_val("KeyCode", "ButtonA")),
        );

    let input_contexts = InstanceBuilder::new("Folder")
        .with_name("InputContexts")
        .with_child(
            InstanceBuilder::new("InputContext")
                .with_name("CharacterContext")
                .with_property("Enabled", true)
                .with_property("Priority", 1000i32)
                .with_child(move_action)
                .with_child(jump_action),
        );

    let server_authority = InstanceBuilder::new("Folder")
        .with_name("ServerAuthority")
        .with_child(
            script("Script", "ServerAuthorityServer", SA_FALLBACK_SERVER.to_string())
                .with_property("RunContext", run_ctx(1))
                .with_property("Enabled", true),
        )
        .with_child(
            script("Script", "ServerAuthorityClient", client_script(include_str!("server_authority_client.luau")))
                .with_property("RunContext", run_ctx(2))
                .with_property("Enabled", true),
        );

    let pm = script("ModuleScript", "PlayerModule", SA_FALLBACK_PLAYER_MODULE.to_string())
        .with_child(
            script("Script", "PlayerScriptsLoader", "require(script.Parent)\n".to_string())
                .with_property("RunContext", run_ctx(2))
                .with_property("Enabled", true),
        )
        .with_child(
            script("Script", "InputSetup", SA_FALLBACK_INPUT_SETUP.to_string())
                .with_property("RunContext", run_ctx(1))
                .with_property("Enabled", true),
        )
        .with_child(input_contexts)
        .with_child(server_authority);

    let r = doc.dom.insert(sp, pm);
    doc.mark_tree(r);
    vec!["PlayerModule"]
}
