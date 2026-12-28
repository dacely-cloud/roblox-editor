mod builder;
mod output;
mod state;
mod text_buffer;

/// Temporary widget ID whose insertion caret is drawn by a native text responder.
pub const ROBLOX_EDITOR_NATIVE_CARET_OWNER_KEY: &str = "roblox_editor_native_caret_owner";

pub use {
    crate::text_selection::TextCursorState,
    builder::{
        ROBLOX_EDITOR_FOCUSED_TEXT_SNAPSHOT_KEY, ROBLOX_EDITOR_NATIVE_TEXT_CMDS_KEY,
        RobloxEditorFocusedTextRow, RobloxEditorFocusedTextSnapshot, RobloxEditorNativeTextCommand, TextEdit,
        build_roblox_editor_text_snapshot_from_galley,
    },
    output::TextEditOutput,
    state::TextEditState,
    text_buffer::TextBuffer,
};
