//! The Input Action System (input_actions.luau) against create.roblox.com/docs/
//! input/input-action-system and the InputBinding reference; haptics; prompts.

use super::super::*;
use super::*;
use crate::runtime::*;
use rbx_dom_weak::types::Variant;
use roblox_editor_core::doc::Document;

/// A client with `ctx(name, props)`, `act(ctx, name, type)`, `bind(action, props)`,
/// `key` / `pad` / `mouse` inputs and `log`, every event of the actions made.
fn client(setup: &str) -> Runtime {
    client_of(Document::new_place(), setup)
}
fn client_of(d: Document, setup: &str) -> Runtime {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(d, RunMode::Play);
    w.side = Side::Client;
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.lua
        .load(
            r#"
            K, log = Enum.KeyCode, {}
            local function props(i, t) for k, v in t or {} do i[k] = v end return i end
            function ctx(name, t)
                local c = props(Instance.new("InputContext"), t)
                c.Name = name
                c.Parent = workspace
                return c
            end
            function act(parent, name, type, t)
                local a = Instance.new("InputAction")
                a.Name = name
                a.Type = Enum.InputActionType[type or "Bool"]
                props(a, t)
                a.Parent = parent
                a.Pressed:Connect(function() table.insert(log, name .. "+") end)
                a.Released:Connect(function() table.insert(log, name .. "-") end)
                return a
            end
            function bind(a, t) return props(Instance.new("InputBinding", a), t) end
            function key(k, down, gpe) __rs_input_event(down and "Begin" or "End", "Keyboard", k, 0, 0, 0, 0, 0, gpe or false) end
            function pull(k, z) __rs_input_event("Change", "Gamepad1", k, 0, 0, z, 0, 0, false) end
            function stick(k, x, y, gpe) __rs_input_event("Change", "Gamepad1", k, x, y, 0, 0, 0, gpe or false) end
            function is(got, want, what)
                local near = got == want
                if typeof(got) == "Vector2" or typeof(got) == "Vector3" then near = (got - want).Magnitude < 1e-4 end
                if type(got) == "number" then near = math.abs(got - want) < 1e-4 end
                assert(near, `{what}: {got}, not {want}`)
            end
        "#,
        )
        .exec()
        .unwrap();
    rt.lua.load(setup).exec().unwrap();
    rt.step(1.0 / 60.0);
    rt
}
fn run(rt: &Runtime, src: &str) {
    rt.lua.load(src).exec().unwrap_or_else(|e| panic!("{e}"));
    rt.step(1.0 / 60.0);
}
fn clean(rt: Runtime) {
    let out = rt.leave().output;
    assert!(out.iter().all(|(level, _)| *level != Level::Error), "{out:?}");
}

#[test]
fn a_trigger_presses_and_releases_at_its_thresholds() {
    let rt = client(
        r#"
        local c = ctx("C")
        fire = act(c, "fire")
        b = bind(fire, { KeyCode = K.ButtonR2 })
        gas = act(c, "gas", "Direction1D")
        bind(gas, { Up = K.ButtonR2, Down = K.ButtonL2, Scale = 2 })
    "#,
    );
    run(
        &rt,
        r#"
        is(b.PressedThreshold, .5, "default") is(b.ReleasedThreshold, .2, "default")
        for _, s in { { .3, false }, { .49, false }, { .5, true }, { .3, true }, { .21, true }, { .2, false }, { .4, false }, { 1, true }, { 0, false } } do
            pull("ButtonR2", s[1])
            is(fire:GetState(), s[2], "pulled to " .. s[1])
            is(gas:GetState(), s[1] * 2, "gas")
        end
        pull("ButtonL2", .25)
        is(gas:GetState(), -.5, "Down")
        pull("ButtonL2", 0)
        -- each clamped to the other
        b.PressedThreshold = .1
        is(b.PressedThreshold, .2, "Pressed under Released")
        b.PressedThreshold = .6
        b.ReleasedThreshold = .9
        is(b.ReleasedThreshold, .6, "Released over Pressed")
        b.ResponseCurve = 40 is(b.ResponseCurve, 10, "curve") b.ResponseCurve = 0 is(b.ResponseCurve, 1, "curve")
    "#,
    );
    run(&rt, r#"is(table.concat(log, " "), "fire+ fire- fire+ fire-", "events")"#);
    clean(rt);
}

#[test]
fn a_sinking_context_keeps_input_from_lower_priorities_only() {
    let rt = client(
        r#"
        top = ctx("Top", { Priority = 3000, Sink = true })
        peer = ctx("Peer", { Priority = 3000 })
        low = ctx("Low", { Priority = 10 })
        for _, c in { top, peer, low } do
            bind(act(c, c.Name), { KeyCode = K.E })
            bind(act(c, c.Name .. "Look", "Direction2D"), { KeyCode = K.Thumbstick2 })
            bind(act(c, c.Name .. "Turn", "Direction2D"), { KeyCode = K.MouseDelta })
        end
        bind(act(low, "F"), { KeyCode = K.F })
    "#,
    );
    run(
        &rt,
        r#"
        key("E", true)
        is(top.Top:GetState(), true, "top") is(peer.Peer:GetState(), true, "same priority") is(low.Low:GetState(), false, "lower")
        key("F", true)
        is(low.F:GetState(), true, "a key the sinking context has no binding for")
        key("E", false) key("F", false)
        stick("Thumbstick2", 1, 0)
        is(top.TopLook:GetState(), Vector2.xAxis, "stick") is(low.LowLook:GetState(), Vector2.zero, "stick lower")
        __rs_input_event("Change", "MouseMovement", "Unknown", 5, 5, 0, 3, 0, false)
        assert(peer.PeerTurn:GetState().X > 0) is(low.LowTurn:GetState(), Vector2.zero, "motion lower")
        stick("Thumbstick2", 0, 0)
        -- held below, then sunk from above: the release still arrives
        top.Enabled = false
        key("E", true)
        is(low.Low:GetState(), true, "nothing sinks") is(top.Top:GetState(), false, "disabled")
        top.Enabled = true
        key("E", false)
        is(low.Low:GetState(), false, "release")
        stick("Thumbstick2", 0, 1) is(low.LowLook:GetState(), Vector2.zero, "sunk again")
        -- an analog input the engine sank resets the action
        stick("Thumbstick2", 0, .9, true) is(top.TopLook:GetState(), Vector2.zero, "sunk by the engine")
    "#,
    );
    clean(rt);
}

#[test]
fn modifiers_must_be_held_before_the_key() {
    let rt = client(
        r#"
        local c = ctx("C")
        save = act(c, "save")
        bind(save, { KeyCode = K.S, PrimaryModifier = K.LeftControl, SecondaryModifier = K.LeftShift })
        padded = act(c, "padded")
        bind(padded, { KeyCode = K.ButtonA, PrimaryModifier = K.ButtonL1 })
        move = act(c, "move", "Direction2D")
        bind(move, { Up = K.W, PrimaryModifier = K.LeftAlt })
    "#,
    );
    run(
        &rt,
        r#"
        key("S", true) key("LeftControl", true) key("LeftShift", true)
        is(save:GetState(), false, "key first")
        key("S", false) key("S", true)
        is(save:GetState(), true, "modifiers first")
        key("LeftShift", false)
        is(save:GetState(), false, "a modifier let go")
        key("S", false) key("LeftControl", false)
        key("LeftShift", true) key("LeftControl", true) key("S", true)
        is(save:GetState(), true, "in either order")
        key("W", true) is(move:GetState(), Vector2.zero, "composite unmodified") key("W", false)
        key("LeftAlt", true) key("W", true) is(move:GetState(), Vector2.yAxis, "composite modified")
        local function pad(k, st) __rs_input_event(st, "Gamepad1", k, 0, 0, 0, 0, 0, false) end
        pad("ButtonA", "Begin") is(padded:GetState(), false, "pad unmodified") pad("ButtonA", "End")
        pad("ButtonL1", "Begin") pad("ButtonA", "Begin") is(padded:GetState(), true, "pad modified")
    "#,
    );
    clean(rt);
}

#[test]
fn composites_clamp_scale_and_take_stick_directions() {
    let rt = client(
        r#"
        local c = ctx("C")
        two = act(c, "two", "Direction2D")
        b2 = bind(two, { Up = K.W, Right = K.D, Scale = 2, Vector2Scale = Vector2.new(1, 3) })
        three = act(c, "three", "Direction3D")
        b3 = bind(three, { Up = K.E, Forward = K.W, Right = K.Thumbstick1Right, Deadzone = NumberRange.new(0, 1), ResponseCurve = 2 })
        tilt = act(c, "tilt")
        bind(tilt, { KeyCode = K.Thumbstick1Up, Deadzone = NumberRange.new(0, 1) })
        wheel = act(c, "wheel", "Direction1D")
        bind(wheel, { KeyCode = K.MouseWheel, Up = K.W })
    "#,
    );
    run(
        &rt,
        r#"
        key("W", true) key("D", true)
        local d = math.sqrt(.5)
        is(two:GetState(), Vector2.new(d * 2, d * 6), "clamped, then scaled")
        b2.ClampMagnitudeToOne = false key("D", false) key("D", true)
        is(two:GetState(), Vector2.new(2, 6), "unclamped")
        is(three:GetState(), -Vector3.zAxis, "Forward is -Z")
        key("W", false)
        stick("Thumbstick1", .5, 0)
        is(three:GetState(), Vector3.new(.25, 0, 0), "half a stick over the curve") is(tilt:GetState(), false, "not up")
        stick("Thumbstick1", 0, .6)
        is(three:GetState(), Vector3.zero, "off to the side") is(tilt:GetState(), true, "past the threshold")
        stick("Thumbstick1", 0, .3) is(tilt:GetState(), true, "above ReleasedThreshold")
        stick("Thumbstick1", 0, 0) is(tilt:GetState(), false, "let go")
        __rs_input_event("Change", "MouseWheel", "Unknown", 0, 0, 1, 0, 0, false, .5)
        is(wheel:GetState(), 30, "a notch over a 60th")
        key("W", true) is(wheel:GetState(), 31, "with a held key")
        __rs_input_frame_end(1 / 60) is(wheel:GetState(), 1, "the frame after")
    "#,
    );
    clean(rt);
}

#[test]
fn actions_register_with_their_first_ancestor_context() {
    let rt = client(
        r#"
        outer = ctx("Outer")
        local folder = Instance.new("Folder", outer)
        nested = act(folder, "nested")
        bind(nested, { KeyCode = K.E })
        inner = Instance.new("InputContext", folder)
        inside = act(inner, "inside")
        bind(inside, { KeyCode = K.E })
        alone = act(workspace, "alone")
        bind(alone, { KeyCode = K.E })
    "#,
    );
    run(
        &rt,
        r#"
        key("E", true)
        is(nested:GetState(), true, "in a folder") is(inside:GetState(), true, "nested context") is(alone:GetState(), true, "default context")
        outer.Enabled = false
        is(nested:GetState(), false, "its context") is(inside:GetState(), true, "its own context")
    "#,
    );
    run(&rt, r#"is(table.concat(log, " "), "nested+ inside+ alone+ nested-", "events")"#);
    clean(rt);
}

#[test]
fn scriptable_bindings_and_types() {
    let rt = client(
        r#"
        local c = ctx("C")
        move = act(c, "move", "Direction2D")
        s = bind(move, { Type = Enum.InputBindingType.Scriptable, KeyCode = K.W })
        keys = bind(move, { Up = K.Up })
        frame = act(c, "frame", "CFrame")
        f = bind(frame, { Type = Enum.InputBindingType.Scriptable })
        off = act(ctx("Off", { Enabled = false }), "off")
        o = bind(off, { Type = Enum.InputBindingType.Scriptable })
        changes = 0
        move.StateChanged:Connect(function() changes += 1 end)
    "#,
    );
    run(
        &rt,
        r#"
        key("W", true) is(move:GetState(), Vector2.zero, "hardware ignored")
        s:Fire(Vector2.xAxis) s:Fire(Vector2.xAxis)
        is(move:GetState(), Vector2.xAxis, "fired")
        key("Up", true) is(move:GetState(), Vector2.one, "with a key") key("Up", false)
        is(move:GetState(), Vector2.xAxis, "still fired")
        s:Fire(Vector2.zero) is(move:GetState(), Vector2.zero, "ended")
        assert(not pcall(function() keys:Fire(Vector2.zero) end)) assert(not pcall(function() s:Fire(1) end))
        is(frame:GetState(), CFrame.identity, "CFrame at rest")
        f:Fire(CFrame.new(1, 2, 3)) is(frame:GetState(), CFrame.new(1, 2, 3), "CFrame")
        o:Fire(true) is(off:GetState(), false, "disabled context")
        keys:Recalibrate()
    "#,
    );
    run(&rt, r#"is(changes, 4, "StateChanged once a state")"#);
    clean(rt);
}

#[test]
fn the_preferred_binding_follows_the_bindings() {
    let rt = client(
        r#"
        jump = act(ctx("C"), "jump")
        pad = bind(jump, { KeyCode = K.ButtonA })
        space = bind(jump, { KeyCode = K.Space })
        seen = {}
        jump:GetPropertyChangedSignal("PreferredBinding"):Connect(function() table.insert(seen, jump.PreferredBinding) end)
    "#,
    );
    run(&rt, r#"is(jump.PreferredBinding, space, "keyboard") space.KeyCode = K.ButtonB"#);
    rt.step(1.0 / 60.0);
    run(&rt, r#"is(jump.PreferredBinding, pad, "none for the keyboard: the first") is(#seen, 1, "changed")"#);
    clean(rt);
}

mod haptics {
    use super::*;
    use crate::runtime::ext::GamepadDevice;

    fn with_pad(setup: &str) -> Runtime {
        let rt = client(setup);
        world(&rt.lua).unwrap().input.gamepads[0] = Some(GamepadDevice::standard());
        rt
    }

    #[test]
    fn waveform_keys_are_sorted_copies() {
        let rt = client("");
        run(
            &rt,
            r#"
            local fx, I = Instance.new("HapticEffect"), Enum.KeyInterpolationMode
            fx.Type = Enum.HapticEffectType.Custom
            is(#fx:GetWaveformKeys(), 0, "none set")
            local keys = { FloatCurveKey.new(200, 0, I.Constant), FloatCurveKey.new(0, 1, I.Linear) }
            fx:SetWaveformKeys(keys)
            keys[1].Value = .5
            local got = fx:GetWaveformKeys()
            is(got[1].Time, 0, "sorted") is(got[2].Time, 200, "sorted") is(got[2].Value, 0, "a copy")
            got[1].Value = .1 table.clear(got)
            is(fx:GetWaveformKeys()[1].Value, 1, "a new array each call")
            fx.Type = Enum.HapticEffectType.UIClick
            local ok, err = pcall(fx.GetWaveformKeys, fx)
            assert(not ok and tostring(err):find("HapticEffect.Type is not Custom", 1, true), err)
            "#,
        );
        clean(rt);
    }

    #[test]
    fn motors_follow_set_motor_and_the_effects_playing() {
        let rt = with_pad(
            r#"
            HS, I = game:GetService("HapticService"), Enum.KeyInterpolationMode
            fx = Instance.new("HapticEffect", workspace)
            fx.Type = Enum.HapticEffectType.Custom
            fx:SetWaveformKeys({ FloatCurveKey.new(0, 1, I.Linear), FloatCurveKey.new(500, 0, I.Linear) })
            ended = 0
            fx.Ended:Connect(function() ended += 1 end)
        "#,
        );
        assert_eq!(take_haptics(&rt.lua), []);
        run(&rt, "HS:SetMotor(Enum.UserInputType.Gamepad1, Enum.VibrationMotor.LeftTrigger, .5)");
        assert_eq!(take_haptics(&rt.lua), [Haptics { pad: 1, left_trigger: 0.5, ..Haptics::default() }]);
        assert_eq!(take_haptics(&rt.lua), [], "only what changed");
        run(&rt, "HS:SetMotor(Enum.UserInputType.Gamepad1, Enum.VibrationMotor.LeftTrigger, 0) fx:Play()");
        let first = take_haptics(&rt.lua);
        assert!(first.len() == 1 && first[0].large > 0.85 && first[0].small > 0.85, "{first:?}");
        for _ in 0..15 {
            rt.step(1.0 / 60.0);
        }
        let half = take_haptics(&rt.lua)[0].large;
        assert!((0.38..0.55).contains(&half), "{half}");
        for _ in 0..20 {
            rt.step(1.0 / 60.0);
        }
        assert_eq!(take_haptics(&rt.lua), [Haptics { pad: 1, ..Haptics::default() }]);
        // Position and Radius of the reference page's picture: the small right
        // motor, neither large one.
        run(&rt, "is(ended, 1, 'Ended') fx.Position = Vector3.new(.5, .5, 0) fx.Radius = 1 fx.Looped = true fx:Play()");
        let at = take_haptics(&rt.lua)[0];
        assert!(at.small > 0.9 && at.large == 0.0, "{at:?}");
        for _ in 0..40 {
            rt.step(1.0 / 60.0);
        }
        assert!(take_haptics(&rt.lua)[0].small > 0.0, "looping");
        run(&rt, "fx:Stop()");
        assert_eq!(take_haptics(&rt.lua), [Haptics { pad: 1, ..Haptics::default() }]);
        rt.step(1.0 / 60.0);
        run(&rt, "is(ended, 1, 'no Ended for a loop or a Stop')");
        clean(rt);
    }

    #[test]
    fn buttons_play_their_hover_and_press_effects() {
        let rt = with_pad(
            r#"
            local gui = Instance.new("ScreenGui", workspace)
            button = Instance.new("TextButton", gui)
            log = {}
            for _, n in { "Hover", "Press" } do
                local fx = Instance.new("HapticEffect", workspace)
                fx.Type = Enum.HapticEffectType.UIClick
                fx.Ended:Connect(function() table.insert(log, n) end)
                button[n .. "HapticEffect"] = fx
            end
        "#,
        );
        let button: mlua::Value = rt.lua.globals().get("button").unwrap();
        let r = opt_inst(&button).unwrap();
        let state = |hover: bool, press: bool| {
            {
                let mut sh = crate::gui::share();
                sh.hovered = if hover { [r].into_iter().collect() } else { Default::default() };
                sh.pressed = press.then_some(r);
            }
            check_gui_state(&rt.lua, r);
            for _ in 0..6 {
                rt.step(1.0 / 60.0);
            }
        };
        state(true, false);
        state(true, true);
        state(true, false); // (Press to Hover: not from idle)
        state(false, false);
        state(true, false);
        run(&rt, r#"is(table.concat(log, " "), "Hover Press Hover", "played")"#);
        crate::gui::share().hovered = Default::default();
        clean(rt);
    }
}

/// Prompts and their indicators as the character walks (ui/proximity-prompts).
mod prompts {
    use super::*;

    #[test]
    fn prompt_limits_and_indicators() {
        DISABLE_STUDIO_PROMPT_UI.with(|c| c.set(true));
        let rt = client("");
        world(&rt.lua).unwrap().input.view_size = [800.0, 600.0];
        let me: mlua::Value = security::with_main_identity(&rt.lua, security::CORE, || {
            rt.lua.load(r#"
                char = Instance.new("Model", workspace)
                root = Instance.new("Part", char)
                root.Name, root.Anchored = "HumanoidRootPart", true
                local me = Instance.new("Player")
                me.Parent = game:GetService("Players")
                me.Character = char
                return me
            "#).eval()
        })
        .unwrap();
        let players = {
            let w = world(&rt.lua).unwrap();
            let d = w.d();
            d.find_child(d.dom.root_ref(), "Players").unwrap()
        };
        store_prop(&rt.lua, players, "LocalPlayer", Variant::Ref(opt_inst(&me).unwrap())).unwrap();
        run(
            &rt,
            r#"
            PPS, X = game:GetService("ProximityPromptService"), Enum.ProximityPromptExclusivity
            log = {}
            for _, ev in { "PromptShown", "PromptHidden", "IndicatorShown", "IndicatorHidden" } do
                PPS[ev]:Connect(function(p) table.insert(log, ev .. p.Name) end)
            end
            function prompt(name, at, t)
                local part = Instance.new("Part", workspace)
                part.Anchored, part.Position = true, at
                local p = Instance.new("ProximityPrompt")
                p.Name, p.Exclusivity, p.RequiresLineOfSight = name, X.AlwaysShow, false
                for k, v in t or {} do p[k] = v end
                p.Parent = part
                return p
            end
            function at(z)
                root.Position = Vector3.new(0, 0, z)
                workspace.CurrentCamera.CFrame = CFrame.lookAt(Vector3.new(0, 5, z + 12), Vector3.new(0, 0, 0))
            end
            function took(want, what)
                table.sort(log)
                is(table.concat(log, " "), want, what)
                table.clear(log)
            end
            at(100)
            a = prompt("A", Vector3.zero, { MaxIndicatorDistance = 40 })
            b = prompt("B", Vector3.new(1, 0, 0))
            assert(PPS.MaxIndicatorsVisible == 16)
            PPS.MaxIndicatorsVisible = 100 is(PPS.MaxIndicatorsVisible, 64, "clamped")
            PPS.MaxIndicatorsVisible = -1 is(PPS.MaxIndicatorsVisible, 0, "clamped")
            PPS.MaxIndicatorsVisible = 16
        "#,
        );
        let steps = [
            ("at(30)", "", "far"),
            ("at(9)", "IndicatorShownA", "within MaxIndicatorDistance"),
            ("PPS.MaxPromptsVisible = 1", "IndicatorHiddenA PromptShownA PromptShownB", "within MaxActivationDistance"),
            ("PPS.MaxPromptsVisible = 16", "PromptHiddenB", "one prompt at most"),
            ("a.Exclusivity = X.OneGlobally b.Exclusivity = X.OneGlobally", "PromptShownB", "both"),
            ("a.Exclusivity = X.AlwaysShow", "PromptHiddenB", "one globally"),
            ("PPS.MaxPromptsVisible = 0", "PromptShownB", "one always, one globally"),
            ("a.Enabled = false", "IndicatorShownA PromptHiddenA PromptHiddenB", "no prompt: A's indicator"),
            ("a.Enabled = true", "IndicatorHiddenA", "disabled"),
            ("PPS.Enabled = false", "IndicatorShownA", "enabled"),
            ("PPS.Enabled = true PPS.MaxIndicatorsVisible = 0", "IndicatorHiddenA", "service off"),
            ("PPS.MaxIndicatorsVisible = 1 c = prompt('C', Vector3.new(0, 0, 5), { MaxIndicatorDistance = 90 })", "", "none allowed"),
            ("at(50)", "IndicatorShownC", "the nearest"),
        ];
        for (next, want, what) in steps {
            // (this step's events are read before the next change)
            rt.step(1.0 / 60.0);
            rt.lua.load(format!("took({want:?}, {what:?}) {next}")).exec().unwrap_or_else(|e| panic!("{e}"));
            rt.step(1.0 / 60.0);
        }
        run(&rt, r#"took("", "still C") c.Enabled = false"#);
        clean(rt);
    }
}

/// UIDragDetector (ui/ui-drag-detectors and its reference page), dragged by
/// the pointer and in UI selection mode.
mod ui_drags {
    use super::*;

    fn layout(setup: &str) -> ((crate::gui::ShareChannel, std::sync::MutexGuard<'static, ()>), Runtime) {
        let alone = crate::gui::alone_on_channels();
        let channel = (crate::gui::share_channel(2), alone);
        let rt = client(&format!(
            r#"
            screen = Instance.new("ScreenGui", workspace)
            function make(parent, x, y, w, h)
                local f = Instance.new("Frame")
                f.Position, f.Size = UDim2.fromOffset(x, y), UDim2.fromOffset(w, h)
                f.Parent = parent
                return f
            end
            panel = make(screen, 100, 100, 400, 200)
            f = make(panel, 50, 50, 40, 20)
            dd = Instance.new("UIDragDetector")
            {setup}
            dd.Parent = f
        "#
        ));
        (channel, rt)
    }
    /// The pointer goes down at `from`, through each of `to`, then up.
    fn drag(rt: &Runtime, from: (f32, f32), to: &[(f32, f32)]) {
        let f: mlua::Value = rt.lua.globals().get("f").unwrap();
        let r = opt_inst(&f).unwrap();
        crate::gui::share().touch_dragging = true;
        crate::gui::share().drags.push((r, 0, from.0, from.1));
        for p in to {
            crate::gui::share().drags.push((r, 1, p.0, p.1));
            rt.step(1.0 / 60.0);
        }
        let last = to.last().copied().unwrap_or(from);
        crate::gui::share().drags.push((r, 2, last.0, last.1));
        crate::gui::share().touch_dragging = false;
        rt.step(1.0 / 60.0);
    }

    #[test]
    fn styles_limits_and_bounds() {
        let (_channel, rt) = layout("");
        drag(&rt, (160.0, 160.0), &[(170.0, 165.0), (190.0, 150.0)]);
        run(&rt, "is(f.Position, UDim2.fromOffset(80, 40), 'plane') is(dd.DragUDim2, UDim2.fromOffset(30, -10), 'DragUDim2')");
        // The limits hold the total of all drags.
        run(&rt, "dd.MaxDragTranslation = UDim2.fromOffset(50, 0)");
        drag(&rt, (0.0, 0.0), &[(100.0, 100.0)]);
        run(&rt, "is(dd.DragUDim2, UDim2.fromOffset(50, 90), 'limited') is(f.Position, UDim2.fromOffset(100, 140), 'at the limit')");
        // Written with no drag it moves the object; along a line; in a box.
        run(&rt, "dd.MaxDragTranslation = UDim2.new() dd.DragUDim2 = UDim2.new() is(f.Position, UDim2.fromOffset(50, 50), 'DragUDim2 written') dd.DragStyle = Enum.UIDragDetectorDragStyle.TranslateLine");
        drag(&rt, (0.0, 0.0), &[(20.0, 90.0)]);
        run(&rt, "is(f.Position, UDim2.fromOffset(70, 50), 'line') dd.DragStyle = Enum.UIDragDetectorDragStyle.TranslatePlane dd.BoundingUI = panel dd.ResponseStyle = Enum.UIDragDetectorResponseStyle.Offset");
        drag(&rt, (170.0, 150.0), &[(180.0, 150.0), (900.0, -900.0)]);
        run(&rt, "is(f.Position, UDim2.fromOffset(360, 0), 'bounded')");
        clean(rt);
    }

    #[test]
    fn rotation_goes_past_half_a_circle() {
        let (_channel, rt) = layout("dd.DragStyle = Enum.UIDragDetectorDragStyle.Rotate");
        drag(&rt, (270.0, 160.0), &[(170.0, 260.0), (70.0, 160.0), (170.0, 60.0)]);
        run(&rt, "is(dd.DragRotation, 270, 'DragRotation') is(f.Rotation, 270, 'Rotation')");
        clean(rt);
    }

    #[test]
    fn functions_take_and_return_the_drag() {
        let (_channel, rt) = layout(
            r#"
            order = {}
            dd:AddConstraintFunction(5, function(p, r) table.insert(order, 5) return p end)
            first = dd:AddConstraintFunction(1, function(p, r)
                table.insert(order, 1)
                return UDim2.fromOffset(math.round(p.X.Offset / 50) * 50, p.Y.Offset), r + 15
            end)
            "#,
        );
        // (the final position in the parent, by default)
        drag(&rt, (0.0, 0.0), &[(30.0, 7.0)]);
        run(&rt, "is(f.Position, UDim2.fromOffset(100, 57), 'snapped') is(f.Rotation, 15, 'turned') assert(order[1] == 1 and order[2] == 5, 'least first') first:Disconnect() f.Rotation = 0");
        drag(&rt, (0.0, 0.0), &[(30.0, 0.0)]);
        run(
            &rt,
            r#"
            is(f.Position, UDim2.fromOffset(130, 57), "disconnected")
            f.Position = UDim2.fromOffset(50, 50)
            dd.DragStyle = Enum.UIDragDetectorDragStyle.Scriptable
            dd.DragRelativity = Enum.UIDragDetectorDragRelativity.Relative
            dd:SetDragStyleFunction(function(at) if at.X < 100 then return UDim2.fromOffset(at.X, 1), 5 end end)
            "#,
        );
        drag(&rt, (0.0, 0.0), &[(10.0, 0.0), (200.0, 0.0)]);
        run(&rt, "is(f.Position, UDim2.fromOffset(60, 51), 'by the function, still for nil') is(f.Rotation, 5, 'its rotation')");
        // In the screen's space, as the return says.
        run(
            &rt,
            r#"
            f.Rotation = 0
            dd:SetDragStyleFunction(function(at)
                return UDim2.fromOffset(at.X, at.Y), 0, Enum.UIDragDetectorDragRelativity.Absolute, Enum.UIDragDetectorDragSpace.LayerCollector
            end)
            "#,
        );
        drag(&rt, (0.0, 0.0), &[(120.0, 130.0)]);
        run(&rt, "is(f.Position, UDim2.fromOffset(20, 30), 'LayerCollector')");
        clean(rt);
    }

    #[test]
    fn a_controller_drags_the_selected_object() {
        let (_channel, rt) = layout(
            r#"
            dd.SelectionModeDragSpeed = UDim2.new(-1, 60, 0, 120)
            events = {}
            for _, n in { "DragStart", "DragContinue", "DragEnd" } do
                dd[n]:Connect(function() if events[#events] ~= n then table.insert(events, n) end end)
            end
            "#,
        );
        run(&rt, "is(dd.SelectionModeDragSpeed, UDim2.fromOffset(60, 120), 'below 0') f.Selectable = true game:GetService('GuiService').SelectedObject = f");
        run(&rt, "key('Return', true) stick('Thumbstick1', 1, 0)");
        assert!(crate::gui::share().selection_drag, "the selection stays");
        for _ in 0..29 {
            rt.step(1.0 / 60.0);
        }
        run(&rt, "stick('Thumbstick1', 0, 0) assert(math.abs(f.Position.X.Offset - 80) <= 1.5, tostring(f.Position)) key('Return', false)");
        assert!(!crate::gui::share().selection_drag);
        run(&rt, "is(table.concat(events, ' '), 'DragStart DragContinue DragEnd', 'events')");
        // Turned by the D-pad or the arrow keys.
        run(&rt, "dd.DragStyle = Enum.UIDragDetectorDragStyle.Rotate dd.SelectionModeRotateSpeed = 60 key('Return', true) key('Right', true)");
        for _ in 0..29 {
            rt.step(1.0 / 60.0);
        }
        run(&rt, "key('Right', false) key('Return', false) assert(math.abs(f.Rotation - 30) <= 1.5, tostring(f.Rotation))");
        clean(rt);
    }
}

/// An InputActionLabel shows the preferred binding: its text and image are
/// stored for the interface to draw, follow the device and a rebinding, and
/// each change is told once.
#[test]
fn an_input_action_label_follows_its_binding() {
    let rt = client(
        r#"
        jump = act(ctx("C"), "Jump")
        space = bind(jump, { KeyCode = K.Space, PrimaryModifier = K.LeftControl })
        pad = bind(jump, { KeyCode = K.ButtonA, DisplayName = "Leap" })
        label = Instance.new("InputActionLabel", workspace)
        empty = Instance.new("InputActionLabel", workspace)
        label.InputAction = jump
        told = {}
        for _, p in { "ResolvedText", "ResolvedImageContent" } do
            label:GetPropertyChangedSignal(p):Connect(function() table.insert(told, p) end)
        end
    "#,
    );
    let stored = |name: &str| {
        let w = rt.world_mut().unwrap();
        let label = w.d().dom.descendants().find(|i| i.class == "InputActionLabel" && i.properties.get(&rbx_dom_weak::ustr("InputAction")).is_some_and(|v| matches!(v, Variant::Ref(r) if r.is_some()))).unwrap();
        match w.d().prop(label.referent(), name) {
            Some(Variant::String(s)) => s,
            Some(Variant::Content(c)) => c.as_uri().unwrap_or("").to_string(),
            _ => String::new(),
        }
    };
    run(&rt, "table.clear(told) first = label.ResolvedText assert(first ~= '' and empty.ResolvedText == '', first)");
    assert!(stored("ResolvedText").contains(" + "), "{}", stored("ResolvedText"));
    run(&rt, "space.KeyCode = K.F");
    assert!(stored("ResolvedText").ends_with(" + F"), "{}", stored("ResolvedText"));
    run(&rt, "is(#told, 1, table.concat(told, ' ')) table.clear(told) space.DisplayImage = Content.fromUri('rbxassetid://5')");
    assert_eq!((stored("ResolvedText"), stored("ResolvedImageContent")), (String::new(), "rbxassetid://5".into()));
    run(&rt, "is(#told, 2, table.concat(told, ' ')) label.TextSize = 500 is(label.TextSize, 200, 'the largest text') label.InputAction = nil is(label.ResolvedText, '', 'none')");
    // An image made by the game, and the key whose own string is a blank.
    run(&rt, r#"
        made = game:GetService("AssetService"):CreateEditableImage({ Size = Vector2.new(4, 4) })
        space.DisplayImage = Content.fromObject(made) label.InputAction = jump
    "#);
    assert!(stored("ResolvedImageContent").starts_with("rbxtemp://"), "{}", stored("ResolvedImageContent"));
    run(&rt, "is(label.ResolvedImageContent.Object, made, 'object') space.DisplayImage = Content.none space.KeyCode = K.Space");
    assert!(stored("ResolvedText").ends_with(" + Space"), "{}", stored("ResolvedText"));
}

/// GamepadService's virtual cursor and StarterGui.VirtualCursorMode, as the
/// reference page and Roblox's posts give them (domains/pad_cursor.luau).
#[test]
fn a_controllers_virtual_cursor() {
    use crate::runtime::ext::GamepadDevice;
    let mut d = Document::new_place();
    let root = d.dom.root_ref();
    let players = d.find_child(root, "Players").unwrap_or_else(|| d.dom.insert(root, InstanceBuilder::new("Players")));
    let me = InstanceBuilder::new("Player").with_child(InstanceBuilder::new("PlayerGui").with_name("PlayerGui"));
    let me = d.dom.insert(players, me);
    d.dom.get_by_ref_mut(players).unwrap().properties.insert("LocalPlayer".into(), Variant::Ref(me));
    let rt = client_of(d, r#"pg = game:GetService("Players").LocalPlayer.PlayerGui"#);
    {
        let mut w = world(&rt.lua).unwrap();
        w.input.view_size = [800.0, 600.0];
        w.input.gamepads[0] = Some(GamepadDevice {
            keys: vec!["ButtonA", "ButtonSelect", "Thumbstick1"],
            held: vec![],
            axes: vec![],
        });
    }
    run(
        &rt,
        r#"
        GS, gui, UIS = game:GetService("GamepadService"), game:GetService("GuiService"), game:GetService("UserInputService")
        screen = Instance.new("ScreenGui", pg)
        function button(name, x, y, parent)
            local b = Instance.new("TextButton")
            b.Name, b.Position, b.Size, b.Parent = name, UDim2.fromOffset(x, y), UDim2.fromOffset(60, 30), parent or screen
            for _, e in { "MouseEnter", "MouseLeave", "SelectionGained" } do
                b[e]:Connect(function() table.insert(log, name .. e) end)
            end
            return b
        end
        a, b = button("a", 100, 100), button("b", 300, 100)
        frame = Instance.new("ScrollingFrame", screen)
        frame.Position, frame.Size, frame.CanvasSize = UDim2.fromOffset(500, 100), UDim2.fromOffset(200, 200), UDim2.fromOffset(0, 1000)
        deep = button("deep", 0, 600, frame)
        flips = 0
        GS:GetPropertyChangedSignal("GamepadCursorEnabled"):Connect(function() flips += 1 end)
        seen = {}
        UIS.InputChanged:Connect(function(io, gpe) if io.KeyCode == K.Thumbstick1 then table.insert(seen, gpe) end end)
        function said() local s = table.concat(log, " ") table.clear(log) return s end
        "#,
    );
    run(
        &rt,
        r#"
        assert(not pcall(GS.EnableGamepadCursor, GS, screen) and not pcall(GS.EnableGamepadCursor, GS, Instance.new("Frame")), "errors")
        assert(not GS.GamepadCursorEnabled and flips == 0)
        GS:EnableGamepadCursor(a)
        assert(GS.GamepadCursorEnabled)
        "#,
    );
    let at = |rt: &Runtime| world(&rt.lua).unwrap().input.pad_cursor.map(|c| (c.at, c.over));
    assert_eq!(at(&rt), Some(([130.0, 173.0], true)), "in the middle of the button, below the inset");
    run(&rt, r#"is(flips, 1, "told") is(gui.SelectedObject, a, "selected") is(said(), "aMouseEnter aSelectionGained", "heard") stick("Thumbstick1", 1, 0)"#);
    for _ in 0..60 {
        rt.step(1.0 / 60.0);
        if at(&rt).unwrap().0[0] > 305.0 {
            break;
        }
    }
    run(
        &rt,
        r#"
        stick("Thumbstick1", 0, 0)
        assert(#seen >= 1 and seen[1], "the stick is the cursor's")
        is(gui.SelectedObject, b, "the next one")
        assert(said():find("aMouseLeave.*bMouseEnter"), "left and entered")
        b.Selectable = false
        "#,
    );
    run(&rt, r#"is(gui.SelectedObject, nil, "not Selectable") a.Visible = false GS:EnableGamepadCursor(a)"#);
    assert!(at(&rt).unwrap().0[0] > 300.0, "an object it cannot start on leaves it where it is");
    // Off: nothing stays selected, and the stick is the game's again.
    run(&rt, r#"table.clear(seen) GS:DisableGamepadCursor() assert(not GS.GamepadCursorEnabled) stick("Thumbstick1", 1, 0)"#);
    run(&rt, r#"is(flips, 2, "told") is(seen[1], false, "the game's")"#);
    assert_eq!(at(&rt), None);
    // A frame scrolls to what is outside its window, and at its edge.
    run(&rt, r#"stick("Thumbstick1", 0, 0) GS:EnableGamepadCursor(deep)"#);
    run(&rt, r#"is(gui.SelectedObject, deep, "scrolled to") is(frame.CanvasPosition.Y, 515, "canvas") GS:EnableGamepadCursor(frame)"#);
    assert_eq!(at(&rt).unwrap().0, [600.0, 258.0]);
    run(&rt, r#"was = frame.CanvasPosition.Y stick("Thumbstick1", 0, -1)"#);
    for _ in 0..60 {
        rt.step(1.0 / 60.0);
        if world(&rt.lua).unwrap().input.pad_cursor.unwrap().scroll == [0, 1] {
            break;
        }
    }
    run(&rt, r#"stick("Thumbstick1", 0, 0)"#);
    run(&rt, r#"assert(frame.CanvasPosition.Y > was + 5, "scrolls at rest") GS:DisableGamepadCursor()"#);
    // ButtonA drags a UIDragDetector's object along with it.
    run(
        &rt,
        r#"
        drags = 0
        dd = Instance.new("UIDragDetector", b)
        dd.DragContinue:Connect(function() drags += 1 end)
        b.Selectable = true
        GS:EnableGamepadCursor(b)
        "#,
    );
    let from = at(&rt).unwrap().0[0];
    run(&rt, r#"is(gui.SelectedObject, b, "over it") __rs_input_event("Begin", "Gamepad1", "ButtonA", 0, 0, 1, 0, 0, false) stick("Thumbstick1", 1, 0)"#);
    for _ in 0..20 {
        rt.step(1.0 / 60.0);
    }
    run(&rt, r#"stick("Thumbstick1", 0, 0)"#);
    let by = at(&rt).unwrap().0[0] - from;
    assert!(by > 10.0, "{by}");
    run(&rt, &format!(r#"assert(drags > 0 and math.abs(b.AbsolutePosition.X - 300 - {by}) < 1.5, `{{b.AbsolutePosition}} not {by}`) is(gui.SelectedObject, b, "kept")"#));
    run(
        &rt,
        r#"
        __rs_input_event("End", "Gamepad1", "ButtonA", 0, 0, 0, 0, 0, false)
        GS:DisableGamepadCursor()
        b.Position = UDim2.fromOffset(300, 100)
        dd:Destroy()
        "#,
    );
    // The place's own switch: the View button, unless AutoSelectGuiEnabled is off.
    run(
        &rt,
        r#"
        function view()
            __rs_input_event("Begin", "Gamepad1", "ButtonSelect", 0, 0, 1, 0, 0, false)
            __rs_input_event("End", "Gamepad1", "ButtonSelect", 0, 0, 0, 0, 0, false)
            return GS.GamepadCursorEnabled
        end
        assert(not view(), "off by default")
        __rs_set_raw(game.StarterGui, "VirtualCursorMode", Enum.VirtualCursorMode.Enabled)
        gui.AutoSelectGuiEnabled = false
        assert(not view(), "kept out")
        gui.AutoSelectGuiEnabled = true
        assert(view(), "on")
        "#,
    );
    assert_eq!(at(&rt).unwrap().0, [400.0, 300.0], "in the middle of the view");
    run(&rt, "assert(not view(), 'and off')");
    clean(rt);
}
