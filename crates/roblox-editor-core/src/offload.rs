//! Asset decodes the browser player hands to its decode workers.
//!
//! On `wasm32` the whole engine shares the page's main thread: one 1024²
//! PNG and its mips, or one large mesh, held a frame (and every page sharing
//! the thread) for tens of ms. The page may offer
//! `window.__rswOffload(kind, bytes, args)`, a pool of Web Workers that each
//! run this same module and call [`work`]. It resolves with the bytes [`work`]
//! made, resolves with a string for a decode error and rejects when its worker
//! broke. Without a pool decodes run on the main thread.

/// What a worker decodes, and how it reads `args`.
pub mod kind {
    /// A texture and its mips. `args` bit 0: mobile, downsampled as on the main thread.
    pub const TEXTURE: u32 = 1;
    /// A mesh laid out for upload. `args`: smoothing angle in tenths of a degree, shifted
    /// left by one, with bit 0 set to keep the vertex colours.
    pub const MESH: u32 = 2;
    /// A garment fitted onto a body (render/src/wrap.rs). `args`: 0.
    pub const CLOTHING: u32 = 3;
    /// The mip chain of an RGBA8 image ([`super::chain_request`]). `args` bit 0: its
    /// texels are data, not sRGB colours.
    pub const CHAIN: u32 = 4;
    /// A SurfaceAppearance pack's loose maps, sized, packed and with their mips
    /// (render/src/matpack.rs). `args`: the longest side.
    pub const SURFACE: u32 = 5;
    /// An animation clip, decoded by the engine crate (anim_clip_work.rs).
    pub const CLIP: u32 = 6;
    /// A GUI's picture with its smaller copies, and an effect's picture. The engine
    /// crate decodes both (gui_image_work.rs).
    pub const GUI_IMAGE: u32 = 7;
    pub const FX_IMAGE: u32 = 8;
    /// One frame of our own water normals (render/src/water.rs), from nothing but
    /// `args`: the side in pixels, shifted left by 8, and the frame.
    pub const WATER: u32 = 9;
    /// A sky from its six files, and prepared faces turned (player/src/sky_work.rs).
    /// `args`: the longest side of a face; the side of the faces.
    pub const SKY: u32 = 10;
    pub const SKY_TURN: u32 = 11;
    /// The sky's blurred reflections in the light of an Atmosphere
    /// (render/src/sky_env_work.rs). `args`: 0.
    pub const SKY_REFLECTIONS: u32 = 12;
    /// A font file that a game names by asset ID, checked and with its ligatures,
    /// by the engine crate (font_check.rs). `args`: 0.
    pub const FONT: u32 = 13;
}

/// Decodes `bytes` into the layout [`texture_result`] or the mesh cache reads back.
/// Runs on a decode worker, and natively in tests.
pub fn work(kind: u32, bytes: &[u8], args: u32) -> Result<Vec<u8>, String> {
    match kind {
        kind::TEXTURE => {
            let _mode =
                crate::roblox_editor_settings::override_ui_mode_for_thread(Some(args & 1 != 0), None);
            crate::texture::decode(bytes).map(|img| {
                let mips = crate::texture::mip_chain_for(&img);
                encode_texture(img, mips)
            })
        }
        kind::MESH => crate::assets::offloaded_mesh(bytes, args),
        kind::CHAIN => {
            let mut from = Reader::new(bytes);
            let (w, h, rgba) = (from.u32()?, from.u32()?, from.bytes()?);
            if rgba.len() as u64 != u64::from(w) * u64::from(h) * 4 {
                return Err("mips: the image isn't its size".into());
            }
            Ok(if args & 1 != 0 { crate::texture::data_mip_chain(w, h, rgba) } else { crate::texture::mip_chain(w, h, rgba) })
        }
        // (the renderer's kinds: `roblox_editor_render::offloaded`)
        _ => Err(format!("decode worker: unknown kind {kind}")),
    }
}

/// What [`kind::CHAIN`] takes.
pub fn chain_request(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Writer(Vec::with_capacity(rgba.len() + 12));
    out.u32(w);
    out.u32(h);
    out.bytes(rgba);
    out.0
}

/// Marks the end of a texture result.
const TEXTURE_TAG: u32 = 0x3158_5452;

/// Pixels, then mips, then width, height, pixel bytes, mip bytes (`u32::MAX`: none)
/// and the tag: the pixel buffer is reused and read back without moving it.
fn encode_texture(img: crate::texture::Rgba, mips: Option<Vec<u8>>) -> Vec<u8> {
    let pixels = img.pixels.len() as u32;
    let mip_bytes = mips.as_ref().map_or(u32::MAX, |m| m.len() as u32);
    let mut out = img.pixels;
    out.reserve(mips.as_ref().map_or(0, Vec::len) + 20);
    if let Some(mips) = mips {
        out.extend_from_slice(&mips);
    }
    for word in [img.width, img.height, pixels, mip_bytes, TEXTURE_TAG] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out
}

/// A texture result from [`work`]: the image and its mip chain.
pub fn texture_result(
    mut bytes: Vec<u8>,
) -> Result<(crate::texture::Rgba, Option<Vec<u8>>), String> {
    let invalid = || "texture: invalid decode worker result".to_string();
    let trailer = bytes.len().checked_sub(20).ok_or_else(invalid)?;
    let word = |i: usize| {
        let at = trailer + i * 4;
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    };
    let (width, height, pixels, mips) = (word(0), word(1), word(2) as usize, word(3));
    let mip_bytes = if mips == u32::MAX { 0 } else { mips as usize };
    if word(4) != TEXTURE_TAG || pixels.checked_add(mip_bytes) != Some(trailer) {
        return Err(invalid());
    }
    bytes.truncate(trailer);
    let mips = (mips != u32::MAX).then(|| bytes.split_off(pixels));
    Ok((
        crate::texture::Rgba {
            width,
            height,
            pixels: bytes,
        },
        mips,
    ))
}

/// Little-endian fields of a worker result.
#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub fn f32s(&mut self, v: &[f32]) {
        for f in v {
            self.0.extend_from_slice(&f.to_le_bytes());
        }
    }

    /// A list of plain values: its length in bytes, then the values.
    pub fn list<T: bytemuck::Pod>(&mut self, v: &[T]) {
        self.bytes(bytemuck::cast_slice(v));
    }

    /// A length, then the bytes.
    pub fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
}

/// Reads what a [`Writer`] wrote; every read is bounds-checked.
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, at: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len());
        let end = end.ok_or_else(|| "decode worker: truncated result".to_string())?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }

    pub fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn f32(&mut self) -> Result<f32, String> {
        self.u32().map(f32::from_bits)
    }

    pub fn f32s<const N: usize>(&mut self) -> Result<[f32; N], String> {
        let mut out = [0.0; N];
        for (v, b) in out.iter_mut().zip(self.take(N * 4)?.chunks_exact(4)) {
            *v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        Ok(out)
    }

    pub fn f64(&mut self) -> Result<f64, String> {
        let mut b = [0; 8];
        b.copy_from_slice(self.take(8)?);
        Ok(f64::from_le_bytes(b))
    }

    pub fn bytes(&mut self) -> Result<&'a [u8], String> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// What [`Writer::list`] wrote.
    pub fn list<T: bytemuck::Pod>(&mut self) -> Result<Vec<T>, String> {
        let bytes = self.bytes()?;
        if bytes.len() % std::mem::size_of::<T>() != 0 {
            return Err("decode worker: damaged list".into());
        }
        Ok(bytemuck::pod_collect_to_vec(bytes))
    }

    /// The bytes not read yet.
    pub fn left(&self) -> usize {
        self.bytes.len() - self.at
    }

    /// True once every byte was read.
    pub fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::{available, chain, run, Outcome, Slot};

#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::Cell;
    use wasm_bindgen::{JsCast as _, JsValue};

    /// Jobs on the workers at once: enough to keep a small pool busy while the
    /// main thread uploads, few enough that decoded images do not pile up.
    const IN_FLIGHT: usize = 4;

    thread_local! {
        static BROKEN: Cell<bool> = const { Cell::new(false) };
        static RUNNING: Cell<usize> = const { Cell::new(0) };
    }

    fn pool() -> Option<js_sys::Function> {
        if BROKEN.with(Cell::get) {
            return None;
        }
        let win = web_sys::window()?;
        js_sys::Reflect::get(&win, &JsValue::from_str("__rswOffload"))
            .ok()?
            .dyn_into()
            .ok()
    }

    /// The page offers decode workers and none of them broke.
    pub fn available() -> bool {
        pool().is_some()
    }

    /// One of [`IN_FLIGHT`] places on the workers, given back on drop.
    pub struct Slot(());

    impl Slot {
        /// Waits for a free place.
        pub async fn acquire() -> Slot {
            while RUNNING.with(Cell::get) >= IN_FLIGHT {
                roblox_editor_account::web::web_http::sleep_ms(4).await;
            }
            RUNNING.with(|r| r.set(r.get() + 1));
            Slot(())
        }
    }

    impl Drop for Slot {
        fn drop(&mut self) {
            RUNNING.with(|r| r.set(r.get().saturating_sub(1)));
        }
    }

    /// A mip chain made on a worker; here, in slices, without one.
    pub async fn chain(w: u32, h: u32, rgba: &[u8], data: bool) -> Vec<u8> {
        if available() {
            let _slot = Slot::acquire().await;
            let request = super::chain_request(w, h, rgba);
            if let Outcome::Done(chain) = run(super::kind::CHAIN, &request, data as u32).await {
                return chain;
            }
        }
        let pace = crate::asset_work::Pace::in_slices(crate::asset_work::SLICE);
        match data {
            true => crate::texture::data_mip_chain_paced(w, h, rgba, &pace).await,
            false => crate::texture::mip_chain_paced(w, h, rgba, &pace).await,
        }
    }

    /// How a job on the workers ended.
    pub enum Outcome {
        /// The bytes [`super::work`] made.
        Done(Vec<u8>),
        /// The asset failed to decode; decoding it here would fail the same way.
        Failed(String),
        /// No pool, or it broke: decode on the main thread.
        Unavailable,
        /// The worker broke at this very job; here it may well do the same.
        Died,
    }

    /// Decodes `bytes` on a worker. Callers hold a [`Slot`] while it runs.
    pub async fn run(kind: u32, bytes: &[u8], args: u32) -> Outcome {
        let Some(pool) = pool() else {
            return Outcome::Unavailable;
        };
        let request = js_sys::Uint8Array::from(bytes);
        let promise = pool
            .call3(
                &JsValue::NULL,
                &JsValue::from(kind),
                &request,
                &JsValue::from(args),
            )
            .ok()
            .and_then(|p| p.dyn_into::<js_sys::Promise>().ok());
        let Some(promise) = promise else {
            BROKEN.with(|b| b.set(true));
            return Outcome::Unavailable;
        };
        match wasm_bindgen_futures::JsFuture::from(promise).await {
            Ok(value) => match value.as_string() {
                Some(message) => Outcome::Failed(message),
                None => match value.dyn_into::<js_sys::Uint8Array>() {
                    Ok(array) => Outcome::Done(array.to_vec()),
                    Err(_) => Outcome::Failed("decode worker: unexpected result".into()),
                },
            },
            // (what preview.js rejects a worker's own failure with; it starts
            // another worker then, and takes the pool away when none works)
            Err(error) if error.dyn_ref::<js_sys::Error>().is_some_and(|error| error.message() == "Decode worker failed") => Outcome::Died,
            Err(_) => Outcome::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                (x * 7) as u8,
                (y * 13) as u8,
                ((x + y) * 3) as u8,
                if (x + y) % 5 == 0 { 40 } else { 255 },
            ])
        });
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn a_worker_makes_the_same_mips() {
        use crate::asset_work::{finish, Pace};
        let img = crate::texture::decode(&png(97, 40)).unwrap();
        let request = chain_request(97, 40, &img.pixels);
        let slices = Pace::in_slices(std::time::Duration::ZERO);
        let colours = work(kind::CHAIN, &request, 0).unwrap();
        assert_eq!(Some(&colours), crate::texture::mip_chain_for(&img).as_ref());
        assert_eq!(colours, finish(crate::texture::mip_chain_paced(97, 40, &img.pixels, &slices)));
        let data = work(kind::CHAIN, &request, 1).unwrap();
        assert_eq!(data, crate::texture::data_mip_chain(97, 40, &img.pixels));
        assert_eq!(data, finish(crate::texture::data_mip_chain_paced(97, 40, &img.pixels, &slices)));
        assert_ne!(data, colours);
        assert!(work(kind::CHAIN, &chain_request(97, 41, &img.pixels), 0).is_err());
    }

    #[test]
    fn a_worker_texture_matches_the_main_thread_decode() {
        let bytes = png(96, 40);
        let local = crate::texture::decode(&bytes).unwrap();
        let local_mips = crate::texture::mip_chain_for(&local);
        let (img, mips) = texture_result(work(kind::TEXTURE, &bytes, 0).unwrap()).unwrap();
        assert_eq!(img, local);
        assert_eq!(mips, local_mips);
    }

    #[test]
    fn a_damaged_texture_result_is_rejected() {
        let mut result = work(kind::TEXTURE, &png(8, 8), 0).unwrap();
        let last = result.len() - 1;
        result[last] ^= 1;
        assert!(texture_result(result).is_err());
        assert!(texture_result(vec![0; 12]).is_err());
    }

    #[test]
    fn a_decode_error_comes_back_as_its_message() {
        assert!(work(kind::TEXTURE, b"not an image", 0)
            .unwrap_err()
            .contains("unrecognised"));
        assert!(work(99, &[], 0).is_err());
    }
}
