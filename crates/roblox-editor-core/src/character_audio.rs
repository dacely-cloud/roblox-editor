//! The character's movement sounds where Studio's own audio is not at hand: always
//! in an isolated player (website, Nexa's VM), elsewhere when Studio's content is
//! missing. RbxCharacterSounds owns playback, including pitch, volume, loops and
//! transitions. Every file is a real recording under CC0, cut by
//! scripts/character-sounds.py; `assets/sounds/files.tsv` names its sources. No
//! Roblox recording is embedded, and nothing here is synthesized.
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
static SOUNDS: [Sound; 11] = [
    sound!("action_footsteps_plastic.mp3", "footsteps.flac"),
    sound!("action_jump.mp3", "jump.flac"),
    sound!("action_jump_land.mp3", "land.flac"),
    sound!("action_get_up.mp3", "get_up.flac"),
    sound!("action_falling.ogg", "falling.flac"),
    sound!("action_swim.mp3", "swim.flac"),
    sound!("impact_water.mp3", "splash.flac"),
    sound!("uuhhh.mp3", "death.flac"),
    // The death sound's other names in Studio's content, and the one in old places.
    sound!("uuhhh.wav", "death.flac"),
    sound!("oof.ogg", "death.flac"),
    sound!("ouch.ogg", "death.flac"),
];

fn find(uri: &str) -> Option<&'static Sound> {
    SOUNDS.iter().find(|s| uri.trim().eq_ignore_ascii_case(s.uri))
}

/// The recording for a built-in movement sound, whatever Studio has on disk.
pub fn recorded_sound(uri: &str) -> Option<Arc<Vec<u8>>> {
    let sound = find(uri)?;
    Some(sound.bytes.get_or_init(|| Arc::new(sound.file.to_vec())).clone())
}

pub(super) fn offline_sound(uri: &str) -> Option<Arc<Vec<u8>>> {
    // Let native Studio content and its legacy aliases resolve as usual.
    #[cfg(not(target_arch = "wasm32"))]
    if crate::assets::resolve(find(uri)?.uri, None).is_some_and(|p| p.is_file()) {
        return None;
    }
    recorded_sound(uri)
}
