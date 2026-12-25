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

/// A sound the place carries plays under its Studio address, also when a
/// script sets it; another hash or id stays silent and asks nobody.
#[test]
fn stored_sounds_play_under_their_studio_address() {
    use roblox_editor_core::embedded_assets::{address, pack};
    const ID: u64 = 8812345678901024;
    super::begin_frame_decodes();
    let _clip = Clip(ID);
    let bytes = crate::audio::tests::wav(0.25, 16000).as_ref().clone();
    let source = pack::Source { id: ID, kind: pack::SourceKind::Sound, input: pack::Input::Bytes(bytes), priority: 0, max_size: None };
    let mut dom = rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("DataModel"));
    pack::pack(&mut dom, vec![source], &pack::Options::default(), None).unwrap();
    roblox_editor_core::embedded_assets::install(&mut dom);
    let hash = dom
        .descendants()
        .find(|i| i.name == ID.to_string())
        .and_then(|i| match i.properties.get(&"Attributes".into()) {
            Some(rbx_dom_weak::types::Variant::Attributes(a)) => match a.get("Sha256") {
                Some(rbx_dom_weak::types::Variant::String(s)) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    let uri = format!("rbxasset://nexa/{}", address::file_name(ID, &hash, "wav").unwrap());
    let out = run_for(
        &format!(
            r#"
            local parent = game:GetService("SoundService")
            for name, id in {{ stored = "{uri}", hash = "rbxasset://nexa/{ID}-0000000000000000.wav", id = "rbxasset://nexa/8812345678901025-{}.wav" }} do
                local s = Instance.new("Sound", parent)
                s.SoundId = id
                task.delay(0.2, function() print(name, s.IsLoaded, s.TimeLength) end)
            end
            "#,
            &hash[..address::HASH]
        ),
        30,
    );
    for want in ["stored true 0.25", "hash false 0", "id false 0"] {
        assert!(out.iter().any(|line| line == want), "missing {want} in {out:?}");
    }
}
