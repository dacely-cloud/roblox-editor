//! Optional native integration check using the record fetched by the Chat host.
//! Keep Roblox content outside the repository and isolate the process-wide VFS.
use roblox_editor_core::{
    default_scripts::*, doc::Document, offline, rig_type::RigType, studio_vfs,
};

#[test]
#[ignore = "set STUDIO_PLAY_RECORD to the host's pinned NEXAAVT1 record"]
fn stock_camera_controls_and_character() {
    let bytes = std::fs::read(std::env::var_os("STUDIO_PLAY_RECORD").unwrap()).unwrap();
    assert_eq!(&bytes[..8], b"NEXAAVT1");
    offline::enable();
    assert!(studio_vfs::install_avatar(&bytes[12..]));
    let mut doc = Document::empty();
    insert_player_scripts(&mut doc).unwrap();
    let find = |parent, name| child_named(&doc, parent, name).unwrap();
    let root = doc.dom.root_ref();
    let scripts = find(find(root, "StarterPlayer"), "StarterPlayerScripts");
    find(scripts, "PlayerScriptsLoader");
    let module = find(scripts, "PlayerModule");
    find(find(module, "ControlModule"), "DynamicThumbstick");
    find(
        find(find(module, "CameraModule"), "ZoomController"),
        "Popper",
    );
    let actor = doc
        .dom
        .insert(root, rbx_dom_weak::InstanceBuilder::new("Model"));
    insert_character_scripts(&mut doc, actor, RigType::R15);
    let animate = child_named(&doc, actor, "Animate").unwrap();
    assert!(child_named(&doc, animate, "walk").is_some());
    assert!(studio_vfs::read_studio("content/avatar/character.rbxm").is_some());
}
