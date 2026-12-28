//! Editing and inserting ProceduralModels. The editor and Play share the
//! generator sandbox, validation and commit path in `domains::procedural`.

use glam::Vec3;
use rbx_dom_weak::types::{Attributes, Ref, Variant, Vector3 as RbxVec3};
use rbx_dom_weak::{ustr, InstanceBuilder};

use crate::runtime::Runtime;

/// Regenerate immediately in the editor VM, reporting the generator's error.
pub fn evaluate_in_runtime(rt: &Runtime, r: Ref) -> Result<bool, String> {
    let module: mlua::Table = rt.lua.named_registry_value("procedural_impl").map_err(|e| e.to_string())?;
    let generate: mlua::Function = module.get("generate_in_editor").map_err(|e| e.to_string())?;
    let (ok, error): (bool, String) = generate.call(rt.inst(r)).map_err(|e| e.to_string())?;
    rt.dispatch();
    if error.is_empty() { Ok(ok) } else { Err(error) }
}

/// Inserts a `ProceduralModel` + `ProceduralGeneration` `ModuleScript` + `Dependencies`
/// directly into a `Document` (without needing a running VM yet).
pub fn insert_procedural_model_tree(
    doc: &mut roblox_editor_core::doc::Document,
    parent: Ref,
    name: &str,
    size: Option<Vec3>,
    attributes: Attributes,
    generator_source: &str,
    dependencies: &[(String, String)],
) -> (Ref, Ref) {
    let mut pm = InstanceBuilder::new("ProceduralModel").with_name(name);
    if let Some(sz) = size {
        pm.add_property(ustr("Size"), Variant::Vector3(RbxVec3::new(sz.x, sz.y, sz.z)));
    }
    if attributes.iter().next().is_some() {
        pm.add_property(ustr("Attributes"), Variant::Attributes(attributes));
    }
    let pm_ref = doc.insert(parent, pm);

    let mut gen_mod = InstanceBuilder::new("ModuleScript").with_name("ProceduralGeneration");
    gen_mod.add_property(ustr("Source"), Variant::String(generator_source.to_string()));
    let gen_ref = doc.insert(pm_ref, gen_mod);

    if !dependencies.is_empty() {
        let deps_folder = doc.insert(gen_ref, InstanceBuilder::new("Folder").with_name("Dependencies"));
        for (mod_name, src) in dependencies {
            let mut dep = InstanceBuilder::new("ModuleScript").with_name(mod_name);
            dep.add_property(ustr("Source"), Variant::String(src.clone()));
            doc.insert(deps_folder, dep);
        }
    }

    doc.set_props(
        "Assign ProceduralModel.Generator",
        vec![(pm_ref, ustr("Generator"), Variant::Ref(gen_ref))],
        None,
    );
    (pm_ref, gen_ref)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RunMode, World};
    use roblox_editor_core::doc::Document;

    #[test]
    fn editor_uses_the_generator_sandbox_and_commits_complete_results() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let (model, _) = insert_procedural_model_tree(
            &mut doc,
            ws,
            "House",
            Some(Vec3::splat(4.0)),
            Attributes::new(),
            r#"return { OnGenerate = function(params, target)
                local p = Instance.new("Part")
                p.Name = "Wall"
                p.Size = params.Size
                p.Parent = target
            end }"#,
            &[],
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(doc, RunMode::Edit));
        rt.bind_globals().unwrap();
        assert_eq!(evaluate_in_runtime(&rt, model), Ok(true));
        let old = rt.world_mut().unwrap().d().find_child(model, "GeneratedFolder").unwrap();
        assert_eq!(evaluate_in_runtime(&rt, model), Ok(true));
        let world = rt.leave();
        let d = world.d();
        let new = d.find_child(model, "GeneratedFolder").unwrap();
        assert_ne!(new, old);
        assert!(d.find_named(new, "Wall").is_some());
    }

    #[test]
    fn procedural_model_generates_and_regenerates_atomically() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let pm = d.dom.insert(
            ws,
            InstanceBuilder::new("ProceduralModel")
                .with_name("Crate")
                .with_property("Size", Variant::Vector3(RbxVec3::new(6.0, 4.0, 6.0))),
        );
        let gen = d.dom.insert(
            pm,
            InstanceBuilder::new("ModuleScript")
                .with_name("ProceduralGeneration")
                .with_property(
                    "Source",
                    r#"
local M = {}
M.Attributes = { Color = Color3.fromRGB(200, 120, 60), Planks = 4 }
M.OnGenerate = function(params, target)
    local p = Instance.new("Part")
    p.Name = "Body_" .. tostring(params.Attributes.Planks)
    p.Size = params.Size
    p.Color = params.Attributes.Color
    p.Anchored = true
    p.Parent = target
end
return M
"#
                    .to_string(),
                ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.lua
            .load(
                r#"
local pm = workspace:FindFirstChild("Crate")
local gen = pm:FindFirstChild("ProceduralGeneration")
pm.Generator = gen
assert(pm:ForceGeneration(), pm.GenerationError)
assert(pm.GenerationError == "", "unexpected error: " .. pm.GenerationError)
local folder = pm:FindFirstChild("Generated")
assert(folder and folder.ClassName == "GeneratedFolder", "missing GeneratedFolder")
local body = folder:FindFirstChild("Body_4")
assert(body and body.Size == Vector3.new(6, 4, 6), "unexpected part size")
assert(pm:GetAttribute("Planks") == 4, "default attribute should auto-populate")

-- Update attribute and regenerate
pm:SetAttribute("Planks", 8)
pm.Size = Vector3.new(10, 5, 10)
assert(pm:ForceGeneration(), pm.GenerationError)
assert(pm.GenerationError == "", "regen error: " .. pm.GenerationError)
local folder2 = pm:FindFirstChild("Generated")
assert(folder ~= folder2 and folder.Parent == nil, "the old folder is replaced")
assert(folder2:FindFirstChild("Body_8") ~= nil, "should have regenerated with new attribute")
assert(folder2:FindFirstChild("Body_4") == nil, "old generated folder should be replaced")
assert(folder2:FindFirstChild("Body_8").Size == Vector3.new(10, 5, 10))
"#,
            )
            .exec()
            .unwrap();
        let _ = (pm, gen);
        rt.leave();
    }

    #[test]
    fn procedural_model_rejects_bad_return_values_and_actor_ancestors() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let pm = d
            .dom
            .insert(ws, InstanceBuilder::new("ProceduralModel").with_name("Bad"));
        let gen = d.dom.insert(
            pm,
            InstanceBuilder::new("ModuleScript")
                .with_name("Gen")
                .with_property(
                    "Source",
                    "return { OnGenerate = function() return 42 end }".to_string(),
                ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.lua
            .load(
                r#"
local pm = workspace.Bad
pm.Generator = pm.Gen
assert(not pm:ForceGeneration())
assert(string.find(pm.GenerationError, "returned 1 values", 1, true) ~= nil, pm.GenerationError)
assert(pm.Generated:FindFirstChild("GenerationError"), "only the error placeholder is committed")

local actor = Instance.new("Actor")
actor.Parent = workspace
pm.Parent = actor
local ok = pm:ForceGeneration()
assert(ok == false)
assert(string.find(pm.GenerationError, "inside of an Actor", 1, true) ~= nil, pm.GenerationError)
"#,
            )
            .exec()
            .unwrap();
        let _ = (pm, gen);
        rt.leave();
    }

    #[test]
    fn procedural_model_supports_geometry_service_csg_subtract_and_union() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let src = r#"
local GeometryService = game:GetService("GeometryService")
local M = {}
M.OnGenerate = function(parameters, target)
    local outer = Instance.new("Part")
    outer.Size = Vector3.new(4, 4, 4)
    outer.Position = Vector3.new(0, 2, 0)
    local hole = Instance.new("Part")
    hole.Size = Vector3.new(2, 5, 2)
    hole.Position = Vector3.new(0, 2, 0)
    local okSub, subs = pcall(function()
        return GeometryService:SubtractAsync(outer, {hole}, {
            SplitApart = false,
            CollisionFidelity = Enum.CollisionFidelity.Box,
        })
    end)
    assert(okSub and subs and #subs == 1, "SubtractAsync failed: " .. tostring(subs))
    local hollow = subs[1]
    hollow.Name = "HollowBox"

    local cap = Instance.new("Part")
    cap.Size = Vector3.new(4, 1, 4)
    cap.Position = Vector3.new(0, 4.5, 0)
    local okUnion, unions = pcall(function()
        return GeometryService:UnionAsync(hollow, {cap}, {
            SplitApart = false,
            CollisionFidelity = Enum.CollisionFidelity.Box,
        })
    end)
    assert(okUnion and unions and #unions == 1, "UnionAsync failed: " .. tostring(unions))
    local combined = unions[1]
    combined.Name = "HollowWithCap"
    combined.Parent = target
end
return M
"#;
        let (pm, _gen) = insert_procedural_model_tree(
            &mut d,
            ws,
            "HollowCsgModel",
            Some(Vec3::new(4.0, 4.0, 4.0)),
            Attributes::new(),
            src,
            &[],
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        assert_eq!(evaluate_in_runtime(&rt, pm), Ok(true));
        rt.lua
            .load(
                r#"
local pm = workspace.HollowCsgModel
assert(pm.GenerationError == "", pm.GenerationError)
local folder = pm:FindFirstChild("Generated")
assert(folder ~= nil, "missing GeneratedFolder")
local u = folder:FindFirstChild("HollowWithCap")
assert(u ~= nil and u:IsA("PartOperation"), "expected UnionOperation in GeneratedFolder")
"#,
            )
            .exec()
            .unwrap();
        rt.leave();
    }
}
