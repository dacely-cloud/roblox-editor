//! The pictures of GUIs and effects, decoded beside the thread that draws.
//!
//! The browser player draws on one thread, and a game may ask for up to 16 pictures
//! of each sort in one frame. Its decode workers take them, as they take the
//! textures of parts.

use super::{decode_fx_image, decode_gui_image, DecodedImage};
use roblox_editor_core::offload::{kind, Reader, Writer};
use std::sync::{mpsc::Sender, Arc};

/// A picture as an effect draws it, by its id.
pub(super) type DecodedFx = (String, Option<egui::ColorImage>);

/// Decode limits and UI mode. Mipmaps are made after upload.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wanted {
    max_dim: u32,
    mobile: bool,
}

impl Wanted {
    fn here(max_dim: u32) -> Self {
        Wanted { max_dim, mobile: roblox_editor_core::roblox_editor_settings::mobile_ui() }
    }

    /// (no picture has a side of 65,535 px: that is no limit)
    fn args(self) -> u32 {
        self.max_dim.min(0xffff) << 16 | u32::from(self.mobile)
    }

    fn of(args: u32) -> Self {
        Wanted { max_dim: args >> 16, mobile: args & 1 != 0 }
    }
}

/// Decodes a picture on a decode worker, for [`picture`] and [`picture`].
pub fn work(sort: u32, bytes: &[u8], args: u32) -> Result<Vec<u8>, String> {
    let wanted = Wanted::of(args);
    let _mode = roblox_editor_core::roblox_editor_settings::override_ui_mode_for_thread(Some(wanted.mobile), None);
    let image = match sort {
        kind::FX_IMAGE => decode_fx_image(bytes, wanted.max_dim),
        kind::GUI_IMAGE => decode_gui_image(bytes, wanted.max_dim),
        _ => return Err("picture: unknown image type".into()),
    }.ok_or("picture: not decoded")?;
    let mut out = Writer::default();
    out.u32(image.size[0] as u32);
    out.u32(image.size[1] as u32);
    out.f32s(&[image.source_size.x, image.source_size.y]);
    out.list(&image.pixels);
    Ok(out.0)
}

/// Exactly one complete base image from the worker.
fn picture(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut from = Reader::new(bytes);
    let size = [from.u32().ok()? as usize, from.u32().ok()? as usize];
    let [x, y] = from.f32s().ok()?;
    let pixels: Vec<egui::Color32> = from.list().ok()?;
    if !from.done() || pixels.is_empty() || size[0].checked_mul(size[1])? != pixels.len()
        || !(x.is_finite() && y.is_finite() && x > 0.0 && y > 0.0)
    {
        return None;
    }
    Some(egui::ColorImage { size, source_size: egui::vec2(x, y), pixels })
}

/// Decodes a GUI's picture and sends it.
pub(super) fn decode(id: String, bytes: Arc<Vec<u8>>, max_dim: u32, tx: Sender<DecodedImage>, repaint: egui::Context) {
    let wanted = Wanted::here(max_dim);
    start(kind::GUI_IMAGE, bytes, wanted, picture, move |bytes| decode_gui_image(bytes, max_dim), move |decoded| {
        let _ = tx.send((id, decoded));
        repaint.request_repaint();
    });
}

/// Decodes an effect's picture and sends it.
pub(super) fn decode_fx(id: String, bytes: Arc<Vec<u8>>, max_dim: u32, tx: Sender<DecodedFx>, repaint: egui::Context) {
    let wanted = Wanted::here(max_dim);
    start(kind::FX_IMAGE, bytes, wanted, picture, move |bytes| decode_fx_image(bytes, max_dim), move |decoded| {
        let _ = tx.send((id, decoded));
        repaint.request_repaint();
    });
}

/// Hands `done` what a decode worker made, `read` from its bytes, or what `local`
/// makes here when the page has no workers or they broke.
#[cfg(target_arch = "wasm32")]
fn start<T: 'static>(
    sort: u32,
    bytes: Arc<Vec<u8>>,
    wanted: Wanted,
    read: fn(&[u8]) -> Option<T>,
    local: impl FnOnce(&[u8]) -> Option<T> + 'static,
    done: impl FnOnce(Option<T>) + 'static,
) {
    use roblox_editor_core::offload::{available, run, Outcome, Slot};
    if !available() {
        return done(local(&bytes));
    }
    wasm_bindgen_futures::spawn_local(async move {
        let slot = Slot::acquire().await;
        let outcome = run(sort, &bytes, wanted.args()).await;
        drop(slot);
        done(match outcome {
            Outcome::Done(made) => read(&made),
            Outcome::Failed(_) => None,
            Outcome::Unavailable | Outcome::Died => local(&bytes),
        });
    });
}

/// Runs `local` on the picture threads (two, started on first use).
#[cfg(not(target_arch = "wasm32"))]
fn start<T: 'static>(
    _: u32,
    bytes: Arc<Vec<u8>>,
    _: Wanted,
    _: fn(&[u8]) -> Option<T>,
    local: impl FnOnce(&[u8]) -> Option<T> + Send + 'static,
    done: impl FnOnce(Option<T>) + Send + 'static,
) {
    use std::sync::{mpsc, Mutex, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    static POOL: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..2 {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("gui-decode-{i}")).spawn(move || loop {
                let job = rx.lock().ok().and_then(|r| r.recv().ok());
                let Some(job) = job else { return };
                let _p = roblox_editor_core::profiler::scope("gui_image_decode", roblox_editor_core::profiler::Cat::Assets);
                job();
            });
        }
        Mutex::new(tx)
    });
    if let Ok(tx) = pool.lock() {
        let _ = tx.send(Box::new(move || done(local(&bytes))));
    }
}

/// New texels of pictures that may still go to the GPU in this frame.
#[derive(Default)]
pub(super) struct Arrivals {
    frame: Option<u64>,
    bytes: usize,
}

impl Arrivals {
    /// For GUIs and for effects, however often a frame asks.
    const A_FRAME: usize = 8 << 20;

    /// Whether a picture of `bytes` goes now. The first of a frame always does.
    pub(super) fn take(&mut self, frame: u64, bytes: usize) -> bool {
        if self.frame != Some(frame) {
            *self = Arrivals { frame: Some(frame), bytes: 0 };
        } else if self.bytes + bytes > Self::A_FRAME {
            return false;
        }
        self.bytes += bytes;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(side: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(side, side, |x, y| image::Rgba([x as u8, y as u8, (x ^ y) as u8, (x * 3) as u8]));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_worker_sends_the_same_pictures() {
        let file = png(700);
        for (max_dim, mobile) in [(u32::MAX, false), (512, true), (64, false)] {
            let wanted = Wanted { max_dim, mobile };
            assert_eq!(Wanted::of(wanted.args()), Wanted { max_dim: max_dim.min(0xffff), ..wanted });
            let _mode = roblox_editor_core::roblox_editor_settings::override_ui_mode_for_thread(Some(mobile), None);
            let sent = work(kind::GUI_IMAGE, &file, wanted.args()).unwrap();
            assert_eq!(picture(&sent), decode_gui_image(&file, max_dim));
            let sent = work(kind::FX_IMAGE, &file, wanted.args()).unwrap();
            assert_eq!(picture(&sent), decode_fx_image(&file, max_dim));
        }
        assert!(work(kind::GUI_IMAGE, b"no picture", 0).is_err());
        assert!(picture(&[1, 0, 0, 0]).is_none());
        let mut extra = work(kind::GUI_IMAGE, &file, Wanted::here(32).args()).unwrap();
        extra.push(0);
        assert!(picture(&extra).is_none());
    }

    #[test]
    fn a_frame_has_one_share_however_often_it_asks() {
        let mut arrivals = Arrivals::default();
        assert!(arrivals.take(1, 16 << 20), "a large one goes alone");
        assert!(!arrivals.take(1, 4));
        assert!(arrivals.take(2, 5 << 20));
        assert!(!arrivals.take(2, 5 << 20));
        assert!(arrivals.take(2, 3 << 20));
        assert!(arrivals.take(3, 5 << 20));
    }
}
