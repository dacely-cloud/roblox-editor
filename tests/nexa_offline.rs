//! These tests own a separate executable because the offline switch is
//! deliberately irreversible and must never affect the normal Studio suite.
#![cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]

use std::io::Write;
use std::process::{Command, Stdio};

use roblox_editor_account::{api, session, AccountConfig, PublishKeyStore};
use roblox_editor_core::{assets, offline, studio_vfs};
use roblox_editor_engine::runtime::domains::services::stream;
use roblox_editor_player::account::{Account, SessionState};

#[test]
fn no_account_restoration_or_network_clients() {
    offline::enable();
    let mut account = Account::new();
    account.restore();
    account.check_now();
    assert!(account.config().signed_out);
    assert!(account.poll().is_empty());
    assert_eq!(
        account.state,
        SessionState::SignedOut(offline::MESSAGE.into())
    );
    assert!(!account.busy());
    assert!(AccountConfig::load().is_err());
    assert!(session::load_cookie(true).unwrap().is_none());
    assert!(PublishKeyStore::load().is_err());
    assert!(assets::offline());
    assert!(!assets::place_content_allowed("file:///example.png", false));
    assert!(!assets::place_content_allowed("file:///example.png", true));
    assert!(assets::place_content_allowed(
        "rbxasset://textures/face.png",
        true
    ));

    // A real client, including the one used for public assets, must fail
    // locally with this policy error even for a URL that needs no DNS.
    for agent in [api::agent(), session::session_agent()] {
        let result = agent.get("http://127.0.0.1:1/").call();
        assert!(matches!(result, Err(ureq::Error::Io(e)) if e.to_string() == offline::MESSAGE));
    }
}

#[test]
fn offline_scripts_can_load_bundled_assets_without_a_session() {
    offline::enable();
    let bytes = b"bundled".to_vec();
    studio_vfs::insert_rbx_asset(57, std::sync::Arc::new(bytes.clone()));
    assert_eq!(*assets::public_cached(57).unwrap(), bytes);
    assert!(matches!(assets::public_prefetch(57), assets::Fetch::Ready(b) if *b == bytes));
    studio_vfs::remove_rbx_asset(57);
}

#[test]
fn avatar_loader_uses_a_supplied_head_without_a_conversion_service() {
    use roblox_editor_engine::runtime::domains::avatar::web;
    offline::enable();
    let bytes = br#"<roblox version="4"><Item class="MeshPart"><Properties><string name="Name">Head</string></Properties></Item></roblox>"#.to_vec();
    studio_vfs::insert_rbx_asset(58, std::sync::Arc::new(bytes.clone()));
    // A bundled head must also win when the caller can wait for a host asset.
    for wait in [false, true] {
        let job = web::start_asset(58, Some("avatar_meshpart_head".to_string()), wait);
        assert_eq!(web::poll_asset(job), Some(Ok(bytes.clone())));
        // None means in flight. A consumed job must never make Luau wait again.
        assert_eq!(web::poll_asset(job), Some(Err("request not found".into())));
    }
    studio_vfs::remove_rbx_asset(58);
}

#[test]
fn webstreams_report_a_terminal_error_without_starting_workers() {
    offline::enable();
    for kind in [
        stream::Kind::WebSocket,
        stream::Kind::Raw,
        stream::Kind::Sse,
    ] {
        let req = stream::Request {
            kind,
            method: "GET".into(),
            url: "http://127.0.0.1:1/".into(),
            headers: Vec::new(),
            body: None,
        };
        let id = stream::start(req, None);
        assert_eq!(
            stream::poll(id),
            [stream::Event::Error(0, offline::MESSAGE.into())]
        );
        stream::forget(id);
    }
}

#[test]
fn offline_launch_rejects_network_modes_and_extensions_before_startup() {
    for args in [
        &["mcp"][..],
        &["--play-host", "127.0.0.1:0"],
        &["--team-create", "123", "456"],
        &["--open-roblox", "1"],
        &["--plugin", "a.luau"],
        &["--with-addons"],
        &["--install-studio-content"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_roblox-editor"))
            .env("ROBLOX_EDITOR_NEXA_OFFLINE", "1")
            .args(args)
            .args(["--no-render", "--play-only", "--seconds", "0.1"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(offline::MESSAGE));
    }
}

#[test]
fn edit_luau_cannot_use_network_even_when_http_is_enabled() {
    // Even without the launcher setting the flag, edit mode is offline.
    let mut worker = Command::new(env!("CARGO_BIN_EXE_roblox-editor"))
        .env_remove("ROBLOX_EDITOR_NEXA_OFFLINE")
        .arg("--nexa-edit")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let req = serde_json::json!({
        "input": concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/nexa-http-enabled.rbxlx"),
        "depth": 0,
        "script": r#"
            local http = game:GetService("HttpService")
            assert(http.HttpEnabled)
            local ok, err = pcall(function()
                return http:GetAsync("http://127.0.0.1:1/")
            end)
            assert(not ok and string.find(tostring(err), "Nexa offline", 1, true), tostring(err))
            print("local script still running")
        "#
    });
    worker
        .stdin
        .take()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let result = worker.wait_with_output().unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success(), "{reply}");
    assert!(reply["output"]
        .to_string()
        .contains("local script still running"));
}
