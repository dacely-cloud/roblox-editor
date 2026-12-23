//! Optional native integration check using the record fetched by the Chat host.
//! Keep Roblox content outside the repository and isolate the process-wide VFS.
use roblox_editor_core::{
    assets, default_scripts::*, doc::Document, offline, rig_type::RigType, studio_vfs,
};

#[test]
#[ignore = "set STUDIO_PLAY_RECORD to the host's pinned NEXAAVT1 record"]
fn stock_camera_controls_and_character() {
    // What a visitor's browser has: the record, and no Studio on disk.
    let sheet = "rbxasset://textures/ui/Input/TouchControlsSheetV2.png";
    assert!(
        !assets::resolve(sheet, None).is_some_and(|p| p.is_file()),
        "Studio's own files hide gaps. Set HOME, ROBLOX_EDITOR_CONTENT_DIR and \
         ROBLOX_EDITOR_STUDIO_DOWNLOAD_DIR to an empty folder"
    );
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

    // Every built-in file the stock scripts name is answered without Studio.
    let mut named = std::collections::BTreeSet::new();
    let mut folders = vec!["ExtraContent/scripts/PlayerScripts".to_string(), "content/avatar/scripts".to_string()];
    while let Some(folder) = folders.pop() {
        for (name, is_folder) in studio_vfs::list_dir(&folder) {
            let path = format!("{folder}/{name}");
            if is_folder {
                folders.push(path);
            } else if let Some(source) = studio_vfs::read_studio(&path) {
                let source = String::from_utf8_lossy(&source).into_owned();
                named.extend(source.split("rbxasset://").skip(1).filter_map(|rest| {
                    let path = rest.split(['"', '\'', '<', ')']).next()?;
                    path.rsplit('/').next()?.contains('.').then(|| format!("rbxasset://{path}"))
                }));
            }
        }
    }
    assert!(named.contains(sheet), "{named:?}");
    let missing: Vec<_> = named.iter().filter(|p| studio_vfs::read_uri(p).is_none()).collect();
    assert!(missing.is_empty(), "stock scripts name files this player lacks: {missing:?}");
}
