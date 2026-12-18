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
        let _output = self.ctx.run_ui(raw, |ui| {
            self.game.preview_viewport(ui, self.started, self.kind);
        });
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
    view.drag(PointerButton::Secondary);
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
fn live_model_orbit_survives_client_ticks_and_defers_to_scriptable_cameras() {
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
    view.drag(PointerButton::Secondary);
    let turned = view.game.cam.pos;
    assert!(turned.distance(preview) > 0.1);
    assert!(view.game.cam.focus.distance(focus) < 0.01);
    tick(&mut view);
    assert!(turned.distance(view.game.cam.pos) < 0.01);
    view.game.play.as_mut().unwrap().camera_scriptable = true;
    view.drag(PointerButton::Secondary);
    assert!(turned.distance(view.game.cam.pos) < 0.01);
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
