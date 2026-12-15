//! Only offline harness model inputs use the same staging as the desktop
//! and browser players. Normal Studio opens and place playtests are unchanged.

use super::Editor;
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use rustudio_core::doc::{DocKind, Document};
#[cfg(not(target_arch = "wasm32"))]
use rustudio_player::preview::{self, PreviewDocument};

impl Editor {
    pub(super) fn open_initial_path(&mut self, path: PathBuf) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.harness.run.no_ui
            && rustudio_core::offline::enabled()
            && matches!(Document::kind_for(&path), Some((DocKind::Model, _)))
        {
            // Never let a rejected input continue with the blank editor document.
            let model = read_model(&path).unwrap_or_else(|error| {
                eprintln!("{error}");
                std::process::exit(2);
            });
            model.install(&mut self.game);
            self.model_preview = true;
            return;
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
fn read_model(path: &std::path::Path) -> Result<PreviewDocument, String> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > preview::MAX_BYTES as u64 {
        return Err("Model previews require a regular file up to 32 MiB.".into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(preview::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let title = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    PreviewDocument::decode(DocKind::Model, title, bytes).map_err(|e| e.message().to_owned())
}
