//! Cold local clips must not depend on how quickly a duration worker runs.
use super::asset_tests::run_for;
use roblox_editor_core::studio_vfs;

struct Clip(u64);

impl Clip {
    fn install(id: u64) -> Self {
        studio_vfs::insert_rbx_asset(id, crate::audio::tests::wav(0.25, 16000));
        Self(id)
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        studio_vfs::remove_rbx_asset(self.0);
    }
}

#[test]
fn cold_local_sound_is_ready_on_assignment_and_parenting() {
    super::begin_frame_decodes();
    let _assigned = Clip::install(8812345678901021);
    let _parented = Clip::install(8812345678901022);
    let out = run_for(
        r#"
        local parent = game:GetService("SoundService")
        local a = Instance.new("Sound", parent)
        local loaded = 0
        a.Loaded:Connect(function() loaded += 1 end)
        a.SoundId = "rbxassetid://8812345678901021"
        print("assigned", a.IsLoaded, a.TimeLength)
        local b = Instance.new("Sound")
        b.SoundId = "rbxassetid://8812345678901022"
        print("detached", b.IsLoaded, b.TimeLength)
        b.Parent = parent
        print("parented", b.IsLoaded, b.TimeLength)
        task.defer(function() print("loaded", loaded) end)
        "#,
        3,
    );
    for want in [
        "assigned true 0.25",
        "detached false 0",
        "parented true 0.25",
        "loaded 1",
    ] {
        assert!(
            out.iter().any(|line| line == want),
            "missing {want} in {out:?}"
        );
    }
}

#[test]
fn resident_probe_respects_the_frame_budget_and_asset_version() {
    let _clip = Clip::install(8812345678901023);
    let id = "rbxassetid://8812345678901023";
    super::begin_frame_decodes();
    assert!(super::take_sync_decode(
        roblox_editor_core::mech::AUDIO_SYNC_DECODE_BYTES
    ));
    assert!(super::sound::initial_length(id).is_none());
    super::begin_frame_decodes();
    assert!(super::sound::initial_length(&format!("{id}?version=2")).is_none());
    assert!(matches!(super::sound::initial_length(id), Some(super::GotLen::Ready(t)) if t == 0.25));
    super::begin_frame_decodes();
}
