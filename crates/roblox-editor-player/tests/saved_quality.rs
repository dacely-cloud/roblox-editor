//! Play and Stop reset process-wide graphics settings. Run this lifecycle
//! in its own test binary so parallel player tests cannot reset them mid-play.

use roblox_editor_engine::runtime::{RunMode, Side};
use roblox_editor_player::game::Game;

roblox_editor_core::isolate_tests!();

#[test]
fn first_play_hydrates_persisted_saved_quality_level() {
    use roblox_editor_engine::runtime::domains::services;

    struct Guard(std::path::PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            services::set_test_ugs_settings_file(None);
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("json.tmp"));
        }
    }

    let path = std::env::temp_dir().join(format!(
        "roblox-editor-test-ugs-quality-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::write(
        &path,
        r#"{"SavedQualityLevel":{"enum":"SavedQualitySetting","value":10}}"#,
    )
    .unwrap();
    let _guard = Guard(path.clone());
    services::set_test_ugs_settings_file(Some(path.clone()));
    // Simulate a fresh Roblox editor launch where KEEP_UGS_PERSIST starts false.
    services::set_keep_game_settings(false);

    let mut game = Game::new(None);
    assert!(!game.keep_game_settings, "a test's game leaves this computer's settings alone");
    game.keep_game_settings = true;
    game.start_play(RunMode::Play, &mut (), false, None);

    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
            local ugs = UserSettings():GetService("UserGameSettings")
            assert(
                ugs.SavedQualityLevel == Enum.SavedQualitySetting.QualityLevel10,
                "expected QualityLevel10 on first Play, got " .. tostring(ugs.SavedQualityLevel)
            )
            "#,
        ),
        None
    );
    assert_eq!(roblox_editor_engine::gui::published().saved_quality, Some(10));

    // Updating SavedQualityLevel persists to disk and survives the next Play.
    assert_eq!(
        game.run_luau_as(
            Side::Client,
            r#"
            UserSettings():GetService("UserGameSettings").SavedQualityLevel =
                Enum.SavedQualitySetting.QualityLevel7
            "#,
            roblox_editor_engine::runtime::security::CORE,
        ),
        None
    );
    game.stop_play(&mut ());
    services::set_keep_game_settings(false);

    game.start_play(RunMode::Play, &mut (), false, None);
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
            local ugs = UserSettings():GetService("UserGameSettings")
            assert(
                ugs.SavedQualityLevel == Enum.SavedQualitySetting.QualityLevel7,
                "expected QualityLevel7 on next Play, got " .. tostring(ugs.SavedQualityLevel)
            )
            "#,
        ),
        None
    );
    assert_eq!(roblox_editor_engine::gui::published().saved_quality, Some(7));
    game.stop_play(&mut ());

    // A run's own level (`--quality`) is what scripts read, and the player's choice stays.
    let saved = std::fs::read_to_string(&path).unwrap();
    roblox_editor_core::graphics_quality::set(Some(1));
    game.start_play(RunMode::Play, &mut (), false, None);
    assert_eq!(
        game.run_luau_as(
            Side::Client,
            r#"
            local ugs = UserSettings():GetService("UserGameSettings")
            assert(ugs.SavedQualityLevel == Enum.SavedQualitySetting.QualityLevel1, tostring(ugs.SavedQualityLevel))
            ugs.SavedQualityLevel = Enum.SavedQualitySetting.QualityLevel1
            "#,
            roblox_editor_engine::runtime::security::CORE,
        ),
        None
    );
    game.stop_play(&mut ());
    roblox_editor_core::graphics_quality::set(None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}
