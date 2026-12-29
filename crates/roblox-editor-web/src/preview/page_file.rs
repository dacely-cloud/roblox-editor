//! Read places from the browser in both preview and parallel Actor builds.
use roblox_editor_core::doc::DocKind;
use roblox_editor_player::preview::{self, PreviewDocument};

/// The opened file where the page has it. This memory never shrinks again, so only
/// what the player makes of the file comes into it.
struct PageFile(js_sys::Uint8Array);

impl preview::PlaceFile for PageFile {
    fn size(&self) -> usize {
        self.0.length() as usize
    }

    fn copy(&self, at: usize, to: &mut [u8]) {
        self.0
            .subarray(at as u32, (at + to.len()) as u32)
            .copy_to(to);
    }

    fn split_off(&mut self, at: usize) -> Vec<u8> {
        let end = self.0.subarray(at as u32, self.0.length()).to_vec();
        self.0 = self.0.subarray(0, at as u32);
        end
    }

    fn skip(&mut self, count: usize) {
        self.0 = self.0.subarray(count as u32, self.0.length());
    }
}

/// Reads the opened file.
pub(super) fn open(
    kind: DocKind,
    name: String,
    file: js_sys::Uint8Array,
) -> Result<PreviewDocument, preview::Error> {
    // A buffer of the browser's belongs to the worker that made it. The
    // parallel Actor runtime can read stored pictures from multiple workers.
    #[cfg(not(target_feature = "atomics"))]
    roblox_editor_core::studio_vfs::keep_packed_on(super::shelve);
    PreviewDocument::decode(kind, name, PageFile(file))
}
