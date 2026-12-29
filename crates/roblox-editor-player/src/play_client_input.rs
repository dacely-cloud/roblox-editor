//! What the player did since the last frame, and its way to the client's scripts.
//! In Roblox's frame it comes after Heartbeat and before BindToRenderStep.
use super::*;

pub(super) struct ClientInput {
    gui_events: Vec<GuiEvent>,
    gui_layout: roblox_editor_engine::gui::GuiLayoutDelta,
    pub(super) max_tb_seq: u64,
    mouse_events: Vec<(u8, bool, bool)>,
    menu_events: Vec<bool>,
    menu_open: bool,
    touch_input: Vec<(crate::touch::TouchEvent, bool)>,
    touch_mode: bool,
    mouse: (f64, f64),
    mouse_delta: glam::Vec2,
    mouse_moved: bool,
    mouse_move_processed: bool,
    wheel: Vec<f32>,
    wheel_processed: bool,
    window_focus: Option<bool>,
    virtual_pad: Option<u8>,
    pub(super) gamepads: crate::gamepad::Frame,
    pub(super) keys: HashSet<String>,
    began: Vec<(String, bool)>,
    ended: Vec<(String, bool)>,
    again: Vec<(String, bool, bool)>,
    passes: KeyPasses,
    perf_stats_toggle: bool,
    /// The buttons pressed in the player's GUI, which the server's scripts hear too.
    pub(super) server_buttons: Vec<GuiEvent>,
}

impl Game {
    /// Takes what the client in front has not heard yet.
    pub(super) fn take_client_input(&mut self, is_focused: bool, display_keys: &mut PlayKeys) -> ClientInput {
        let focused_now = display_keys.focused;
        let (gui_events, gui_layout, mouse_events, menu_events, menu_open) =
            match self.play.as_mut() {
                Some(s) => (
                    std::mem::take(&mut s.game.gui_events),
                    std::mem::take(&mut s.game.gui_layout_delta),
                    std::mem::take(&mut s.game.uis_mouse),
                    std::mem::take(&mut s.game.menu_events),
                    s.game.menu_open,
                ),
                None => Default::default(),
            };
        let touch_input = self.play.as_mut().map(|s| std::mem::take(&mut s.game.touch_input)).unwrap_or_default();
        let touch_mode = self.client_touch_mode();
        let server_buttons = gui_events.iter()
            .filter(|event| matches!(event, GuiEvent::Fire(_, "MouseButton1Down" | "MouseButton1Click", _)))
            .cloned()
            .collect();
        let (mouse_xy, mouse_delta, mouse_moved, mouse_move_processed, wheel, wheel_processed) =
            match self.play.as_mut() {
                Some(s) => {
                    let xy = s.game.last_pointer.map(|p| p.xy).unwrap_or([0.0, 0.0]);
                    (
                        xy,
                        std::mem::take(&mut s.mouse_delta),
                        std::mem::take(&mut s.mouse_moved),
                        std::mem::take(&mut s.mouse_move_processed),
                        std::mem::take(&mut s.wheel),
                        std::mem::take(&mut s.wheel_processed),
                    )
                }
                None => ([0.0, 0.0], glam::Vec2::ZERO, false, false, Vec::new(), false),
            };
        let (mx, my) = (
            mouse_xy[0] as f64,
            (mouse_xy[1] - mech::GUI_TOP_INSET) as f64,
        );
        let window_focus_change = if is_focused {
            self.play.as_mut().and_then(|s| {
                (s.window_focused != focused_now).then(|| {
                    s.window_focused = focused_now;
                    focused_now
                })
            })
        } else {
            None
        };
        let accepts_gamepad = is_focused && focused_now && (self.is_multi_window() || self.play_game_input());
        // (Roblox's own menu, where it runs, hears the pad as a script.)
        let pad_menu = !self.play.as_ref().is_some_and(|s| s.game.core_scripts_active) && self.show_core_gui;
        let virtual_pad = if is_focused { self.simulated_pad().map(|slot| slot as u8) } else { None };
        let asked = is_focused
            && self.play.as_ref().and_then(|s| s.other_doc.as_ref()).is_some_and(|cd| roblox_editor_engine::gui::question(cd).is_some());
        let mut answers: Vec<crate::gamepad::Input> = Vec::new();
        let gamepads = if is_focused {
            self.play
                .as_mut()
                .map(|s| {
                    let mut frame = s.gamepads.poll(accepts_gamepad);
                    let pad = std::mem::take(&mut s.pad_inputs);
                    if accepts_gamepad {
                        frame.inputs.extend(pad);
                    } else {
                        frame.inputs.extend(pad.into_iter().filter(|i| i.state == "End" || (i.state == "Change" && i.position == glam::Vec3::ZERO)));
                        frame.inputs.extend(s.virtual_pad.release_all());
                    }
                    s.virtual_pad.heard = accepts_gamepad && !menu_open;
                    let taker = if menu_open { Some(Taker::Menu) } else { asked.then_some(Taker::Question) };
                    if pad_menu || taker.is_some() {
                        answers = s.pad_menu.route(&mut frame.inputs, taker);
                    }
                    if let Some(slot) = s.virtual_pad.slot {
                        frame.devices[slot] = Some(s.virtual_pad.device());
                    }
                    if taker.is_some() {
                        // (what is held now is the menu's, not the game's)
                        for pad in frame.devices.iter_mut().flatten() {
                            pad.held.clear();
                            pad.axes.clear();
                        }
                    }
                    frame
                })
                .unwrap_or_default()
        } else {
            Default::default()
        };
        if !gamepads.inputs.is_empty() || !answers.is_empty() {
            let mut nav_dir: Option<(f32, f32, &'static str)> = None;
            let mut nav_activate = false;
            let mut nav_back = false;
            let mut nav_toggle = false;
            for input in gamepads.inputs.iter().chain(&answers) {
                if input.state == "Begin" {
                    match input.key {
                        "DPadUp" => nav_dir = Some((0.0, -1.0, "NextSelectionUp")),
                        "DPadDown" => nav_dir = Some((0.0, 1.0, "NextSelectionDown")),
                        "DPadLeft" => nav_dir = Some((-1.0, 0.0, "NextSelectionLeft")),
                        "DPadRight" => nav_dir = Some((1.0, 0.0, "NextSelectionRight")),
                        "ButtonA" => nav_activate = true,
                        "ButtonB" => nav_back = true,
                        "ButtonSelect" => nav_toggle = true,
                        _ => {}
                    }
                } else if input.key == "Thumbstick1" {
                    let sx: i8 = if input.position.x > 0.55 {
                        1
                    } else if input.position.x < -0.55 {
                        -1
                    } else {
                        0
                    };
                    let sy: i8 = if input.position.y > 0.55 {
                        -1
                    } else if input.position.y < -0.55 {
                        1
                    } else {
                        0
                    };
                    let prev = self.gui.pad_nav_stick;
                    self.gui.pad_nav_stick = (sx, sy);
                    if nav_dir.is_none() && (sx, sy) != prev {
                        if sy < 0 && prev.1 >= 0 {
                            nav_dir = Some((0.0, -1.0, "NextSelectionUp"));
                        } else if sy > 0 && prev.1 <= 0 {
                            nav_dir = Some((0.0, 1.0, "NextSelectionDown"));
                        } else if sx < 0 && prev.0 >= 0 {
                            nav_dir = Some((-1.0, 0.0, "NextSelectionLeft"));
                        } else if sx > 0 && prev.0 <= 0 {
                            nav_dir = Some((1.0, 0.0, "NextSelectionRight"));
                        }
                    }
                }
            }
            if nav_dir.is_some() || nav_activate || nav_back || nav_toggle {
                if let Some(cd) = self.play.as_ref().and_then(|s| s.other_doc.as_ref()) {
                    self.gui.navigate_gamepad(cd, nav_dir, nav_activate, nav_back, nav_toggle);
                }
            }
        }
        if asked && !menu_open {
            // (`centre_dot`: the controller was used last)
            if let Some(s) = self.play.as_ref().filter(|s| s.client.as_ref().and_then(|c| c.world.as_ref()).is_some_and(|w| w.input.centre_dot)) {
                if let Some(cd) = s.other_doc.as_ref() {
                    self.gui.select_answer(cd);
                }
            }
        }
        ClientInput {
            max_tb_seq: 0,
            gui_events,
            gui_layout,
            mouse_events,
            menu_events,
            menu_open,
            touch_input,
            touch_mode,
            mouse: (mx, my),
            mouse_delta,
            mouse_moved,
            mouse_move_processed,
            wheel,
            wheel_processed,
            window_focus: window_focus_change,
            virtual_pad,
            gamepads,
            keys: display_keys.keys.clone(),
            began: std::mem::take(&mut display_keys.began),
            ended: std::mem::take(&mut display_keys.ended),
            again: std::mem::take(&mut display_keys.again),
            passes: std::mem::take(&mut display_keys.passes),
            perf_stats_toggle: display_keys.perf_stats_toggle,
            server_buttons,
        }
    }

    /// The preview's client half hears the player as its frame begins: after
    /// the last frame's Heartbeat and before this one's BindToRenderStep, so
    /// that this frame's picture already shows the answer.
    pub(crate) fn preview_input(&mut self, dt: f32, keyboard: &PlayKeyboard) {
        let Some(viewed) = self.play.as_ref().filter(|s| s.mode == RunMode::Play && s.client_count == 1).map(|s| s.viewed_client) else {
            return;
        };
        if let Some(s) = self.play.as_mut() {
            s.fired_input = None;
        }
        self.server_front();
        let mut keys = self.capture_play_keys(keyboard);
        let is_focused = self.focused_play_client() == Some(viewed);
        if !is_focused && keys.ended.is_empty() {
            keys = PlayKeys::default();
        }
        // (first the game's own part: where the pointer is, and which fingers a
        // DragDetector holds, decide what scripts hear)
        self.game_inputs();
        self.tell_client_equipped();
        if is_focused {
            self.game_client_inputs();
        }
        self.check_client_tool();
        let mut input = self.take_client_input(is_focused, &mut keys);
        let (cuis, gui_service) = self.play.as_ref().and_then(|s| s.other_doc.as_ref()).map_or((None, None), |cd| {
            let service = |name| cd.find_child(cd.dom.root_ref(), name);
            (service("UserInputService"), service("GuiService"))
        });
        let mut motors = Vec::new();
        self.with_side(Side::Client, |rt, _, _| {
            input.tell(rt, cuis, &mut ());
            input.fire(rt, cuis, gui_service, dt);
            motors = roblox_editor_engine::runtime::domains::gui_input::take_haptics(&rt.lua);
        });
        if let Some(s) = self.play.as_mut().filter(|_| is_focused) {
            s.gamepads.vibrate(&motors);
        }
        self.fire_server_gui_buttons(std::mem::take(&mut input.server_buttons));
        self.game_requests(Side::Client);
        self.shown_front();
        if let Some(s) = self.play.as_mut() {
            s.fired_input = Some(input);
        }
    }
}

/// Whether a TextBox of this game has the keyboard, as its scripts see it now.
fn typing(rt: &Runtime) -> bool {
    let focus = roblox_editor_engine::gui::share().focus;
    focus.is_some_and(|r| rt.world_mut().is_some_and(|w| w.d().dom.get_by_ref(r).is_some()))
}

impl ClientInput {
    /// Brings what scripts can read up to date, then the device's and the layout's own events.
    pub(super) fn tell(&mut self, rt: &Runtime, cuis: Option<Ref>, host: &mut dyn GameHost) {
        if let Some(mut w) = rt.world_mut() {
            *w.keys_down = self.keys.clone();
            let gui_layout_delta = std::mem::take(&mut self.gui_layout);
            if !gui_layout_delta.is_empty() {
                let old = gui_layout_delta.reset.then(|| std::mem::take(&mut w.input.gui_layout));
                w.input.apply_gui_layout_delta(gui_layout_delta);
                if let Some(old) = old {
                    host.keep_play_layout(&old, &mut w.input.gui_layout);
                }
                w.input.gui_layout_gen = w.input.gui_layout_gen.wrapping_add(1).max(1);
            }
            w.input.menu_open = self.menu_open;
            w.input.virtual_pad = self.virtual_pad;
            // Before the device's Changed events, so their handlers read
            // GamepadEnabled / the pads as they are now.
            w.input.gamepads = self.gamepads.devices.clone();
        }
        {
            let _s = roblox_editor_core::bench::scope("p6b_layout_changes");
            if let Some(uis) = cuis.filter(|_| self.gamepads.vacated != 0) {
                for i in (0..8).filter(|i| self.gamepads.vacated & (1 << i) != 0) {
                    let pad = LEnumItem::from_name("UserInputType", &format!("Gamepad{}", i + 1))
                        .and_then(|e| roblox_editor_engine::ltypes::enum_value(&rt.lua, e).ok())
                        .unwrap_or(Value::Nil);
                    rt.fire(uis, "GamepadDisconnected", vec![pad]);
                }
            }
            let _ = roblox_editor_engine::runtime::ext::fire_device_changes(&rt.lua);
            let _ = roblox_editor_engine::runtime::ext::fire_layout_changes(&rt.lua);
        }
    }

    /// The events themselves.
    pub(super) fn fire(&mut self, rt: &Runtime, cuis: Option<Ref>, gui_service: Option<Ref>, dt: f32) {
        let (mx, my) = self.mouse;
        let gui_events = std::mem::take(&mut self.gui_events);
        if let Some(gs) = gui_service {
            for open in &self.menu_events {
                rt.fire(gs, if *open { "MenuOpened" } else { "MenuClosed" }, vec![]);
            }
        }
        // A focus that a script takes on one of these has nothing to do with the last key.
        let pressed_elsewhere = !self.mouse_events.is_empty()
            || self.touch_input.iter().any(|(event, _)| matches!(event, crate::touch::TouchEvent::Began { .. } | crate::touch::TouchEvent::Ended { .. }))
            || gui_events.iter().any(|event| matches!(event, GuiEvent::Fire(_, "Activated" | "SecondaryActivated", _)))
            || self.gamepads.inputs.iter().any(|input| input.state == "Begin");
        if pressed_elsewhere {
            roblox_editor_engine::gui::share().heard_key = None;
        }
        let ev = |state: &str,
                  uit: &str,
                  key: &str,
                  pos: (f64, f64, f64),
                  delta: (f64, f64),
                  gpe: bool| {
            let s = |x: &str| Value::String(rt.lua.create_string(x).expect("lua string"));
            rt.spawn_global(
                "__rs_input_event",
                vec![
                    s(state),
                    s(uit),
                    s(key),
                    Value::Number(pos.0),
                    Value::Number(pos.1),
                    Value::Number(pos.2),
                    Value::Number(delta.0),
                    Value::Number(delta.1),
                    Value::Boolean(gpe),
                ],
            );
        };
        rt.spawn_global("__rs_input_frame_end", vec![Value::Number(dt as f64)]);
        // In their own order: up to the last press before what the GUI makes of
        // them, the releases that follow after the way the mouse went.
        let (presses, releases) = self.mouse_events.split_at(self.mouse_events.iter().rposition(|e| e.1).map_or(0, |last| last + 1));
        // A right button that comes up before another goes down: its drag is told first.
        let (dragged, presses) = presses.split_at(presses.iter().position(|e| e.0 == 2 && !e.1).unwrap_or(0));
        let mouse_buttons = |events: &[(u8, bool, bool)]| {
            for (button, down, processed) in events {
                let uit = ["MouseButton1", "MouseButton2", "MouseButton3"][usize::from(*button) - 1];
                ev(
                    if *down { "Begin" } else { "End" },
                    uit,
                    "Unknown",
                    (mx, my, 0.0),
                    (0.0, 0.0),
                    *processed,
                );
            }
        };
        let allow_mouse = !self.touch_mode || roblox_editor_engine::mouse_lock::virtual_mouse_active();
        let drag_ends_early = presses.first().is_some_and(|e| e.0 == 2 && !e.1);
        let (moved, way, move_processed) = (self.mouse_moved, self.mouse_delta, self.mouse_move_processed);
        let mouse_way = || {
            if moved && allow_mouse {
                ev(
                    "Change",
                    "MouseMovement",
                    "Unknown",
                    (mx, my, 0.0),
                    (way.x as f64, way.y as f64),
                    move_processed,
                );
            }
        };
        if drag_ends_early {
            mouse_buttons(dragged);
            mouse_way();
        }
        use crate::touch::TouchEvent as TE;
        let touch_input = std::mem::take(&mut self.touch_input);
        let has_touch = !touch_input.is_empty();
        let has_begin = touch_input.iter().any(|(e, _)| matches!(e, TE::Began { .. }));
        let mut t_pre_moved = Vec::new();
        let mut t_pre_ended: Vec<(TE, bool)> = Vec::new();
        let mut pre_ended_ids: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut t_began: Vec<(TE, bool)> = Vec::new();
        let mut t_moved: Vec<(TE, bool)> = Vec::new();
        let mut t_ended: Vec<(TE, bool)> = Vec::new();
        let mut moved_idx_by_id: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        for (e, gpe) in touch_input {
            match e {
                TE::Began { .. } => {
                    t_began.push((e, gpe));
                }
                TE::Moved { id, pos, delta } => {
                    // Coalesce multiple `Moved` samples for the same finger that arrived across
                    // high-refresh UI frames before this client tick: summing `delta` and keeping
                    // the latest `pos` prevents the second sample from clobbering the shared
                    // `InputObject.Delta` before deferred `InputChanged` / `TouchMoved` run.
                    if let Some(&idx) = moved_idx_by_id.get(&id) {
                        if let TE::Moved { pos: prev_pos, delta: prev_delta, .. } = &mut t_moved[idx].0 {
                            *prev_pos = pos;
                            *prev_delta += delta;
                        }
                    } else {
                        moved_idx_by_id.insert(id, t_moved.len());
                        t_moved.push((TE::Moved { id, pos, delta }, gpe));
                    }
                }
                TE::LongPress { state: crate::touch::GestureState::Begin | crate::touch::GestureState::Change, .. }
                | TE::Pan { state: crate::touch::GestureState::Begin | crate::touch::GestureState::Change, .. }
                | TE::Pinch { state: crate::touch::GestureState::Begin | crate::touch::GestureState::Change, .. }
                | TE::Rotate { state: crate::touch::GestureState::Begin | crate::touch::GestureState::Change, .. } => {
                    t_moved.push((e, gpe));
                }
                TE::Ended { id, .. } if has_begin && t_began.is_empty() => {
                    // Preserve chronological order when a previous finger lifts (or is
                    // cancelled) BEFORE a new finger starts in the same tick (e.g. fast
                    // re-touch on Android reusing pointer_id=0), so DynamicThumbstick /
                    // CameraInput release the old InputObject before evaluating the new Begin.
                    // Carry its final moves and pan changes along. Otherwise a late Move
                    // recreates the old touch after End and can capture the next drag.
                    t_pre_moved.append(&mut t_moved);
                    moved_idx_by_id.clear();
                    pre_ended_ids.insert(id);
                    t_pre_ended.push((e, gpe));
                }
                TE::Tap { .. }
                | TE::Swipe { .. }
                | TE::LongPress { state: crate::touch::GestureState::End, .. }
                | TE::Pan { state: crate::touch::GestureState::End, .. }
                | TE::Pinch { state: crate::touch::GestureState::End, .. }
                | TE::Rotate { state: crate::touch::GestureState::End, .. }
                    if t_began.is_empty() && !t_pre_ended.is_empty() =>
                {
                    t_pre_ended.push((e, gpe));
                }
                TE::Ended { .. }
                | TE::Tap { .. }
                | TE::Swipe { .. }
                | TE::LongPress { state: crate::touch::GestureState::End, .. }
                | TE::Pan { state: crate::touch::GestureState::End, .. }
                | TE::Pinch { state: crate::touch::GestureState::End, .. }
                | TE::Rotate { state: crate::touch::GestureState::End, .. } => {
                    t_ended.push((e, gpe));
                }
            }
        }
        if has_touch {
            let mut g_pre_moved = Vec::new();
            let mut g_pre_ended = Vec::new();
            let mut g_began = Vec::new();
            let mut g_moved = Vec::new();
            let mut g_ended = Vec::new();
            for ev_gui in gui_events {
                match &ev_gui {
                    GuiEvent::Fire(_, "InputBegan" | "MouseButton1Down" | "MouseButton2Down" | "Focused", _) => {
                        g_began.push(ev_gui);
                    }
                    GuiEvent::Fire(_, "InputChanged" | "MouseMoved", args) => {
                        if args.iter().any(|a| {
                            matches!(a, roblox_editor_engine::gui::GuiArg::Touch { id, .. } if pre_ended_ids.contains(id))
                        }) {
                            g_pre_moved.push(ev_gui);
                        } else {
                            g_moved.push(ev_gui);
                        }
                    }
                    GuiEvent::Fire(_, "InputEnded" | "MouseButton1Up" | "MouseButton2Up" | "MouseButton1Click" | "MouseButton2Click" | "Activated" | "FocusLost", args) => {
                        let is_pre = args.iter().any(|a| {
                            matches!(a, roblox_editor_engine::gui::GuiArg::Touch { id, .. } if pre_ended_ids.contains(id))
                        });
                        if is_pre {
                            g_pre_ended.push(ev_gui);
                        } else {
                            g_ended.push(ev_gui);
                        }
                    }
                    _ => g_began.push(ev_gui),
                }
            }
            if !t_pre_moved.is_empty() || !g_pre_moved.is_empty() {
                for (e, gpe) in &t_pre_moved {
                    fire_touch_event(rt, e, *gpe);
                }
                if !g_pre_moved.is_empty() {
                    self.max_tb_seq = self.max_tb_seq.max(game::fire_gui_events(rt, g_pre_moved, gui_service));
                }
                // Deferred handlers must see Change before End mutates the InputObject.
                rt.dispatch();
            }
            let had_g_pre_ended = !g_pre_ended.is_empty();
            if had_g_pre_ended {
                self.max_tb_seq = self.max_tb_seq.max(game::fire_gui_events(rt, g_pre_ended, gui_service));
            }
            for (e, gpe) in &t_pre_ended {
                fire_touch_event(rt, e, *gpe);
            }
            let had_g_moved = !g_moved.is_empty();
            let has_after_pre_ended = !t_began.is_empty() || !g_began.is_empty() || !t_moved.is_empty() || had_g_moved || !t_ended.is_empty() || !g_ended.is_empty();
            if has_after_pre_ended && (!t_pre_ended.is_empty() || had_g_pre_ended) {
                rt.dispatch();
            }
            let has_after_began = !t_moved.is_empty() || had_g_moved || !t_ended.is_empty() || !g_ended.is_empty();
            let has_after_moved = !t_ended.is_empty() || !g_ended.is_empty();
            for (e, gpe) in &t_began {
                fire_touch_event(rt, e, *gpe);
            }
            mouse_buttons(presses);
            if !g_began.is_empty() {
                self.max_tb_seq = self.max_tb_seq.max(game::fire_gui_events(rt, g_began, gui_service));
            }
            if has_after_began && !t_began.is_empty() {
                rt.dispatch();
            }
            for (e, gpe) in &t_moved {
                fire_touch_event(rt, e, *gpe);
            }
            if had_g_moved {
                self.max_tb_seq = self.max_tb_seq.max(game::fire_gui_events(rt, g_moved, gui_service));
            }
            if has_after_moved && (!t_moved.is_empty() || had_g_moved) {
                rt.dispatch();
            }
            if !g_ended.is_empty() {
                self.max_tb_seq = self.max_tb_seq.max(game::fire_gui_events(rt, g_ended, gui_service));
            }
            for (e, gpe) in &t_ended {
                fire_touch_event(rt, e, *gpe);
            }
            // A finger that ended typing without touching a GUI control.
            roblox_editor_engine::runtime::domains::gui_input::focus_now(&rt.lua);
        } else {
            mouse_buttons(presses);
            self.max_tb_seq = self.max_tb_seq.max(game::fire_gui_events(rt, gui_events, gui_service));
        }
        game::step_smooth_scrolls(rt, dt);
        if let Some(on) = self.window_focus {
            rt.spawn_global("__rs_window_focus", vec![Value::Boolean(on)]);
        }
        if !drag_ends_early {
            mouse_way();
        }
        if allow_mouse {
            for &z in &self.wheel {
                let s = |x: &str| Value::String(rt.lua.create_string(x).expect("lua string"));
                rt.spawn_global(
                    "__rs_input_event",
                    vec![
                        s("Change"),
                        s("MouseWheel"),
                        s("Unknown"),
                        Value::Number(mx),
                        Value::Number(my),
                        Value::Number(z as f64),
                        Value::Number(0.0),
                        Value::Number(0.0),
                        Value::Boolean(self.wheel_processed),
                        Value::Number((z * mech::POINTER_ACTION_WHEEL_PER_NOTCH) as f64),
                    ],
                );
            }
        }
        mouse_buttons(releases);
        if let Some(uis) = cuis {
            let pad = |i: usize| {
                LEnumItem::from_name("UserInputType", &format!("Gamepad{}", i + 1))
                    .and_then(|e| roblox_editor_engine::ltypes::enum_value(&rt.lua, e).ok())
                    .unwrap_or(Value::Nil)
            };
            for i in 0..8 {
                if self.gamepads.removed & (1 << i) != 0 {
                    rt.fire(uis, "GamepadDisconnected", vec![pad(i)]);
                }
                if self.gamepads.added & (1 << i) != 0 {
                    rt.fire(uis, "GamepadConnected", vec![pad(i)]);
                }
            }
        }
        if !self.gamepads.inputs.is_empty() {
            roblox_editor_engine::gui::share().selection_visible = true;
        }
        if roblox_editor_engine::runtime::domains::gui_input::validate_selection(&rt.lua) {
            rt.dispatch();
        }
        for input in &self.gamepads.inputs {
            ev(
                input.state,
                &format!("Gamepad{}", input.slot + 1),
                input.key,
                (f64::from(input.position.x), f64::from(input.position.y), f64::from(input.position.z)),
                (f64::from(input.delta.x), f64::from(input.delta.y)),
                false,
            );
        }
        let perf_shortcut = self.perf_stats_toggle
            || (self.began.iter().any(|(k, processed)| !processed && k == "F7")
                && self.keys.contains("LeftControl")
                && self.keys.contains("LeftShift"));
        if perf_shortcut {
            let _ = roblox_editor_engine::runtime::security::with_main_identity(
                &rt.lua,
                roblox_editor_engine::runtime::security::CORE,
                || {
                    rt.lua
                        .load(r#"local g = UserSettings():GetService("UserGameSettings"); g.PerformanceStatsVisible = not g.PerformanceStatsVisible"#)
                        .set_name("=perf_stats_shortcut")
                        .exec()
                },
            );
        }
        if pressed_elsewhere {
            rt.dispatch();
        }
        let mut passes = self.passes.clone();
        let mut key = |k: &String, down: bool, processed: bool| {
            let pass = if down { passes.get_mut(k).and_then(|passes| passes.pop_front()) } else { None };
            // (a script may have focused a box on the key before this one)
            let processed = processed || down && typing(rt);
            let heard = down && !processed;
            if heard {
                let press = roblox_editor_engine::gui::KeyPress { key: k.clone(), pass };
                roblox_editor_engine::gui::share().heard_key = Some((press, roblox_editor_core::sim_clock::now()));
            }
            ev(if down { "Begin" } else { "End" }, "Keyboard", k, (0.0, 0.0, 0.0), (0.0, 0.0), processed);
            if heard {
                // A script that takes the focus on this key must meet it as the last one heard.
                rt.dispatch();
            }
        };
        for (k, processed) in &self.began {
            key(k, true, *processed);
        }
        for (k, processed) in &self.ended {
            key(k, false, *processed);
        }
        for (k, down, processed) in &self.again {
            key(k, *down, *processed);
        }
        rt.dispatch();
    }
}
