//! The character's movement sounds for isolated players without Studio audio.
//! RbxCharacterSounds owns playback, including pitch, volume, loops and transitions.
//! Every file is a real recording under CC0; `assets/sounds/files.tsv` names its
//! source. No Roblox recording is embedded, and nothing here is synthesized: a
//! sound without a good recording stays silent instead. The lengths are those of
//! the built-in sounds in roblox-editor-engine/src/domains/media_decode.rs.
use std::sync::{Arc, OnceLock};

struct Sound {
    uri: &'static str,
    file: &'static [u8],
    bytes: OnceLock<Arc<Vec<u8>>>,
}

macro_rules! sound {
    ($uri:literal, $file:literal) => {
        Sound {
            uri: concat!("rbxasset://sounds/", $uri),
            file: include_bytes!(concat!("../../../assets/sounds/", $file)),
            bytes: OnceLock::new(),
        }
    };
}

// Exact content identifiers from the Studio PlayerScripts character sound table.
static SOUNDS: [Sound; 8] = [
    sound!("action_footsteps_plastic.mp3", "footsteps.flac"),
    sound!("action_jump.mp3", "jump.flac"),
    sound!("action_jump_land.mp3", "land.flac"),
    sound!("action_get_up.mp3", "get_up.flac"),
    sound!("action_falling.ogg", "falling.flac"),
    sound!("action_swim.mp3", "swim.flac"),
    sound!("impact_water.mp3", "splash.flac"),
    sound!("uuhhh.mp3", "death.flac"),
];

pub(super) fn offline_sound(uri: &str) -> Option<Arc<Vec<u8>>> {
    let sound = SOUNDS.iter().find(|s| uri.eq_ignore_ascii_case(s.uri))?;
    // Let native Studio content and its legacy aliases resolve as usual.
    #[cfg(not(target_arch = "wasm32"))]
    if crate::assets::resolve(sound.uri, None).is_some_and(|p| p.is_file()) {
        return None;
    }
    Some(sound.bytes.get_or_init(|| Arc::new(sound.file.to_vec())).clone())
}
