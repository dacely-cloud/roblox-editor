//! AvatarRules on a character (avatar_place_rules.luau).
use crate::runtime::{RunMode, Runtime, World};
use rbx_dom_weak::InstanceBuilder;
use roblox_editor_core::doc::Document;

/// A standard R15 body `m`, its Humanoid `h` and root, and a script's checks.
const RIG: &str = r#"
local m = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
m.Parent = workspace
local h, root = m.Humanoid, m.HumanoidRootPart
local E = Enum
local function near(a, b, what) assert(math.abs(a - b) < 1e-3, `{what}: {a}, not {b}`) end
local function refused(rules, ...)
    local ok, err = pcall(h.ApplyAvatarRulesAsync, h, rules)
    assert(not ok, "accepted")
    for _, part in { ... } do assert(string.find(err, part, 1, true), `{part} in {err}`) end
end
local function collision(t) h:ApplyAvatarRulesAsync({ AvatarRules = { AvatarCollisionRules = t } }) end
"#;

fn check(source: &str, frames: usize) {
    let mut d = Document::new_place();
    let services = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
    let script = InstanceBuilder::new("Script").with_property("Source", format!("{RIG}{source}\nprint('rules-pass')"));
    let script = d.dom.insert(services, script);
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(d, RunMode::Run));
    rt.bind_globals().unwrap();
    rt.run_script(script);
    let mut dead = false;
    for _ in 0..frames {
        rt.step(1.0 / 60.0);
        // (Died at no health is the game's Humanoid step's to fire)
        let dying = rt.world_mut().and_then(|w| {
            let d = w.d();
            let ws = d.workspace()?;
            d.dom.descendants_of(ws).map(|i| i.referent()).find(|&r| {
                d.class_of(r).is_some_and(|c| c == "Humanoid")
                    && matches!(d.prop(r, "Health"), Some(rbx_dom_weak::types::Variant::Float32(h)) if h <= 0.0)
            })
        });
        if let Some(h) = dying.filter(|_| !dead) {
            dead = true;
            rt.fire(h, "Died", vec![]);
        }
    }
    let output = rt.leave().output;
    assert!(output.iter().any(|(_, s)| s.starts_with("rules-pass")), "{output:#?}");
}

#[test]
fn trees_and_tables_are_checked_whole() {
    check(
        r#"
local r = Instance.new("AvatarRules")
local body = Instance.new("AvatarBodyRules", r)
assert(body.HeadOverride == -1 and body.AvatarType == E.GameAvatarType.R15)
local c = Instance.new("AvatarCollisionRules", r)
assert(c.HitboxSize == Vector3.new(2, 5.5, 1) and c.SingleColliderSize == Vector3.new(2, 3, 1))
assert(c.BodyPartsCollidableOnDeath and c.TouchAndQueryDetectionMode.Name == "UseParts")
h:ApplyAvatarRulesAsync(r)
Instance.new("AvatarBodyRules", r)
refused(r, "more than one AvatarBodyRules")
refused(Instance.new("AvatarRules"), "no sub-rules children")
refused({ AvatarRules = { AvatarCollisionRules = { Nope = 1, HitboxSize = 4 }, Other = {} } },
    "'Nope' is not a property of AvatarCollisionRules", "HitboxSize: Vector3 expected, got number", "'Other' is not a category")
refused(5, "Unable to cast value to Object")
h:ApplyAvatarRulesAsync()
"#,
        5,
    );
}

#[test]
fn a_single_collider_stands_for_the_body() {
    check(
        r#"
local stood = h.HipHeight + root.Size.Y / 2
collision({ CollisionMode = "SingleCollider", TouchAndQueryDetectionMode = "UseHitbox" })
local box, hit = m.CollisionPart, m.HitboxPart
assert(box.CanCollide and not box.CanTouch and not box.CanQuery and box.Transparency == 1)
assert(box.Size == Vector3.new(2, 3, 1))
local top = m.Head.Position.Y + m.Head.Size.Y / 2
near(box.Position.Y + 1.5, top, "the collider's top")
assert(not hit.CanCollide and hit.Massless and hit.CanTouch and hit.CanQuery and hit.Size == Vector3.new(2, 5.5, 1))
near(h.HipHeight + root.Size.Y / 2, stood, "stands where it stood")
for _, p in m:GetChildren() do
    if p:IsA("BasePart") and p ~= box and p ~= hit then
        assert(not p.CanCollide and not p.CanTouch and not p.CanQuery, p.Name)
        assert(p.Massless == (p ~= root), p.Name)
    end
end
m.Head.CanCollide = true
task.wait(0.1)
assert(not m.Head.CanCollide, "kept so each step")
h.EvaluateStateMachine = false
m.Head.CanCollide = true
task.wait(0.1)
assert(m.Head.CanCollide, "unless the states don't run")
h.EvaluateStateMachine = true
-- Taller than the body: it stands on the floor.
collision({ CollisionMode = E.AvatarSettingsCollisionMode.SingleCollider, SingleColliderSize = Vector3.new(2, 9, 1) })
near(m.CollisionPart.Position.Y - 4.5, root.Position.Y - stood, "the collider's foot")
assert(m:FindFirstChild("HitboxPart") == nil and m.Head.CanTouch and not root.CanTouch)
collision({})
assert(m:FindFirstChild("CollisionPart") == nil and m.UpperTorso.CanCollide and root.CanTouch and not m.UpperTorso.Massless)
near(h.HipHeight + root.Size.Y / 2, stood, "as before")
"#,
        30,
    );
}

#[test]
fn a_held_tool_counts_as_the_character() {
    check(
        r#"
local tool = Instance.new("Tool")
local blade = Instance.new("Part", tool)
blade.Name, blade.CanQuery = "Blade", false
local handle = Instance.new("Part", tool)
handle.Name = "Handle"
local function is(p, collide, touch, query, what)
    assert(p.CanCollide == collide and p.CanTouch == touch and p.CanQuery == query,
        `{what}: {p.CanCollide} {p.CanTouch} {p.CanQuery}`)
end
collision({ CollisionMode = "SingleCollider", TouchAndQueryDetectionMode = "UseHitbox" })
tool.Parent = m
task.wait(0.1)
is(handle, false, false, false, "only the hitbox is found")
is(blade, false, false, false, "every part of it")
handle.CanTouch = true
tool.Parent = workspace
task.wait(0.1)
-- (the grip turned the Handle's CanCollide off. A tool that leaves a player's
-- hand gets it back, tool_grip.rs `let_go_handle`; this character has no
-- player, for which Roblox's own behaviour is unproven)
is(handle, false, true, true, "let go")
is(blade, true, true, false, "as it was")
tool.Parent = m
collision({ CollisionMode = "SingleCollider" })
is(handle, false, true, true, "UseParts finds it, held as the rules come")
collision({})
is(handle, false, true, true, "without a single collider")
"#,
        30,
    );
}

#[test]
fn death_takes_the_hitbox_first_and_a_broken_weld_kills() {
    check(
        r#"
local seen
h.Died:Connect(function() seen = m:FindFirstChild("HitboxPart") == nil and not root.CanCollide end)
collision({ CollisionMode = "SingleCollider", TouchAndQueryDetectionMode = "UseHitbox", BodyPartsCollidableOnDeath = false })
local weld = m.CollisionPart:FindFirstChildOfClass("Weld")
weld.Enabled = false
task.wait(0.1)
assert(h.Health > 0, "a disabled weld kills nobody")
weld:Destroy()
task.wait(0.1)
assert(h.Health == 0 and seen, `dead, without its hitbox: {h.Health} {seen}`)
m.Head.CanCollide = true
task.wait(0.1)
assert(not m.Head.CanCollide)
"#,
        40,
    );
}

#[test]
fn a_model_made_from_a_description_follows_its_rules() {
    check(
        r#"
local d = Instance.new("HumanoidDescription")
local rules = Instance.new("AvatarRules", d)
local c = Instance.new("AvatarCollisionRules", rules)
c.CollisionMode = E.AvatarSettingsCollisionMode.SingleCollider
local b = Instance.new("AvatarBodyRules", rules)
b.ScaleMode, b.CustomWorldHeight = E.AvatarSettingsScaleMode.CustomScale, NumberRange.new(7, 7)
local make = function() return game.Players:CreateHumanoidModelFromDescriptionAsync(d, E.HumanoidRigType.R15) end
local plain = make()
assert(not plain:FindFirstChild("CollisionPart"), "only with UseAvatarSettings")
d.UseAvatarSettings = true
local made = make()
assert(made:FindFirstChild("CollisionPart"))
near(made.Humanoid:GetAppliedDescription().HeightScale, 1.2826929, "height")
task.wait(0.1)
made.Parent = workspace
made.Head.CanCollide = true
task.wait(0.1)
assert(not made.Head.CanCollide, "its rules still hold")
"#,
        40,
    );
}

#[test]
fn body_rules_limit_the_build_and_then_the_height() {
    check(
        r#"
local d = h:GetAppliedDescription()
d.WidthScale, d.HeightScale = 0.8, 1.05
h:ApplyDescription(d)
h:ApplyAvatarRulesAsync({ AvatarRules = { AvatarBodyRules = {
    BuildMode = "CustomBuild", CustomBuildWidth = NumberRange.new(0.9, 1), CustomBuildHeight = NumberRange.new(1, 1),
    ScaleMode = "CustomScale", CustomWorldHeight = NumberRange.new(7, 8),
} } })
local got = h:GetAppliedDescription()
near(got.HeightScale, 1.2826929, "height")
near(got.WidthScale, 0.9 * 1.2826929, "its proportions stay")
h:ApplyAvatarRulesAsync({ AvatarRules = { AvatarBodyRules = {
    BuildMode = "CustomBuild", CustomBuildWidth = NumberRange.new(-1, 0), CustomBuildHeight = NumberRange.new(0, 1.1),
    CustomBuildHead = NumberRange.new(0, 0),
} } })
near(h:GetAppliedDescription().WidthScale, 0.9 * 1.2826929, "bounds at 0 do not count")
near(h:GetAppliedDescription().HeightScale, 1.1, "the other bound does")
"#,
        10,
    );
}

#[test]
fn accessory_rules_limit_what_sticks_out() {
    check(
        r#"
local function hat(size)
    local a = Instance.new("Accessory")
    local handle = Instance.new("Part", a)
    handle.Name, handle.Size = "Handle", size
    local at = Instance.new("Attachment", handle)
    at.Name, at.Position = "HatAttachment", Vector3.new(0, -size.Y / 2, 0)
    Instance.new("ParticleEmitter", handle)
    Instance.new("Beam", handle)
    Instance.new("Sound", handle)
    Instance.new("ModuleScript", a)
    h:AddAccessory(a)
    return a, handle
end
local function rules(t) h:ApplyAvatarRulesAsync({ AvatarRules = { AvatarAccessoryRules = t } }) end
local a, handle = hat(Vector3.new(1, 4, 1))
local tall = handle.Size.Y
rules({ EnableVFX = false, EnableSound = false })
assert(not handle:FindFirstChildOfClass("ParticleEmitter") and not handle:FindFirstChildOfClass("Sound"))
assert(handle:FindFirstChildOfClass("Beam") and a:FindFirstChildOfClass("ModuleScript"))
rules({ AccessoryMode = "CustomLimit", LimitBounds = Vector3.new(100, 200, 100) })
assert(a.Parent == m and handle.Size.Y == tall, `within: {handle.Position} {handle.Size} {a.Parent} {m.Head.Position}`)
rules({ AccessoryMode = "CustomLimit", LimitBounds = Vector3.new(100, 25, 100), LimitMethod = "Scale" })
assert(a.Parent == m and handle.Size.Y < tall and handle.Size.Y > 0.5, "shrunk: " .. handle.Size.Y)
rules({ AccessoryMode = "CustomLimit" })
assert(a.Parent == nil, "removed")
"#,
        10,
    );
}

#[test]
fn animation_rules_write_the_clips_animate_plays() {
    check(
        r#"
local P = E.AvatarSettingsAnimationPacksMode
local starter = game:GetService("StarterPlayer")
local function anims(slot) return m.Animate[slot]:GetChildren() end
local function id(slot, n) return tonumber(string.match(anims(slot)[n or 1].AnimationId, "(%d+)$")) end
local function rules(t) h:ApplyAvatarRulesAsync({ AvatarRules = { AvatarAnimationRules = t } }) end
local walk = anims("walk")[1]
walk.AnimationId = "rbxassetid://71" -- (the player's own pack)
anims("idle")[2].AnimationId = "rbxassetid://72"
rules({ WalkAnimationOverride = 81, IdleAnimationOverride = 82, SwimIdleAnimationOverride = 83 })
assert(anims("walk")[1] == walk and id("walk") == 81, "the same Animation, a new clip")
assert(id("idle") == 82 and id("idle", 2) == 72 and id("swimidle") == 83 and id("run") == 913376220)
assert(starter.AllowCustomAnimations == true)
rules({ WalkAnimationOverride = 0 })
assert(id("walk") == 913402848 and id("idle") == 507766388 and id("idle", 2) == 72, "0 is the standard clip")
rules({ AnimationPacksMode = P.StandardR15 })
assert(id("idle", 2) == 507766666 and starter.AllowCustomAnimations == false)
rules({})
assert(id("walk") == 71 and id("idle", 2) == 72 and starter.AllowCustomAnimations == true, "the own pack again")
rules({ RunAnimationOverride = 84 })
anims("run")[1].AnimationId = "rbxassetid://73" -- (a script's own choice since)
rules({})
assert(id("run") == 73)
"#,
        10,
    );
}

/// A character that spawned without its player's packs gets them once the
/// rules let players choose, and only where nothing else was written.
#[test]
fn player_choice_brings_the_packs_a_spawn_left_out() {
    let mut d = Document::new_place();
    let services = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
    let source = format!(
        r#"{RIG}
m.Name = "Me"
local function id(slot, n) return tonumber(string.match(m.Animate[slot]:GetChildren()[n or 1].AnimationId, "(%d+)$")) end
local function rules(t) h:ApplyAvatarRulesAsync({{ AvatarRules = {{ AvatarAnimationRules = t }} }}) end
rules({{ AnimationPacksMode = "StandardR15" }})
m.Animate.jump:GetChildren()[1].AnimationId = "rbxassetid://9"
task.wait(0.1)
assert(id("walk") == 913402848, "the standard one")
rules({{}})
assert(id("walk") == 71 and id("idle") == 507766388 and id("idle", 2) == 507766666, `{{id("walk")}} {{id("idle")}}`)
assert(id("jump") == 9, "a script's own")
rules({{ AnimationPacksMode = "StandardR15" }})
assert(id("walk") == 913402848 and id("run") == 913376220)
rules({{ WalkAnimationOverride = 5 }})
assert(id("walk") == 5)
rules({{}})
assert(id("walk") == 71, "and back")
print("rules-pass")"#
    );
    let script = d.dom.insert(services, InstanceBuilder::new("Script").with_property("Source", source));
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(d, RunMode::Run));
    rt.bind_globals().unwrap();
    rt.run_script(script);
    let pack = InstanceBuilder::new("Folder").with_child(InstanceBuilder::new("StringValue").with_name("walk").with_child(
        InstanceBuilder::new("Animation").with_property("AnimationId", rbx_dom_weak::types::ContentId::from("rbxassetid://71")),
    ));
    let dom = rbx_dom_weak::WeakDom::new(InstanceBuilder::new("DataModel").with_child(pack));
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    let clips = crate::avatar::pack_clips(&[("WalkAnimation".into(), 1, bytes)]);
    {
        let mut w = rt.world_mut().unwrap();
        let me = w.d().find_named(w.d().workspace().unwrap(), "Me").unwrap();
        w.own_packs.insert(me, clips);
    }
    for _ in 0..15 {
        rt.step(1.0 / 60.0);
    }
    let output = rt.leave().output;
    assert!(output.iter().any(|(_, s)| s.starts_with("rules-pass")), "{output:#?}");
}
