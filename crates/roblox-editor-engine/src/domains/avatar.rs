//! Engine API domain: avatar. See crates/roblox-editor-engine/src/domains/mod.rs for the hook contract.
#![allow(unused_imports, unused_variables)]

use mlua::{Lua, MultiValue, Value};
use rbx_dom_weak::types::Ref;

use crate::runtime::*;

#[path = "avatar_props.rs"]
mod props;
#[path = "avatar_desc.rs"]
pub mod desc;
#[path = "avatar_rig.rs"]
mod rig;
#[path = "avatar_web.rs"]
pub mod web;
#[path = "avatar_face.rs"]
pub mod face;

pub const METHODS: &[(&str, &str)] = &[
    // HumanoidDescription (avatar_desc.rs)
    ("GetAccessories", "HumanoidDescription"),
    ("SetAccessories", "HumanoidDescription"),
    ("AddEmote", "HumanoidDescription"),
    ("RemoveEmote", "HumanoidDescription"),
    ("GetEmotes", "HumanoidDescription"),
    ("SetEmotes", "HumanoidDescription"),
    ("GetEquippedEmotes", "HumanoidDescription"),
    ("SetEquippedEmotes", "HumanoidDescription"),
    // HumanoidRigDescription / DigitsRigDescription (avatar_rig.rs)
    ("GetJoint", "HumanoidRigDescription"),
    ("GetJointFromName", "HumanoidRigDescription"),
    ("GetJointNames", "HumanoidRigDescription"),
    ("GetR15JointLabels", "HumanoidRigDescription"),
    ("GetR15JointNames", "HumanoidRigDescription"),
    ("GetR6JointNames", "HumanoidRigDescription"),
    ("SetJoint", "HumanoidRigDescription"),
    ("SetTposeAdjustment", "HumanoidRigDescription"),
    ("GetFingerControl", "DigitsRigDescription"),
    ("GetFingerTip", "DigitsRigDescription"),
    ("SetFingerControl", "DigitsRigDescription"),
    ("SetFingerTip", "DigitsRigDescription"),
    ("SetJoint", "DigitsRigDescription"),
    ("GetAccessoryType", "AvatarEditorService"),
    ("GetStaticFacialPose", "FaceControls"),
    ("SetStaticFacialPose", "FaceControls"),
];
pub const EVENTS: &[(&str, &str)] = &[
    ("PromptAllowInventoryReadAccessCompleted", "AvatarEditorService"),
    ("PromptCreateOutfitCompleted", "AvatarEditorService"),
    ("PromptDeleteOutfitCompleted", "AvatarEditorService"),
    ("PromptRenameOutfitCompleted", "AvatarEditorService"),
    ("PromptSaveAvatarCompleted", "AvatarEditorService"),
    ("PromptSetFavoriteCompleted", "AvatarEditorService"),
    ("PromptUpdateOutfitCompleted", "AvatarEditorService"),
    ("ApplyDescriptionFinished", "Humanoid"),
    ("EmoteTriggered", "Humanoid"),
    ("EmotesChanged", "HumanoidDescription"),
    ("EquippedEmotesChanged", "HumanoidDescription"),
    // avatar_apply.luau: ApplyDescription replacing or removing a Shirt / Pants.
    ("OutfitChanged", "BasePart"),
];
/// Methods written in Luau because they yield (installed into
/// `__rs_lua_methods` by `install`).
pub const LUA_METHODS: &[(&str, &str)] = &[
    // Humanoid:ApplyDescription family, GetAppliedInstance (avatar_apply.luau)
    ("ApplyDescription", "Humanoid"),
    ("ApplyDescriptionAsync", "Humanoid"),
    ("ApplyDescriptionReset", "Humanoid"),
    ("ApplyDescriptionResetAsync", "Humanoid"),
    ("PlayAvatarEffectAsync", "Humanoid"),
    ("GetAppliedInstance", "AccessoryDescription"),
    ("GetAppliedInstance", "MakeupDescription"),
    ("SetCageMeshContent", "WrapDeformer"),
    ("CreateEditableMeshAsync", "WrapDeformer"),
    ("GetDeformedCFrameAsync", "WrapDeformer"),
    ("CreateTextureInCageSpaceAsync", "WrapTarget"),
    ("CreateTextureInTargetSpaceAsync", "WrapTarget"),
    ("PrepareProjectionMeshDataAsync", "WrapTextureTransfer"),
    // AvatarEditorService / AvatarCreationService (avatar_aes.luau)
    ("PromptAllowInventoryReadAccess", "AvatarEditorService"),
    ("PromptCreateOutfit", "AvatarEditorService"),
    ("PromptDeleteOutfit", "AvatarEditorService"),
    ("PromptRenameOutfit", "AvatarEditorService"),
    ("PromptSaveAvatar", "AvatarEditorService"),
    ("PromptSetFavorite", "AvatarEditorService"),
    ("PromptUpdateOutfit", "AvatarEditorService"),
    ("CheckApplyDefaultClothing", "AvatarEditorService"),
    ("CheckApplyDefaultClothingAsync", "AvatarEditorService"),
    ("ConformToAvatarRules", "AvatarEditorService"),
    ("ConformToAvatarRulesAsync", "AvatarEditorService"),
    ("GetAvatarRules", "AvatarEditorService"),
    ("GetAvatarRulesAsync", "AvatarEditorService"),
    ("GetBatchItemDetails", "AvatarEditorService"),
    ("GetBatchItemDetailsAsync", "AvatarEditorService"),
    ("GetBundlesByAssetIdAsync", "AvatarEditorService"),
    ("GetFavorite", "AvatarEditorService"),
    ("GetFavoriteAsync", "AvatarEditorService"),
    ("GetHeadShapesAsync", "AvatarEditorService"),
    ("GetInventory", "AvatarEditorService"),
    ("GetInventoryAsync", "AvatarEditorService"),
    ("GetItemDetails", "AvatarEditorService"),
    ("GetItemDetailsAsync", "AvatarEditorService"),
    ("GetOutfitDetails", "AvatarEditorService"),
    ("GetOutfitDetailsAsync", "AvatarEditorService"),
    ("GetOutfits", "AvatarEditorService"),
    ("GetOutfitsAsync", "AvatarEditorService"),
    ("GetRecommendedAssets", "AvatarEditorService"),
    ("GetRecommendedAssetsAsync", "AvatarEditorService"),
    ("GetRecommendedBundles", "AvatarEditorService"),
    ("GetRecommendedBundlesAsync", "AvatarEditorService"),
    ("SearchCatalog", "AvatarEditorService"),
    ("SearchCatalogAsync", "AvatarEditorService"),
    ("GetValidationRules", "AvatarCreationService"),
    ("AutoSetupAvatarAsync", "AvatarCreationService"),
    ("GenerateAvatar2DPreviewAsync", "AvatarCreationService"),
    ("GenerateAvatarAsync", "AvatarCreationService"),
    ("GetBatchTokenDetailsAsync", "AvatarCreationService"),
    ("LoadAvatar2DPreviewAsync", "AvatarCreationService"),
    ("LoadGeneratedAvatarAsync", "AvatarCreationService"),
    ("PrepareAvatarForPreviewAsync", "AvatarCreationService"),
    ("PromptCreateAvatarAssetAsync", "AvatarCreationService"),
    ("PromptCreateAvatarAsync", "AvatarCreationService"),
    ("PromptCreateMakeupAsync", "AvatarCreationService"),
    ("PromptSelectAvatarGenerationImageAsync", "AvatarCreationService"),
    ("RequestAvatarGenerationSessionAsync", "AvatarCreationService"),
    ("ValidateUGCAccessoryAsync", "AvatarCreationService"),
    ("ValidateUGCBodyPartAsync", "AvatarCreationService"),
    ("ValidateUGCFullBodyAsync", "AvatarCreationService"),
];

fn class_of(lua: &Lua, r: Ref) -> Option<String> {
    lua.app_data_ref::<World>()?.d().class_of(r).map(|c| c.to_string())
}

pub fn call(lua: &Lua, name: &str, this: Ref, args: &MultiValue) -> Option<mlua::Result<MultiValue>> {
    let class = class_of(lua, this)?;
    if class == "HumanoidDescription" && desc::METHODS.iter().any(|(m, _)| *m == name) {
        return Some(desc::call(lua, name, this, args));
    }
    if class == "AvatarEditorService" && name == "GetAccessoryType" {
        return Some(accessory_type(lua, args));
    }
    if matches!(class.as_str(), "HumanoidRigDescription" | "DigitsRigDescription") {
        if let Some(r) = rig::call(lua, &class, name, this, args) {
            return Some(r);
        }
    }
    if matches!(name, "GetStaticFacialPose" | "SetStaticFacialPose") {
        return Some(face::static_pose(lua, this, name == "SetStaticFacialPose", args));
    }
    None
}

pub fn prop_get(lua: &Lua, r: Ref, class: &str, key: &str) -> mlua::Result<Option<Value>> {
    if class == "HumanoidDescription" && key == "NumberEmotesLoaded" {
        let n = match world(lua)?.d().prop(r, key) {
            Some(Variant::Int32(v)) => v as i64,
            Some(Variant::Int64(v)) => v,
            _ => 0,
        };
        return Ok(Some(crate::lua_int(n)));
    }
    if let Some(v) = props::prop_get(lua, r, class, key)? {
        return Ok(Some(v));
    }
    // A body part's id: its BodyPartDescription's, where it has one
    // (desc::note_body_part_write).
    if class == "HumanoidDescription" && matches!(key, "Head" | "Torso" | "LeftArm" | "RightArm" | "LeftLeg" | "RightLeg") {
        let id = desc::body_part_id(&world(lua)?.d().dom, r, key);
        return Ok(Some(Value::Number(id as f64)));
    }
    if class == "FaceControls" {
        if let Some(v) = face::prop_get(lua, r, key)? {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

pub fn newindex(lua: &Lua, r: Ref, class: &str, key: &str, value: &Value) -> mlua::Result<bool> {
    if props::newindex(lua, r, class, key, value)? {
        return Ok(true);
    }
    // (the property itself is then written as usual)
    if class == "HumanoidDescription" && matches!(key, "Head" | "Torso" | "LeftArm" | "RightArm" | "LeftLeg" | "RightLeg") {
        desc::note_body_part_write(lua, r, key, value)?;
    }
    if class == "FaceControls" && face::newindex(lua, r, key, value)? {
        return Ok(true);
    }
    Ok(false)
}

pub fn write_acts(class: &str, key: &str) -> bool {
    (class == "HumanoidDescription" && matches!(key, "Head" | "Torso" | "LeftArm" | "RightArm" | "LeftLeg" | "RightLeg"))
        || props::write_acts(class, key)
        || (class == "FaceControls" && face::is_control(key))
}

/// AvatarEditorService:GetAccessoryType: the AccessoryType an accessory
/// AvatarAssetType becomes (Hat → Hat, HairAccessory → Hair, …), Unknown
/// for everything else (checked item by item against Studio).
fn accessory_type(lua: &Lua, args: &MultiValue) -> mlua::Result<MultiValue> {
    let it = match args.get(1) {
        None | Some(Value::Nil) => return Err(rt_err("Argument 1 missing or nil")),
        Some(v) => match opt_ud::<crate::ltypes::LEnumItem>(v) {
            Some(e) if e.enum_type == "AvatarAssetType" => e,
            _ => match num(v).and_then(|n| crate::ltypes::LEnumItem::from_value("AvatarAssetType", n as u32)) {
                Some(e) => e,
                None => return Err(rt_err("Unable to cast value to AvatarAssetType")),
            },
        },
    };
    let name = if it.name == "Hat" {
        "Hat"
    } else {
        it.name.strip_suffix("Accessory").unwrap_or("Unknown")
    };
    let item = crate::ltypes::LEnumItem::from_name("AccessoryType", name)
        .or_else(|| crate::ltypes::LEnumItem::from_name("AccessoryType", "Unknown"))
        .ok_or_else(|| rt_err("Enum.AccessoryType missing"))?;
    Ok(MultiValue::from_iter([crate::ltypes::enum_value(lua, item)?]))
}

pub fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_app_data(rig::Fingers::default());
    lua.set_app_data(face::Dirty::default());
    let web_fn = lua.create_function(|_, (method, url, body): (String, String, Option<String>)| {
        Ok(web::start(&method, url, body) as f64)
    })?;
    let poll_fn = lua.create_function(|lua, id: f64| {
        Ok(match web::poll(id as u64) {
            None => MultiValue::from_iter([Value::Boolean(false)]),
            Some(Ok((status, text))) => MultiValue::from_iter([
                Value::Boolean(true),
                Value::Number(status as f64),
                Value::String(lua.create_string(&text)?),
            ]),
            Some(Err(e)) => MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(&e)?)]),
        })
    })?;
    let httperr = lua.create_function(|_, status: f64| Ok(web::http_error(status as u16)))?;
    let uid = lua.create_function(|_, ()| Ok(web::user_id() as f64))?;
    let is_client = lua.create_function(|lua, ()| Ok(world(lua)?.side == Side::Client))?;
    let fire = lua.create_function(|lua, args: MultiValue| {
        let mut it = args.into_iter();
        let inst = it.next().and_then(|v| opt_inst(&v)).ok_or_else(|| rt_err("fire: Instance expected"))?;
        let name = match it.next() {
            Some(Value::String(s)) => s.to_str()?.to_string(),
            _ => return Err(rt_err("fire: event name expected")),
        };
        world(lua)?.fire(inst, &name, it.collect());
        Ok(())
    })?;
    let create = lua.create_function(|lua, class: String| {
        let r = crate::runtime::ext::create_any(lua, &class)?;
        inst_value(lua, r)
    })?;
    let rules_fn: mlua::Function = lua
        .load(include_str!("avatar_rules.luau"))
        .set_name("=roblox_editor.avatar.rules")
        .call(())?;
    let warnf = lua.create_function(|lua, msg: String| {
        world(lua)?.output.push((roblox_editor_core::log::Level::Warn, msg));
        Ok(())
    })?;
    lua.load(concat!(include_str!("core_ui_kit.luau"), include_str!("core_window.luau"), include_str!("avatar_aes.luau")))
        .set_name("=roblox_editor.avatar")
        .call::<()>((web_fn, poll_fn, httperr, uid, is_client, fire, create, rules_fn, warnf))?;
    let fire = lua.create_function(|lua, args: MultiValue| {
        let mut it = args.into_iter();
        let inst = it.next().and_then(|v| opt_inst(&v)).ok_or_else(|| rt_err("fire: Instance expected"))?;
        let name = match it.next() {
            Some(Value::String(s)) => s.to_str()?.to_string(),
            _ => return Err(rt_err("fire: event name expected")),
        };
        world(lua)?.fire(inst, &name, it.collect());
        Ok(())
    })?;
    // Asset loads for ApplyDescription (yielding: Luau polls the worker).
    let load_start = lua.create_function(|_, (id, format, wait): (f64, Option<String>, Option<bool>)| {
        Ok(web::start_asset(id as u64, format, wait == Some(true)) as f64)
    })?;
    let load_poll = lua.create_function(|lua, job: f64| {
        Ok(match web::poll_asset(job as u64) {
            None => MultiValue::from_iter([Value::Boolean(false), Value::Boolean(web::overdue(job as u64))]),
            Some(Err(e)) => MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(&e)?)]),
            Some(Ok(bytes)) => match roblox_editor_core::doc::Document::decode(&bytes) {
                Err(e) => MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(&e)?)]),
                Ok(mut tmp) => {
                    let model = {
                        let mut w = world(lua)?;
                        let dom = &mut w.dm().dom;
                        let model = dom.insert(Ref::none(), rbx_dom_weak::InstanceBuilder::new("Model").with_name("Model"));
                        for c in tmp.root().children().to_vec() {
                            tmp.transfer(c, dom, model);
                        }
                        model
                    };
                    MultiValue::from_iter([inst_value(lua, model)?])
                }
            },
        })
    })?;
    let wrap_deform = lua.create_function(crate::runtime::editable::deform)?;
    let wrap_cage = lua.create_function(crate::runtime::editable::wrap_cage)?;
    let wrap_target = lua.create_function(crate::runtime::editable::wrap_target)?;
    let wrap_prepare = lua.create_function(crate::runtime::editable::prepare)?;
    let wrap_bind = lua.create_function(|lua, (deformer, cage): (Value, Value)| {
        if let Some(d) = opt_inst(&deformer) {
            if let Ok(w) = world(lua) {
                crate::runtime::editable::bind_wrap_deformer(w.d().id, d, opt_inst(&cage));
            }
        }
        Ok(())
    })?;
    // A client's ApplyDescription on a Humanoid the server made: the error
    // Studio's Humanoid::setupApplyDescription raises (a network client,
    // server-created Humanoid), else nil.
    let server_made = lua.create_function(|lua, h: Value| {
        let w = world(lua)?;
        let made = opt_inst(&h).is_some_and(|r| w.side == Side::Client && w.server_humanoids.contains(&r));
        if !made {
            return Ok(None);
        }
        // (FFlagHumanoidApplyDescriptionErrorMessage, off in the player's
        // compiled-in defaults; Roblox's served client flags decide first)
        let newer = roblox_editor_core::client_flags::current()
            .and_then(|f| f.flag("HumanoidApplyDescriptionErrorMessage", 0))
            .unwrap_or_else(|| roblox_editor_core::engine_flags::engine_variable("HumanoidApplyDescriptionErrorMessage") == Some("true"));
        Ok(Some(if newer {
            "Humanoid::ApplyDescription() on a server-created Humanoid can only be called on the server"
        } else {
            "Humanoid::ApplyDescription() can only be called by the backend server"
        }))
    })?;
    let spawn_effect_played = lua.create_function(|lua, plr: Value| {
        let Some(r) = opt_inst(&plr) else { return Ok(()) };
        store_prop(lua, r, "InternalSpawnEffectPlayed", rbx_dom_weak::types::Variant::Bool(true))
    })?;
    let spawn_effects_enabled = lua.create_function(|lua, ()| {
        Ok(world(lua)?.d().spawn_effects_enabled())
    })?;
    let scales_done = lua.create_function(|lua, h: Value| {
        let r = opt_inst(&h);
        world(lua)?.scale_changes.retain(|c| Some(c.0) != r);
        Ok(())
    })?;
    let host_delivers = lua.create_function(|_, ()| Ok(roblox_editor_core::assets::preview_delivery::enabled()))?;
    let mesh_coming = lua.create_function(|_, uri: String| Ok(web::mesh_coming(&uri)))?;
    let (refresh, rescale): (mlua::Function, mlua::Function) = lua
        .load(include_str!("avatar_apply.luau"))
        .set_name("=roblox_editor.avatar.apply")
        .call((
            server_made,
            fire,
            load_start,
            load_poll,
            wrap_deform,
            wrap_bind,
            spawn_effect_played,
            spawn_effects_enabled,
            roblox_editor_core::mech::SPAWN_EFFECT_LIFETIME_S,
            roblox_editor_core::mech::SPAWN_EFFECT_DESTROY_DELAY_S,
            wrap_prepare,
            wrap_cage,
            wrap_target,
            roblox_editor_core::offline::enabled(),
            scales_done,
            lua.create_table_from([("delivers", host_delivers), ("mesh_coming", mesh_coming)])?,
        ))?;
    lua.set_named_registry_value("rs_wrap_deformer_refresh", refresh)?;
    lua.set_named_registry_value("rs_avatar_rescale", rescale)?;
    let place_tree = lua.create_function(|lua, ()| {
        let tree = world(lua)?.d().avatar_rules();
        tree.map_or(Ok(Value::Nil), |r| inst_value(lua, r))
    })?;
    let made = lua.create_function(|lua, h: Value| {
        let w = world(lua)?;
        Ok(opt_inst(&h).is_some_and(|r| w.side == Side::Client && w.server_humanoids.contains(&r)))
    })?;
    let set_collision = lua.create_function(|lua, (h, single, collidable): (Value, bool, bool)| {
        let Some(h) = opt_inst(&h) else { return Ok(()) };
        super::anim::set_collision_rules(lua, h, single, collidable);
        world(lua)?.avatar_colliders |= single;
        Ok(())
    })?;
    let own_clip = lua.create_function(|lua, (model, slot, n): (Value, String, usize)| {
        let w = world(lua)?;
        let clips = opt_inst(&model).and_then(|m| w.own_packs.get(&m)?.get(&slot));
        Ok(clips.and_then(|c| c.get(n.wrapping_sub(1)).cloned()))
    })?;
    let rules: mlua::Table = lua
        .load(include_str!("avatar_place_rules.luau"))
        .set_name("=roblox_editor.avatar.rules")
        .call((place_tree, made, set_collision, own_clip))?;
    lua.set_named_registry_value("rs_avatar_rules_step", rules.get::<mlua::Function>("step")?)?;
    lua.set_named_registry_value("rs_avatar_rules_died", rules.get::<mlua::Function>("died")?)?;
    Ok(())
}

/// The avatar rules at a Humanoid's death, before Died's handlers.
pub(super) fn died(lua: &Lua, humanoid: Ref) -> mlua::Result<()> {
    lua.named_registry_value::<mlua::Function>("rs_avatar_rules_died")?.call(inst_value(lua, humanoid)?)
}

/// Notes a write that resizes a character: one of the Humanoid's scale
/// values, or AutomaticScalingEnabled. The next step resizes it once for all
/// of them (when within the frame Roblox does so is not published).
pub(crate) fn note_scale(w: &mut World, r: Ref, key: rbx_dom_weak::Ustr, before: Option<f64>) {
    static VALUE: std::sync::LazyLock<rbx_dom_weak::Ustr> = std::sync::LazyLock::new(|| rbx_dom_weak::ustr("Value"));
    static AUTOMATIC: std::sync::LazyLock<rbx_dom_weak::Ustr> =
        std::sync::LazyLock::new(|| rbx_dom_weak::ustr("AutomaticScalingEnabled"));
    if key != *VALUE && key != *AUTOMATIC || w.mode == RunMode::Edit {
        return;
    }
    let dom = &w.d().dom;
    let Some(inst) = dom.get_by_ref(r) else { return };
    let (humanoid, name) = if key == *AUTOMATIC {
        (r, "")
    } else if inst.class == "NumberValue"
        && matches!(
            inst.name.as_str(),
            "BodyTypeScale" | "BodyProportionScale" | "BodyWidthScale" | "BodyHeightScale" | "BodyDepthScale" | "HeadScale"
        )
    {
        (inst.parent(), inst.name.as_str())
    } else {
        return;
    };
    if dom.get_by_ref(humanoid).is_none_or(|h| h.class != "Humanoid") {
        return;
    }
    // The server resizes the characters it made; their parts replicate.
    if w.side == Side::Client && w.server_humanoids.contains(&humanoid) {
        return;
    }
    let entry = (humanoid, name.to_string(), before.unwrap_or(0.0));
    if !w.scale_changes.iter().any(|(h, n, _)| (h, n) == (&entry.0, &entry.1)) {
        w.scale_changes.push(entry);
    }
}

fn step_scales(lua: &Lua) -> mlua::Result<()> {
    if world(lua)?.scale_changes.is_empty() {
        return Ok(());
    }
    let mut changes = std::mem::take(&mut world(lua)?.scale_changes);
    let rescale: mlua::Function = lua.named_registry_value("rs_avatar_rescale")?;
    while let Some(humanoid) = changes.first().map(|c| c.0) {
        let old = lua.create_table()?;
        for (h, name, before) in &changes {
            if *h == humanoid {
                old.set(name.as_str(), *before)?;
            }
        }
        changes.retain(|c| c.0 != humanoid);
        let there = world(lua)?.d().exists(humanoid);
        if there {
            rescale.call::<()>((inst_value(lua, humanoid)?, old))?;
        }
    }
    Ok(())
}

pub fn step(lua: &Lua, _dt: f64) -> mlua::Result<()> {
    face::step(lua)?;
    step_scales(lua)?;
    if world(lua).is_ok_and(|w| w.avatar_colliders) {
        let left: bool = lua.named_registry_value::<mlua::Function>("rs_avatar_rules_step")?.call(())?;
        world(lua)?.avatar_colliders = left;
    }
    let doc_id = match world(lua) {
        Ok(w) => w.d().id,
        Err(_) => return Ok(()),
    };
    let dirty = crate::runtime::editable::take_dirty_wrap_deformers(doc_id);
    if !dirty.is_empty() {
        if let Ok(refresh) = lua.named_registry_value::<mlua::Function>("rs_wrap_deformer_refresh") {
            for r in dirty {
                let alive = world(lua).is_ok_and(|w| w.d().exists(r));
                if alive {
                    if let Ok(inst) = inst_value(lua, r) {
                        let _ = refresh.call::<()>(inst);
                    }
                } else {
                    crate::runtime::editable::bind_wrap_deformer(doc_id, r, None);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "avatar_place_rules_tests.rs"]
mod place_rules_tests;

#[cfg(test)]
mod tests {
    use crate::runtime::{RunMode, Runtime, World};
    use rbx_dom_weak::InstanceBuilder;
    use roblox_editor_core::doc::Document;

    #[test]
    fn face_reset_restores_the_classic_decal_and_preserves_dynamic_art() {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let script = d.dom.insert(
            sss,
            InstanceBuilder::new("Script").with_property(
                "Source",
                r#"
local char = Instance.new("Model", workspace)
Instance.new("Part", char).Name = "HumanoidRootPart"
local head = Instance.new("Part", char)
head.Name = "Head"
local hum = Instance.new("Humanoid", char)
hum.RigType = Enum.HumanoidRigType.R6
local face = Instance.new("Decal", head)
face.Name = "face"
face.Texture = "rbxassetid://9001"
local desc = Instance.new("HumanoidDescription")
hum:ApplyDescription(desc)
assert(face.Texture == "rbxassetid://9001")
hum:ApplyDescriptionReset(desc)
assert(head.face == face and face.Texture == "rbxasset://textures/face.png")
assert(face.Face == Enum.NormalId.Front)
Instance.new("FaceControls", head)
face.Texture = "rbxassetid://9002"
hum:ApplyDescriptionReset(desc)
assert(head.face == face and face.Texture == "rbxassetid://9002")
print("face-pass")
"#
                .to_string(),
            ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..20 {
            rt.step(1.0 / 60.0);
        }
        let out = rt.leave().output;
        assert!(out.iter().any(|(_, t)| t.contains("face-pass")), "{out:?}");
    }

    /// Scale values set at runtime resize the body, its accessories and its
    /// height, unless AutomaticScalingEnabled is off.
    #[test]
    fn scale_values_resize_an_r15_body() {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let script = d.dom.insert(
            sss,
            InstanceBuilder::new("Script").with_property(
                "Source",
                r#"
local char = Instance.new("Model")
local function part(name, size)
    local p = Instance.new("Part")
    p.Name, p.Size, p.Anchored, p.Parent = name, size, true, char
    return p
end
local function near(a, b, what)
    assert((a - b).Magnitude < 1e-3, `{what}: {a}, not {b}`)
end
part("HumanoidRootPart", Vector3.new(2, 2, 1))
local torso, head = part("UpperTorso", Vector3.new(2, 1.6, 1)), part("Head", Vector3.new(1.2, 1.2, 1.2))
for i, p in { torso, head } do
    local a = Instance.new("Attachment")
    a.Name, a.Position, a.Parent = "NeckRigAttachment", Vector3.new(0, if i == 1 then 0.8 else -0.6, 0), p
end
local neck = Instance.new("Motor6D")
neck.Name, neck.Part0, neck.Part1, neck.Parent = "Neck", torso, head, head
local hat = Instance.new("Accessory")
local handle = Instance.new("Part")
handle.Name, handle.Size, handle.Parent = "Handle", Vector3.one, hat
local weld = Instance.new("Weld")
weld.Name, weld.Part0, weld.Part1, weld.C1, weld.Parent = "AccessoryWeld", handle, head, CFrame.new(0, 0.6, 0), handle
hat.Parent = char
local h = Instance.new("Humanoid")
h.RigType = Enum.HumanoidRigType.R15
local values = {}
for _, n in { "BodyHeightScale", "BodyWidthScale", "BodyDepthScale", "HeadScale", "BodyTypeScale", "BodyProportionScale" } do
    local v = Instance.new("NumberValue")
    v.Name, v.Value, v.Parent = n, if n:find("Type") or n:find("Proportion") then 0 else 1, h
    values[n] = v
end
h.Parent = char
char.Parent = workspace
task.wait()
near(torso.Size, Vector3.new(2, 1.6, 1), "untouched")
values.BodyHeightScale.Value = 1.5
values.BodyHeightScale.Value = 2
values.HeadScale.Value = 3
task.wait() task.wait()
near(torso.Size, Vector3.new(2, 3.2, 1), "torso")
near(head.Size, Vector3.one * 3.6, "head")
near(neck.C0.Position, Vector3.new(0, 1.6, 0), "neck")
near(neck.C1.Position, Vector3.new(0, -1.8, 0), "neck on the head")
near(handle.Size, Vector3.one * 3, "hat")
near(weld.C1.Position, Vector3.new(0, 1.8, 0), "hat's place")
values.BodyHeightScale.Value = 1
values.HeadScale.Value = 1
task.wait() task.wait()
near(torso.Size, Vector3.new(2, 1.6, 1), "torso back")
near(handle.Size, Vector3.one, "hat back")
h.AutomaticScalingEnabled = false
values.BodyWidthScale.Value = 2
task.wait() task.wait()
near(torso.Size, Vector3.new(2, 1.6, 1), "scaling off")
h.AutomaticScalingEnabled = true
task.wait() task.wait()
near(torso.Size, Vector3.new(4, 1.6, 1), "scaling on again")
h.RigType = Enum.HumanoidRigType.R6
values.BodyWidthScale.Value = 1
task.wait() task.wait()
near(torso.Size, Vector3.new(4, 1.6, 1), "R6 has no scales")
print("scale-pass")
"#
                .to_string(),
            ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..30 {
            rt.step(1.0 / 60.0);
        }
        let out = rt.leave().output;
        assert!(out.iter().any(|(_, t)| t.contains("scale-pass")), "{out:?}");
    }

    /// FaceControls' static pose: a plugin reads, copies and sets it, a game
    /// script lacks the capability (API dump: PluginOrOpenCloud).
    #[test]
    fn static_facial_pose_is_the_plugins() {
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(Document::new_place(), RunMode::Run));
        rt.bind_globals().unwrap();
        let src = r#"
local a, b = Instance.new("FaceControls"), Instance.new("FaceControls")
a.JawDrop, a.LeftEyeClosed, b.Pucker = 0.5, 1, 0.25
local pose = a:GetStaticFacialPose()
assert(pose ~= a and pose.Parent == nil and pose:IsA("FaceControls"))
assert(pose.JawDrop == 0.5 and pose.LeftEyeClosed == 1)
a.JawDrop = 0
assert(pose.JawDrop == 0.5, "a copy")
b:SetStaticFacialPose(pose)
assert(b.JawDrop == 0.5 and b.LeftEyeClosed == 1 and b.Pucker == 0)
assert(not pcall(function() b:SetStaticFacialPose(Instance.new("Folder")) end))
assert(not pcall(function() (b :: any):SetStaticFacialPose() end))
"#;
        let out = rt.lua.load(src).exec();
        assert!(out.is_err_and(|e| e.to_string().contains("PluginOrOpenCloud")), "a game script is refused");
        crate::runtime::security::with_main_identity(&rt.lua, crate::runtime::security::PLUGIN_IDENT, || rt.lua.load(src).exec()).unwrap();
    }

    /// OutfitChanged fires once per apply on each body part a removed Shirt /
    /// Pants covered, and on nothing when an apply leaves the clothing alone.
    #[test]
    fn outfit_changed_fires_on_the_parts_the_clothing_covered() {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let s = d.dom.insert(
            sss,
            InstanceBuilder::new("Script").with_name("T").with_property(
                "Source",
                r##"
local char = Instance.new("Model"); char.Name = "Dummy"
for _, n in {"HumanoidRootPart", "Head", "Torso", "Left Arm", "Right Arm", "Left Leg", "Right Leg"} do
    local p = Instance.new("Part"); p.Name = n; p.Parent = char
end
local h = Instance.new("Humanoid"); h.RigType = Enum.HumanoidRigType.R6; h.Parent = char
char.Parent = workspace
local other = Instance.new("Part", workspace); other.Name = "Torso"
local log = {}
for _, p in {char.Head, char.Torso, char["Left Arm"], char["Right Arm"], char["Left Leg"], char["Right Leg"], char.HumanoidRootPart, other} do
    p.OutfitChanged:Connect(function(...) table.insert(log, p.Name .. ":" .. select("#", ...)) end)
end
local twice = 0
char.Torso.OutfitChanged:Connect(function() twice += 1 end)
local function flush() task.wait(); task.wait() end
-- Nothing applied yet, nothing changed.
flush()
assert(#log == 0, table.concat(log, ","))
-- An apply that leaves the (absent) clothing alone fires nothing.
h:ApplyDescription(Instance.new("HumanoidDescription"))
flush()
assert(#log == 0, "no-op apply fired: " .. table.concat(log, ","))
-- The character wears a Shirt only; a reset to no clothing removes it.
Instance.new("Shirt", char)
h:ApplyDescriptionReset(Instance.new("HumanoidDescription"))
flush()
table.sort(log)
assert(table.concat(log, ",") == "Left Arm:0,Right Arm:0,Torso:0", table.concat(log, ","))
assert(twice == 1, twice)
-- Shirt and Pants together: the torso once, every limb once.
log = {}
Instance.new("Shirt", char); Instance.new("Pants", char)
h:ApplyDescriptionReset(Instance.new("HumanoidDescription"))
flush()
table.sort(log)
assert(table.concat(log, ",") == "Left Arm:0,Left Leg:0,Right Arm:0,Right Leg:0,Torso:0", table.concat(log, ","))
assert(twice == 2, twice)
-- Applying the same (empty) outfit again: nothing to change.
log = {}
h:ApplyDescriptionReset(Instance.new("HumanoidDescription"))
flush()
assert(#log == 0 and twice == 2, table.concat(log, ","))
print("outfit-pass")
"##
                .to_string(),
            ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        for _ in 0..20 {
            rt.step(1.0 / 60.0);
        }
        let out = rt.leave().output;
        assert!(out.iter().any(|(_, t)| t.contains("outfit-pass")), "{out:?}");
    }
}
