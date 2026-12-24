//! What a HumanoidDescription names reaches a preview after the character is there.
use rbx_dom_weak::{types::Variant, ustr};
use roblox_editor_core::{
    assets::preview_delivery,
    doc::{DocKind, Document},
    offline, studio_vfs,
};
use roblox_editor_engine::runtime::Side;
use roblox_editor_player::{game::Game, preview};

const HAT: u64 = 8800000000000401;
const HAIR: u64 = 8800000000000402;
const HEAD: u64 = 8800000000000403;
const WRONG: u64 = 8800000000000404;

fn tick(game: &mut Game, context: &egui::Context, count: usize) {
    for _ in 0..count {
        context.begin_pass(egui::RawInput { focused: true, ..Default::default() });
        game.play_tick(context, 1.0 / 60.0, &mut (), true, false);
        context.end_pass().textures_delta.clear();
    }
}

fn arrives(game: &mut Game, id: u64, file: &str) {
    let mut record = id.to_le_bytes().to_vec();
    record.extend((file.len() as u32).to_le_bytes());
    record.extend(file.as_bytes());
    preview::add_assets(game, 1, &record).unwrap();
}

fn refused(game: &mut Game, id: u64) {
    let no = [preview::ASSET_UNAVAILABLE.as_slice(), &8u32.to_le_bytes(), &id.to_le_bytes()].concat();
    preview::add_assets(game, 1, &no).unwrap();
}

fn accessory(name: &str) -> String {
    format!(
        r#"<roblox version="4"><Item class="Accessory" referent="A"><Properties><string name="Name">{name}</string></Properties>
        <Item class="Part" referent="H"><Properties><string name="Name">Handle</string><Vector3 name="size"><X>1</X><Y>1</Y><Z>1</Z></Vector3></Properties>
        <Item class="SpecialMesh" referent="M"><Properties><string name="Name">Mesh</string></Properties></Item>
        <Item class="Attachment" referent="T"><Properties><string name="Name">HatAttachment</string></Properties></Item></Item></Item></roblox>"#
    )
}

const MESH_HEAD: &str = r#"<roblox version="4"><Item class="MeshPart" referent="H"><Properties><string name="Name">Head</string>
    <Content name="MeshId"><url>rbxassetid://8800000000000409</url></Content></Properties></Item></roblox>"#;

/// The marks that the server's script has set, in order.
fn marks(game: &mut Game, expected: &str) {
    let source = format!(r#"local has = workspace:GetAttribute("Marks"); assert(has == "{expected}", has)"#);
    assert_eq!(game.run_luau(Side::Server, &source), None);
}

#[test]
fn hats_join_a_character_that_is_there_already() {
    offline::enable();
    studio_vfs::trace_preview_misses();
    preview_delivery::enable();
    let mut game = Game::new(None);
    let place = br#"<roblox version="4"><Item class="Workspace" referent="W"><Properties><string name="Name">Workspace</string></Properties></Item></roblox>"#;
    preview::PreviewDocument::decode(DocKind::Place, "test".into(), place.to_vec()).unwrap().install(&mut game);
    let context = egui::Context::default();
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_joined();
    tick(&mut game, &context, 30);
    let script = format!(
        r#"
        local d = Instance.new("HumanoidDescription")
        d.HatAccessory, d.HairAccessory, d.FaceAccessory, d.Head = "{HAT}", "{HAIR}", "{WRONG}", {HEAD}
        d.Shirt, d.HeadColor = 8800000000000405, Color3.new(1, 0, 0)
        local marks = ""
        local function mark(x) marks ..= x; workspace:SetAttribute("Marks", marks) end
        task.spawn(function()
            local made = game.Players:CreateHumanoidModelFromDescription(d, Enum.HumanoidRigType.R6)
            made.Name = "Made"
            made.Parent = workspace
            assert(made.Shirt)
            mark("made ")
        end)
        task.spawn(function()
            local worn = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R6)
            worn.Name = "Worn"
            worn.Parent = workspace
            worn.Humanoid:ApplyDescription(d)
            mark("applied ")
        end)
    "#
    );
    assert_eq!(game.run_luau(Side::Server, &script), None);
    tick(&mut game, &context, 30);
    // Both figures stand there. The script that asked for all of it still waits.
    marks(&mut game, "made ");
    let asked: Vec<u64> = std::iter::from_fn(studio_vfs::next_preview_miss).collect();
    for id in [HAT, HAIR, HEAD, WRONG] {
        assert_eq!(asked.iter().filter(|a| **a == id).count(), 1, "{id} in {asked:?}");
    }

    arrives(&mut game, HAT, &accessory("Hat"));
    refused(&mut game, WRONG);
    tick(&mut game, &context, 10);
    let hat = r#"for _, name in { "Made", "Worn" } do
        local ch = workspace[name]
        assert(ch.Hat.Handle:FindFirstChildWhichIsA("Weld").Part1 == ch.Head, name)
        assert(not ch:FindFirstChild("Hair"))
        assert(ch.Shirt)
    end"#;
    assert_eq!(game.run_luau(Side::Server, hat), None);
    marks(&mut game, "made ");

    // A hat that the game takes off meanwhile stays off.
    assert_eq!(game.run_luau(Side::Server, "workspace.Made.Hat:Destroy()"), None);
    arrives(&mut game, HAIR, &accessory("Hair"));
    arrives(&mut game, HEAD, MESH_HEAD);
    tick(&mut game, &context, 10);
    let rest = r#"assert(not workspace.Made:FindFirstChild("Hat") and workspace.Worn.Hat)
    for _, name in { "Made", "Worn" } do
        local ch = workspace[name]
        assert(ch.Hair.Handle:FindFirstChildWhichIsA("Weld").Part1 == ch.Head, name)
        assert(ch.Head:FindFirstChildOfClass("SpecialMesh").MeshId == "rbxassetid://8800000000000409")
        assert(ch.Head.Color == Color3.new(1, 0, 0))
        local kept = 0
        for _, x in ch.Humanoid:GetChildren() do kept += if x:IsA("HumanoidDescription") then 1 else 0 end
        assert(kept == 1, kept)
    end"#;
    assert_eq!(game.run_luau(Side::Server, rest), None);
    marks(&mut game, "made applied ");
    game.stop_play(&mut ());
}

/// Nexa takes scripts out of an accessory. What pointed to one points to nothing.
#[test]
fn a_model_without_its_script_is_read_with_an_empty_reference() {
    for file in [
        include_bytes!("data/nexa_hat_script_removed.rbxm").as_slice(),
        include_bytes!("data/nexa_hat_script_removed.rbxmx").as_slice(),
    ] {
        let dom = Document::decode(file).unwrap();
        let find = |class: &str| dom.descendants().find(|i| i.class == class);
        assert!(find("Script").is_none());
        let weld = find("Weld").unwrap();
        let part = find("Part").unwrap().referent();
        assert_eq!(weld.properties.get(&ustr("Part0")), Some(&Variant::Ref(part)));
        let other = weld.properties.get(&ustr("Part1"));
        assert!(other.is_none() || matches!(other, Some(Variant::Ref(r)) if r.is_none()), "{other:?}");
    }
}
