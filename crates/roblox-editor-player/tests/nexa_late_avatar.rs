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
        game.poll_assets();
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

const TRIANGLE: &str = "version 1.00\n1\n[-1,0,0][0,0,1][0,0,0][1,0,0][0,0,1][1,0,0][0,1,0][0,0,1][0,1,0]";

/// The mesh of `limb`, and the one of `MESH_HEAD`.
fn meshes_arrive(game: &mut Game) {
    for id in [8800000000000439, 8800000000000409] {
        arrives(game, id, TRIANGLE);
    }
}

/// Bind the guard first so it drops last. Dropping the game removes its
/// files from the process-wide VFS, including mesh IDs the next test reuses.
fn open() -> (std::sync::MutexGuard<'static, ()>, Game, egui::Context) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    offline::enable();
    studio_vfs::trace_preview_misses();
    preview_delivery::enable();
    let mut game = Game::new(None);
    let place = br#"<roblox version="4"><Item class="Workspace" referent="W"><Properties><string name="Name">Workspace</string></Properties>
        <Item class="Part" referent="B"><Properties><string name="Name">Baseplate</string><bool name="Anchored">true</bool><Vector3 name="size"><X>200</X><Y>4</Y><Z>200</Z></Vector3></Properties></Item></Item></roblox>"#;
    preview::PreviewDocument::decode(DocKind::Place, "test".into(), place.to_vec()).unwrap().install(&mut game);
    game.fixed_dt = Some(1.0 / 60.0);
    (one, game, egui::Context::default())
}

#[track_caller]
fn server(game: &mut Game, code: &str) {
    assert_eq!(game.run_luau(Side::Server, code), None);
}

fn warnings(game: &Game, id: u64) -> Vec<&str> {
    let id = id.to_string();
    game.log.iter().map(|l| l.text.as_str()).filter(|t| t.contains("ApplyDescription") && t.contains(&id)).collect()
}

#[test]
fn hats_join_a_character_that_is_there_already() {
    let (_one, mut game, context) = open();
    game.start_play_joined();
    tick(&mut game, &context, 30);
    let script = format!(
        r#"
        local d = Instance.new("HumanoidDescription")
        d.HatAccessory, d.HairAccessory, d.FaceAccessory, d.Head = "{HAT}", "{HAIR}", "{WRONG}", {HEAD}
        d.Shirt, d.HeadColor = 8800000000000405, Color3.new(1, 0, 0)
        task.spawn(function()
            local made = game.Players:CreateHumanoidModelFromDescription(d, Enum.HumanoidRigType.R6)
            made.Name = "Made"
            made.Parent = workspace
        end)
        task.spawn(function()
            local worn = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R6)
            worn.Name = "Worn"
            worn.Parent = workspace
            worn.Humanoid:ApplyDescription(d)
            workspace:SetAttribute("Applied", true)
        end)
    "#
    );
    server(&mut game, &script);
    tick(&mut game, &context, 30);
    // The script that asked for a dressed figure has none yet, as in Studio.
    let waits = "assert(not workspace:FindFirstChild('Made') and not workspace:GetAttribute('Applied'))";
    server(&mut game, waits);
    let asked: Vec<u64> = std::iter::from_fn(studio_vfs::next_preview_miss).collect();
    for id in [HAT, HAIR, HEAD, WRONG] {
        assert_eq!(asked.iter().filter(|a| **a == id).count(), 1, "{id} in {asked:?}");
    }

    arrives(&mut game, HAT, &accessory("Hat"));
    refused(&mut game, WRONG);
    tick(&mut game, &context, 10);
    server(
        &mut game,
        r#"local ch = workspace.Worn
        assert(ch.Hat.Handle:FindFirstChildWhichIsA("Weld").Part1 == ch.Head)
        assert(ch.Shirt and not ch:FindFirstChild("Hair"))"#,
    );
    server(&mut game, waits);

    // A hat that the game takes off meanwhile stays off.
    server(&mut game, "workspace.Worn.Hat:Destroy()");
    arrives(&mut game, HAIR, &accessory("Hair"));
    arrives(&mut game, HEAD, MESH_HEAD);
    meshes_arrive(&mut game);
    tick(&mut game, &context, 10);
    server(
        &mut game,
        r#"assert(workspace:GetAttribute("Applied") and workspace.Made.Hat and not workspace.Worn:FindFirstChild("Hat"))
        for _, name in { "Made", "Worn" } do
            local ch = workspace[name]
            assert(ch.Hair.Handle:FindFirstChildWhichIsA("Weld").Part1 == ch.Head, name)
            assert(ch.Head:FindFirstChildOfClass("SpecialMesh").MeshId == "rbxassetid://8800000000000409")
            assert(ch.Head.Color == Color3.new(1, 0, 0) and ch.Shirt)
            local kept = 0
            for _, x in ch.Humanoid:GetChildren() do kept += if x:IsA("HumanoidDescription") then 1 else 0 end
            assert(kept == 1, kept)
        end"#,
    );
    assert_eq!(warnings(&game, WRONG).len(), 1);
    game.stop_play(&mut ());
}

/// A file that the host never answers for: a script waits 20 seconds for it.
#[test]
fn a_script_goes_on_without_a_file_that_got_lost() {
    const LOST: u64 = 8800000000000411;
    let (_one, mut game, context) = open();
    game.start_play_joined();
    tick(&mut game, &context, 30);
    server(
        &mut game,
        &format!(
            r#"local d = Instance.new("HumanoidDescription")
            d.HatAccessory = "{LOST}"
            task.spawn(function()
                local made = game.Players:CreateHumanoidModelFromDescription(d, Enum.HumanoidRigType.R15)
                made.Name = "Made"
                made.Parent = workspace
            end)"#
        ),
    );
    let asked = std::time::Instant::now();
    while game.run_luau(Side::Server, "assert(workspace.Made)").is_some() {
        assert!(asked.elapsed().as_secs() < 40, "it waits without an end");
        tick(&mut game, &context, 1);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!((19..30).contains(&asked.elapsed().as_secs()), "{:?}", asked.elapsed());
    let said = format!("Humanoid::ApplyDescription() asset {LOST} has not come yet");
    let warned = warnings(&game, LOST);
    assert!(warned.len() == 1 && warned[0].contains(&said), "{warned:?}");

    // It was only slow after all.
    arrives(&mut game, LOST, &accessory("Late"));
    tick(&mut game, &context, 10);
    server(&mut game, "assert(workspace.Made.Late.Handle:FindFirstChildWhichIsA('Weld').Part1 == workspace.Made.Head)");
    game.stop_play(&mut ());
}

/// The server dresses a player, who plays meanwhile. Whoever is there or comes
/// while the hat is still missing sees it, once.
#[test]
fn every_player_sees_a_late_hat_once() {
    const HAT: u64 = 8800000000000421;
    let (_one, mut game, context) = open();
    game.start_play_multi_joined(1);
    tick(&mut game, &context, 30);
    server(
        &mut game,
        &format!(
            r#"local d = Instance.new("HumanoidDescription")
            d.HatAccessory = "{HAT}"
            local p = game.Players:GetPlayers()[1]
            _G.finished, _G.loaded = 0, 0
            p.CharacterAppearanceLoaded:Connect(function(ch)
                _G.loaded += 1
                assert(ch:FindFirstChild("LateHat") and p:HasAppearanceLoaded(), "it fired before the hat was on")
                ch:SetAttribute("Complete", true)
            end)
            p.CharacterAdded:Connect(function(ch)
                ch:WaitForChild("Humanoid").ApplyDescriptionFinished:Connect(function() _G.finished += 1 end)
            end)
            task.spawn(function()
                p:LoadCharacterWithHumanoidDescription(d)
                p.Character:SetAttribute("Dressed", true)
            end)"#
        ),
    );
    tick(&mut game, &context, 30);
    let look = |hats: usize| {
        format!(
            r#"local ch = game.Players.Player1.Character
            assert(ch, "no character")
            assert(ch:GetAttribute("Dressed"), "still waiting")
            assert(ch.Humanoid.Health > 0)
            local n = 0
            for _, x in ch:GetDescendants() do if x:IsA("Accessory") then n += 1 end end
            assert(n == {hats}, n)
            if n == 1 then assert(ch.LateHat.Handle:FindFirstChildWhichIsA("Weld").Part1 == ch.Head) end"#
        )
    };
    server(&mut game, &look(0));
    assert_eq!(game.run_luau_client(0, &look(0)), None);
    server(&mut game, "assert(_G.loaded == 0 and not game.Players.Player1:HasAppearanceLoaded(), _G.loaded)");
    let guest = game.add_play_client(&mut ()).unwrap();
    tick(&mut game, &context, 60);
    assert_eq!(game.run_luau_client(guest, &look(0)), None);

    arrives(&mut game, HAT, &accessory("LateHat"));
    tick(&mut game, &context, 30);
    let later = game.add_play_client(&mut ()).unwrap();
    tick(&mut game, &context, 60);
    server(&mut game, &look(1));
    server(&mut game, "assert(_G.finished == 1 and _G.loaded == 1 and game.Players.Player1.Character:GetAttribute('Complete'), `{_G.finished} {_G.loaded}`)");
    for client in [0, guest, later] {
        assert_eq!(game.run_luau_client(client, &look(1)), None, "client {client}");
    }
    game.stop_play(&mut ());
}

fn limb(parts: &[(&str, [f32; 3], &[(&str, [f32; 3])])]) -> String {
    let xyz = |v: &[f32; 3]| format!("<X>{}</X><Y>{}</Y><Z>{}</Z>", v[0], v[1], v[2]);
    let turn = "<R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22>";
    let mut out = r#"<roblox version="4"><Item class="Folder" referent="F"><Properties><string name="Name">R15ArtistIntent</string></Properties>"#.to_string();
    for (name, size, attachments) in parts {
        out += &format!(r#"<Item class="MeshPart" referent="{name}"><Properties><string name="Name">{name}</string><Vector3 name="size">{}</Vector3><Content name="MeshId"><url>rbxassetid://8800000000000439</url></Content></Properties>"#, xyz(size));
        for (at, place) in *attachments {
            out += &format!(r#"<Item class="Attachment" referent="{name}{at}"><Properties><string name="Name">{at}</string><CoordinateFrame name="CFrame">{}{turn}</CoordinateFrame></Properties></Item>"#, xyz(place));
        }
        out += "</Item>";
    }
    out + "</Item></roblox>"
}

/// The model of a limb only names its mesh. A character keeps the body it has
/// until the meshes of all its new limbs are here, and then changes at once.
#[test]
fn a_body_changes_in_one_step_when_its_meshes_are_here() {
    const TORSO: u64 = 8800000000000471;
    const ARM: u64 = 8800000000000472;
    const TORSO_MESH: u64 = 8800000000000473;
    const ARM_MESH: u64 = 8800000000000474;
    let (_one, mut game, context) = open();
    game.start_play_multi_joined(1);
    tick(&mut game, &context, 30);
    server(
        &mut game,
        &format!(
            r#"local d = Instance.new("HumanoidDescription")
            d.Torso, d.RightArm = {TORSO}, {ARM}
            local ch = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
            ch.Name = "Worn"
            ch.Parent = workspace
            task.spawn(function() ch.Humanoid:ApplyDescription(d) end)
            task.spawn(function() game.Players.Player1:LoadCharacterWithHumanoidDescription(d) end)"#
        ),
    );
    // Dressed once more in the same while nothing has come: the limbs that its
    // description names already are still to be put on.
    tick(&mut game, &context, 10);
    server(&mut game, "local h = workspace.Worn.Humanoid task.spawn(function() h:ApplyDescription(h:GetAppliedDescription()) end)");
    let new = |count: usize| {
        format!(
            r#"for _, ch in {{ workspace.Worn, game.Players.Player1.Character }} do
                local n = 0
                for _, name in {{ "UpperTorso", "LowerTorso", "RightUpperArm", "RightLowerArm", "RightHand" }} do
                    n += if ch[name].MeshId:find("880000000000047") then 1 else 0
                end
                assert(n == {count}, `{{ch}}: {{n}} of its limbs are new`)
            end"#
        )
    };
    let torso = limb(&[
        ("UpperTorso", [2.0, 1.6, 1.0], &[("WaistRigAttachment", [0.0, -0.8, 0.0]), ("NeckRigAttachment", [0.0, 0.8, 0.0]), ("LeftShoulderRigAttachment", [-1.0, 0.6, 0.0]), ("RightShoulderRigAttachment", [1.0, 0.6, 0.0])]),
        ("LowerTorso", [2.0, 0.4, 1.0], &[("RootRigAttachment", [0.0, -0.2, 0.0]), ("WaistRigAttachment", [0.0, 0.2, 0.0]), ("LeftHipRigAttachment", [-0.5, -0.2, 0.0]), ("RightHipRigAttachment", [0.5, -0.2, 0.0])]),
    ]);
    let arm = limb(&[
        ("RightUpperArm", [1.0, 1.2, 1.0], &[("RightShoulderRigAttachment", [-0.5, 0.4, 0.0]), ("RightElbowRigAttachment", [0.0, -0.4, 0.0])]),
        ("RightLowerArm", [1.0, 1.2, 1.0], &[("RightElbowRigAttachment", [0.0, 0.3, 0.0]), ("RightWristRigAttachment", [0.0, -0.6, 0.0])]),
        ("RightHand", [1.0, 0.4, 1.0], &[("RightWristRigAttachment", [0.0, 0.1, 0.0]), ("RightGripAttachment", [0.0, -0.1, 0.0])]),
    ]);
    let with = |file: &str, mesh: u64| file.replace("8800000000000439", &mesh.to_string());
    let mut asked = Vec::new();
    for (id, file) in [(TORSO, with(&torso, TORSO_MESH)), (ARM, with(&arm, ARM_MESH)), (TORSO_MESH, TRIANGLE.into())] {
        asked.extend(std::iter::from_fn(studio_vfs::next_preview_miss));
        arrives(&mut game, id, &file);
        for _ in 0..10 {
            tick(&mut game, &context, 1);
            server(&mut game, &new(0));
            assert_eq!(game.run_luau_client(0, &new(0)), None);
        }
    }
    asked.extend(std::iter::from_fn(studio_vfs::next_preview_miss));
    assert_eq!(asked.iter().filter(|a| [TORSO_MESH, ARM_MESH].contains(a)).count(), 2, "{asked:?}");
    arrives(&mut game, ARM_MESH, TRIANGLE);
    for _ in 0..10 {
        tick(&mut game, &context, 1);
        if game.run_luau(Side::Server, &new(0)).is_some() {
            server(&mut game, &new(5));
        }
        if game.run_luau_client(0, &new(0)).is_some() {
            assert_eq!(game.run_luau_client(0, &new(5)), None);
        }
    }
    server(&mut game, &new(5));
    assert_eq!(game.run_luau_client(0, &new(5)), None);
    game.stop_play(&mut ());
}

/// Limbs and layered clothing that come one by one, in the worst order, end as
/// the figure whose files were all there.
#[test]
fn a_figure_dressed_piece_by_piece_is_the_figure_dressed_at_once() {
    const TORSO: u64 = 8800000000000431;
    const ARM: u64 = 8800000000000432;
    const HEAD: u64 = 8800000000000433;
    const JACKET: u64 = 8800000000000434;
    const HAT: u64 = 8800000000000435;
    let (_one, mut game, context) = open();
    game.start_play_joined();
    tick(&mut game, &context, 30);
    let both = |piece: &str, apply: &str| {
        format!(
            r#"local d = Instance.new("HumanoidDescription")
            d.Torso, d.RightArm, d.Head = {TORSO}, {ARM}, {HEAD}
            d.HeightScale, d.WidthScale, d.HeadScale, d.BodyTypeScale = 1.05, 0.8, 0.95, 0.4
            d.TorsoColor, d.RightArmColor, d.HeadColor = Color3.new(1, 0, 0), Color3.new(0, 1, 0), Color3.new(0, 0, 1)
            d:SetAccessories({{
                {{ AssetId = {JACKET}, AccessoryType = Enum.AccessoryType.Jacket, IsLayered = true, Order = 3, Puffiness = 0.5 }},
                {{ AssetId = {HAT}, AccessoryType = Enum.AccessoryType.Hat, IsLayered = false, Position = Vector3.new(0, 0.2, 0.1), Rotation = Vector3.new(0, 30, 0), Scale = Vector3.new(1.2, 1, 1) }},
            }}, true)
            task.spawn(function()
                local made = game.Players:CreateHumanoidModelFromDescription(d, Enum.HumanoidRigType.R15)
                made.Name = "{piece}"
                made.Parent = workspace
            end)
            task.spawn(function()
                local worn = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
                worn.Name = "{apply}"
                worn.Parent = workspace
                worn.Humanoid:ApplyDescription(d)
                worn:SetAttribute("Applied", true)
            end)"#
        )
    };
    server(&mut game, &both("PiecesMade", "PiecesWorn"));
    tick(&mut game, &context, 10);
    let jacket = accessory("Jacket").replace("HatAttachment", "BodyFrontAttachment").replace(
        r#"<Item class="SpecialMesh" referent="M"><Properties><string name="Name">Mesh</string></Properties></Item>"#,
        r#"<Item class="WrapLayer" referent="M"><Properties><string name="Name">Wrap</string></Properties></Item>"#,
    );
    let torso = limb(&[
        ("UpperTorso", [2.2, 1.8, 1.1], &[
            ("WaistRigAttachment", [0.0, -0.9, 0.0]),
            ("NeckRigAttachment", [0.0, 0.9, 0.05]),
            ("LeftShoulderRigAttachment", [-1.1, 0.6, 0.0]),
            ("RightShoulderRigAttachment", [1.1, 0.6, 0.0]),
            ("BodyFrontAttachment", [0.0, -0.1, -0.6]),
        ]),
        ("LowerTorso", [2.1, 0.5, 1.1], &[
            ("RootRigAttachment", [0.0, -0.2, 0.0]),
            ("WaistRigAttachment", [0.0, 0.25, 0.0]),
            ("LeftHipRigAttachment", [-0.5, -0.2, 0.0]),
            ("RightHipRigAttachment", [0.5, -0.2, 0.0]),
        ]),
    ]);
    let arm = limb(&[
        ("RightUpperArm", [0.9, 1.3, 0.9], &[("RightShoulderRigAttachment", [-0.4, 0.5, 0.0]), ("RightElbowRigAttachment", [0.0, -0.4, 0.0])]),
        ("RightLowerArm", [0.9, 1.2, 0.9], &[("RightElbowRigAttachment", [0.0, 0.3, 0.0]), ("RightWristRigAttachment", [0.0, -0.6, 0.0])]),
        ("RightHand", [0.9, 0.4, 0.9], &[("RightWristRigAttachment", [0.0, 0.1, 0.0]), ("RightGripAttachment", [0.0, -0.1, 0.0])]),
    ]);
    let head = MESH_HEAD.replace(
        "</Item></roblox>",
        r#"<Item class="Attachment" referent="N"><Properties><string name="Name">NeckRigAttachment</string><Vector3 name="Position"><X>0</X><Y>-0.6</Y><Z>0</Z></Vector3></Properties></Item>
        <Item class="Attachment" referent="T"><Properties><string name="Name">HatAttachment</string></Properties></Item></Item></roblox>"#,
    );
    for (id, file) in [(HAT, accessory("Hat")), (JACKET, jacket), (ARM, arm), (HEAD, head), (TORSO, torso)] {
        server(&mut game, "assert(not workspace:FindFirstChild('PiecesMade') and not workspace.PiecesWorn:GetAttribute('Applied'))");
        arrives(&mut game, id, &file);
        tick(&mut game, &context, 10);
    }
    meshes_arrive(&mut game);
    tick(&mut game, &context, 10);
    server(&mut game, &both("WholeMade", "WholeWorn"));
    tick(&mut game, &context, 10);
    server(
        &mut game,
        r#"
        local function look(ch)
            local out, ref = {}, function(x) return if x then x.Name else "none" end
            local function v3(v) return (string.format("%.3f %.3f %.3f", v.X, v.Y, v.Z):gsub("-0%.000", "0.000")) end
            local function cf(c) return v3(c.Position) .. " / " .. v3(c.LookVector) .. " / " .. v3(c.UpVector) end
            for _, x in ch:GetDescendants() do
                local s = x:GetFullName():gsub("^Workspace%.%a+%.", "") .. " " .. x.ClassName .. " "
                if x:IsA("BasePart") then
                    s ..= v3(x.Size) .. " | " .. tostring(x.Color) .. " | " .. cf(ch.HumanoidRootPart.CFrame:ToObjectSpace(x.CFrame))
                elseif x:IsA("JointInstance") then
                    s ..= ref(x.Part0) .. " " .. ref(x.Part1) .. " | " .. cf(x.C0) .. " | " .. cf(x.C1)
                elseif x:IsA("Attachment") then
                    s ..= cf(x.CFrame)
                elseif x:IsA("ValueBase") then
                    s ..= if typeof(x.Value) == "Vector3" then v3(x.Value) else tostring(x.Value)
                elseif x:IsA("WrapLayer") then
                    s ..= x.Order .. " " .. x.Puffiness .. " " .. tostring(x.Enabled)
                elseif x:IsA("DataModelMesh") then
                    s ..= v3(x.Scale) .. " " .. v3(x.Offset)
                elseif x:IsA("Humanoid") then
                    s ..= string.format("%.3f", x.HipHeight)
                end
                -- (a new limb leaves the shoulder's old one on its neighbour,
                -- whichever of the two that is)
                if x.Name ~= "JointRotation" or not table.find(out, s) then table.insert(out, s) end
            end
            table.sort(out)
            return out
        end
        for _, how in { "Made", "Worn" } do
            local a, b = look(workspace["Pieces" .. how]), look(workspace["Whole" .. how])
            local seen, wrong = {}, {}
            for _, s in b do seen[s] = (seen[s] or 0) + 1 end
            for _, s in a do
                if (seen[s] or 0) > 0 then seen[s] -= 1 else table.insert(wrong, "pieces: " .. s) end
            end
            for s, n in seen do if n > 0 then table.insert(wrong, "whole:  " .. s) end end
            table.sort(wrong)
            for _, line in wrong do warn("differs", how, line) end
            local ch = workspace["Whole" .. how]
            assert(ch.Hat.Handle.AccessoryWeld.Part1 == ch.Head and ch.Jacket.Handle.AccessoryWeld.Part1 == ch.UpperTorso and ch.RightHand.Color == Color3.new(0, 1, 0) and ch.UpperTorso.Size.X < 2.2)
        end"#,
    );
    let differs: Vec<&str> = game.log.iter().map(|l| l.text.as_str()).filter(|t| t.contains("differs")).collect();
    assert!(differs.is_empty(), "{}", differs.join("\n"));
    game.stop_play(&mut ());
}

/// The rules of a place hold for a player's hats and limbs that come later, and
/// for a hat that they changed by the limbs from before.
#[test]
fn the_rules_of_a_place_follow_what_comes_late() {
    let (_one, mut game, context) = open();
    meshes_arrive(&mut game);
    game.start_play_multi_joined(1);
    tick(&mut game, &context, 30);
    for (method, first) in [("Remove", 8800000000000441), ("Scale", 8800000000000451)] {
        let [torso, tall, huge]: [u64; 3] = [first, first + 1, first + 2];
        let load = format!(
            r#"local d = Instance.new("HumanoidDescription")
            d.Torso, d.HatAccessory, d.UseAvatarSettings = {torso}, "{tall},{huge}", true
            local rules = Instance.new("AvatarRules", d)
            local hats = Instance.new("AvatarAccessoryRules", rules)
            hats.AccessoryMode = Enum.AvatarSettingsAccessoryMode.CustomLimit
            hats.LimitMethod = Enum.AvatarSettingsAccessoryLimitMethod.{method}
            hats.LimitBounds = Vector3.new(100, 20, 100)
            local body = Instance.new("AvatarCollisionRules", rules)
            body.CollisionMode = Enum.AvatarSettingsCollisionMode.SingleCollider
            body.SingleColliderSize = Vector3.new(2, 4, 2)
            body.TouchAndQueryDetectionMode = Enum.AvatarSettingsTouchAndQueryDetectionMode.UseCollider
            local p = game.Players:GetPlayers()[1]
            task.spawn(function() p:LoadCharacterWithHumanoidDescription(d) end)"#
        );
        let look = r#"
            local ch, out = game.Players:GetPlayers()[1].Character, {}
            local function v3(v) return (string.format("%.3f %.3f %.3f", v.X, v.Y, v.Z):gsub("-0%.000", "0.000")) end
            for _, x in ch:GetDescendants() do
                if x:IsA("BasePart") then
                    local s = `{x.Parent == ch and "" or x.Parent.Name} {x.Name} {v3(x.Size)} {x.CanCollide} {x.CanTouch} {x.CanQuery} {x.Massless}`
                    for _, w in x:GetChildren() do
                        if w.ClassName == "Weld" then s ..= ` {w.Name} {w.Part1} {v3(w.C0.Position)} {v3(w.C1.Position)}` end
                    end
                    table.insert(out, s)
                end
            end
            table.sort(out)
            table.insert(out, string.format("hip %.3f", ch.Humanoid.HipHeight))
            assert(ch.Humanoid.Health > 0, "dead")
        "#;
        server(&mut game, &load);
        tick(&mut game, &context, 30);
        let hat = |name: &str, height: u32| {
            accessory(name).replace("<X>1</X><Y>1</Y><Z>1</Z>", &format!("<X>1</X><Y>{height}</Y><Z>1</Z>"))
        };
        arrives(&mut game, tall, &hat("Tall", 3));
        tick(&mut game, &context, 10);
        server(
            &mut game,
            &format!(
                r#"{look}
                local hat = ch:FindFirstChild("Tall")
                if "{method}" == "Remove" then assert(not hat) else assert(hat.Handle.Size.Y < 2.9 and not hat.Handle.CanTouch) end
                _G.collider = ch.CollisionPart"#
            ),
        );
        let long = limb(&[
            ("UpperTorso", [2.0, 6.0, 1.0], &[
                ("WaistRigAttachment", [0.0, -3.0, 0.0]),
                ("NeckRigAttachment", [0.0, 3.0, 0.0]),
                ("LeftShoulderRigAttachment", [-1.0, 2.6, 0.0]),
                ("RightShoulderRigAttachment", [1.0, 2.6, 0.0]),
            ]),
        ]);
        arrives(&mut game, torso, &long);
        tick(&mut game, &context, 10);
        server(&mut game, "local ch = game.Players:GetPlayers()[1].Character assert(ch.Tall.Handle.Size.Y > 2.9 and ch.UpperTorso.Size.Y > 5)");
        arrives(&mut game, huge, &hat("Huge", 40));
        tick(&mut game, &context, 10);
        server(&mut game, &format!("{look} _G.late = out"));
        server(&mut game, &load);
        tick(&mut game, &context, 30);
        server(
            &mut game,
            &format!(
                r#"{look}
                local huge = ch:FindFirstChild("Huge")
                assert(if "{method}" == "Remove" then not huge else huge.Handle.Size.Y < 39, "the limit does not hold")
                for i = 1, math.max(#out, #_G.late) do
                    if out[i] ~= _G.late[i] then warn("differs", "{method}", "late:", _G.late[i], "at once:", out[i]) end
                end"#
            ),
        );
    }
    let differs: Vec<&str> = game.log.iter().map(|l| l.text.as_str()).filter(|t| t.contains("differs")).collect();
    assert!(differs.is_empty(), "{}", differs.join("\n"));
    game.stop_play(&mut ());
}

/// What a game fastened itself, or took off, stays so when a limb comes late.
#[test]
fn a_late_limb_leaves_the_accessories_of_a_game_alone() {
    const ARM: u64 = 8800000000000461;
    let (_one, mut game, context) = open();
    game.start_play_joined();
    tick(&mut game, &context, 30);
    server(
        &mut game,
        &format!(
            r#"local ch = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
            ch.Name = "Worn"
            ch.Parent = workspace
            local function hat(name, at)
                local a = Instance.new("Accessory")
                a.Name = name
                local handle = Instance.new("Part", a)
                handle.Name, handle.Size = "Handle", Vector3.one
                Instance.new("Attachment", handle).Name = at
                ch.Humanoid:AddAccessory(a)
                return handle
            end
            hat("Plain", "HatAttachment")
            hat("OnTheArm", "RightGripAttachment")
            hat("TakenOff", "HatAttachment").AccessoryWeld:Destroy()
            local h = hat("Glued", "HatAttachment")
            h.AccessoryWeld:Destroy()
            local w = Instance.new("WeldConstraint", h)
            w.Part0, w.Part1 = h, ch.Head
            h = hat("Rigid", "HatAttachment")
            h.AccessoryWeld:Destroy()
            local r = Instance.new("RigidConstraint", h)
            r.Attachment0, r.Attachment1 = h.HatAttachment, ch.Head.HatAttachment
            _G.hand = ch.RightHand
            local d = ch.Humanoid:GetAppliedDescription()
            d.RightArm = {ARM}
            task.spawn(function() ch.Humanoid:ApplyDescription(d) end)"#
        ),
    );
    tick(&mut game, &context, 10);
    let arm = limb(&[
        ("RightUpperArm", [0.9, 1.3, 0.9], &[("RightShoulderRigAttachment", [-0.4, 0.5, 0.0]), ("RightElbowRigAttachment", [0.0, -0.4, 0.0])]),
        ("RightLowerArm", [0.9, 1.2, 0.9], &[("RightElbowRigAttachment", [0.0, 0.3, 0.0]), ("RightWristRigAttachment", [0.0, -0.6, 0.0])]),
        ("RightHand", [0.9, 0.4, 0.9], &[("RightWristRigAttachment", [0.0, 0.1, 0.0]), ("RightGripAttachment", [0.0, -0.1, 0.0])]),
    ]);
    arrives(&mut game, ARM, &arm);
    meshes_arrive(&mut game);
    tick(&mut game, &context, 10);
    server(
        &mut game,
        r#"local ch = workspace.Worn
        assert(ch.RightHand ~= _G.hand, "the arm did not come")
        for name, on in { Plain = "Head", OnTheArm = "RightHand", TakenOff = "", Glued = "", Rigid = "" } do
            local welds = {}
            for _, x in ch[name].Handle:GetChildren() do if x:IsA("JointInstance") then table.insert(welds, x.Part1) end end
            assert(#welds == (if on == "" then 0 else 1) and (on == "" or welds[1] == ch[on]), name)
        end"#,
    );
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

/// An R6 package is a CharacterMesh for each limb, with asset numbers for its
/// mesh and its picture. A limb without one is a plain block again, and a mesh
/// that the host refuses holds nothing up.
#[test]
fn an_r6_package_goes_on_at_once_when_its_files_are_here() {
    const TORSO: u64 = 8800000000000481;
    const LEFT: u64 = 8800000000000482;
    const RIGHT: u64 = 8800000000000483;
    const TORSO_MESH: u64 = 8800000000000484;
    const RIGHT_MESH: u64 = 8800000000000485;
    const PICTURE: u64 = 8800000000000486;
    let package = |meshes: &[(u32, u64)]| {
        let limbs: String = meshes
            .iter()
            .map(|(part, mesh)| {
                format!(
                    r#"<Item class="CharacterMesh" referent="M{part}"><Properties><string name="Name">CharacterMesh</string><token name="BodyPart">{part}</token>
                    <int64 name="MeshId">{mesh}</int64><int64 name="BaseTextureId">0</int64><int64 name="OverlayTextureId">{PICTURE}</int64></Properties></Item>"#
                )
            })
            .collect();
        format!(r#"<roblox version="4"><Item class="Folder" referent="F"><Properties><string name="Name">R6</string></Properties>{limbs}</Item></roblox>"#)
    };
    let (_one, mut game, context) = open();
    game.start_play_multi_joined(1);
    tick(&mut game, &context, 30);
    server(
        &mut game,
        &format!(
            r#"local d = Instance.new("HumanoidDescription")
            d.Torso, d.LeftArm, d.RightArm = {TORSO}, {LEFT}, {RIGHT}
            local ch = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R6)
            ch.Name = "Worn"
            local old = Instance.new("CharacterMesh")
            old.BodyPart, old.MeshId = Enum.BodyPart.LeftArm, 5
            assert(old.MeshId == 5 and old.OverlayTextureId == 0)
            old.Parent = ch
            ch.Parent = workspace
            task.spawn(function() ch.Humanoid:ApplyDescription(d) end)"#
        ),
    );
    let look = |want: &str| {
        format!(
            r#"local on = {{}}
            for _, x in workspace.Worn:GetChildren() do
                if x:IsA("CharacterMesh") then table.insert(on, `{{x.BodyPart.Name}} {{x.MeshId + 0}} {{x.OverlayTextureId}}`) end
            end
            table.sort(on)
            assert(table.concat(on, ", ") == "{want}", table.concat(on, ", "))"#
        )
    };
    let (before, after) = (look("LeftArm 5 0"), look(&format!("RightArm {RIGHT_MESH} {PICTURE}, Torso {TORSO_MESH} {PICTURE}")));
    let mut asked = Vec::new();
    let files = [(TORSO, package(&[(1, TORSO_MESH)])), (LEFT, package(&[])), (RIGHT, package(&[(3, RIGHT_MESH)])), (PICTURE, "a picture".into()), (TORSO_MESH, TRIANGLE.into())];
    for (id, file) in files {
        tick(&mut game, &context, 10);
        asked.extend(std::iter::from_fn(studio_vfs::next_preview_miss));
        arrives(&mut game, id, &file);
        for _ in 0..10 {
            tick(&mut game, &context, 1);
            server(&mut game, &before);
            assert_eq!(game.run_luau_client(0, &before), None);
        }
    }
    refused(&mut game, RIGHT_MESH);
    tick(&mut game, &context, 30);
    server(&mut game, &after);
    assert_eq!(game.run_luau_client(0, &after), None);
    asked.extend(std::iter::from_fn(studio_vfs::next_preview_miss));
    // (a number set back to 0 is 0 on every side, also beside its Content twin)
    server(&mut game, r#"for _, x in workspace.Worn:GetChildren() do if x:IsA("CharacterMesh") then x.MeshId, x.OverlayTextureId = 0, 0 end end"#);
    tick(&mut game, &context, 10);
    let none = look("RightArm 0 0, Torso 0 0");
    server(&mut game, &none);
    assert_eq!(game.run_luau_client(0, &none), None);
    for id in [TORSO_MESH, RIGHT_MESH, PICTURE] {
        assert_eq!(asked.iter().filter(|a| **a == id).count(), 1, "{id} in {asked:?}");
    }
    // (a no holds until the file comes after all)
    let no = roblox_editor_core::assets::preview_delivery::refused;
    assert!(no(RIGHT_MESH));
    arrives(&mut game, RIGHT_MESH, TRIANGLE);
    assert!(!no(RIGHT_MESH) && studio_vfs::cached_rbx_asset(RIGHT_MESH).is_some());
    // (the drawing tells of it, once for all bodies that lack it)
    assert_eq!(warnings(&game, RIGHT_MESH), Vec::<String>::new());
    game.stop_play(&mut ());
}
