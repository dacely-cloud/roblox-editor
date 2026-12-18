//! The graphics quality a run or a preview host chose: one of the
//! renderer's levels 1..=21 (roblox-editor-render quality.rs), set by
//! `--quality N`, the web preview's `quality` message or `?quality=N`, and
//! the desktop preview's `NEXA_PLAYER_QUALITY`. The renderer draws at it and
//! scripts read it as UserGameSettings.SavedQualityLevel. None: the
//! player's own setting (Automatic unless they picked one).

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// The renderer's lowest and highest levels.
pub const LEVELS: std::ops::RangeInclusive<u8> = 1..=21;

/// The chosen level; 0 = none.
static CHOSEN: AtomicU8 = AtomicU8::new(0);

/// Chooses a level (clamped to `LEVELS`), or none.
pub fn set(level: Option<u8>) {
    CHOSEN.store(level.map_or(0, |l| l.clamp(*LEVELS.start(), *LEVELS.end())), Relaxed);
}

/// The chosen level, if any.
pub fn get() -> Option<u8> {
    Some(CHOSEN.load(Relaxed)).filter(|l| *l != 0)
}

/// A level from text ("1".."21"), as `--quality` and `?quality=` give it.
pub fn parse(text: &str) -> Option<u8> {
    text.trim().parse::<u8>().ok().filter(|l| LEVELS.contains(l))
}

/// Roblox's Enum.SavedQualitySetting (QualityLevel1..10) for a level:
/// the player draws Roblox's level n at ours 2n and 10 at 21, so ours
/// 1-2 read as 1, 19-21 as 10.
pub fn saved_quality_setting(level: u8) -> u8 {
    level.div_ceil(2).clamp(1, 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_map_onto_roblox_settings_and_back() {
        assert_eq!(saved_quality_setting(1), 1);
        assert_eq!(saved_quality_setting(2), 1);
        assert_eq!(saved_quality_setting(10), 5);
        assert_eq!(saved_quality_setting(20), 10);
        assert_eq!(saved_quality_setting(21), 10);
        // The player draws Roblox's QualityLevel n at 2n (game_view quality_profile).
        for n in 1..=9u8 {
            assert_eq!(saved_quality_setting(n * 2), n);
        }
        assert_eq!(parse(" 21 "), Some(21));
        assert_eq!(parse("0"), None);
        assert_eq!(parse("22"), None);
        assert_eq!(parse("high"), None);
    }
}
