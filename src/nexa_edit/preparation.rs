//! Prepare an admitted Play input without a second place on disk. The launch
//! packet supplies the command separately from any assets or code in the place.
use std::fs::File;
use std::path::Path;

use roblox_editor_core::doc::Document;
use sha2::{Digest, Sha256};

/// Verify the private launch file on the same descriptor used to read it.
/// The controller chooses its digest. Never look up a script inside the place.
pub(crate) fn prepare_play(mut doc: Document, path: &Path) -> Result<Document, String> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|e| format!("Open Play preparation: {e}"))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("The Play preparation must be a regular file".into());
    }
    let mut remaining = usize::try_from(metadata.len()).map_err(|e| e.to_string())?;
    let bytes = super::bounded_read(file, remaining, &mut remaining)?;
    let name = format!("prepare-{}.luau", roblox_editor_core::lower_hex(Sha256::digest(&bytes)));
    if remaining != 0 || path.file_name() != Some(name.as_ref()) {
        return Err("The Play preparation differs from the launch request".into());
    }
    let script = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    doc.ensure_current_camera();
    let mut doc = super::finish(doc, Some(script), None, true)?.doc;
    roblox_editor_player::preview::frame_unposed_place(&mut doc);
    Ok(doc)
}
