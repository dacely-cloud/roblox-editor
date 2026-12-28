//! Offline harness models and explicitly packaged place previews use the same
//! staging as the desktop and browser players. Plain places still open normally.

use super::Editor;
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use roblox_editor_core::doc::{DocKind, Document};
#[cfg(not(target_arch = "wasm32"))]
use roblox_editor_player::preview::{self, PreviewDocument};

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
pub(super) enum ModelPreview {
    Interactive,
    ClipCapture,
}

impl Editor {
    pub(super) fn open_initial_path(&mut self, path: PathBuf) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.harness.run.no_ui && roblox_editor_core::offline::enabled() {
            // Never let a rejected input continue with the blank editor document.
            if self.open_preview(&path).unwrap_or_else(|error| {
                eprintln!("{error}");
                std::process::exit(2);
            }) {
                return;
            }
        }
        self.open_path(path);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_preview(&mut self, path: &std::path::Path) -> Result<bool, String> {
        let prepare = self.harness.prepare.take();
        let Some(mut preview) = read_preview(path)? else {
            let Some(prepare) = prepare else {
                return Ok(false);
            };
            let doc = crate::nexa_edit::prepare_play(Document::open(path)?, &prepare)?;
            self.open_file_document(path, doc);
            return Ok(true);
        };
        if let Some(prepare) = prepare {
            preview = preview.try_prepare_place(|doc| crate::nexa_edit::prepare_play(doc, &prepare))?;
        }
        let mode = if !self.harness.run.no_render && preview.is_standalone_clip() {
            ModelPreview::ClipCapture
        } else {
            ModelPreview::Interactive
        };
        self.model_preview = (preview.install(&mut self.game) == DocKind::Model).then_some(mode);
        Ok(true)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_harness_play(&mut self, ctx: &egui::Context) {
        let clients = if self.harness.run.playtest_only { 1 } else { roblox_editor_core::roblox_editor_settings::clients() };
        if let Some(mode) = self.model_preview {
            if self.harness.start_play_multi.is_some() || clients > 1 {
                eprintln!("Model previews use a single client. Import the model into a place to test multiple clients.");
                std::process::exit(2);
            }
            preview::start(&mut self.game, DocKind::Model);
            if matches!(mode, ModelPreview::ClipCapture) {
                self.prepare_clip_capture(ctx);
            }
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
            self.start_play(roblox_editor_engine::runtime::RunMode::Play);
        }
    }

    /// Start the recording clock only after PreviewMotion has started the
    /// track. Only a synthetic clip has this UI, never advance a user place.
    #[cfg(not(target_arch = "wasm32"))]
    fn prepare_clip_capture(&mut self, ctx: &egui::Context) {
        use rbx_dom_weak::{types::Variant, ustr};
        use roblox_editor_engine::runtime::Side;

        for _ in 0..60 {
            self.play_tick(ctx, 1.0 / 60.0);
            let Some(doc) = self.game.play_side_doc_mut(Side::Client) else {
                continue;
            };
            let panel = doc
                .find_child(doc.dom.root_ref(), "Players")
                .and_then(|players| doc.find_named(players, "MotionReview"))
                .and_then(|gui| doc.find_named(gui, "Timeline"));
            if let Some(panel) = panel {
                doc.set_prop_live(panel, ustr("Visible"), Variant::Bool(false));
                return;
            }
        }
        eprintln!("The animation preview did not start within 60 simulation ticks.");
        std::process::exit(2);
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
        return Err(format!(
            "Model and asset previews require a file up to {} MiB.",
            preview::MAX_BYTES >> 20
        ));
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
