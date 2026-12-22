//! A texture the host cannot deliver is reported when the game names it, not
//! when only the player's own default character shows it. A separate process:
//! the offline switch and the character files are set once.
use roblox_editor_core::{
    assets::{asset_ref, preview_delivery},
    doc::DocKind,
    offline, studio_vfs,
};
use roblox_editor_engine::rig::{studio_character_file, RigType};
use roblox_editor_player::{
    game::Game,
    preview::{self, PreviewDocument},
};

/// The default head's colour, and its texture pack, in Studio's defaultDynamicHead.rbxm.
const FACE: u64 = 11445807951;
const FACE_PACK: u64 = 11445818750;
const PICTURE: u64 = 8800000000000777;
const LATE: u64 = 8800000000000778;

fn uri(id: u64) -> String {
    format!("rbxassetid://{id}")
}

fn unavailable(id: u64) -> Vec<u8> {
    let mut bytes = preview::ASSET_UNAVAILABLE.to_vec();
    bytes.extend(8u32.to_le_bytes());
    bytes.extend(id.to_le_bytes());
    bytes
}

/// The renderer's own lookup of a texture.
fn draws(game: &mut Game, id: u64) -> bool {
    game.textures.fetch_pixels(&uri(id), None, &mut game.assets).is_some()
}

fn warnings(game: &Game, id: u64) -> usize {
    game.log.iter().filter(|l| l.text.contains(&id.to_string())).count()
}

#[test]
fn only_a_texture_the_game_names_is_reported_missing() {
    // This machine's own cache may hold the default character's textures.
    if std::env::var_os("ROBLOX_EDITOR_CACHE_DIR").is_none() {
        std::env::set_var("ROBLOX_EDITOR_CACHE_DIR", std::env::temp_dir().join("roblox-editor-stock-textures-test"));
    }
    offline::enable();
    studio_vfs::load_cached_avatar();
    studio_vfs::trace_preview_misses();
    preview_delivery::enable();
    let place = format!(
        r#"<roblox version="4"><Item class="ServerScriptService" referent="A"><Properties/>
        <Item class="Script" referent="B"><Properties><string name="Name">Faces</string>
        <ProtectedString name="Source">local pack = "rbxassetid://" .. {FACE_PACK}</ProtectedString>
        </Properties></Item></Item></roblox>"#
    );
    let mut game = Game::new(None);
    PreviewDocument::decode(DocKind::Place, "test".into(), place.into_bytes())
        .unwrap()
        .install(&mut game);

    for id in [FACE, FACE_PACK, PICTURE] {
        assert!(!draws(&mut game, id));
        preview::add_assets(&mut game, 1, &unavailable(id)).unwrap();
        assert!(!draws(&mut game, id), "asked again, still missing");
    }
    // Without the character files there is no default character to ask for them.
    let expected = usize::from(studio_character_file(RigType::R15).is_none());
    assert_eq!(warnings(&game, FACE), expected);
    assert_eq!(warnings(&game, FACE_PACK), 1, "a script names it");
    assert_eq!(warnings(&game, PICTURE), 1, "not part of the default character");

    // The page still retries when the player stops waiting for its answer.
    assert!(!draws(&mut game, LATE));
    std::thread::sleep(std::time::Duration::from_millis(20_100));
    game.poll_assets();
    assert_eq!(warnings(&game, LATE), 1);
    assert!(!draws(&mut game, LATE));
    assert!(preview_delivery::expired().is_empty());
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 20, 20, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let mut late = Vec::new();
    for id in [LATE, FACE] {
        late.extend(id.to_le_bytes());
        late.extend((png.len() as u32).to_le_bytes());
        late.extend(&png);
    }
    preview::add_assets(&mut game, 2, &late).unwrap();
    for id in [LATE, FACE] {
        assert!(asset_ref(&uri(id)).is_some());
        assert!(draws(&mut game, id), "{id} arrived late");
    }
}
