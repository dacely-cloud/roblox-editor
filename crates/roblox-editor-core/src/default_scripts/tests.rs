use super::*;

/// A place whose Workspace.PlayerScriptsUseInputActionSystem is `state`
/// (Enum.RolloutState Default 0, Disabled 1, Enabled 2).
fn place_with_flag(state: u32) -> Document {
    let mut d = Document::empty();
    let root = d.dom.root_ref();
    d.dom.insert(
        root,
        InstanceBuilder::new("Workspace").with_name("Workspace").with_property(
            "PlayerScriptsUseInputActionSystem",
            rbx_dom_weak::types::Enum::from_u32(state),
        ),
    );
    d
}

/// An install with both layouts: the Input Action System project
/// (PlayerScripts.rbxp + its InputContexts.rbxp) and the classic folders.
fn install_with_both_layouts(root: &Path) {
    let base = root.join(PLAYER_SCRIPTS);
    let w = |p: PathBuf, s: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    };
    w(base.join("StarterPlayer/PlayerModule/init.lua"), "return {}");
    w(base.join("StarterPlayer/PlayerModule/PlayerScriptsLoader.client.lua"), "return");
    w(base.join("StarterPlayerScripts/PlayerScriptsLoader.lua"), "-- loader");
    w(base.join("StarterPlayerScripts/PlayerModule.module.lua"), "return {}");
    w(base.join("StarterPlayerScripts/PlayerModule.module/CameraModule.lua"), "return {}");
    w(base.join("StarterPlayerScripts/PlayerModule.module/ControlModule.lua"), "return {}");
    w(base.join("StarterPlayerScriptsCommon/RbxCharacterSounds.lua"), "-- sounds");
    w(base.join("StarterPlayerScriptsCommon/RbxCharacterSounds/AtomicBinding.lua"), "return {}");
    w(base.join("PlayerScripts.rbxp"), r#"{
        "instanceHierarchy": {"tree": {"StarterPlayer": {
            "$path": "StarterPlayer",
            "StarterPlayerScripts": {"RbxCharacterSounds": {"$className": "LocalScript",
                "$path": "StarterPlayerScriptsCommon/RbxCharacterSounds.lua",
                "AtomicBinding": {"$path": "StarterPlayerScriptsCommon/RbxCharacterSounds/AtomicBinding.lua"}}},
            "PlayerModule": {"InputContexts": {"$path": "InputContexts.rbxp"}}
        }}}
    }"#);
    w(base.join("InputContexts.rbxp"), r#"{
        "instanceHierarchy": {"tree": {"$className": "Folder",
            "CharacterContext": {"$className": "InputContext",
                "Jump": {"$className": "InputAction",
                    "Keyboard": {"$className": "InputBinding", "$properties": {"KeyCode": "Space"}}}}
        }}
    }"#);
}

/// No Studio content: a place's own PlayerModule in StarterPlayerScripts
/// still gets a PlayerScriptsLoader, Roblox editor's, so the fork runs; a place
/// without a module, or with its own loader, gets nothing; a second call
/// adds nothing.
#[test]
fn own_player_module_gets_a_loader_without_studio_content() {
    let mut d = Document::new_place();
    assert!(insert_own_loader(&mut d).is_empty());
    let sp = d.find_child(d.dom.root_ref(), "StarterPlayer").unwrap();
    let sps = d.find_child(sp, "StarterPlayerScripts").unwrap();
    d.dom.insert(sps, InstanceBuilder::new("ModuleScript").with_name("PlayerModule"));
    assert_eq!(insert_own_loader(&mut d), vec!["PlayerScriptsLoader"]);
    let loader = child_named(&d, sps, "PlayerScriptsLoader").unwrap();
    assert_eq!(d.class_of(loader).as_deref(), Some("LocalScript"));
    assert!(matches!(d.prop(loader, "Source"), Some(Variant::String(s)) if s.contains("require(playerModule)")));
    assert!(insert_own_loader(&mut d).is_empty());
    let mut own = Document::new_place();
    let sp = own.find_child(own.dom.root_ref(), "StarterPlayer").unwrap();
    let sps = own.find_child(sp, "StarterPlayerScripts").unwrap();
    own.dom.insert(sps, InstanceBuilder::new("ModuleScript").with_name("PlayerModule"));
    own.dom.insert(sps, InstanceBuilder::new("LocalScript").with_name("PlayerScriptsLoader"));
    assert!(insert_own_loader(&mut own).is_empty());
}

/// Which layout a place gets is Workspace.PlayerScriptsUseInputActionSystem:
/// Default (a new place, or no Workspace at all) and Disabled are the
/// classic PlayerScriptsLoader + PlayerModule + RbxCharacterSounds in
/// StarterPlayerScripts, as Roblox's client gives every place without the
/// opt-in (rollout phase 1); Enabled is StarterPlayer.PlayerModule, left
/// out when CreateDefaultPlayerModule is false.
#[test]
fn player_scripts_layout_follows_the_rollout_flag() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("roblox-editor-player-layout-{}-{unique}", std::process::id()));
    install_with_both_layouts(&root);
    let classic = ["PlayerScriptsLoader", "PlayerModule", "RbxCharacterSounds"];
    let check = |mut d: Document, expect: &[&str], classic_tree: bool| {
        let added = insert_player_scripts_from(&mut d, &root).unwrap();
        assert_eq!(added, expect);
        let sp = d.find_child(d.dom.root_ref(), "StarterPlayer").unwrap();
        let sps = d.find_child(sp, "StarterPlayerScripts").unwrap();
        let n = |p: Ref, name: &str| child_named(&d, p, name);
        let class = |r: Ref| d.class_of(r).map(|c| c.to_string()).unwrap_or_default();
        assert_eq!(n(sps, "PlayerScriptsLoader").is_some(), classic_tree);
        assert_eq!(n(sp, "PlayerModule").is_some(), !classic_tree && expect.contains(&"PlayerModule"));
        if classic_tree && expect.contains(&"PlayerModule") {
            let pm = n(sps, "PlayerModule").unwrap();
            assert_eq!(class(pm), "ModuleScript");
            assert!(n(pm, "CameraModule").is_some() && n(pm, "ControlModule").is_some());
            assert_eq!(class(n(sps, "PlayerScriptsLoader").unwrap()), "LocalScript");
        }
        if !classic_tree && expect.contains(&"PlayerModule") {
            let pm = n(sp, "PlayerModule").unwrap();
            assert_eq!(class(n(pm, "PlayerScriptsLoader").unwrap()), "Script");
            assert!(n(n(pm, "InputContexts").unwrap(), "CharacterContext").is_some());
        }
        let sounds = n(sps, "RbxCharacterSounds").unwrap();
        assert!(n(sounds, "AtomicBinding").is_some());
        // A second call adds nothing.
        assert!(insert_player_scripts_from(&mut d, &root).unwrap().is_empty());
    };
    check(Document::empty(), &classic, true);
    check(place_with_flag(0), &classic, true);
    check(place_with_flag(1), &classic, true);
    check(place_with_flag(2), &["PlayerModule", "RbxCharacterSounds"], false);
    // Enabled, the default module turned off: the place brings its own.
    let mut d = place_with_flag(2);
    let root_ref = d.dom.root_ref();
    d.dom.insert(
        root_ref,
        InstanceBuilder::new("StarterPlayer")
            .with_name("StarterPlayer")
            .with_property("CreateDefaultPlayerModule", false),
    );
    check(d, &["RbxCharacterSounds"], false);
    std::fs::remove_dir_all(root).unwrap();
}

/// A place with character sounds of its own gets no RbxCharacterSounds,
/// in either layout: its own RbxCharacterSounds in StarterPlayerScripts
/// or StarterCharacterScripts, or a fork of the old character `Sound`
/// script in StarterCharacterScripts or its StarterCharacter (Roblox:
/// "you won't get the new system if you forked the old one").
#[test]
fn own_character_sounds_keep_roblox_s_out() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("roblox-editor-own-sounds-{}-{unique}", std::process::id()));
    install_with_both_layouts(&root);
    let place = |flag: u32, holder: &str, name: &str| {
        let mut d = place_with_flag(flag);
        let root_ref = d.dom.root_ref();
        let folder = |n: &str| {
            let class = if n == "StarterCharacter" { "Model" } else { n };
            let mut b = InstanceBuilder::new(class).with_name(n);
            if n == holder {
                let script_class = if name == "Sound" { "Script" } else { "LocalScript" };
                b = b.with_child(InstanceBuilder::new(script_class).with_name(name));
            }
            b
        };
        d.dom.insert(
            root_ref,
            InstanceBuilder::new("StarterPlayer")
                .with_name("StarterPlayer")
                .with_child(folder("StarterPlayerScripts"))
                .with_child(folder("StarterCharacterScripts"))
                .with_child(folder("StarterCharacter")),
        );
        d
    };
    let roblox_sounds = |d: &Document| {
        let sp = d.find_child(d.dom.root_ref(), "StarterPlayer").unwrap();
        let sps = d.find_child(sp, "StarterPlayerScripts").unwrap();
        child_named(d, sps, "RbxCharacterSounds").filter(|r| child_named(d, *r, "AtomicBinding").is_some())
    };
    for flag in [0, 2] {
        for (holder, name) in [
            ("StarterPlayerScripts", "RbxCharacterSounds"),
            ("StarterCharacterScripts", "RbxCharacterSounds"),
            ("StarterCharacterScripts", "Sound"),
            ("StarterCharacter", "Sound"),
        ] {
            let mut d = place(flag, holder, name);
            let added = insert_player_scripts_from(&mut d, &root).unwrap();
            assert!(!added.contains(&"RbxCharacterSounds"), "{flag} {holder}.{name}: {added:?}");
            assert!(roblox_sounds(&d).is_none(), "{flag} {holder}.{name}");
        }
        // Without any of its own: Roblox's.
        let mut d = place(flag, "StarterCharacterScripts", "Health");
        let added = insert_player_scripts_from(&mut d, &root).unwrap();
        assert!(added.contains(&"RbxCharacterSounds"), "{flag}: {added:?}");
        assert!(roblox_sounds(&d).is_some(), "{flag}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn custom_player_module_coexists_with_the_input_action_system() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("roblox-editor-custom-player-{unique}"));
    let base = root.join(PLAYER_SCRIPTS);
    let module = base.join("StarterPlayer/PlayerModule");
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(module.join("init.lua"), "return 'default'").unwrap();
    std::fs::write(module.join("PlayerScriptsLoader.client.lua"), "return").unwrap();
    std::fs::write(
        base.join("PlayerScripts.rbxp"),
        r#"{"instanceHierarchy":{"tree":{"StarterPlayer":{"$path":"StarterPlayer"}}}}"#,
    )
    .unwrap();
    std::fs::create_dir(base.join("StarterPlayerScripts")).unwrap();
    std::fs::write(
        base.join("StarterPlayerScripts/PlayerScriptsLoader.lua"),
        "return",
    )
    .unwrap();

    let mut doc = Document::new_place();
    let starter = doc.find_child(doc.dom.root_ref(), "StarterPlayer").unwrap();
    let scripts = doc.find_child(starter, "StarterPlayerScripts").unwrap();
    let custom = doc.dom.insert(
        scripts,
        script("ModuleScript", "PlayerModule", "return 'custom'".into()),
    );

    let mut legacy = doc.clone_for_play("legacy".into());
    let workspace = legacy.workspace().unwrap();
    legacy.dom.get_by_ref_mut(workspace).unwrap().properties.insert(
        "PlayerScriptsUseInputActionSystem".into(),
        Variant::Enum(rbx_dom_weak::types::Enum::from_u32(1)),
    );
    let modern_ws = doc.workspace().unwrap();
    doc.dom.get_by_ref_mut(modern_ws).unwrap().properties.insert(
        "PlayerScriptsUseInputActionSystem".into(),
        Variant::Enum(rbx_dom_weak::types::Enum::from_u32(2)),
    );
    let legacy_added = insert_player_scripts_from(&mut legacy, &root);
    let modern_added = insert_player_scripts_from(&mut doc, &root);
    std::fs::remove_dir_all(root).unwrap();

    assert_eq!(legacy_added.unwrap(), ["PlayerScriptsLoader"]);
    let legacy_starter = legacy.find_child(legacy.dom.root_ref(), "StarterPlayer").unwrap();
    assert!(child_named(&legacy, legacy_starter, "PlayerModule").is_none());
    assert_eq!(modern_added.unwrap(), ["PlayerModule"]);
    assert_eq!(child_named(&doc, scripts, "PlayerModule"), Some(custom));
    assert!(child_named(&doc, scripts, "PlayerScriptsLoader").is_none());
    let default_module = child_named(&doc, starter, "PlayerModule").unwrap();
    assert!(child_named(&doc, default_module, "PlayerScriptsLoader").is_some());
}

#[test]
fn project_imports_input_contexts_with_properties_and_rejects_missing_sources() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("roblox-editor-player-project-{}-{unique}", std::process::id()));
    let base = root.join(PLAYER_SCRIPTS);
    let module = base.join("StarterPlayer/PlayerModule");
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(module.join("init.lua"), "return {}").unwrap();
    std::fs::write(module.join("PlayerScriptsLoader.client.lua"), "return").unwrap();
    std::fs::write(base.join("PlayerScripts.rbxp"), r#"{
        "instanceHierarchy": {"tree": {"StarterPlayer": {
            "$path": "StarterPlayer",
            "PlayerModule": {
                "InputContexts": {"$path": "input/InputContexts.rbxp",
                    "CharacterContext": {"$properties": {"Priority": 250}}}
            }
        }}}
    }"#).unwrap();

    let mut doc = place_with_flag(2);
    let err = insert_player_scripts_from(&mut doc, &root).unwrap_err();
    let sp = doc.find_child(doc.dom.root_ref(), "StarterPlayer").unwrap();
    assert!(err.contains("InputContexts.rbxp"));
    assert!(child_named(&doc, sp, "PlayerModule").is_none());

    let input = base.join("input");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(input.join("InputContexts.rbxp"), r#"{
        "instanceHierarchy": {"tree": {"$className": "Folder",
            "CharacterContext": {"$className": "InputContext",
                "$properties": {"Priority": 150, "Sink": true},
                "Move": {"$className": "InputAction",
                    "$properties": {"Type": "Direction2D", "Enabled": false},
                    "Keyboard": {"$className": "InputBinding",
                        "$properties": {"Up": "W"}},
                    "Gamepad": {"$className": "InputBinding",
                        "$properties": {"KeyCode": "Thumbstick1", "Vector2Scale": [2, -3]}}
                }
            }
        }}
    }"#).unwrap();
    let result = insert_player_scripts_from(&mut doc, &root);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(result.unwrap(), vec!["PlayerModule"]);
    let child = |r, name| child_named(&doc, r, name).unwrap();
    let pm = child(sp, "PlayerModule");
    let ctx = child(child(pm, "InputContexts"), "CharacterContext");
    assert_eq!(doc.prop(ctx, "Priority"), Some(Variant::Int32(250)));
    assert_eq!(doc.prop(ctx, "Sink"), Some(Variant::Bool(true)));
    let action = child(ctx, "Move");
    assert_eq!(doc.prop(action, "Enabled"), Some(Variant::Bool(false)));
    let enum_of = |r, prop| crate::doc::enum_u32(doc.prop(r, prop));
    let key = |name| crate::doc::enum_item_value("KeyCode", name);
    assert_eq!(enum_of(child(action, "Keyboard"), "Up"), key("W"));
    let gamepad = child(action, "Gamepad");
    assert_eq!(enum_of(gamepad, "KeyCode"), key("Thumbstick1"));
    assert_eq!(doc.prop(gamepad, "Vector2Scale"), Some(Variant::Vector2(
        rbx_dom_weak::types::Vector2::new(2.0, -3.0),
    )));
}

#[test]
fn default_scripts_from_studio_folder() {
    if !crate::test_files::has_studio() {
        return;
    }
    fn len(d: &Document, r: Ref) -> usize {
        match d.prop(r, "Source") {
            Some(Variant::String(s)) => s.len(),
            _ => 0,
        }
    }
    // A new place (PlayerScriptsUseInputActionSystem Default): the
    // classic PlayerScripts, what Roblox's client gives it today.
    let mut d = Document::empty();
    let added = insert_player_scripts(&mut d).unwrap();
    assert_eq!(added, vec!["PlayerScriptsLoader", "PlayerModule", "RbxCharacterSounds"]);
    {
        let root = d.dom.root_ref();
        let sp = d.find_child(root, "StarterPlayer").unwrap();
        let sps = d.find_child(sp, "StarterPlayerScripts").unwrap();
        let n = |p: Ref, name: &str| child_named(&d, p, name);
        let class = |r: Ref| d.class_of(r).map(|c| c.to_string()).unwrap_or_default();
        assert!(n(sp, "PlayerModule").is_none());
        assert_eq!(class(n(sps, "PlayerScriptsLoader").unwrap()), "LocalScript");
        let pm = n(sps, "PlayerModule").unwrap();
        assert_eq!(class(pm), "ModuleScript");
        let cam = n(pm, "CameraModule").unwrap();
        assert!(n(cam, "ZoomController").and_then(|z| n(z, "Popper")).is_some());
        assert!(n(cam, "VRCameraTeleportDetector.spec").is_none());
        assert_eq!(class(n(pm, "ControlModule").unwrap()), "ModuleScript");
        // (A Folder in this layout: OldPlayerScripts.rbxp's CommonUtils.)
        let utils = n(pm, "CommonUtils").unwrap();
        assert_eq!(class(utils), "Folder");
        assert_eq!(class(n(utils, "CharacterUtil").unwrap()), "ModuleScript");
        assert!(n(pm, "InputContexts").is_none() && n(pm, "PlayerScriptsLoader").is_none());
        assert!(n(n(sps, "RbxCharacterSounds").unwrap(), "AtomicBinding").is_some());
        assert!(len(&d, pm) > 100 && len(&d, cam) > 20_000);
        assert!(insert_player_scripts(&mut d).unwrap().is_empty());
    }
    // The flag Enabled: the Input Action System layout.
    let mut d = place_with_flag(2);
    let added = insert_player_scripts(&mut d).unwrap();
    assert_eq!(added, vec!["PlayerModule", "RbxCharacterSounds"]);
    let root = d.dom.root_ref();
    let sp = d.find_child(root, "StarterPlayer").unwrap();
    let sps = d.find_child(sp, "StarterPlayerScripts").unwrap();
    let n = |p: Ref, name: &str| child_named(&d, p, name);
    let class = |r: Ref| d.class_of(r).map(|c| c.to_string()).unwrap_or_default();
    let enum_of = |r: Ref, k: &str| crate::doc::enum_u32(d.prop(r, k));
    // Studio's live tree at Play (0.747): StarterPlayer.PlayerModule, the
    // sounds script alone in StarterPlayerScripts.
    assert!(n(sps, "PlayerModule").is_none() && n(sps, "PlayerScriptsLoader").is_none());
    let sounds = n(sps, "RbxCharacterSounds").unwrap();
    assert_eq!(class(sounds), "LocalScript");
    assert!(n(sounds, "AtomicBinding").is_some());
    let pm = n(sp, "PlayerModule").unwrap();
    assert_eq!(class(pm), "ModuleScript");
    let cam = n(pm, "CameraModule").unwrap();
    assert_eq!(class(cam), "ModuleScript");
    assert!(n(cam, "ZoomController").and_then(|z| n(z, "Popper")).is_some());
    assert!(n(cam, "VRCameraTeleportDetector.spec").is_none());
    assert_eq!(class(n(pm, "CommonUtils").unwrap()), "ModuleScript");
    let loader = n(pm, "PlayerScriptsLoader").unwrap();
    assert_eq!((class(loader).as_str(), enum_of(loader, "RunContext")), ("Script", Some(2)));
    let setup = n(pm, "InputSetup").unwrap();
    assert_eq!((class(setup).as_str(), enum_of(setup, "RunContext")), ("Script", Some(1)));
    let auth = n(n(pm, "ServerAuthority").unwrap(), "ServerAuthorityClient").unwrap();
    assert_eq!(d.prop(auth, "Enabled"), Some(Variant::Bool(false)));
    let ctx = n(n(pm, "InputContexts").unwrap(), "CharacterContext").unwrap();
    assert_eq!(class(ctx), "InputContext");
    let mv = n(ctx, "MoveAction").unwrap();
    assert_eq!(class(mv), "InputAction");
    let kb = n(mv, "KeyboardPrimaryBinding").unwrap();
    assert_eq!(class(kb), "InputBinding");
    let key = |name: &str| crate::doc::enum_item_value("KeyCode", name);
    assert_eq!(enum_of(kb, "Up"), key("W"));
    assert_eq!(enum_of(kb, "Left"), key("A"));
    assert!(len(&d, pm) > 100 && len(&d, cam) > 20_000);
    // A second call keeps what is there.
    assert!(insert_player_scripts(&mut d).unwrap().is_empty());
    let ch = d
        .dom
        .insert(root, InstanceBuilder::new("Model").with_name("Player"));
    assert_eq!(
        insert_character_scripts(&mut d, ch, RigType::R15),
        vec!["Health", "Animate"]
    );
    let anim = child_named(&d, ch, "Animate").unwrap();
    assert_eq!(len(&d, anim), 28802);
    assert!(child_named(&d, anim, "walk").is_some());
}

/// Which scripts are Play's own: by what it added, not by name or by what
/// Roblox's scripts say today.
#[test]
fn script_origin_tells_added_scripts_from_the_places_own() {
    let source = |d: &mut Document, r: Ref, s: &str| {
        d.set_prop_live(r, rbx_dom_weak::ustr("Source"), Variant::String(s.into()));
    };
    // The place's own loader, and a module (with one inside) that Play adds.
    let mut d = Document::empty();
    let root = d.dom.root_ref();
    let sp = d.dom.insert(root, InstanceBuilder::new("StarterPlayer").with_name("StarterPlayer"));
    let sps = d.dom.insert(sp, InstanceBuilder::new("StarterPlayerScripts").with_name("StarterPlayerScripts"));
    let own = d.dom.insert(sps, script("LocalScript", "PlayerScriptsLoader", "-- mine".into()));
    let module = d.dom.insert(
        sps,
        script("ModuleScript", "PlayerModule", "return 1".into())
            .with_child(script("ModuleScript", "CameraModule", "return 2".into()))
            .with_child(script("ModuleScript", "ControlModule", "return 3".into())),
    );
    let mut origin = ScriptOrigin::new(&d, &["PlayerModule"]);
    let camera = child_named(&d, module, "CameraModule").unwrap();
    assert!(origin.is_default(&d, module) && origin.is_default(&d, camera));
    assert!(!origin.is_default(&d, own));
    assert!(!origin.is_default(&d, sps), "a container is no script");
    // A copy elsewhere (the client's PlayerScripts), children in any order.
    let mut client = Document::new_place();
    let ws = client.workspace().unwrap();
    let copy = client.dom.insert(
        ws,
        script("ModuleScript", "PlayerModule", "return 1".into())
            .with_child(script("ModuleScript", "ControlModule", "return 3".into()))
            .with_child(script("ModuleScript", "CameraModule", "return 2".into())),
    );
    assert!(origin.is_default(&client, copy));
    // Changed since, in it or under it: no longer Play's.
    let control = child_named(&client, copy, "ControlModule").unwrap();
    source(&mut client, control, "return 4");
    assert!(!origin.is_default(&client, copy) && !origin.is_default(&client, control));
    assert!(origin.is_default(&client, child_named(&client, copy, "CameraModule").unwrap()));
    // Each character by itself.
    let ws = d.dom.insert(root, InstanceBuilder::new("Workspace").with_name("Workspace"));
    for (name, added) in [("A", vec!["Animate"]), ("B", vec![])] {
        let ch = d.dom.insert(ws, InstanceBuilder::new("Model").with_name(name));
        let text = if added.is_empty() { "-- the place's" } else { "-- Roblox's" };
        let animate = d.dom.insert(ch, script("LocalScript", "Animate", text.into()));
        let stock = !added.is_empty();
        origin.spawned(&d, ch, added);
        assert_eq!(origin.is_default(&d, animate), stock, "{name}");
    }
    assert_eq!(
        origin.to_json(),
        serde_json::json!({
            "studio": studio_dir().is_some(),
            "player": ["PlayerModule"],
            "characters": [{"character": "A", "scripts": ["Animate"]}, {"character": "B", "scripts": []}],
        })
    );
}

/// AuthorityMode Server: the PlayerModule's ServerAuthority scripts run
/// (Studio 0.749: both `Enabled` at Play); an
/// Automatic place keeps them off, as the project file has them.
#[test]
fn server_authority_enables_the_player_module_scripts() {
    if !crate::test_files::has_studio() {
        return;
    }
    let enabled = |server: bool| {
        let mut d = place_with_flag(2);
        if server {
            crate::authority::set_server(&mut d);
        }
        insert_player_scripts(&mut d).unwrap();
        let root = d.dom.root_ref();
        let sp = d.find_child(root, "StarterPlayer").unwrap();
        let sa = child_named(&d, child_named(&d, sp, "PlayerModule").unwrap(), "ServerAuthority").unwrap();
        ["ServerAuthorityServer", "ServerAuthorityClient"].map(|n| {
            d.prop(child_named(&d, sa, n).unwrap(), "Enabled") == Some(Variant::Bool(true))
        })
    };
    assert_eq!(enabled(true), [true, true]);
    assert_eq!(enabled(false), [false, false]);
    // Server alone asks for the Input Action System layout.
    let mut d = place_with_flag(1);
    crate::authority::set_server(&mut d);
    let ws = d.workspace().unwrap();
    d.dom.get_by_ref_mut(ws).unwrap().properties.insert(
        rbx_dom_weak::ustr("PlayerScriptsUseInputActionSystem"),
        Variant::Enum(rbx_dom_weak::types::Enum::from_u32(1)),
    );
    assert!(input_action_system_on(&d));
}

/// AuthorityMode Server (Studio 0.749): the character gets the
/// server-authority Animate.
#[test]
fn server_authority_characters_get_the_server_authority_animate() {
    if !crate::test_files::has_studio() {
        return;
    }
    let animate = |server: bool| {
        let mut d = Document::new_place();
        if server {
            crate::authority::set_server(&mut d);
        }
        let ws = d.workspace().unwrap();
        let ch = d.dom.insert(ws, InstanceBuilder::new("Model").with_name("Character"));
        insert_character_scripts(&mut d, ch, RigType::R15);
        (d, ch)
    };
    let (d, ch) = animate(true);
    let a = child_named(&d, ch, "Animate").unwrap();
    assert_eq!(d.class_of(a).unwrap().as_str(), "ModuleScript");
    for (name, ctx) in [("RunAnimate.Server", 1), ("RunAnimate.Client", 2)] {
        let s = child_named(&d, a, name).unwrap();
        assert_eq!(d.class_of(s).unwrap().as_str(), "Script");
        assert_eq!(crate::doc::enum_u32(d.prop(s, "RunContext")), Some(ctx));
    }
    for name in ["idle", "walk", "mood", "PlayEmote", "ScaleDampeningPercent", "MoodsEnabled"] {
        assert!(child_named(&d, a, name).is_some(), "{name}");
    }
    assert!(matches!(d.prop(a, "Source"), Some(Variant::String(s)) if s.contains("BindToAnimation")));
    let (d, ch) = animate(false);
    let a = child_named(&d, ch, "Animate").unwrap();
    assert_eq!(d.class_of(a).unwrap().as_str(), "LocalScript");
}

#[test]
fn offline_animate_keeps_custom_scripts_and_separate_rig_slots() {
    let mut d = Document::new_place();
    let ws = d.workspace().unwrap();
    let custom = d.dom.insert(ws, InstanceBuilder::new("Model"));
    let own = d.dom.insert(custom, script("LocalScript", "Animate", "print('custom')".into()));
    assert!(!insert_classic_animate(&mut d, custom, RigType::R15, None));
    assert_eq!(d.dom.get_by_ref(custom).unwrap().children(), &[own]);
    for (rig, walk, swim) in [(RigType::R6, 180426354, false), (RigType::R15, 913402848, true)] {
        let model = d.dom.insert(ws, InstanceBuilder::new("Model"));
        assert!(insert_classic_animate(&mut d, model, rig, None));
        let animate = child_named(&d, model, "Animate").unwrap();
        let walk_slot = child_named(&d, animate, "walk").unwrap();
        let anim = child_named(&d, walk_slot, "WalkAnim").unwrap();
        assert_eq!(d.prop(anim, "AnimationId"), Some(Variant::ContentId(
            rbx_dom_weak::types::ContentId::from(format!("http://www.roblox.com/asset/?id={walk}"))
        )));
        assert_eq!(child_named(&d, animate, "swim").is_some(), swim);
    }
}

#[test]
fn server_authority_fallback_installs_without_studio_dir() {
    let mut d = Document::new_place();
    crate::authority::set_server(&mut d);
    let added = insert_server_authority_fallback(&mut d);
    assert_eq!(added, vec!["PlayerModule"]);
    let root = d.dom.root_ref();
    let sp = d.find_child(root, "StarterPlayer").unwrap();
    let pm = child_named(&d, sp, "PlayerModule").unwrap();
    let sa = child_named(&d, pm, "ServerAuthority").unwrap();
    let srv = child_named(&d, sa, "ServerAuthorityServer").unwrap();
    let cli = child_named(&d, sa, "ServerAuthorityClient").unwrap();
    assert_eq!(crate::doc::enum_u32(d.prop(srv, "RunContext")), Some(1));
    assert_eq!(crate::doc::enum_u32(d.prop(cli, "RunContext")), Some(2));
    assert_eq!(d.prop(srv, "Enabled"), Some(Variant::Bool(true)));
    assert_eq!(d.prop(cli, "Enabled"), Some(Variant::Bool(true)));
    let ctx = child_named(&d, child_named(&d, pm, "InputContexts").unwrap(), "CharacterContext").unwrap();
    assert!(child_named(&d, ctx, "MoveAction").is_some());
    assert!(child_named(&d, ctx, "JumpAction").is_some());
    assert!(insert_server_authority_fallback(&mut d).is_empty());

    let mut d2 = Document::new_place();
    let sp2 = d2.find_child(d2.dom.root_ref(), "StarterPlayer").unwrap();
    d2.dom.get_by_ref_mut(sp2).unwrap().properties.insert(
        rbx_dom_weak::ustr("CreateDefaultPlayerModule"),
        Variant::Bool(false),
    );
    assert!(insert_server_authority_fallback(&mut d2).is_empty());
}

#[test]
fn fallback_player_scripts_install_without_studio_dir() {
    let mut d = Document::new_place();
    let added = insert_fallback_player_scripts(&mut d);
    assert_eq!(added, vec!["PlayerModule", "PlayerScriptsLoader"]);
    let sp = d.find_child(d.dom.root_ref(), "StarterPlayer").unwrap();
    let sps = d.find_child(sp, "StarterPlayerScripts").unwrap();
    let pm = child_named(&d, sps, "PlayerModule").unwrap();
    let loader = child_named(&d, sps, "PlayerScriptsLoader").unwrap();
    assert_eq!(d.class_of(pm).as_deref(), Some("ModuleScript"));
    assert_eq!(d.class_of(loader).as_deref(), Some("LocalScript"));
    let src = match d.prop(pm, "Source") {
        Some(Variant::String(s)) => s,
        other => panic!("unexpected Source: {other:?}"),
    };
    assert!(src.contains("function PlayerModule:GetControls()"));
    assert!(src.contains("function Controls:Disable()"));
    assert!(src.contains("function Controls:Enable("));
    assert!(src.contains("function PlayerModule:GetCameras()"));
    assert!(src.contains("TouchGui"));
    // Idempotent on second call.
    assert!(insert_fallback_player_scripts(&mut d).is_empty());

    // Custom PlayerModule in StarterPlayerScripts is preserved and gets a loader.
    let mut custom = Document::new_place();
    let sp = custom.find_child(custom.dom.root_ref(), "StarterPlayer").unwrap();
    let sps = custom.find_child(sp, "StarterPlayerScripts").unwrap();
    let own_pm = custom.dom.insert(
        sps,
        script("ModuleScript", "PlayerModule", "return 'custom'".into()),
    );
    assert_eq!(insert_fallback_player_scripts(&mut custom), vec!["PlayerScriptsLoader"]);
    assert_eq!(child_named(&custom, sps, "PlayerModule"), Some(own_pm));

    // Respects CreateDefaultPlayerModule = false.
    let mut disabled = Document::new_place();
    let sp = disabled.find_child(disabled.dom.root_ref(), "StarterPlayer").unwrap();
    disabled.dom.get_by_ref_mut(sp).unwrap().properties.insert(
        rbx_dom_weak::ustr("CreateDefaultPlayerModule"),
        Variant::Bool(false),
    );
    assert!(insert_fallback_player_scripts(&mut disabled).is_empty());
}

#[test]
fn studio_dirs_prefers_complete_install_over_incomplete() {
    let base = std::env::temp_dir().join(format!("rs-studio-dirs-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let incomplete = base.join("incomplete");
    let complete = base.join("complete");
    std::fs::create_dir_all(&incomplete).unwrap();
    std::fs::create_dir_all(&complete).unwrap();
    std::fs::write(complete.join("ReflectionMetadata.xml"), "<roblox/>").unwrap();

    let ordered = prioritize_complete_studio_dirs(vec![incomplete.clone(), complete.clone()]);
    assert_eq!(ordered, vec![complete, incomplete]);

    let _ = std::fs::remove_dir_all(&base);
}
