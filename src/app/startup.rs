//! Offline harness models and explicitly packaged place previews use the same
//! staging as the desktop and browser players. Plain places still open normally.

use super::Editor;
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use rustudio_core::doc::{DocKind, Document};
#[cfg(not(target_arch = "wasm32"))]
use rustudio_player::preview::{self, PreviewDocument};

impl Editor {
    pub(super) fn open_initial_path(&mut self, path: PathBuf) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.harness.run.no_ui && rustudio_core::offline::enabled() {
            // Never let a rejected input continue with the blank editor document.
            let document = read_preview(&path).unwrap_or_else(|error| {
                eprintln!("{error}");
                std::process::exit(2);
            });
            if let Some(preview) = document {
                self.model_preview = preview.install(&mut self.game) == DocKind::Model;
                return;
            }
        }
        self.open_path(path);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_harness_play(&mut self) {
        let clients = rustudio_core::rustudio_settings::clients();
        if self.model_preview {
            if self.harness.start_play_multi.is_some() || clients > 1 {
                eprintln!("Model previews use a single client. Import the model into a place to test multiple clients.");
                std::process::exit(2);
            }
            preview::start(&mut self.game, DocKind::Model);
        } else if let Some(n) = self
            .harness
            .start_play_multi
            .take()
            .or_else(|| (clients > 1).then_some(clients))
        {
            self.ui.run_type = crate::studio_ui::RunType::ServerClients;
            self.ui.server_client_count = n.min(8) as u8;
            self.start_play_multi(n);
        } else {
            self.start_play(rustudio_engine::runtime::RunMode::Play);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_preview(path: &std::path::Path) -> Result<Option<PreviewDocument>, String> {
    use std::io::Read;

    let Some((kind, _)) = Document::kind_for(path) else {
        return Ok(None);
    };
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Preview requires a regular file.".into());
    }
    // Inspect only the header for ordinary places. Never unpack asset data
    // onto the project filesystem or let it leak into the saved place.
    let mut prefix = [0; preview::PACKAGE_MAGIC.len()];
    file.read_exact(&mut prefix).map_err(|e| e.to_string())?;
    if kind == DocKind::Place && &prefix != preview::PACKAGE_MAGIC {
        return Ok(None);
    }
    if metadata.len() > preview::MAX_BYTES as u64 {
        return Err("Model and asset previews require a file up to 32 MiB.".into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    bytes.extend_from_slice(&prefix);
    file.take((preview::MAX_BYTES + 1 - prefix.len()) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let title = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    PreviewDocument::decode(kind, title, bytes)
        .map(Some)
        .map_err(|e| e.message().to_owned())
}
