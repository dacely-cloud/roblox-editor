//! ContextActionService's on-screen buttons (touch_actions.luau) on a phone.

use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::InstanceBuilder;

use super::super::*;
use roblox_editor_core::doc::Document;

/// A client with a player and a camera, on a touchscreen or not.
fn client(touch: bool, view: [f32; 2]) -> Runtime {
    let mut d = Document::new_place();
    let root = d.dom.root_ref();
    let players = d
        .find_child(root, "Players")
        .unwrap_or_else(|| d.dom.insert(root, InstanceBuilder::new("Players").with_name("Players")));
    let player = d.dom.insert(
        players,
        InstanceBuilder::new("Player")
            .with_name("Tester")
            .with_child(InstanceBuilder::new("PlayerGui").with_name("PlayerGui")),
    );
    if let Some(i) = d.dom.get_by_ref_mut(players) {
        i.properties.insert("LocalPlayer".into(), Variant::Ref(player));
    }
    let rt = Runtime::new().unwrap();
    let mut w = World::new(d, RunMode::Play);
    w.side = Side::Client;
    w.input.view_size = view;
    w.input.device.flags.touch = touch;
    w.input.device.simulated = true;
    w.input.device.id = 1;
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.step(1.0 / 60.0);
    rt.lua
        .load(
            r#"
            CAS = game:GetService("ContextActionService")
            pg = game:GetService("Players").LocalPlayer.PlayerGui
            calls = {}
            function bind(name, touch, key)
                CAS:BindAction(name, function(action, state, input)
                    table.insert(calls, action .. " " .. state.Name .. " " .. input.UserInputType.Name)
                end, touch, key or Enum.KeyCode.F)
            end
            function took()
                local out = table.concat(calls, ", ")
                calls = {}
                return out
            end
        "#,
        )
        .exec()
        .unwrap();
    rt
}

#[track_caller]
fn check(rt: &Runtime, code: &str) {
    rt.lua.load(code).exec().unwrap();
}

/// A finger on the button of `action`, as the player sends it: the screen's
/// own event, then the button's.
fn finger(rt: &Runtime, action: &str, id: u32, kind: &str) {
    let (state, event) = match kind {
        "Began" => ("Begin", "InputBegan"),
        "Moved" => ("Change", "InputChanged"),
        _ => ("End", "InputEnded"),
    };
    let button: mlua::Value = rt.lua.load(format!("return CAS:GetButton('{action}')")).eval().unwrap();
    let button: Ref = opt_inst(&button).expect("a button");
    let input: mlua::Value = rt
        .lua
        .load(format!("__rs_touch_event('{kind}', {id}, 700, 300, 0, 0, true) return __rs_touch_object({id}, '{state}')"))
        .eval()
        .unwrap();
    rt.fire(button, event, vec![input]);
    rt.dispatch();
}

#[test]
fn an_action_has_its_button_as_soon_as_it_is_bound() {
    let rt = client(true, [844.0, 332.0]);
    check(
        &rt,
        r#"
        bind("Attack", true)
        local button = CAS:GetButton("Attack")
        assert(button.ClassName == "ImageButton" and button.Name == "ContextActionButton")
        assert(button.Parent == pg.ContextActionGui.ContextButtonFrame)
        assert(button.Size == UDim2.fromOffset(45, 45) and button.Position == UDim2.fromOffset(123, 70))
        CAS:SetTitle("Attack", "Hit")
        CAS:SetImage("Attack", "rbxassetid://1")
        CAS:SetPosition("Attack", UDim2.fromScale(0.5, 0.25))
        assert(button.ActionTitle.Text == "Hit" and button.ActionIcon.Image == "rbxassetid://1")
        assert(button.Position == UDim2.fromScale(0.5, 0.25))
        bind("Quiet", false)
        assert(CAS:GetButton("Quiet") == nil)
        CAS:UnbindAction("Attack")
        assert(button.Parent == nil and CAS:GetButton("Attack") == nil)
    "#,
    );
}

#[test]
fn seven_actions_have_buttons_and_a_free_place_is_used_again() {
    let rt = client(true, [568.0, 320.0]);
    check(
        &rt,
        r#"
        for i = 1, 8 do bind("A" .. i, true) end
        local frame = pg.ContextActionGui.ContextButtonFrame
        assert(#frame:GetChildren() == 7 and CAS:GetButton("A8") == nil)
        assert(CAS:GetButton("A1").Size == UDim2.fromOffset(35, 35))
        local place = CAS:GetButton("A3").Position
        CAS:UnbindAction("A3")
        bind("B", true)
        assert(CAS:GetButton("B").Position == place)
        CAS:UnbindAllActions()
        assert(#frame:GetChildren() == 0)
        pg:ClearAllChildren()
        bind("C", true)
        assert(CAS:GetButton("C"):IsDescendantOf(pg))
    "#,
    );
}

#[test]
fn each_finger_holds_its_own_action_until_it_lifts() {
    let rt = client(true, [844.0, 332.0]);
    check(&rt, r#"bind("Attack", true) bind("Dash", true, Enum.KeyCode.Q)"#);
    finger(&rt, "Attack", 1, "Began");
    finger(&rt, "Dash", 2, "Began");
    // (a second finger on a held button is nobody's)
    finger(&rt, "Attack", 3, "Began");
    finger(&rt, "Attack", 3, "Ended");
    finger(&rt, "Attack", 1, "Moved");
    finger(&rt, "Dash", 2, "Ended");
    check(&rt, r#"
        local got = took()
        assert(got == "Attack Begin Touch, Dash Begin Touch, Attack Change Touch, Dash End Touch", got)
    "#);
    // Off the button: only the screen hears it lift.
    check(&rt, "__rs_touch_event('Ended', 1, 10, 10, 0, 0, true)");
    rt.dispatch();
    check(&rt, r#"local got = took() assert(got == "Attack End Touch", got)"#);
    // A finger still down when the action goes: Cancel, and no more after it.
    finger(&rt, "Attack", 4, "Began");
    check(&rt, r#"CAS:UnbindAction("Attack")"#);
    check(&rt, "__rs_touch_event('Ended', 4, 10, 10, 0, 0, true)");
    rt.dispatch();
    check(&rt, r#"local got = took() assert(got == "Attack Begin Touch, Attack Cancel None", got)"#);
}

#[test]
fn buttons_come_with_the_touchscreen() {
    let rt = client(false, [1280.0, 720.0]);
    check(&rt, r#"bind("Attack", true) assert(CAS:GetButton("Attack") == nil and #pg:GetChildren() == 0)"#);
    crate::runtime::ext::fire_device_changes(&rt.lua).unwrap(); // (the first frame)
    rt.world_mut().unwrap().input.device.flags.touch = true;
    crate::runtime::ext::fire_device_changes(&rt.lua).unwrap();
    rt.dispatch();
    check(&rt, r#"assert(CAS:GetButton("Attack"))"#);
}
