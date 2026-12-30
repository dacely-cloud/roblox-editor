//! What a preview's scripts keep of the pictures that the display beside them holds.
use roblox_editor_core::assets::{preview_delivery, AssetRef, AssetStore, Fetch};
use roblox_editor_core::studio_vfs as vfs;

#[test]
fn a_picture_left_beside_is_asked_for_once_and_read_when_it_comes() {
    const ID: u64 = 8812345678902234;
    const GONE: u64 = ID + 1;
    let uri = format!("rbxassetid://{ID}");
    let unpack = |packed: &[u8]| Ok(packed.iter().map(|byte| byte + 1).collect());
    vfs::insert_packed_rbx_asset(ID - 1, vec![1], b"head".to_vec(), unpack);
    assert_eq!(*vfs::packed_rbx_asset(ID - 1).unwrap(), [1]);

    vfs::leave_packed();
    for id in [ID, GONE] {
        vfs::insert_packed_rbx_asset(id, vec![1, 2], b"head".to_vec(), unpack);
    }
    assert!(vfs::has_rbx_asset(ID) && vfs::next_beside().is_none());
    assert_eq!(*vfs::rbx_asset_head(ID).unwrap(), b"head");

    let mut store = AssetStore::default();
    assert!(matches!(store.fetch(AssetRef { id: ID, version: None }), Fetch::Pending));
    assert!(vfs::read_rbx_asset(ID).is_none());
    assert!(preview_delivery::waiting(&uri, true) && vfs::coming_from_beside(&uri));
    assert_eq!((vfs::next_beside(), vfs::next_beside()), (Some(ID), None));

    vfs::deliver_packed(ID, Some(vec![1, 2]));
    assert!(!vfs::coming_from_beside(&uri));
    assert_eq!(*vfs::read_rbx_asset(ID).unwrap(), [2, 3]);
    assert!(matches!(store.fetch(AssetRef { id: ID, version: None }), Fetch::Ready(_)));

    assert!(vfs::asset_from_beside(GONE));
    vfs::deliver_packed(GONE, None);
    assert!(!vfs::asset_from_beside(GONE) && !vfs::has_rbx_asset(GONE));
}
