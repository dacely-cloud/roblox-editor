//! Input that is read ahead of the drawn frame (`Game::read_player_viewport`)
//! says the same as input that a drawn frame reads.
use super::*;
use egui::{pos2, vec2, Event, Key, PointerButton, Pos2, TouchPhase};
use rbx_dom_weak::types::{UDim, UDim2};
use rbx_dom_weak::InstanceBuilder;

const SCREEN: Rect = Rect { min: Pos2::ZERO, max: pos2(900.0, 700.0) };
/// On the test's button, and on the world beside it.
const BUTTON: Pos2 = pos2(200.0, 325.0);
const WORLD: Pos2 = pos2(600.0, 400.0);

struct Screen {
    game: Game,
    /// Shows what is typed until the scripts have it. None: they do not see this,
    /// as on the website, where the picture has a copy of its own.
    view: Option<Playback>,
    ctx: egui::Context,
    time: f64,
}

impl Screen {
    fn new(touch: bool) -> Self {
        Self::with(touch, Document::new_place())
    }

    fn with(touch: bool, place: Document) -> Self {
        let mut game = Game::new(None);
        game.doc = place;
        let gui = game.doc.find_child(game.doc.dom.root_ref(), "StarterGui").unwrap();
        let screen = InstanceBuilder::new("ScreenGui").with_property("IgnoreGuiInset", true);
        let screen = game.doc.dom.insert(gui, screen);
        let at = |x, y| UDim2::new(UDim::new(0.0, x), UDim::new(0.0, y));
        let button = InstanceBuilder::new("TextButton").with_property("Size", at(200, 100)).with_property("Position", at(100, 275));
        game.doc.dom.insert(screen, button);
        game.show_core_gui = false;
        game.viewport_rect = SCREEN;
        game.force_native_touch = touch;
        game.start_play_joined();
        let mut screen = Self { game, view: Some(Playback::default()), ctx: egui::Context::default(), time: 0.0 };
        for _ in 0..10 {
            screen.drawn(vec![]);
            screen.game.play_tick(&screen.ctx.clone(), 1.0 / 60.0, &mut (), true, false);
        }
        screen.heard();
        screen
    }

    fn pass(&mut self, events: Vec<Event>, draws: bool) {
        self.frame(events, draws, false);
    }

    /// `ticks`: the scripts run too, before the frame's own input.
    fn frame(&mut self, events: Vec<Event>, draws: bool, ticks: bool) {
        self.time += 0.02;
        let raw = egui::RawInput { focused: true, time: Some(self.time), screen_rect: Some(SCREEN), events, ..Default::default() };
        self.game.phys.ingest(&raw);
        if let Some(view) = self.view.as_mut().filter(|_| ticks) {
            view.typed = None;
        }
        let game = &mut self.game;
        let mut out = self.ctx.run_ui(raw, |ui| {
            if ticks {
                game.play_tick(&ui.ctx().clone(), 1.0 / 60.0, &mut (), true, false);
            }
            game.game_keys(&ui.ctx().clone(), true);
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                if !draws {
                    return game.read_player_viewport(ui);
                }
                let resp = ui.allocate_rect(SCREEN, egui::Sense::click_and_drag());
                let delta = ui.input(|i| i.pointer.delta());
                game.update_game_mouse(&ui.ctx().clone(), &resp, delta, &crate::game_view::wheel_events(ui.ctx()));
                let took = game.draw_view_gui(ui.ctx(), &ui.painter_at(SCREEN), SCREEN, &resp, true);
                game.finish_view_gui(ui.ctx(), SCREEN, 0.02);
                game.game_viewport(ui, SCREEN, &resp, took);
            });
        });
        out.textures_delta.clear();
        if let Some(view) = &mut self.view {
            view.show_typed(&mut self.game);
        }
    }

    fn drawn(&mut self, events: Vec<Event>) {
        self.pass(events, true);
    }

    fn read(&mut self, mut events: Vec<Event>) {
        assert!(self.game.reads_ahead());
        while !events.is_empty() {
            let events = Game::next_press(&mut events);
            self.pass(events, false);
        }
    }

    /// What the scripts' next frame would be given.
    fn heard(&mut self) -> Vec<String> {
        Self::take_events(&mut self.game)
    }

    fn take_events(game: &mut Game) -> Vec<String> {
        let s = &mut game.play.as_mut().unwrap().game;
        let mut heard: Vec<String> = std::mem::take(&mut s.uis_mouse).iter().map(|e| format!("mouse {e:?}")).collect();
        heard.extend(std::mem::take(&mut s.gui_events).iter().filter_map(|event| match event {
            GuiEvent::Fire(_, name, _) if *name == "Activated" || name.starts_with("MouseButton") => Some(format!("gui {name}")),
            _ => None,
        }));
        heard.extend(std::mem::take(&mut s.touch_input).iter().filter_map(|(event, processed)| match event {
            crate::touch::TouchEvent::Began { id, .. } => Some(format!("finger {id} down {processed}")),
            crate::touch::TouchEvent::Ended { id, .. } => Some(format!("finger {id} up {processed}")),
            crate::touch::TouchEvent::Tap { .. } => Some(format!("tap {processed}")),
            _ => None,
        }));
        heard.extend(std::mem::take(&mut s.key_taps).iter().map(|tap| format!("key {:?}", (tap.key, tap.processed))));
        let input = std::mem::take(&mut s.input);
        heard.extend(input.buttons.iter().map(|b| format!("tool {b:?}")));
        heard
    }
}

fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Vec<Event> {
    vec![Event::PointerMoved(pos), Event::PointerButton { pos, button, pressed, modifiers: Default::default() }]
}

fn click(pos: Pos2, which: PointerButton) -> Vec<Vec<Event>> {
    vec![button(pos, which, true), button(pos, which, false)]
}

fn key(key: Key, pressed: bool) -> Vec<Event> {
    vec![Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Default::default() }]
}

fn finger(id: u64, phase: TouchPhase, pos: Pos2) -> Vec<Event> {
    let down = phase == TouchPhase::Start;
    let mut events = vec![];
    if id == 1 {
        events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: down, modifiers: Default::default() });
        events.extend((!down).then_some(Event::PointerGone));
    }
    events.push(Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(id), phase, pos, force: None });
    events
}

/// Each step in a drawn frame of its own is what a fast computer hears. All of
/// them in one long frame, read ahead, must come to the same; so must any part
/// of them with the rest in the drawn frame that follows.
fn same(touch: bool, steps: &[Vec<Event>], expected: &[&str]) {
    let mut screen = Screen::new(touch);
    screen.drawn(vec![Event::PointerMoved(WORLD)]);
    screen.heard();
    for step in steps {
        screen.drawn(step.clone());
    }
    screen.drawn(vec![]);
    let mut heard = screen.heard();
    heard.sort();
    let mut wanted: Vec<String> = expected.iter().map(|e| e.to_string()).collect();
    wanted.sort();
    assert_eq!(heard, wanted, "in drawn frames");
    for ahead in 1..=steps.len() {
        screen.time += 2.0;
        screen.drawn(vec![Event::PointerMoved(WORLD)]);
        screen.heard();
        screen.read(steps[..ahead].concat());
        let mut heard = screen.heard();
        for step in &steps[ahead..] {
            screen.drawn(step.clone());
        }
        screen.drawn(vec![]);
        heard.extend(screen.heard());
        heard.sort();
        assert_eq!(heard, wanted, "{ahead} of {} steps read ahead", steps.len());
    }
}

fn alone() -> std::sync::MutexGuard<'static, ()> {
    crate::game::TOUCH_VM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn page_pose_takes_the_same_input_once_before_paint() {
    let _alone = alone();
    for (touch, steps) in [
        (false, [click(BUTTON, PointerButton::Primary), click(WORLD, PointerButton::Secondary),
            vec![key(Key::E, true), key(Key::E, false)]].concat()),
        (true, vec![finger(1, TouchPhase::Start, BUTTON), finger(1, TouchPhase::End, BUTTON),
            finger(1, TouchPhase::Start, WORLD), finger(1, TouchPhase::End, WORLD)]),
    ] {
        let mut page = Screen::new(touch);
        let mut reference = Screen::new(touch);
        let mut total = 0;
        for events in steps {
            reference.read(events.clone());
            let expected = reference.heard();
            total += expected.len();
            page.time += 0.02;
            let raw = egui::RawInput { focused: true, time: Some(page.time), screen_rect: Some(SCREEN), events, ..Default::default() };
            page.game.phys.ingest(&raw);
            let mut collected = Vec::new();
            let mut out = page.ctx.run_ui(raw, |ui| {
                page.game.game_keys(ui.ctx(), true);
                egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                    page.game.draw_player_viewport(ui, Instant::now(), false, Some(&mut |game| {
                        collected.push(Screen::take_events(game));
                    }));
                });
            });
            out.textures_delta.clear();
            assert_eq!(collected, [expected]);
            assert!(page.heard().is_empty(), "a second copy of the input would reach the next pose");
        }
        assert!(total > 0);
    }
}

#[test]
fn a_click_read_ahead_counts_once() {
    let _alone = alone();
    let on_button = ["gui MouseButton1Down", "gui MouseButton1Up", "gui Activated", "gui MouseButton1Click"];
    let mut wanted = on_button.to_vec();
    wanted.extend(["mouse (1, true, true)", "mouse (1, false, true)"]);
    same(false, &click(BUTTON, PointerButton::Primary), &wanted);
    same(false, &click(WORLD, PointerButton::Secondary), &["mouse (2, true, false)", "mouse (2, false, false)", "tool (2, true)", "tool (2, false)"]);
    // Three quick clicks in one long frame are three.
    let steps = [click(BUTTON, PointerButton::Primary), click(WORLD, PointerButton::Primary), click(BUTTON, PointerButton::Primary)].concat();
    let mut wanted = wanted.repeat(2);
    wanted.extend(["mouse (1, true, false)", "mouse (1, false, false)", "tool (1, true)", "tool (1, false)"]);
    same(false, &steps, &wanted);
}

#[test]
fn keys_read_ahead_count_once() {
    let _alone = alone();
    let steps = [key(Key::E, true), key(Key::E, false), key(Key::Q, true), key(Key::Q, false), key(Key::E, true), key(Key::E, false)];
    same(false, &steps, &["key (E, false)", "key (Q, false)", "key (E, false)"]);
}

#[test]
fn fingers_read_ahead_count_once() {
    let _alone = alone();
    use TouchPhase::{End, Start};
    let tap = |pos| [finger(1, Start, pos), finger(1, End, pos)].concat();
    let mut screen = Screen::new(true);
    screen.read(tap(WORLD));
    screen.drawn(vec![]);
    let heard = screen.heard();
    let count = |what: &str| heard.iter().filter(|e| e.contains(what)).count();
    assert_eq!((count("down false"), count("up false"), count("tap false")), (1, 1, 1), "{heard:?}");
    screen.time += 2.0;
    screen.read(tap(BUTTON));
    screen.drawn(vec![]);
    let heard = screen.heard();
    let count = |what: &str| heard.iter().filter(|e| e.contains(what)).count();
    assert_eq!((count("down true"), count("up true"), count("gui Activated"), count("tool")), (1, 1, 1, 0), "{heard:?}");
    // Two quick taps in one long frame, then two fingers at once.
    screen.time += 2.0;
    screen.read([tap(WORLD), tap(WORLD)].concat());
    screen.drawn(vec![]);
    let heard = screen.heard();
    let count = |what: &str| heard.iter().filter(|e| e.contains(what)).count();
    assert_eq!((count("down false"), count("up false")), (2, 2), "{heard:?}");
    screen.time += 2.0;
    screen.read([finger(1, Start, WORLD), finger(2, Start, BUTTON), finger(2, End, BUTTON)].concat());
    screen.drawn(finger(1, End, WORLD));
    screen.drawn(vec![]);
    let heard = screen.heard();
    let count = |what: &str| heard.iter().filter(|e| e.contains(what)).count();
    assert_eq!((count("down"), count("up"), count("gui Activated")), (2, 2, 1), "{heard:?}");
}

/// egui's own widgets answer once per pass. A pass per press lets each count.
#[test]
fn every_press_reaches_our_own_interface() {
    let presses = |cut: bool| {
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut pressed = 0;
        let mut pass = |events: Vec<Event>| {
            time += 0.02;
            let raw = egui::RawInput { time: Some(time), screen_rect: Some(SCREEN), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                pressed += u32::from(ui.put(Rect::from_center_size(BUTTON, vec2(80.0, 40.0)), egui::Button::new("+")).clicked());
            });
            out.textures_delta.clear();
        };
        pass(vec![]);
        pass(vec![Event::PointerMoved(BUTTON)]);
        let mut events = vec![click(BUTTON, PointerButton::Primary).concat(); 3].concat();
        while !events.is_empty() {
            pass(if cut { Game::next_press(&mut events) } else { std::mem::take(&mut events) });
        }
        pass(vec![]);
        pressed
    };
    assert_eq!((presses(false), presses(true)), (1, 3));
}

/// Esc opens our own menu, and a click made after it in the same long frame
/// is the menu's. The game hears neither that nor a key.
#[test]
fn the_open_menu_keeps_what_is_read_ahead() {
    let _alone = alone();
    let steps = [vec![key(Key::Escape, true), key(Key::Escape, false)], click(WORLD, PointerButton::Primary), vec![key(Key::E, true), key(Key::E, false)]].concat();
    let heard = |ahead: bool| {
        let mut screen = Screen::new(false);
        roblox_editor_engine::ti::install(&screen.ctx);
        screen.game.show_core_gui = true;
        screen.game.play.as_mut().unwrap().game.core_scripts_active = false;
        screen.drawn(vec![Event::PointerMoved(WORLD)]);
        screen.heard();
        if ahead {
            screen.read(steps.concat());
        } else {
            for step in &steps {
                screen.drawn(step.clone());
            }
        }
        screen.drawn(vec![]);
        assert!(screen.game.play.as_ref().unwrap().game.menu_open);
        screen.heard()
    };
    let (drawn, read) = (heard(false), heard(true));
    assert_eq!(drawn, read);
    assert!(!read.iter().any(|e| e.starts_with("tool") || e.starts_with("mouse") && e.ends_with("false)")), "{read:?}");
}

/// What a script hears of `steps` made in one picture: where, on what, and
/// whether a GUI had it. `ahead` takes the preview's way, else a whole frame's.
fn told(ahead: bool, locked: bool, steps: &[Vec<Event>]) -> Vec<String> {
    let mut screen = Screen::new(false);
    screen.drawn(vec![Event::PointerMoved(pos2(700.0, 500.0))]);
    let tick = |screen: &mut Screen| {
        screen.game.play_tick(&screen.ctx.clone(), 1.0 / 60.0, &mut (), true, false);
    };
    let code = r#"
        local uis, mouse = game:GetService("UserInputService"), game.Players.LocalPlayer:GetMouse()
        uis.MouseBehavior = Enum.MouseBehavior[if LOCKED then "LockCenter" else "Default"]
        _G.log = {}
        local function say(...) table.insert(_G.log, table.concat({...}, " ")) end
        for name, signal in {began = uis.InputBegan, ended = uis.InputEnded, changed = uis.InputChanged} do
            signal:Connect(function(input, processed)
                local p, d = input.Position, input.Delta
                say(name, input.UserInputType.Name, `{p.X // 1},{p.Y // 1},{p.Z} {d.X // 1},{d.Y // 1}`, tostring(mouse.Target), tostring(processed))
            end)
        end
        for _, name in {"Button1Down", "Button1Up", "WheelForward", "WheelBackward"} do
            mouse[name]:Connect(function() say(name, mouse.X, mouse.Y, tostring(mouse.Target)) end)
        end
        for _, gui in game.Players.LocalPlayer.PlayerGui:GetDescendants() do
            if gui:IsA("TextButton") then gui.Activated:Connect(function() say("Activated") end) end
        end
    "#.replace("LOCKED", if locked { "true" } else { "false" });
    assert_eq!(screen.game.run_luau(Side::Client, &code), None);
    for _ in 0..3 {
        screen.drawn(vec![]);
        tick(&mut screen);
    }
    assert_eq!(screen.game.run_luau(Side::Client, "table.clear(_G.log)"), None);
    if ahead {
        screen.read(steps.concat());
        let keyboard = PlayKeyboard::read(&screen.ctx, false, true, false);
        screen.game.preview_input(1.0 / 60.0, &keyboard);
    } else {
        screen.drawn(steps.concat());
        tick(&mut screen);
    }
    let error = screen.game.run_luau(Side::Client, "error(table.concat(_G.log, '\\n'), 0)").unwrap_or_default();
    error.lines().map(String::from).collect()
}

#[test]
fn scripts_are_told_the_same_either_way() {
    let _alone = alone();
    let wheel = |y| vec![Event::PointerMoved(WORLD), Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, y), modifiers: Default::default(), phase: TouchPhase::Move,
    }];
    let moved = |x| vec![Event::MouseMoved(vec2(x, 0.0))];
    for (what, locked, steps) in [
        ("press on the world", false, vec![button(WORLD, PointerButton::Primary, true)]),
        ("click on the world", false, click(WORLD, PointerButton::Primary)),
        ("press on a button", false, vec![button(BUTTON, PointerButton::Primary, true)]),
        ("click on a button", false, click(BUTTON, PointerButton::Primary)),
        ("right click", false, click(WORLD, PointerButton::Secondary)),
        ("wheel", false, vec![wheel(1.0)]),
        ("locked look", true, vec![moved(12.0), moved(8.0)]),
        ("locked click", true, [vec![moved(12.0)], click(SCREEN.center(), PointerButton::Primary)].concat()),
    ] {
        let (whole, ahead) = (told(false, locked, &steps), told(true, locked, &steps));
        assert!(!whole.is_empty(), "{what}");
        assert_eq!(ahead, whole, "{what}");
        if what.contains("a button") {
            assert!(!ahead.iter().any(|line| line.starts_with("Button1") || line.starts_with("began") && line.ends_with("false")), "{ahead:?}");
        }
    }
}

/// The way a drag turns the camera of a game that leaves the mouse alone: what a
/// script that counts while the button or the finger is down is told of it.
fn dragged(touch: bool, passes: &[(bool, Vec<Event>)]) -> (f32, f32) {
    let mut screen = Screen::new(touch);
    let tick = |screen: &mut Screen| {
        screen.game.play_tick(&screen.ctx.clone(), 1.0 / 60.0, &mut (), true, false);
    };
    assert_eq!(screen.game.run_luau(Side::Client, r#"
        local uis, down = game:GetService("UserInputService"), {}
        _G.x, _G.y = 0, 0
        uis.InputBegan:Connect(function(input) down[input.UserInputType] = true end)
        uis.InputEnded:Connect(function(input) down[input.UserInputType] = nil end)
        uis.InputChanged:Connect(function(input)
            local by = if input.UserInputType == Enum.UserInputType.MouseMovement then Enum.UserInputType.MouseButton2 else input.UserInputType
            if down[by] and by ~= Enum.UserInputType.MouseWheel then
                _G.x += input.Delta.X
                _G.y += input.Delta.Y
            end
        end)
    "#), None);
    if !touch {
        screen.drawn(vec![Event::PointerMoved(BUTTON)]);
    }
    tick(&mut screen);
    for (ahead, events) in passes {
        if *ahead {
            screen.read(events.clone());
        } else {
            screen.drawn(events.clone());
        }
        tick(&mut screen);
    }
    screen.drawn(vec![]);
    tick(&mut screen);
    let said = screen.game.run_luau(Side::Client, "error(`{_G.x} {_G.y}`, 0)").unwrap();
    let mut said = said.split(' ').map(|n| n.trim().parse().unwrap());
    (said.next().unwrap(), said.next().unwrap())
}

/// A slow picture can carry any part of a drag, or all of it.
#[test]
fn a_drag_turns_the_camera_all_the_way_however_it_falls_into_pictures() {
    let _alone = alone();
    let right = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Default::default() };
    let to = |x: f32, y: f32| WORLD + vec2(x, y);
    let mouse = vec![
        Event::PointerMoved(WORLD), right(WORLD, true),
        Event::PointerMoved(to(60.0, 20.0)), Event::PointerMoved(to(120.0, 40.0)), Event::PointerMoved(to(180.0, 60.0)),
        right(to(180.0, 60.0), false), Event::PointerMoved(to(10.0, 10.0)),
    ];
    let touched = |phase, x: f32| finger(1, phase, to(x, x / 3.0));
    let touches = [
        touched(TouchPhase::Start, 0.0), touched(TouchPhase::Move, 60.0), touched(TouchPhase::Move, 120.0),
        touched(TouchPhase::Move, 180.0), touched(TouchPhase::End, 180.0),
    ];
    let mut wrong = Vec::new();
    let mut check = |name: String, way| {
        if way != (180.0, 60.0) {
            wrong.push((name, way));
        }
    };
    for ahead in [false, true] {
        for cuts in 0..1u32 << (mouse.len() - 1) {
            let mut passes = vec![(ahead, Vec::new())];
            for (i, event) in mouse.iter().enumerate() {
                passes.last_mut().unwrap().1.push(event.clone());
                if cuts & 1 << i != 0 {
                    passes.push((ahead, Vec::new()));
                }
            }
            check(format!("mouse, ahead {ahead}, cut {cuts:b}"), dragged(false, &passes));
        }
        for cuts in 0..1u32 << (touches.len() - 1) {
            let mut passes = vec![(ahead, Vec::new())];
            for (i, events) in touches.iter().enumerate() {
                passes.last_mut().unwrap().1.extend(events.clone());
                if cuts & 1 << i != 0 {
                    passes.push((ahead, Vec::new()));
                }
            }
            check(format!("finger, ahead {ahead}, cut {cuts:b}"), dragged(true, &passes));
        }
    }
    // Let go, clicked with the other button and dragged again before the scripts run.
    let left = |pressed| Event::PointerButton { pos: to(180.0, 60.0), button: PointerButton::Primary, pressed, modifiers: Default::default() };
    let mut quick = mouse[..6].to_vec();
    quick.extend([left(true), left(false)]);
    for ahead in [false, true] {
        check(format!("a click after it, ahead {ahead}"), dragged(false, &[(ahead, quick.clone())]));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// How the key that opens the box is let go in `letters_after_the_key_that_opens_a_box_are_in_it`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    /// Before the next key goes down, like every other key.
    No,
    /// After the next key has gone down, like every other key.
    Overlapping,
    /// At the end of the word.
    Throughout,
    /// At the end of the word, and the system repeats it before every other key,
    /// and for two frames before the first.
    Repeating,
}

/// What is typed after the key that made a script take the focus is in the box,
/// however the keys fall into frames, and that key is not. Scripts that share the
/// view's memory run in every frame, before it hears its own input (`Player::frame`
/// of roblox-editor-web without a simulation worker). Scripts in a worker of their
/// own answer frames later: here every third frame, or after the whole word.
#[test]
fn letters_after_the_key_that_opens_a_box_are_in_it() {
    let _alone = alone();
    // What the key types, its place on the keyboard, and Shift: "/" is Shift+7 on a German one.
    type Stroke = (Key, Key, Option<&'static str>, bool);
    let t: Stroke = (Key::T, Key::T, Some("t"), false);
    let slash: Stroke = (Key::Slash, Key::Num7, Some("/"), true);
    // The key that types "/" on an American keyboard types "-" on a German one.
    let minus: Stroke = (Key::Minus, Key::Slash, Some("-"), false);
    let e: Stroke = (Key::E, Key::E, Some("e"), false);
    let word: Vec<Stroke> = vec![
        (Key::H, Key::H, Some("H"), true),
        (Key::X, Key::X, Some("x"), false),
        (Key::Backspace, Key::Backspace, None, false),
        e,
        (Key::Y, Key::Y, Some("y"), false),
    ];
    // The key that opens the box, how it is let go, what is typed then, and what the box says.
    let mut cases = vec![(t, Held::No, vec![t, e, e], "tee"), (minus, Held::No, vec![minus, e], "-e")];
    cases.extend([Held::No, Held::Overlapping, Held::Throughout, Held::Repeating].map(|held| (t, held, word.clone(), "Hey")));
    cases.extend([slash, minus].map(|opener| (opener, Held::Overlapping, word.clone(), "Hey")));
    let event = |(key, place, _, shift): Stroke, pressed| Event::Key {
        key, physical_key: Some(place), pressed, repeat: false, modifiers: egui::Modifiers { shift, ..Default::default() },
    };
    let press = |stroke: Stroke| std::iter::once(event(stroke, true)).chain(stroke.2.map(|text| Event::Text(text.into())));
    // SignalBehavior: Immediate and Deferred.
    for signals in [1, 2] {
        let mut place = Document::new_place();
        let workspace = place.workspace().unwrap();
        let behavior = Variant::Enum(rbx_dom_weak::types::Enum::from_u32(signals));
        place.dom.get_by_ref_mut(workspace).unwrap().properties.insert("SignalBehavior2".into(), behavior);
        let mut screen = Screen::with(false, place);
        let ran = screen.game.run_luau(Side::Client, r#"
            -- (its chat would take the focus on Slash too)
            game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
            local box = Instance.new("TextBox")
            box.Text, box.ClearTextOnFocus, box.Size = "", false, UDim2.fromOffset(100, 30)
            box.Parent = Instance.new("ScreenGui", game.Players.LocalPlayer.PlayerGui)
            _G.box = box
            game:GetService("UserInputService").InputBegan:Connect(function(input, processed)
                local opens = table.find({ Enum.KeyCode.T, Enum.KeyCode.Seven, Enum.KeyCode.Slash }, input.KeyCode)
                if opens and not processed then box:CaptureFocus() end
            end)
        "#);
        assert_eq!(ran, None);
        let mut wrong = Vec::new();
        for (opener, held, word, wanted) in &cases {
            let (opener, held) = (*opener, *held);
            // Bit i: a new frame starts before key i + 1.
            for (every, cuts) in [1, 3, usize::MAX].into_iter().flat_map(|every| (0..1u32 << word.len()).map(move |cuts| (every, cuts))) {
                let mut frames = vec![vec![], vec![]];
                let first = frames.len() - 1;
                let mut last = opener;
                for (i, stroke) in std::iter::once(opener).chain(word.iter().copied()).enumerate() {
                    if i > 0 && cuts >> (i - 1) & 1 == 1 {
                        frames.push(vec![]);
                    }
                    let frame = frames.last_mut().unwrap();
                    if i > 0 && held == Held::Repeating {
                        frame.extend(press(opener));
                    }
                    frame.extend(press(stroke));
                    match held {
                        Held::No => frame.push(event(stroke, false)),
                        Held::Overlapping if i > 0 => frame.push(event(last, false)),
                        Held::Throughout | Held::Repeating if i > 0 => frame.push(event(stroke, false)),
                        _ => {}
                    }
                    last = stroke;
                }
                if held == Held::Repeating && cuts & 1 == 1 {
                    for _ in 0..2 {
                        frames.insert(first + 1, press(opener).chain(press(opener)).collect());
                    }
                }
                frames.push([opener].iter().chain(word).map(|&stroke| event(stroke, false)).collect());
                let typed = frames.len();
                frames.extend([vec![], vec![], vec![]]);
                for (i, events) in frames.into_iter().enumerate() {
                    screen.frame(events, true, i % every == every - 1 || i >= typed);
                }
                let checked = screen.game.run_luau(Side::Client, &format!(r#"
                    local text = _G.box.Text
                    _G.box:ReleaseFocus()
                    _G.box.Text = ""
                    assert(text == "{wanted}", text)
                "#));
                wrong.extend(checked.map(|text| format!("{:?} {held:?} {wanted} scripts every {every}, frames {cuts:05b}: {text}", opener.0)));
                screen.frame(vec![], true, true);
            }
        }
        assert!(wrong.is_empty(), "SignalBehavior {signals}, {} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }
}

/// A click that makes a script focus the box types nothing, whatever the walking keys
/// did just before it; and the chat's key takes the keys away from a walking player.
#[test]
fn walking_keys_are_not_typed() {
    let _alone = alone();
    let typed = |which, text: &str| [key(which, true), vec![Event::Text(text.into())]].concat();
    let walk = |which, text| [typed(which, text), key(which, false)].concat();
    let (w, a, d) = (walk(Key::W, "w"), walk(Key::A, "a"), walk(Key::D, "d"));
    for signals in [1, 2] {
        let mut place = Document::new_place();
        let workspace = place.workspace().unwrap();
        let behavior = Variant::Enum(rbx_dom_weak::types::Enum::from_u32(signals));
        place.dom.get_by_ref_mut(workspace).unwrap().properties.insert("SignalBehavior2".into(), behavior);
        let mut screen = Screen::with(false, place);
        let ran = screen.game.run_luau(Side::Client, r#"
            local gui = game.Players.LocalPlayer.PlayerGui
            local box = Instance.new("TextBox")
            box.Text, box.ClearTextOnFocus, box.Size = "", false, UDim2.fromOffset(100, 30)
            box.Parent = Instance.new("ScreenGui", gui)
            local other = box:Clone()
            other.Parent = box.Parent
            _G.box, _G.other = box, other
            box.Focused:Connect(function()
                if not _G.hands_over then return end
                if _G.hands_over > 0 then task.wait(_G.hands_over) end
                other:CaptureFocus()
            end)
            gui:FindFirstChildWhichIsA("TextButton", true).Activated:Connect(function() box:CaptureFocus() end)
            game:GetService("UserInputService").InputBegan:Connect(function(input, processed)
                if input.KeyCode == Enum.KeyCode.T and not processed then box:CaptureFocus() end
            end)
        "#);
        assert_eq!(ran, None);
        let (down, up) = (button(BUTTON, PointerButton::Primary, true), button(BUTTON, PointerButton::Primary, false));
        let cases = [
            ("walks, then clicks", vec![w.clone(), a.clone(), d.clone(), down.clone(), up.clone()], ""),
            ("in one frame", vec![vec![], [w.clone(), a.clone(), d.clone(), down.clone(), up.clone()].concat()], ""),
            ("W held", vec![typed(Key::W, "w"), a.clone(), down.clone(), up.clone(), typed(Key::W, "w"), typed(Key::W, "w")], ""),
            ("walks on while clicking", vec![w.clone(), down.clone(), a.clone(), [up.clone(), d.clone()].concat()], ""),
            ("clicks, then types", vec![w.clone(), down, up, vec![], vec![], vec![], walk(Key::H, "h")], "h"),
            ("T with W held", vec![typed(Key::W, "w"), vec![], typed(Key::T, "t"), walk(Key::H, "h"), walk(Key::I, "i")], "hi"),
            ("Hands over at once, T held", vec![typed(Key::T, "t"), vec![], typed(Key::T, "t"), typed(Key::T, "t"), walk(Key::H, "h")], "h"),
            ("Hands over later, T held", [vec![typed(Key::T, "t"); 12], vec![walk(Key::H, "h")]].concat(), "h"),
        ];
        for (what, frames, wanted) in cases {
            for every in [1, 3] {
                let walks = what.starts_with('T');
                let hands_over = if what.contains("at once") { "0" } else if what.contains("later") { "0.06" } else { "nil" };
                assert_eq!(screen.game.run_luau(Side::Client, &format!("_G.hands_over = {hands_over}")), None);
                let read = |screen: &mut Screen| screen.game.run_luau(Side::Client, r#"
                    local move = game:GetService("UserInputService"):IsKeyDown(Enum.KeyCode.W)
                    assert(false, tostring(move) .. _G.box.Text .. _G.other.Text)
                "#).unwrap();
                let last = frames.len();
                for (i, events) in frames.iter().cloned().chain(std::iter::repeat_n(vec![], 6)).enumerate() {
                    screen.frame(events, true, i % every == every - 1 || i >= last);
                    if walks && i == 1 && every == 1 {
                        assert!(read(&mut screen).contains("true"), "W walks first");
                    }
                }
                let told = read(&mut screen);
                assert!(told.ends_with(&format!("false{wanted}")), "SignalBehavior {signals}, {what}, scripts every {every}: {told}");
                assert_eq!(screen.game.run_luau(Side::Client, "for _, box in { _G.box, _G.other } do box:ReleaseFocus() box.Text = '' end"), None);
                screen.frame([key(Key::W, false), key(Key::T, false)].concat(), true, true);
                for _ in 0..3 {
                    screen.frame(vec![], true, true);
                }
            }
        }
    }
}

/// A box, another one, and a third under BUTTON's place; `_G.on_press` runs when the
/// mouse goes down, `_G.log` holds every Focused and FocusLost with the text it saw.
fn three_boxes(signals: u32) -> Screen {
    let mut place = Document::new_place();
    let workspace = place.workspace().unwrap();
    let behavior = Variant::Enum(rbx_dom_weak::types::Enum::from_u32(signals));
    place.dom.get_by_ref_mut(workspace).unwrap().properties.insert("SignalBehavior2".into(), behavior);
    let mut screen = Screen::with(false, place);
    let ran = screen.game.run_luau(Side::Client, r#"
        local gui = Instance.new("ScreenGui")
        gui.IgnoreGuiInset, gui.DisplayOrder, gui.Parent = true, 5, game.Players.LocalPlayer.PlayerGui
        _G.log = {}
        for i, name in { "box", "other", "clicked" } do
            local box = Instance.new("TextBox")
            box.Text, box.ClearTextOnFocus, box.Size = "", false, UDim2.fromOffset(200, 100)
            box.Position = UDim2.fromOffset(100, if name == "clicked" then 275 else i * 100 - 100)
            box.Parent, _G[name] = gui, box
            box.Focused:Connect(function()
                table.insert(_G.log, "+" .. name)
                if name == "clicked" and _G.on_clicked then _G.on_clicked() end
            end)
            box.FocusLost:Connect(function() table.insert(_G.log, "-" .. name .. box.Text) end)
        end
        game:GetService("UserInputService").InputBegan:Connect(function(input)
            if input.UserInputType == Enum.UserInputType.MouseButton1 and _G.on_press then _G.on_press() end
        end)
    "#);
    assert_eq!(ran, None);
    for _ in 0..3 {
        screen.frame(vec![], true, true);
    }
    screen
}

/// Text and Enter that come when the frame's scripts have been told their input already
/// (the preview's order): FocusLost sees the whole text.
#[test]
fn enter_right_behind_a_word_ends_with_the_word() {
    let _alone = alone();
    for signals in [1, 2] {
        let mut screen = three_boxes(signals);
        assert_eq!(screen.game.run_luau(Side::Client, "_G.box:CaptureFocus()"), None);
        for _ in 0..3 {
            screen.frame(vec![], true, true);
        }
        let keyboard = PlayKeyboard::read(&screen.ctx, false, true, false);
        screen.game.preview_input(1.0 / 60.0, &keyboard);
        screen.view = None;
        let word = [vec![Event::Text("hey".into())], key(Key::Enter, true), key(Key::Enter, false)].concat();
        screen.pass(word, true);
        for _ in 0..3 {
            screen.game.preview_render(1.0 / 60.0);
            for side in [Side::Client, Side::Server] {
                screen.game.play.as_mut().unwrap().preview.side = Some(side);
                screen.game.step_play(1.0 / 60.0, &mut (), &keyboard, true);
            }
            screen.game.preview_input(1.0 / 60.0, &keyboard);
        }
        let told = screen.game.run_luau(Side::Client, "error(table.concat(_G.log, ' ') .. ' ' .. _G.box.Text, 0)");
        assert_eq!(told.as_deref(), Some("+box -boxhey hey"), "SignalBehavior {signals}");
    }
}

/// A press and a script move the focus at the same time: the scripts and the
/// keyboard agree who has it, and each box hears its own part once.
#[test]
fn a_press_and_a_script_agree_on_the_focus() {
    let _alone = alone();
    let press = |at| [button(at, PointerButton::Primary, true), button(at, PointerButton::Primary, false)];
    for signals in [1, 2] {
        for (what, at, code, wanted) in [
            ("beside it, takes another", WORLD, "_G.on_press = function() _G.other:CaptureFocus() end", ["+box -box +other other h"; 2]),
            ("beside it, lets go and takes it again", WORLD, "_G.on_press = function() _G.box:ReleaseFocus() _G.box:CaptureFocus() end", ["+box -box +box box h"; 2]),
            ("on a box, whose Focused takes another", BUTTON, "_G.on_press = function() _G.box:ReleaseFocus() end _G.on_clicked = function() _G.other:CaptureFocus() end",
                ["+box -box +clicked -clicked +other other h"; 2]),
            // (deferred, the press is told after the box has the focus)
            ("on a box, lets go of the old one and takes it again", BUTTON, "_G.on_press = function() _G.box:ReleaseFocus() _G.box:CaptureFocus() end",
                ["+box -box +box box h", "+box -box +clicked -clicked +box box h"]),
            ("on a box, takes another", BUTTON, "_G.on_press = function() _G.other:CaptureFocus() end",
                ["+box -box +other other h", "+box -box +clicked -clicked +other other h"]),
            ("on a box, lets go of the old one", BUTTON, "_G.on_press = function() _G.box:ReleaseFocus() end", ["+box -box +clicked clicked h"; 2]),
        ] {
            let mut screen = three_boxes(signals);
            assert_eq!(screen.game.run_luau(Side::Client, "_G.box:CaptureFocus()"), None);
            for _ in 0..3 {
                screen.frame(vec![], true, true);
            }
            assert_eq!(screen.game.run_luau(Side::Client, code), None);
            for events in press(at).into_iter().chain([vec![], vec![], vec![Event::Text("h".into())], vec![], vec![]]) {
                screen.frame(events, true, true);
            }
            let told = screen.game.run_luau(Side::Client, r#"
                local focused = game:GetService("UserInputService"):GetFocusedTextBox()
                local name = "nobody"
                for _, n in { "box", "other", "clicked" } do if _G[n] == focused then name = n end end
                error(table.concat(_G.log, " ") .. " " .. name .. " " .. _G.box.Text .. _G.other.Text .. _G.clicked.Text, 0)
            "#);
            assert_eq!(told.as_deref(), Some(wanted[signals as usize - 1]), "SignalBehavior {signals}, a press {what}");
        }
    }
}

/// Keys that reach the scripts together with the one that opened a box are typing, not
/// the game's: none of them uses an ability or opens the chat.
#[test]
fn keys_behind_the_one_that_opens_a_box_are_processed() {
    let _alone = alone();
    let typed = |which, text: &str| [key(which, true), vec![Event::Text(text.into())], key(which, false)].concat();
    let keys = [typed(Key::T, "t"), typed(Key::H, "h"), typed(Key::Slash, "/")];
    for signals in [1, 2] {
        // (`ticks`: the scripts step before the frame reports its keys)
        for (one_frame, ticks) in [(true, false), (false, false), (true, true), (false, true)] {
            let mut screen = three_boxes(signals);
            assert_eq!(screen.game.run_luau(Side::Client, r#"
                game:GetService("UserInputService").InputBegan:Connect(function(input, processed)
                    if processed then return end
                    table.insert(_G.log, input.KeyCode.Name)
                    if input.KeyCode == Enum.KeyCode.T or input.KeyCode == Enum.KeyCode.Slash then _G.box:CaptureFocus() end
                end)
            "#), None);
            let frames = if one_frame { vec![keys.concat()] } else { keys.to_vec() };
            for events in frames {
                screen.frame(events, true, ticks);
            }
            for _ in 0..4 {
                screen.frame(vec![], true, true);
            }
            let told = screen.game.run_luau(Side::Client, "error(table.concat(_G.log, ' ') .. ' ' .. _G.box.Text, 0)");
            assert_eq!(told.as_deref(), Some("T +box h/"), "SignalBehavior {signals}, in one frame: {one_frame}, scripts first: {ticks}");
        }
    }
}

/// What comes within one picture is heard once, and the presses of each device in their order:
/// a key let go and pressed again, two keys around a click, and a controller's buttons. (A key's
/// release is told after the other keys' presses, and the devices one after another.)
#[test]
fn presses_within_one_picture_are_heard_once_and_in_order_on_each_device() {
    let _alone = alone();
    let combo = [
        key(Key::J, true),
        button(WORLD, PointerButton::Primary, true),
        key(Key::G, true),
        key(Key::J, false),
        button(WORLD, PointerButton::Primary, false),
        key(Key::J, true),
        key(Key::C, true),
        key(Key::C, false),
    ]
    .concat();
    let pad = |key, down: bool| crate::gamepad::Input {
        slot: 0,
        state: if down { "Begin" } else { "End" },
        key,
        position: glam::Vec3::new(0.0, 0.0, f32::from(u8::from(down))),
        delta: glam::Vec2::ZERO,
    };
    for ticks in [false, true] {
        let mut screen = Screen::new(false);
        assert_eq!(screen.game.run_luau(Side::Client, r#"
            _G.log = { Keyboard = {}, MouseButton1 = {}, Gamepad1 = {} }
            local function note(sign)
                return function(input)
                    local device = _G.log[input.UserInputType.Name]
                    if device then table.insert(device, sign .. (if input.KeyCode == Enum.KeyCode.Unknown then "" else input.KeyCode.Name)) end
                end
            end
            local U = game:GetService("UserInputService")
            U.InputBegan:Connect(note("+"))
            U.InputEnded:Connect(note("-"))
        "#), None);
        for _ in 0..3 {
            screen.frame(vec![Event::PointerMoved(WORLD)], true, true);
        }
        let buttons = [("ButtonX", true), ("ButtonR1", true), ("ButtonX", false), ("ButtonX", true), ("ButtonR1", false), ("ButtonX", false)];
        screen.game.play.as_mut().unwrap().pad_inputs.extend(buttons.map(|(key, down)| pad(key, down)));
        screen.frame(combo.clone(), true, ticks);
        for _ in 0..4 {
            screen.frame(vec![], true, true);
        }
        let told = screen.game.run_luau(Side::Client, r#"
            local log = _G.log
            error(table.concat({ table.concat(log.Keyboard, " "), table.concat(log.MouseButton1, " "), table.concat(log.Gamepad1, " ") }, " | "), 0)
        "#);
        // (a key that is tapped is down for one step, so its release follows with the next)
        let wanted = "+J +G +C -J +J -C | + - | +ButtonX +ButtonR1 -ButtonX +ButtonX -ButtonR1 -ButtonX";
        assert_eq!(told.as_deref(), Some(wanted), "scripts first: {ticks}");
    }
}

/// A key pressed twice before the scripts' next step, the first time for the game itself (the
/// emote wheel's digits): each press says its own `gameProcessedEvent` and its own pass, so the box
/// that the second one opens has only what came after it. The last release is heard a step later.
#[test]
fn a_key_pressed_twice_in_one_step_is_two_presses() {
    let _alone = alone();
    let typed = |which, text: &str| [key(which, true), vec![Event::Text(text.into())], key(which, false)].concat();
    for signals in [1, 2] {
        let mut screen = three_boxes(signals);
        assert_eq!(screen.game.run_luau(Side::Client, r#"
            local input = game:GetService("UserInputService")
            input.InputBegan:Connect(function(input, processed)
                if input.KeyCode ~= Enum.KeyCode.T then return end
                table.insert(_G.log, processed and "taken" or "down")
                if not processed then _G.box:CaptureFocus() end
            end)
            input.InputEnded:Connect(function(input)
                if input.KeyCode == Enum.KeyCode.T then table.insert(_G.log, "up") end
            end)
            game:GetService("RunService").Heartbeat:Connect(function()
                if #_G.log > 0 and #_G.log < 9 then table.insert(_G.log, "|") end
            end)
        "#), None);
        screen.frame(typed(Key::T, "t"), true, false);
        for tap in &mut screen.game.play.as_mut().unwrap().game.key_taps {
            tap.processed = true;
        }
        screen.frame([typed(Key::T, "t"), typed(Key::H, "h")].concat(), true, false);
        for _ in 0..4 {
            screen.frame(vec![], true, true);
        }
        let told = screen.game.run_luau(Side::Client, "error(table.concat(_G.log, ' ') .. ' ' .. _G.box.Text, 0)");
        assert_eq!(told.as_deref(), Some("taken up down +box | up | | h"), "SignalBehavior {signals}");
    }
}
