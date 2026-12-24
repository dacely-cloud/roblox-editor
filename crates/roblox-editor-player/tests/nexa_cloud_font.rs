//! A font that a game names by asset ID reaches a preview long after its text is first drawn.
use roblox_editor_core::{assets::preview_delivery, doc::DocKind, offline, studio_vfs};
use roblox_editor_engine::gui::{DrawIn, Roots};
use roblox_editor_player::{
    game::Game,
    preview::{self, PreviewDocument},
};
use std::time::{Duration, Instant};

fn arrives(game: &mut Game, id: u64, file: &[u8]) {
    let mut record = id.to_le_bytes().to_vec();
    record.extend((file.len() as u32).to_le_bytes());
    record.extend(file);
    preview::add_assets(game, 1, &record).unwrap();
}

/// How wide the label is, in hundredths of a point.
fn width(game: &mut Game, ctx: &egui::Context) -> i32 {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
    let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
        let Game { doc, cam, assets, gui, .. } = &mut *game;
        gui.sync_roots(doc);
        let shown = DrawIn {
            render_state: None,
            doc,
            cam,
            rect,
            store: assets,
            doc_dir: None,
            sight: None,
            playing: false,
            fixed_step: false,
            roots: Roots::View,
        };
        gui.draw(ui.ctx(), ui.painter(), shown);
    });
    out.textures_delta.clear();
    let mut drawn = egui::Rect::NOTHING;
    for shape in &out.shapes {
        if let egui::Shape::Mesh(mesh) = &shape.shape {
            drawn |= mesh.calc_bounds();
        }
    }
    (drawn.width() * 100.0).round() as i32
}

/// Draws for some time, until the label is wider or narrower than `was`.
fn changes(game: &mut Game, ctx: &egui::Context, was: i32, within: Duration) -> bool {
    let began = Instant::now();
    while began.elapsed() < within {
        game.poll_assets();
        if width(game, ctx) != was {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// A game with one label in a cloud family of two weights, whose list of faces has come.
/// (The requests to the host are of the whole process: one test at a time.)
fn labelled(family: u64) -> (std::sync::MutexGuard<'static, ()>, Game, egui::Context, i32) {
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    offline::enable();
    studio_vfs::trace_preview_misses();
    preview_delivery::enable();
    let place = format!(
        r#"<roblox version="4"><Item class="StarterGui" referent="S"><Properties><string name="Name">StarterGui</string></Properties>
        <Item class="ScreenGui" referent="G"><Properties><string name="Name">Gui</string></Properties>
        <Item class="TextLabel" referent="T"><Properties><string name="Name">Title</string><string name="Text">Title</string>
        <float name="BackgroundTransparency">1</float><float name="TextSize">40</float><token name="AutomaticSize">1</token>
        <Font name="FontFace"><Family><url>rbxassetid://{family}</url></Family><Weight>400</Weight><Style>Normal</Style></Font>
        <UDim2 name="Size"><XS>0</XS><XO>0</XO><YS>1</YS><YO>0</YO></UDim2></Properties></Item></Item></Item></roblox>"#
    );
    let mut game = Game::new(None);
    PreviewDocument::decode(DocKind::Place, "test".into(), place.into_bytes()).unwrap().install(&mut game);
    let ctx = egui::Context::default();
    let substitute = width(&mut game, &ctx);
    assert!(substitute > 0);
    assert_eq!(asked(family), [family]);
    let face = |weight: u32, id: u64| format!(r#"{{"weight":{weight},"style":"normal","assetId":"rbxassetid://{id}"}}"#);
    let faces = format!(r#"{{"faces":[{},{}]}}"#, face(400, family + 1), face(700, family + 2));
    arrives(&mut game, family, faces.as_bytes());
    (alone, game, ctx, substitute)
}

/// The files of the family that the host was asked for since the last look.
fn asked(family: u64) -> Vec<u64> {
    std::iter::from_fn(studio_vfs::next_preview_miss).filter(|id| (family..family + 3).contains(id)).collect()
}

/// The label's box and TextBounds, as scripts read them.
fn laid_out(game: &Game) -> ([f32; 2], [f32; 2]) {
    let label = game.gui.layout.values().find_map(|b| Some((b.size, b.text?)));
    label.expect("the label is laid out")
}

fn font() -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/AccanthisADFStd-Regular.otf")).unwrap()
}

#[test]
fn a_face_that_comes_late_is_drawn_and_no_other_weight_is_asked_for() {
    let family = 8800000000000301;
    let (_alone, mut game, ctx, substitute) = labelled(family);
    // A slow line needs longer than the player waits for other files.
    assert!(!changes(&mut game, &ctx, substitute, Duration::from_secs(22)));
    assert_eq!(asked(family), [family + 1]);
    let before = laid_out(&game);
    arrives(&mut game, family + 1, &font());
    assert!(changes(&mut game, &ctx, substitute, Duration::from_secs(30)), "the label stays in the default face");
    let own = width(&mut game, &ctx);
    assert!(!changes(&mut game, &ctx, own, Duration::from_millis(1500)), "the label changes a second time");
    let after = laid_out(&game);
    assert_ne!(before.0, after.0, "AutomaticSize keeps the box of the default face");
    assert_ne!(before.1, after.1, "TextBounds are still those of the default face");
    assert!(asked(family).is_empty());
}

#[test]
fn a_face_that_the_host_does_not_have_gives_way_to_the_next_weight() {
    let family = 8800000000000311;
    let (_alone, mut game, ctx, substitute) = labelled(family);
    for id in [family + 1, family + 2] {
        assert!(!changes(&mut game, &ctx, substitute, Duration::from_millis(1500)));
        assert_eq!(asked(family), [id]);
        let no = [preview::ASSET_UNAVAILABLE.as_slice(), &8u32.to_le_bytes(), &id.to_le_bytes()].concat();
        preview::add_assets(&mut game, 1, &no).unwrap();
    }
    assert!(!changes(&mut game, &ctx, substitute, Duration::from_millis(2500)), "the text is lost");
    assert!(asked(family).is_empty());
    // An approved import can still bring it.
    arrives(&mut game, family + 1, &font());
    assert!(changes(&mut game, &ctx, substitute, Duration::from_secs(30)));
}

/// Writes a text and draws until it is laid out: its TextBounds. (A layout can be put off by a frame.)
fn written(game: &mut Game, ctx: &egui::Context, text: &str) -> [f32; 2] {
    let label = game.doc.dom.descendants().find(|i| i.class == "TextLabel").unwrap().referent();
    game.doc.set_prop_live(label, "Text".into(), rbx_dom_weak::types::Variant::String(text.into()));
    for _ in 0..200 {
        width(game, ctx);
        if let Some(size) = game.gui.layout.get(&label).and_then(|b| b.text) {
            return size;
        }
    }
    panic!("{text} has no TextBounds")
}

/// A web player's scripts read only what was drawn. While the face is away, or is being checked,
/// that is the size in the default face.
#[test]
fn a_text_written_while_its_face_is_away_has_the_size_that_is_drawn() {
    let family = 8800000000000321;
    let (_alone, mut game, ctx, _) = labelled(family);
    game.gui.scripts_apart = true;
    let texts = ["Title i", "Title is", "Title is longer"];
    let away = texts.map(|text| written(&mut game, &ctx, text)[0]);
    assert!(away[0] < away[1] && away[1] < away[2], "{away:?}");
    arrives(&mut game, family + 1, &font());
    // The next frame finds the file and starts its check: still the default face, and a longer text.
    game.poll_assets();
    let checking = written(&mut game, &ctx, "Title is longer still")[0];
    assert!(checking > away[2], "{checking} {away:?}");
    let mut sizes = vec![checking];
    let began = Instant::now();
    while sizes.len() < 2 && began.elapsed() < Duration::from_secs(30) {
        game.poll_assets();
        width(&mut game, &ctx);
        let now = laid_out(&game).1[0];
        if sizes.last() != Some(&now) {
            sizes.push(now);
        }
    }
    let own = width(&mut game, &ctx);
    assert!(!changes(&mut game, &ctx, own, Duration::from_millis(1500)), "the label changes a second time");
    assert_eq!(sizes[1..], [laid_out(&game).1[0]]);
}
