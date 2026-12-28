//! The player's own interface (players_chat.rs `LUAU_UI`) on a client:
//! player list, tool slots, notifications, controls menu.

use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::InstanceBuilder;

use super::super::*;
use crate::runtime::security::{with_main_identity, CORE};
use roblox_editor_core::doc::Document;

/// A desktop client with a LocalPlayer "Tester" who has a character, an empty
/// Backpack and no leaderstats.
fn client(view: [f32; 2]) -> Runtime {
    let mut d = Document::new_place();
    let root = d.dom.root_ref();
    d.dom.insert(root, InstanceBuilder::new("CoreGui").with_name("CoreGui"));
    let mut service = |class: &str| {
        d.find_child(root, class)
            .unwrap_or_else(|| d.dom.insert(root, InstanceBuilder::new(class).with_name(class)))
    };
    service("Teams");
    service("StarterGui");
    let (players, workspace) = (service("Players"), service("Workspace"));
    let character = d.dom.insert(
        workspace,
        InstanceBuilder::new("Model").with_name("Tester").with_child(
            InstanceBuilder::new("Humanoid")
                .with_property("Health", Variant::Float32(100.0))
                .with_property("MaxHealth", Variant::Float32(100.0)),
        ),
    );
    let player = d.dom.insert(
        players,
        InstanceBuilder::new("Player")
            .with_name("Tester")
            .with_property("UserId", Variant::Int64(1))
            .with_property("Character", Variant::Ref(character))
            .with_child(InstanceBuilder::new("Backpack").with_name("Backpack"))
            .with_child(InstanceBuilder::new("PlayerGui").with_name("PlayerGui")),
    );
    if let Some(i) = d.dom.get_by_ref_mut(players) {
        i.properties.insert("LocalPlayer".into(), Variant::Ref(player));
    }
    let rt = Runtime::new().unwrap();
    let mut w = World::new(d, RunMode::Play);
    w.side = Side::Client;
    w.input.view_size = view;
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.step(1.0 / 30.0);
    rt
}

/// Runs `code` as Roblox's own scripts do, with `core` = CoreGui, `player`,
/// and `texts(root)`: the texts of the shown labels, top to bottom as made.
#[track_caller]
fn core<T: mlua::FromLuaMulti>(rt: &Runtime, code: &str) -> T {
    let setup = r#"
        local core, player = game:GetService("CoreGui"), game:GetService("Players").LocalPlayer
        local function shown(item)
            while item and item:IsA("GuiObject") do
                if not item.Visible then return false end
                item = item.Parent
            end
            return item ~= nil and item.Enabled
        end
        local function texts(root)
            local out = {}
            for _, item in root:GetDescendants() do
                if item:IsA("TextLabel") and item.Name ~= "Icon" and item.Text ~= "" and shown(item) then
                    table.insert(out, item.Text)
                end
            end
            return table.concat(out, "|")
        end
    "#;
    let out = with_main_identity(&rt.lua, CORE, || rt.lua.load(format!("{setup}\n{code}")).eval());
    out.unwrap()
}

/// Half a second of real time passes, then two slow frames of game time.
fn settle(rt: &Runtime) {
    std::thread::sleep(std::time::Duration::from_millis(550));
    let run: mlua::Value = core(rt, r#"return game:GetService("RunService")"#);
    let run = opt_inst(&run).unwrap();
    for _ in 0..2 {
        rt.step(0.5);
        rt.fire(run, "Heartbeat", vec![mlua::Value::Number(0.5)]);
        rt.dispatch();
    }
}

fn press(rt: &Runtime, find: &str) {
    let button: mlua::Value = core(rt, find);
    let button: Ref = opt_inst(&button).unwrap_or_else(|| panic!("no button: {find}"));
    rt.fire(button, "Activated", vec![]);
    rt.dispatch();
    settle(rt);
}

/// A press on this panel never reaches the game's own button behind it.
fn keeps_presses(rt: &Runtime, find: &str) {
    assert!(core::<bool>(rt, &format!("return {find}.InputSink == Enum.InputSink.All")), "{find} lets presses through");
}

const LIST: &str = r#"return texts(core:FindFirstChild("PlayerList", true))"#;

#[test]
fn the_player_list_has_every_stat_in_its_documented_order() {
    let rt = client([1280.0, 720.0]);
    core::<()>(
        &rt,
        r#"
        local stats = Instance.new("Folder")
        stats.Name = "leaderstats"
        local function stat(class, name, value, mark, setting)
            local item = Instance.new(class)
            item.Name, item.Value = name, value
            if mark then
                local child = Instance.new(if mark == "Priority" then "NumberValue" else "BoolValue")
                child.Name, child.Value, child.Parent = mark, setting, item
            end
            item.Parent = stats
        end
        stat("IntValue", "Coins", 1234567)
        stat("StringValue", "Rank", "Pro", "Priority", 5)
        stat("IntValue", "Wins", 1234, "IsPrimary", true)
        stats.Parent = player
        "#,
    );
    settle(&rt);
    assert_eq!(core::<String>(&rt, LIST), "People|Wins|Rank|Coins|Tester|1,234|Pro|1.2M");
    // Teams make sections, with the sum of the numbers.
    core::<()>(
        &rt,
        r#"
        local team = Instance.new("Team")
        team.Name, team.Parent = "Reds", game:GetService("Teams")
        player.Team = team
        "#,
    );
    settle(&rt);
    assert_eq!(core::<String>(&rt, LIST), "People|Wins|Rank|Coins|Reds|1,234|1.2M|Tester|1,234|Pro|1.2M");
    core::<()>(&rt, r#"game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.PlayerList, false)"#);
    settle(&rt);
    assert_eq!(core::<String>(&rt, LIST), "");
}

#[test]
fn a_phone_starts_with_the_player_list_closed() {
    let rt = client([390.0, 700.0]);
    settle(&rt);
    assert_eq!(core::<String>(&rt, LIST), "");
}

#[test]
fn tools_keep_their_slots_and_the_rest_waits_in_the_inventory() {
    let rt = client([1280.0, 720.0]);
    core::<()>(
        &rt,
        r#"
        for index = 1, 13 do
            local tool = Instance.new("Tool")
            tool.Name, tool.RequiresHandle, tool.Parent = "T" .. index, false, player.Backpack
        end
        "#,
    );
    settle(&rt);
    let bar = r#"
        local names = {}
        for _, slot in core.Backpack.Hotbar:GetChildren() do
            if slot.Visible and slot.ToolName.Text ~= "" then table.insert(names, slot.Number.Text .. slot.ToolName.Text) end
        end
        return table.concat(names, " ")
    "#;
    assert_eq!(core::<String>(&rt, bar), "1T1 2T2 3T3 4T4 5T5 6T6 7T7 8T8 9T9 0T10");
    // The first free slot goes to the next tool; the others stay.
    core::<()>(&rt, r#"player.Backpack.T3:Destroy()"#);
    settle(&rt);
    assert_eq!(core::<String>(&rt, bar), "1T1 2T2 4T4 5T5 6T6 7T7 8T8 9T9 0T10");
    core::<()>(
        &rt,
        r#"
        local tool = Instance.new("Tool")
        tool.Name, tool.RequiresHandle, tool.Parent = "New", false, player.Backpack
        "#,
    );
    settle(&rt);
    assert_eq!(core::<String>(&rt, bar), "1T1 2T2 3New 4T4 5T5 6T6 7T7 8T8 9T9 0T10");
    // Inventory in the controls menu opens the panel with the tools over ten.
    press(&rt, r#"return core:FindFirstChild("Controls", true).More.MoreHitArea"#);
    press(&rt, r#"return core:FindFirstChild("ControlsMenu", true).Inventory.Button"#);
    assert_eq!(core::<String>(&rt, r#"return texts(core.Backpack.Inventory)"#), "T11|T12|T13");
    for panel in ["core.Backpack.Inventory", r#"core:FindFirstChild("ControlsMenu", true)"#, r#"core:FindFirstChild("PlayerList", true)"#] {
        keeps_presses(&rt, panel);
    }
    core::<()>(&rt, r#"core.Backpack.Inventory.Search.Text = "t1""#);
    settle(&rt);
    assert_eq!(core::<String>(&rt, r#"return texts(core.Backpack.Inventory.Tools)"#), "T1|1|T10|0|T11|T12|T13");
    core::<()>(&rt, r#"game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Backpack, false)"#);
    settle(&rt);
    assert!(!core::<bool>(&rt, "return core.Backpack.Enabled or core.Backpack.Inventory.Visible"));
}

#[test]
fn a_hovered_hotbar_slot_tracks_the_tools_current_tooltip() {
    let rt = client([1280.0, 720.0]);
    core::<()>(&rt, r#"
        local tool = Instance.new("Tool")
        tool.Name, tool.ToolTip, tool.Parent = "Compass", "Find north", player.Backpack
    "#);
    settle(&rt);
    let slot = core::<mlua::Value>(&rt, "return core.Backpack.Hotbar.Slot");
    let slot = opt_inst(&slot).expect("hotbar slot");
    let visible = "return core.Backpack.Hotbar.Slot.ToolTip.Visible";
    assert!(!core::<bool>(&rt, visible));
    rt.fire(slot, "MouseEnter", vec![]);
    rt.dispatch();
    assert!(core::<bool>(&rt, visible));
    assert_eq!(core::<String>(&rt, "return core.Backpack.Hotbar.Slot.ToolTip.Text"), "Find north");

    // Scripts can clear and restore ToolTip without moving the pointer.
    core::<()>(&rt, r#"player.Backpack.Compass.ToolTip = """#);
    settle(&rt);
    assert!(!core::<bool>(&rt, visible));
    core::<()>(&rt, r#"player.Backpack.Compass.ToolTip = "Return home""#);
    settle(&rt);
    assert!(core::<bool>(&rt, visible));
    assert_eq!(core::<String>(&rt, "return core.Backpack.Hotbar.Slot.ToolTip.Text"), "Return home");
    rt.fire(slot, "MouseLeave", vec![]);
    rt.dispatch();
    assert!(!core::<bool>(&rt, visible));
}

#[test]
fn a_notification_shows_its_buttons_and_tells_which_was_pressed() {
    let rt = client([1280.0, 720.0]);
    core::<()>(
        &rt,
        r#"
        _G.answers = {}
        local callback = Instance.new("BindableFunction")
        callback.OnInvoke = function(text) table.insert(_G.answers, text) end
        local starter = game:GetService("StarterGui")
        for index = 1, 4 do
            starter:SetCore("SendNotification", {
                Title = "N" .. index, Text = "Text", Button1 = "Yes", Button2 = "No", Callback = callback, Duration = 60,
            })
        end
        "#,
    );
    settle(&rt);
    let stack = r#"
        local names = {}
        for _, item in core.Notifications.Stack:GetDescendants() do
            if item.Name == "Title" then table.insert(names, item.Text) end
        end
        return table.concat(names, "|")
    "#;
    assert_eq!(core::<String>(&rt, stack), "N1|N2|N3");
    keeps_presses(&rt, r#"core.Notifications.Stack:FindFirstChild("Notification", true)"#);
    press(&rt, r#"return core.Notifications.Stack:FindFirstChild("Button2", true)"#);
    assert_eq!(core::<String>(&rt, stack), "N2|N3|N4");
    assert_eq!(core::<String>(&rt, r#"return table.concat(_G.answers, "|")"#), "No");
}

#[test]
fn the_controls_menu_leaves_out_what_the_game_switched_off() {
    let rt = client([1280.0, 720.0]);
    core::<()>(
        &rt,
        r#"
        local starter = game:GetService("StarterGui")
        starter:SetCoreGuiEnabled(Enum.CoreGuiType.EmotesMenu, false)
        starter:SetCoreGuiEnabled(Enum.CoreGuiType.Backpack, false)
        "#,
    );
    settle(&rt);
    press(&rt, r#"return core:FindFirstChild("Controls", true).More.MoreHitArea"#);
    assert_eq!(
        core::<String>(&rt, r#"return texts(core:FindFirstChild("ControlsMenu", true))"#),
        "Report|Leaderboard|Respawn"
    );
    // ResetButtonCallback = false greys Respawn, which then asks for nothing.
    // A BindableEvent gives it back.
    let more = r#"return core:FindFirstChild("Controls", true).More.MoreHitArea"#;
    let respawn = r#"return core:FindFirstChild("ControlsMenu", true).Respawn.Button"#;
    let faded = r#"return core:FindFirstChild("ControlsMenu", true).Respawn.Label.TextTransparency > 0"#;
    let callback = |to: &str| core::<()>(&rt, &format!(r#"game:GetService("StarterGui"):SetCore("ResetButtonCallback", {to})"#));
    press(&rt, more);
    callback("false");
    press(&rt, more);
    assert!(core::<bool>(&rt, faded));
    crate::gui::share().core_requests.clear();
    press(&rt, respawn);
    assert!(crate::gui::share().core_requests.is_empty());
    press(&rt, more);
    callback(r#"Instance.new("BindableEvent")"#);
    press(&rt, more);
    assert!(!core::<bool>(&rt, faded));
    press(&rt, respawn);
    assert_eq!(std::mem::take(&mut crate::gui::share().core_requests), [crate::gui::CoreRequest::Respawn]);
}

#[test]
fn a_dialog_talks_until_the_player_walks_away() {
    // Where Studio is installed, Roblox's own dialog script runs instead.
    if roblox_editor_core::roblox_editor_settings::core_scripts() && roblox_editor_core::default_scripts::studio_dir().is_some() {
        eprintln!("skipped: run with ROBLOX_EDITOR_CORE_SCRIPTS=0");
        return;
    }
    let rt = client([1280.0, 720.0]);
    core::<()>(
        &rt,
        r#"
        local root = Instance.new("Part")
        root.Name, root.Position, root.Anchored = "HumanoidRootPart", Vector3.new(0, 5, 0), true
        root.Parent = player.Character
        local npc = Instance.new("Part", workspace)
        npc.Name, npc.Position, npc.Anchored = "Npc", Vector3.new(0, 5, -10), true
        local dialog = Instance.new("Dialog")
        dialog.InitialPrompt, dialog.Purpose, dialog.GoodbyeDialog = "Hello", Enum.DialogPurpose.Quest, "Bye"
        local function choice(parent, name, mine, answer)
            local item = Instance.new("DialogChoice")
            item.Name, item.UserDialog, item.ResponseDialog, item.GoodbyeChoiceActive = name, mine, answer, false
            item.Parent = parent
            return item
        end
        choice(dialog, "2", "Later", "Fine")
        choice(choice(dialog, "1", "A quest?", "Find the chest"), "1", "Where?", "Behind the waterfall")
        _G.chosen = {}
        dialog.DialogChoiceSelected:Connect(function(who, item) table.insert(_G.chosen, who.Name .. ":" .. item.UserDialog) end)
        dialog.Parent = npc
        "#,
    );
    settle(&rt);
    let mark = r#"
        local gui = core.DialogBubbles.Mark
        return if gui.Enabled then gui.Adornee.Name .. gui.Talk.Text else ""
    "#;
    let choices = r#"
        local card, out = core.DialogBubbles.Choices, {}
        for _, row in card:GetChildren() do
            if row:IsA("GuiButton") then table.insert(out, row.Text) end
        end
        return card.Visible and table.concat(out, "|") or ""
    "#;
    assert_eq!(core::<String>(&rt, mark), "Npc!");
    press(&rt, "return core.DialogBubbles.Mark.Talk");
    assert_eq!(core::<String>(&rt, choices), "A quest?|Later|Bye");
    assert!(core::<bool>(&rt, "return workspace.Npc.Dialog.InUse and not core.DialogBubbles.Mark.Enabled"));
    keeps_presses(&rt, "core.DialogBubbles.Choices");
    press(&rt, "return core.DialogBubbles.Choices.Choice1");
    settle(&rt);
    assert_eq!(core::<String>(&rt, r#"return table.concat(_G.chosen, "|")"#), "Tester:A quest?");
    assert_eq!(core::<String>(&rt, choices), "Where?", "without a goodbye of its own");
    core::<()>(&rt, "player.Character.HumanoidRootPart.Position = Vector3.new(0, 5, 100)");
    settle(&rt);
    assert_eq!(core::<String>(&rt, choices), "");
    assert!(!core::<bool>(&rt, "return workspace.Npc.Dialog.InUse"));
    // Too far to talk, then back again.
    assert!(!core::<bool>(&rt, "return core.DialogBubbles.Mark.Enabled"));
    core::<()>(&rt, "player.Character.HumanoidRootPart.Position = Vector3.new(0, 5, 0)");
    settle(&rt);
    assert_eq!(core::<String>(&rt, mark), "Npc!");
}

#[test]
fn the_open_menu_hides_tools_and_player_list() {
    let rt = client([1280.0, 720.0]);
    core::<()>(&rt, r#"Instance.new("Tool", player.Backpack)"#);
    settle(&rt);
    let seen = r#"
        local function on(name)
            local item = core:FindFirstChild(name, true)
            while item and item:IsA("GuiObject") and item.Visible do item = item.Parent end
            return item ~= nil and item:IsA("LayerCollector") and item.Enabled
        end
        return on("PlayerList"), on("Hotbar")
    "#;
    assert_eq!(core::<(bool, bool)>(&rt, seen), (true, true));
    core::<()>(&rt, r#"game:GetService("GuiService"):SetMenuIsOpen(true, "SettingsMenu")"#);
    settle(&rt);
    assert_eq!(core::<(bool, bool)>(&rt, seen), (false, false));
    core::<()>(&rt, r#"game:GetService("GuiService"):SetMenuIsOpen(false, "SettingsMenu")"#);
    settle(&rt);
    assert_eq!(core::<(bool, bool)>(&rt, seen), (true, true));
}

/// StarterGui: TopbarEnabled = false hides all of the interface, not only
/// the top bar.
#[test]
fn a_game_without_top_bar_has_none_of_the_interface() {
    let rt = client([1280.0, 720.0]);
    core::<()>(&rt, r#"Instance.new("Tool", player.Backpack)"#);
    settle(&rt);
    let seen = r#"
        local n = 0
        for _, name in { "Controls", "PlayerList", "Hotbar" } do
            local item = core:FindFirstChild(name, true)
            while item and item:IsA("GuiObject") and item.Visible do item = item.Parent end
            if item and item:IsA("LayerCollector") and item.Enabled then n += 1 end
        end
        return n
    "#;
    assert_eq!(core::<i32>(&rt, seen), 3);
    core::<()>(&rt, r#"game:GetService("StarterGui"):SetCore("TopbarEnabled", false)"#);
    settle(&rt);
    assert_eq!(core::<i32>(&rt, seen), 0);
    core::<()>(&rt, r#"game:GetService("StarterGui"):SetCore("TopbarEnabled", true)"#);
    settle(&rt);
    assert_eq!(core::<i32>(&rt, seen), 3);
}

#[test]
fn a_game_cannot_reach_the_interface() {
    let rt = client([1280.0, 720.0]);
    let found: bool = rt
        .lua
        .load(
            r#"
            for _, item in game:GetDescendants() do
                if item.Name == "ExperienceChat" or item.Name == "Hotbar" then return true end
            end
            return false
            "#,
        )
        .eval()
        .unwrap();
    assert!(!found);
}

/// A window that asks the player something is the player's to answer: the
/// game's scripts find neither it nor its buttons.
#[test]
fn a_game_cannot_reach_a_question_to_the_player() {
    let rt = client([390.0, 844.0]);
    rt.lua
        .load(
            r#"
            local avatar = game:GetService("AvatarEditorService")
            avatar.PromptAllowInventoryReadAccessCompleted:Connect(function(result) _G.answer = result.Name end)
            avatar:PromptAllowInventoryReadAccess()
            game:GetService("MarketplaceService"):PromptGamePassPurchase(game:GetService("Players").LocalPlayer, 1)
            "#,
        )
        .exec()
        .unwrap();
    settle(&rt);
    let found: bool = rt
        .lua
        .load(
            r#"
            for _, item in game:GetDescendants() do
                if item:IsA("TextButton") and (item.Name == "Confirm" or item.Name == "Buy") then return true end
            end
            return #game:GetService("Players").LocalPlayer.PlayerGui:GetChildren() > 0
            "#,
        )
        .eval()
        .unwrap();
    assert!(!found);
    let dialog = r#"return core.AvatarEditorPrompts.Shade.Dialog.AbsoluteSize.X, core:FindFirstChild("PurchasePrompt") ~= nil"#;
    assert_eq!(core::<(f32, bool)>(&rt, dialog), (366.0, true));
    press(&rt, "return core.AvatarEditorPrompts.Shade.Dialog.Confirm");
    settle(&rt);
    assert_eq!(rt.lua.load("return _G.answer").eval::<String>().unwrap(), "Success");
    assert!(!core::<bool>(&rt, r#"return core:FindFirstChild("AvatarEditorPrompts") ~= nil"#));
}

/// GetService and FindService answer nil for CoreGui to a game's script
/// (measured in Studio: tools/parity_probe/security/studio-final.txt),
/// whoever ran last: here Roblox's own identity, on the main thread.
#[test]
fn a_game_script_gets_no_core_gui_right_after_the_interface_ran() {
    let rt = client([1280.0, 720.0]);
    let scripts = {
        let mut w = world(&rt.lua).unwrap();
        let root = w.d().dom.root_ref();
        let player = w.d().find_child(root, "Players").and_then(|p| w.d().find_named(p, "Tester")).unwrap();
        w.dm().dom.insert(
            player,
            InstanceBuilder::new("PlayerScripts").with_name("PlayerScripts").with_child(
                InstanceBuilder::new("LocalScript").with_name("Reach").with_property(
                    "Source",
                    Variant::String(
                        r#"
                        print("first", game:GetService("CoreGui") == nil, game:FindService("CoreGui") == nil)
                        task.wait()
                        print("later", game:GetService("CoreGui") == nil)
                        "#
                        .into(),
                    ),
                ),
            ),
        )
    };
    let script = world(&rt.lua).unwrap().d().dom.get_by_ref(scripts).unwrap().children()[0];
    with_main_identity(&rt.lua, CORE, || {
        rt.run_script(script);
        rt.step(1.0 / 60.0);
        rt.step(1.0 / 60.0);
    });
    let said = world(&rt.lua).unwrap().output.iter().map(|(_, line)| line.clone()).collect::<Vec<_>>().join("\n");
    assert!(said.contains("first true true") && said.contains("later true"), "{said}");
}

/// Every line and button of the open window `name` stands inside it, no line
/// runs into the button below it, and the window stands inside the screen.
fn fits(rt: &Runtime, name: &str, view: [f32; 2]) {
    let faults: String = core(
        rt,
        &format!(
            r#"
            local box, faults = core["{name}"].Shade.Dialog, {{}}
            local top, size = box.AbsolutePosition, box.AbsoluteSize
            if top.X < 12 or size.X > {} - 24 or size.Y > {} - 24 then table.insert(faults, "window " .. tostring(size)) end
            local buttons = top.Y + size.Y
            for _, item in box:GetChildren() do
                if item:IsA("TextButton") and item.Visible and item.AnchorPoint.Y == 1 then buttons = math.min(buttons, item.AbsolutePosition.Y) end
            end
            if box.Parent.InputSink ~= Enum.InputSink.All then table.insert(faults, "lets presses through to the game") end
            for _, item in box:GetChildren() do
                if item:IsA("TextLabel") and item.Text ~= "" then
                    if item.TextBounds.Y > item.AbsoluteSize.Y then table.insert(faults, item.Name .. " is cut") end
                    if item.AbsolutePosition.Y + item.TextBounds.Y > buttons then table.insert(faults, item.Name .. " runs into the buttons") end
                end
            end
            return table.concat(faults, ", ")
            "#,
            view[0], view[1]
        ),
    );
    assert_eq!(faults, "", "{name} at {view:?}");
}

/// The sides of a common and of a small phone, held upright and lying.
const PHONES: [[f32; 2]; 4] = [[390.0, 844.0], [844.0, 390.0], [360.0, 640.0], [640.0, 360.0]];

/// The windows that need an answer of Roblox's servers first, answered here:
/// each fits an upright and a lying phone, and its button does what it says.
#[test]
fn a_community_an_event_and_an_experience_fit_a_phone_and_answer() {
    for view in PHONES {
        let rt = client(view);
        rt.lua
            .load(
                r#"
                _G.now, _G.asked = 0, {}
                local member = false
                local function answer(kind)
                    table.insert(_G.asked, kind)
                    if kind == "join" then member = true return {} end
                    if kind == "details" or kind == "actions" or kind == "status" then
                        return {
                            components = {
                                CommunityProfileHeader = { name = "The Friendly Builders of Tall Towers", ownerName = "Tester", counts = { membersCount = 2842 } },
                                Actions = { buttons = { { type = if member then "ViewCommunity" else "JoinCommunity" } } },
                            },
                            displayTitle = "Building Night", displayDescription = "Bring your best tower and show it to everybody.",
                            universeId = 7, userRsvpStatus = "none",
                            eventTime = { startUtc = "2999-01-01T10:00:00Z", endUtc = "2999-01-01T12:00:00Z" },
                        }
                    end
                    local row = { id = 7, universeId = 7, name = "Tower Town", description = "Build, climb and trade towers with your friends.",
                        rootPlaceId = 70, creator = { name = "Tester" }, isPlayable = true, playabilityStatus = "Playable", upVotes = 9, downVotes = 1 }
                    if kind == "playability" then return { row } end
                    return { data = { row } }
                end
                function _G.fill(ctx)
                    ctx.request, ctx.now, ctx.clock = answer, nil, function() return _G.now end
                    ctx.universe, ctx.notify = function() return 7 end, function() end
                    ctx.teleport = function(place) _G.went = place end
                    ctx.server, ctx.peer = function() return false end, function() return false end
                    ctx.schedule, ctx.fire = task.spawn, function(_, _, _, bought) _G.answer = tostring(bought) end
                    ctx.metadata = function()
                        return { products = { { periodType = "Month", productKey = { id = 1 }, localizedPriceDisplayString = "$4.99",
                            eligibleOffers = { { offerType = "FreeTrial", freeTrialOffer = { duration = 7, periodType = "Day" } } } } } }
                    end
                end
                "#,
            )
            .exec()
            .unwrap();
        for (name, source, ctx) in super::web_social::answered_prompts(&rt.lua).unwrap() {
            let globals = rt.lua.globals().get::<mlua::Table>("_G").unwrap();
            globals.get::<mlua::Function>("fill").unwrap().call::<()>(&ctx).unwrap();
            if name == "GroupJoinPrompt" {
                ctx.set("now", ctx.get::<mlua::Function>("clock").unwrap()).unwrap();
            }
            globals.set("module", rt.lua.load(source).set_name("=roblox_editor.web_social.asked").call::<mlua::Table>(ctx).unwrap()).unwrap();
            let player = "game:GetService('Players').LocalPlayer";
            let ask = match name {
                "RobloxSubscriptionPurchaseOverlay" => format!("_G.module.receive(nil, nil, 'prompt', '1', {player}, 'RobloxSubscription', game:GetService('MarketplaceService'))"),
                "InExperienceShop" => format!("_G.module.receive(nil, nil, {player})"),
                "InExperienceDetailsPromptApp" => format!("_G.answer = _G.module.prompt(game, {player}, 7).Name"),
                _ => "_G.answer = _G.module.prompt(game, 7).Name".into(),
            };
            rt.lua
                .load(format!("_G.answer = nil task.spawn(function() local ok, fault = pcall(function() {ask} end) if not ok then _G.answer = fault end end)"))
                .exec()
                .unwrap();
            settle(&rt);
            fits(&rt, name, view);
            if name == "InExperienceShop" {
                let said: String = core(&rt, "return core.InExperienceShop.Shade.Dialog.Empty.Text");
                assert_eq!(said, "The shop can't be loaded here.");
            }
            rt.lua.load("_G.now += 10").exec().unwrap();
            let (button, answer) = match name {
                "GroupJoinPrompt" => ("JoinCommunity", "Joined"),
                "EventRsvpPrompt" => ("Confirm", "Going"),
                "RobloxSubscriptionPurchaseOverlay" => ("CloseAffordance", "false"),
                "InExperienceShop" => ("CloseAffordance", "nil"),
                _ => ("PlayButton", "TeleportAttempted"),
            };
            press(&rt, &format!(r#"return core["{name}"].Shade.Dialog.{button}"#));
            settle(&rt);
            assert_eq!(rt.lua.load("return tostring(_G.answer)").eval::<String>().unwrap(), answer, "{name}");
            assert!(!core::<bool>(&rt, &format!(r#"return core:FindFirstChild("{name}") ~= nil"#)), "{name} closes");
        }
    }
}

/// The windows a game can open without Roblox's servers fit as well.
#[test]
fn questions_without_a_server_fit_a_phone() {
    for view in PHONES {
        let rt = client(view);
        rt.lua
            .load(
                r#"
                local player = game:GetService("Players").LocalPlayer
                game:GetService("ExperienceNotificationService"):PromptOptIn()
                game:GetService("MarketplaceService"):PromptGamePassPurchase(player, 1)
                "#,
            )
            .exec()
            .unwrap();
        settle(&rt);
        fits(&rt, "ExperienceNotificationPrompt", view);
        fits(&rt, "PurchasePrompt", view);
        press(&rt, "return core.ExperienceNotificationPrompt.Shade.Dialog.Cancel");
        settle(&rt);
        assert!(!core::<bool>(&rt, r#"return core:FindFirstChild("ExperienceNotificationPrompt") ~= nil"#));
    }
}

/// Whoever plays for the person is told of each question while it is open, and
/// a line that only tells something holds nobody back.
#[test]
fn an_open_question_says_that_it_waits_for_the_person() {
    let rt = client([390.0, 844.0]);
    let asked = || crate::gui::asking(rt.world_mut().unwrap().d());
    // Neither can a game say that something of its own is one, nor take the mark away.
    let meddle = r#"
        local gui = game:GetService("Players").LocalPlayer.PlayerGui
        if not gui:FindFirstChild("PurchasePrompt") then
            local own = Instance.new("ScreenGui", gui)
            own.Name = "PurchasePrompt"
            own:SetAttribute("AsksThePerson", true)
            Instance.new("TextButton", own).Modal = true
        end
        for _, root in { game, gui, workspace } do
            for _, item in root:GetDescendants() do
                if item:IsA("ScreenGui") and item.Parent ~= gui then item:SetAttribute("AsksThePerson", nil) item.Enabled = false end
            end
        end
        pcall(function() gui.PurchasePrompt.Parent = game:FindFirstChild("CoreGui") end)
        pcall(function() game.CoreGui:ClearAllChildren() end)
        pcall(function() game:GetService("CoreGui").PurchasePrompt:SetAttribute("AsksThePerson", nil) end)
    "#;
    rt.lua.load(meddle).exec().unwrap();
    assert_eq!(asked(), None);
    let player = r#"game:GetService("Players").LocalPlayer"#;
    for (ask, close) in [
        (format!(r#"game:GetService("MarketplaceService"):PromptGamePassPurchase({player}, 1)"#), "PurchasePrompt.Shade.Dialog.CloseAffordance"),
        (format!(r#"game:GetService("SocialService"):PromptGameInvite({player})"#), "GameInvite.Shade.Dialog.CloseButton"),
        (r#"game:GetService("ExperienceNotificationService"):PromptOptIn()"#.to_owned(), "ExperienceNotificationPrompt.Shade.Dialog.Cancel"),
    ] {
        rt.lua.load(ask.as_str()).exec().unwrap();
        settle(&rt);
        rt.lua.load(meddle).exec().unwrap();
        assert!(asked().is_some_and(|words| !words.is_empty()), "{ask}");
        press(&rt, &format!("return core.{close}"));
        settle(&rt);
        assert_eq!(asked(), None, "{ask}");
    }
    rt.lua
        .load(r#"game:GetService("StarterGui"):SetCore("SendNotification", { Title = "Hello", Text = "Welcome back", Duration = 5 })"#)
        .exec()
        .unwrap();
    settle(&rt);
    assert_eq!(asked(), None);
}

/// Every screen of the interface comes from a file that is known here, so that a
/// new window in which Roblox asks something cannot miss `window()` of
/// core_window.luau, which tells the host to keep its hand still.
#[test]
fn no_window_is_made_beside_the_one_place_for_them() {
    // (touch_actions.luau: the on-screen buttons of the game's own actions)
    const SCREENS: [&str; 6] = [
        "core_backpack.luau", "core_notifications.luau", "core_window.luau", "gui_input.luau", "players_chat_ui.luau", "touch_actions.luau",
    ];
    let domains = concat!(env!("CARGO_MANIFEST_DIR"), "/src/domains");
    let mut makers = Vec::new();
    for file in std::fs::read_dir(domains).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(source) = std::fs::read_to_string(&path) else { continue };
        // (tests of a .rs file make screens of games)
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let makes = |quote| [format!("Instance.new({quote}ScreenGui{quote}"), format!("make({quote}ScreenGui{quote}")].iter().any(|call| source.contains(call));
        if !name.ends_with("_tests.rs") && (makes('"') || makes('\'')) {
            makers.push(name);
        }
    }
    makers.sort();
    assert_eq!(makers, SCREENS, "a window that asks the person something is made with window(); any other screen is listed here");
}
