//! Exercise the same viewport routing as both standalone clients, without a GPU.
use egui::{pos2, vec2, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
use roblox_editor_core::{doc::DocKind, time::Instant};
use roblox_editor_player::{
    game::Game,
    preview::{self, PreviewDocument},
};

struct View {
    game: Game,
    kind: DocKind,
    ctx: Context,
    started: Instant,
}

impl View {
    fn new(kind: DocKind) -> Self {
        roblox_editor_core::offline::enable();
        let bytes = match kind {
            DocKind::Place => {
                include_bytes!("../../../../../checks/nexa-preview/play.rbxlx").as_slice()
            }
            DocKind::Model => {
                include_bytes!("../../../../../checks/nexa-preview/prop.rbxmx").as_slice()
            }
        };
        let doc = PreviewDocument::decode(kind, "fixture".into(), bytes.to_vec()).unwrap();
        let mut game = Game::new(None);
        game.allow_multi_window = false;
        game.keep_game_settings = false;
        doc.install(&mut game);
        Self {
            game,
            kind,
            ctx: Context::default(),
            started: Instant::now(),
        }
    }

    fn frame(&mut self, events: Vec<Event>) {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
            focused: true,
            events,
            ..Default::default()
        };
        self.game.phys.ingest(&raw);
        let mut output = self.ctx.run_ui(raw, |ui| {
            self.game.preview_viewport(ui, self.started, self.kind);
        });
        // This input harness has no renderer to consume the font atlas updates.
        output.textures_delta.clear();
    }

    fn drag(&mut self, button: PointerButton) {
        let start = pos2(300., 250.);
        let end = pos2(390., 290.);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(start)]);
        self.frame(vec![button(start, true)]);
        self.frame(vec![Event::PointerMoved(end)]);
        self.frame(vec![button(end, false)]);
    }
}

#[test]
fn place_orbits_before_play_and_zoom_retains_the_focus() {
    let mut view = View::new(DocKind::Place);
    let initial = view.game.cam.clone();
    view.drag(PointerButton::Primary);
    assert_ne!(view.game.cam.yaw, initial.yaw);
    assert_ne!(view.game.cam.pitch, initial.pitch);
    assert_eq!(view.game.cam.focus, initial.focus);
    let distance = view.game.cam.focus_distance();
    view.frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: vec2(0., 1.),
        modifiers: Modifiers::NONE,
    }]);
    assert!(view.game.cam.focus_distance() < distance);
    assert_eq!(view.game.cam.focus, initial.focus);
    assert!(!view.game.is_playing());
}

#[test]
fn live_model_navigation_survives_client_ticks_and_defers_to_scriptable_cameras() {
    let mut view = View::new(DocKind::Model);
    let focus = view.game.cam.focus;
    view.drag(PointerButton::Primary);
    let preview = view.game.cam.pos;
    preview::start(&mut view.game, view.kind);
    let tick = |view: &mut View| {
        view.game
            .play_tick(&view.ctx, 1. / 60., &mut (), true, false);
    };
    for _ in 0..60 {
        tick(&mut view);
        if view.game.play_game_input() {
            break;
        }
    }
    assert!(view.game.play_game_input());
    assert!(preview.distance(view.game.cam.pos) < 0.01);
    view.drag(PointerButton::Primary);
    let turned = view.game.cam.pos;
    assert!(turned.distance(preview) > 0.1);
    assert!(view.game.cam.focus.distance(focus) < 0.01);
    tick(&mut view);
    assert!(turned.distance(view.game.cam.pos) < 0.01);
    view.frame(vec![key(egui::Key::S, true)]);
    let flown = view.game.cam.pos;
    assert!(turned.distance(flown) > 0.01);
    tick(&mut view);
    assert!(flown.distance(view.game.cam.pos) < 0.01);
    view.game.play.as_mut().unwrap().camera_scriptable = true;
    view.drag(PointerButton::Secondary);
    view.frame(vec![key(egui::Key::S, false)]);
    assert!(flown.distance(view.game.cam.pos) < 0.01);
    view.game.stop_play(&mut ());
    assert!(preview.distance(view.game.cam.pos) < 0.01);
}

#[test]
fn first_view_uses_spawn_heading_then_leaves_the_player_in_control() {
    use glam::{Mat3, Vec3};
    use rbx_dom_weak::{types::Variant, ustr};
    use roblox_editor_core::math::Xform;
    use roblox_editor_engine::runtime::Side;

    let mut view = View::new(DocKind::Place);
    let game = &mut view.game;
    let spawn = game
        .doc
        .find_named(game.doc.dom.root_ref(), "Spawn")
        .unwrap();
    let pose = Xform {
        pos: Vec3::ZERO,
        rot: Mat3::from_rotation_y(-std::f32::consts::FRAC_PI_2),
    };
    game.doc
        .set_prop_live(spawn, ustr("CFrame"), Variant::CFrame(pose.to_cframe()));
    preview::start(game, view.kind);
    for _ in 0..360 {
        game.play_tick(&view.ctx, 1.0 / 60.0, &mut (), true, false);
    }
    let check = |game: &mut Game, source: &str| {
        assert_eq!(game.run_luau(Side::Client, source), None);
    };
    check(
        game,
        r#"
        local root = game.Players.LocalPlayer.Character.HumanoidRootPart
        assert(root.CFrame.LookVector.X > 0.9, "expected the rotated spawn")
        local cam = workspace.CurrentCamera
        assert(cam.CFrame.LookVector.X > 0.9, "camera did not follow spawn")
        root.CFrame = CFrame.new(root.Position)
    "#,
    );
    game.play_tick(&view.ctx, 1.0 / 60.0, &mut (), true, false);
    check(
        game,
        r#"
        local cam = workspace.CurrentCamera
        assert(cam.CFrame.LookVector.X > 0.9, "turning the avatar reset the view")
        cam.CameraType = Enum.CameraType.Scriptable
        cam.CFrame = CFrame.new(10,20,30)
    "#,
    );
    game.play_tick(&view.ctx, 1.0 / 60.0, &mut (), true, false);
    check(
        game,
        "assert(workspace.CurrentCamera.CFrame.Position == Vector3.new(10,20,30))",
    );
    game.stop_play(&mut ());
}

fn key(key: egui::Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn preview_flies_until_key_release_or_blur() {
    use egui::Key;
    for kind in [DocKind::Place, DocKind::Model] {
        let mut view = View::new(kind);
        view.frame(vec![]);
        view.game.fixed_dt = Some(1.0 / 60.0);
        let original = view.game.cam.clone();
        view.drag(PointerButton::Secondary);
        assert_eq!(view.game.cam.pos, original.pos);
        assert_ne!(view.game.cam.yaw, original.yaw);
        let before = view.game.cam.clone();
        view.frame(vec![key(Key::W, true)]);
        let moved = view.game.cam.pos - before.pos;
        assert!(moved.dot(before.forward()) > 0.01, "W did not fly forward");
        assert!((view.game.cam.focus - before.focus).distance(moved) < 0.001);
        let pos = view.game.cam.pos;
        view.frame(vec![]);
        assert!(view.game.cam.pos.distance(pos) > 0.01);
        let pos = view.game.cam.pos;
        view.frame(vec![key(Key::W, false)]);
        assert_eq!(view.game.cam.pos, pos);
        view.frame(vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            key(Key::S, true),
        ]);
        assert_eq!(view.game.cam.pos, pos);
        view.frame(vec![Event::ModifiersChanged(Modifiers::SHIFT)]);
        let slow = view.game.cam.pos - pos;
        assert!((slow + moved * roblox_editor_core::mech::FLY_SHIFT_FACTOR).length() < 0.001);
        let pos = view.game.cam.pos;
        view.frame(vec![
            Event::ModifiersChanged(Modifiers::NONE),
            key(Key::S, false),
            key(Key::D, true),
            key(Key::E, true),
        ]);
        let diagonal = view.game.cam.pos - pos;
        assert!(diagonal.dot(before.right()) > 0.01 && diagonal.dot(before.up()) > 0.01);
        assert!((diagonal.length() - moved.length()).abs() < 0.001);
        view.frame(vec![key(Key::A, true), key(Key::Q, true)]);
        assert!((view.game.cam.pos - pos).distance(diagonal) < 0.001);
        view.frame(vec![key(Key::A, false), key(Key::Q, false)]);
        let pos = view.game.cam.pos;
        view.frame(vec![Event::WindowFocused(false)]);
        view.frame(vec![Event::WindowFocused(true)]);
        assert_eq!(view.game.cam.pos, pos);
    }
}

#[test]
fn play_camera_pulls_in_front_of_walls_and_restores_requested_zoom() {
    use roblox_editor_engine::runtime::Side;
    let mut view = View::new(DocKind::Place);
    let game = &mut view.game;
    preview::start(game, view.kind);
    let tick = |game: &mut Game| game.play_tick(&view.ctx, 1.0 / 60.0, &mut (), true, false);
    for _ in 0..180 {
        tick(game);
    }
    let check = |game: &mut Game, source: &str| {
        assert_eq!(game.run_luau(Side::Client, source), None);
    };
    check(
        game,
        r#"
        local cam = workspace.CurrentCamera
        local distance = (cam.CFrame.Position - cam.Focus.Position).Magnitude
        assert(math.abs(distance - 12.5) < 0.05, "unexpected default zoom " .. distance)
        local wall = Instance.new("Part")
        wall.Name = "CameraWall"
        wall.Anchored = true
        wall.Size = Vector3.new(30, 30, 0.25)
        wall.CFrame = cam.CFrame * CFrame.new(0, 0, 6 - distance)
        wall:SetAttribute("Zoom", distance)
        wall.Parent = workspace
        local trigger = wall:Clone()
        trigger.Name = "CameraTrigger"
        trigger.CFrame *= CFrame.new(0, 0, -4)
        trigger.Transparency = 1
        trigger.Parent = workspace
    "#,
    );
    for _ in 0..5 {
        tick(game);
    }
    check(
        game,
        r#"
        local cam = workspace.CurrentCamera
        local distance = (cam.CFrame.Position - cam.Focus.Position).Magnitude
        assert(distance > 3 and distance < 6, "camera passed through wall at " .. distance)
        workspace.CameraWall.Transparency = 1
    "#,
    );
    for _ in 0..90 {
        tick(game);
    }
    check(
        game,
        r#"
        local cam = workspace.CurrentCamera
        local distance = (cam.CFrame.Position - cam.Focus.Position).Magnitude
        assert(math.abs(distance - workspace.CameraWall:GetAttribute("Zoom")) < 0.05, "did not zoom back out")
        workspace.CameraWall.CanCollide = false
        workspace.CameraWall.Transparency = 0
        game.Players.LocalPlayer.CameraMaxZoomDistance = 8
    "#,
    );
    for _ in 0..90 {
        tick(game);
    }
    check(
        game,
        r#"
        local cam = workspace.CurrentCamera
        local distance = (cam.CFrame.Position - cam.Focus.Position).Magnitude
        assert(math.abs(distance - 8) < 0.05, "non-colliding decoration or zoom bounds " .. distance)
        game.Players.LocalPlayer.CameraMode = Enum.CameraMode.LockFirstPerson
    "#,
    );
    for _ in 0..60 {
        tick(game);
    }
    check(
        game,
        r#"
        local cam = workspace.CurrentCamera
        local distance = (cam.CFrame.Position - cam.Focus.Position).Magnitude
        assert(distance < 1, "first person did not zoom in")
        assert(game.Players.LocalPlayer.Character.Head.LocalTransparencyModifier > 0.9, "head blocks view")
        game.Players.LocalPlayer.CameraMode = Enum.CameraMode.Classic
        game.Players.LocalPlayer.CameraMinZoomDistance = 8
    "#,
    );
    for _ in 0..90 {
        tick(game);
    }
    check(
        game,
        "assert(game.Players.LocalPlayer.Character.Head.LocalTransparencyModifier < 0.1, 'head still hidden')",
    );
    game.stop_play(&mut ());
}

fn wheel(points: f32) -> Event {
    Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        delta: vec2(0., points),
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn flight_is_steady_and_right_button_wheel_only_changes_speed() {
    use egui::Key;
    let mut view = View::new(DocKind::Place);
    view.game.fixed_dt = Some(1.0 / 60.0);
    let pos = pos2(300., 250.);
    view.frame(vec![Event::PointerMoved(pos)]);
    let start = view.game.cam.pos;
    view.frame(vec![key(Key::W, true)]);
    let step = view.game.cam.pos.distance(start);
    for _ in 1..240 {
        view.frame(vec![]);
    }
    let distance = view.game.cam.pos.distance(start);
    assert!(
        (distance - 240.0 * step).abs() < 0.01 && step < 1.0,
        "first step {step}, distance after four seconds {distance}"
    );
    let right = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    view.frame(vec![key(Key::W, false), right(true)]);
    let before = view.game.cam.clone();
    view.frame(vec![wheel(-100.)]);
    assert_eq!(view.game.cam.pos, before.pos);
    assert_eq!(view.game.cam.focus, before.focus);
    view.frame(vec![right(false), key(Key::W, true)]);
    let slow = view.game.cam.pos.distance(before.pos);
    assert!(slow > 0.0 && slow < step);
    view.frame(vec![
        key(Key::W, false),
        right(true),
        wheel(100.),
        right(false),
    ]);
    let pos = view.game.cam.pos;
    view.frame(vec![key(Key::W, true)]);
    assert!((view.game.cam.pos.distance(pos) - step).abs() < 0.001);
}

#[test]
fn wheel_and_mouse_look_are_fine_enough_for_a_small_model() {
    let mut view = View::new(DocKind::Model);
    view.frame(vec![Event::PointerMoved(pos2(300., 250.))]);
    let before = view.game.cam.clone();
    view.frame(vec![wheel(100.)]);
    let ratio = view.game.cam.focus_distance() / before.focus_distance();
    assert!(
        (0.85..1.0).contains(&ratio),
        "one scroll left {ratio} of the distance"
    );
    view.frame(vec![wheel(-100.)]);
    assert!(view.game.cam.pos.distance(before.pos) < 0.001);
    view.drag(PointerButton::Secondary);
    let angle = (view.game.cam.yaw - before.yaw).to_degrees().abs();
    assert!(
        (angle - 15.525).abs() < 0.001,
        "90 px turned {angle} degrees"
    );
}

#[test]
fn scrolling_a_large_place_keeps_small_steps_even_with_an_off_axis_focus() {
    let mut view = View::new(DocKind::Place);
    view.frame(vec![Event::PointerMoved(pos2(300., 250.))]);
    let cam = &mut view.game.cam;
    cam.focus = cam.pos + cam.forward() * 800.0 + cam.right() * 150.0;
    let start = cam.pos;
    let forward = cam.forward();
    view.frame(vec![wheel(100.)]);
    let movement = view.game.cam.pos - start;
    assert!((movement - forward * 4.0).length() < 0.001, "{movement:?}");
    for _ in 0..4 {
        view.frame(vec![wheel(-25.)]);
    }
    assert!(view.game.cam.pos.distance(start) < 0.001);
}
