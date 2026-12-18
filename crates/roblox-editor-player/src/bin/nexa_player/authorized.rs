//! Exercise the complete native pipe and the same asset fetch path used by WASM.
use roblox_editor_core::{
    assets::{self, AssetRef, Fetch},
    doc::{DocKind, Document},
    studio_vfs,
};
use roblox_editor_player::{game::Game, preview::PACKAGE_MAGIC};

const ID: u64 = 9007199254741027;
const SNAPSHOT: &[u8] = b"authorized snapshot";

fn frame(document: &[u8], model: bool) -> Vec<u8> {
    let mut payload = PACKAGE_MAGIC.to_vec();
    payload.extend((document.len() as u32).to_le_bytes());
    payload.extend(1u32.to_le_bytes());
    payload.extend(document);
    payload.extend(ID.to_le_bytes());
    payload.extend((SNAPSHOT.len() as u32).to_le_bytes());
    payload.extend(SNAPSHOT);
    let length = (payload.len() as u32) | if model { 1 << 31 } else { 0 };
    let mut wire = length.to_le_bytes().to_vec();
    wire.extend(payload);
    wire
}

#[test]
fn snapshots_are_visible_only_in_the_active_preview_and_survive_a_restart() {
    roblox_editor_core::offline::enable();
    let bad = frame(b"invalid", false);
    let (kind, bytes) = super::place::frame(&bad[..]).unwrap();
    assert!(
        roblox_editor_player::preview::PreviewDocument::decode(kind, "Invalid".into(), bytes).is_err()
    );
    assert!(studio_vfs::read_rbx_asset(ID).is_none());

    let mut source = Document::empty();
    let part = source.dom.insert(
        source.dom.root_ref(),
        rbx_dom_weak::InstanceBuilder::new("Part"),
    );
    for kind in [DocKind::Place, DocKind::Model] {
        let document = source.encode(&[part], kind == DocKind::Model).unwrap();
        let framed = frame(&document, kind == DocKind::Model);
        // Avoid mutating process-wide memory limits in the multithreaded test runner.
        let (selected, bytes) = super::place::frame(&framed[..]).unwrap();
        assert_eq!(selected, kind);
        let preview =
            roblox_editor_player::preview::PreviewDocument::decode(kind, "Snapshot".into(), bytes)
                .unwrap();
        assert_eq!(preview.asset_count(), 1);
        assert!(studio_vfs::read_rbx_asset(ID).is_none());
        let mut game = Game::new(None);
        assert_eq!(preview.install(&mut game), kind);
        assert_eq!(assets::public_cached(ID).unwrap().as_slice(), SNAPSHOT);
        for _ in 0..2 {
            roblox_editor_player::preview::start(&mut game, kind);
            let fetched = game.assets.fetch(AssetRef {
                id: ID,
                version: None,
            });
            assert!(matches!(fetched, Fetch::Ready(bytes) if bytes.as_slice() == SNAPSHOT));
            game.stop_play(&mut ());
            assert_eq!(studio_vfs::read_rbx_asset(ID).unwrap().as_slice(), SNAPSHOT);
        }
        drop(game);
        assert!(studio_vfs::read_rbx_asset(ID).is_none());
    }
}
