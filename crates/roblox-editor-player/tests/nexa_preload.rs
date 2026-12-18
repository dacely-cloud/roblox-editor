//! Interactive preview replies must agree with the ContentProvider callbacks.
use roblox_editor_core::{assets::*, doc::DocKind, offline, studio_vfs};
use roblox_editor_player::{
    game::Game,
    preview::{self, PreviewDocument},
};
use std::sync::{Arc, Mutex};

fn preload(id: u64) -> Arc<Mutex<Option<bool>>> {
    let uri = format!("rbxassetid://{id}");
    let slot = Arc::new(Mutex::new(None));
    content_track(&uri, 1);
    preload_content(&uri, slot.clone());
    slot
}

fn unavailable(id: u64) -> Vec<u8> {
    let mut bytes = preview::ASSET_UNAVAILABLE.to_vec();
    bytes.extend(8u32.to_le_bytes());
    bytes.extend(id.to_le_bytes());
    bytes
}

#[test]
fn preload_accepts_only_host_replies_for_reported_ids() {
    offline::enable();
    studio_vfs::trace_preview_misses();
    preview_delivery::enable();
    let mut game = Game::new(None);
    let place = include_bytes!("../../../checks/nexa-preview/play.rbxlx");
    PreviewDocument::decode(DocKind::Place, "test".into(), place.to_vec())
        .unwrap()
        .install(&mut game);
    let id = 8800000000000101;
    let uri = format!("rbxassetid://{id}");
    assert!(preview::add_assets(&mut game, 1, &unavailable(id)).is_err());
    let first = preload(id);
    let second = preload(id);
    assert_eq!(content_fetch_status(&uri), 1);
    assert_eq!(studio_vfs::next_preview_miss(), Some(id));
    assert_eq!(studio_vfs::next_preview_miss(), None);
    let reply = unavailable(id);
    for len in 0..reply.len() {
        assert!(preview::add_assets(&mut game, 1, &reply[..len]).is_err());
    }
    assert!(first.lock().unwrap().is_none());
    assert!(content_failures_since(0).1.is_empty());
    preview::add_assets(&mut game, 1, &reply).unwrap();
    assert_eq!(*first.lock().unwrap(), Some(false));
    assert_eq!(*second.lock().unwrap(), Some(false));
    assert_eq!(content_fetch_status(&uri), 3);
    assert_eq!(content_failures_since(0).1, [uri.clone()]);
    assert_eq!(*preload(id).lock().unwrap(), Some(false));

    // A later approved import can satisfy this ID and another pending preload.
    let other = preload(id + 1);
    let mut batch = Vec::new();
    for key in [id, id + 1] {
        batch.extend(key.to_le_bytes());
        batch.extend(3u32.to_le_bytes());
        batch.extend(b"abc");
    }
    preview::add_assets(&mut game, 2, &batch).unwrap();
    assert_eq!(*other.lock().unwrap(), Some(true));
    assert_eq!(content_fetch_status(&uri), 2);
    assert_eq!(*preload(id).lock().unwrap(), Some(true));
    assert!(preview::add_assets(&mut game, 1, &reply).is_err());
    // A raw lookup may receive a negative reply before a preload starts.
    assert!(studio_vfs::read_rbx_asset(id + 2).is_none());
    preview::add_assets(&mut game, 1, &unavailable(id + 2)).unwrap();
    assert_eq!(*preload(id + 2).lock().unwrap(), Some(false));
}
