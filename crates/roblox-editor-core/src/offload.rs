//! Asset decodes the browser player hands to its decode workers.
//!
//! On `wasm32` the whole engine shares the page's main thread: one 1024²
//! PNG and its mips, or one large mesh, held a frame (and every page sharing
//! the thread) for tens of ms. The page may offer
//! `window.__rswOffload(kind, bytes, args, files)`, a pool of Web Workers that each
//! run this same module and call [`work`]. It resolves with the bytes [`work`]
//! made, resolves with a string for a decode error and rejects when its worker
//! broke. Only surface and colour jobs use the optional file buffers.
//! Without a pool decodes run on the main thread.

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
    /// A part's surface from its images' files, all its maps with their smaller
    /// copies (player/src/surface_work.rs). `args`: the longest side.
    pub const PART_SURFACE: u32 = 14;
    /// The light grid from nothing, and its lamps' channel alone
    /// (render/src/lightgrid/apart.rs). `args`: 0.
    pub const LIGHT_GRID: u32 = 15;
    pub const GRID_LAMPS: u32 = 16;
    /// A material's layers (render/src/matpack/offload.rs). `args`: their side.
    pub const MATERIAL: u32 = 17;
    /// One representative texel of an embedded colour map, while its surface waits.
    pub const PREVIEW_COLOUR: u32 = 18;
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

/// A file ready for a surface worker. Packed sources are immutable and stay
/// available for other sizes, other uses of the map and local fallback.
#[derive(Clone)]
pub enum SurfaceFile {
    Whole(std::sync::Arc<Vec<u8>>),
    Packed(std::sync::Arc<crate::embedded_assets::picture::Picture>),
}

/// Only the order and descriptions of the inputs go in the command.
/// The file bytes cross separately, even for ordinary PNG and JPEG files.
#[derive(Default)]
pub struct SurfaceRequest {
    pub command: Writer,
    pub files: Vec<SurfaceFile>,
}

impl SurfaceRequest {
    pub fn file(&mut self, file: Option<&SurfaceFile>) {
        let Some(file) = file else {
            self.command.u32(0);
            return;
        };
        match file {
            SurfaceFile::Whole(bytes) => {
                self.command.u32(1);
                self.command.u32(bytes.len() as u32);
            }
            SurfaceFile::Packed(picture) => {
                self.command.u32(2);
                picture.describe(&mut self.command);
            }
        }
        self.files.push(file.clone());
    }
}

/// Jobs that wait for room on the workers and in the page, the most visible first.
pub struct Line<T>(Vec<InLine<T>>);

struct InLine<T> {
    key: String,
    /// The frame it was last asked for and how large it looked then.
    seen: (u64, f32),
    job: T,
}

impl<T> Default for Line<T> {
    fn default() -> Self {
        Line(Vec::new())
    }
}

impl<T> Line<T> {
    pub fn put(&mut self, key: String, seen: (u64, f32), job: T) {
        self.0.push(InLine { key, seen, job });
    }

    /// `key` is asked for again. Of several parts that show it in one frame the
    /// most visible counts; in a later frame the camera may have moved.
    pub fn show(&mut self, key: &str, (frame, size): (u64, f32)) {
        for waits in self.0.iter_mut().filter(|waits| waits.key == key) {
            waits.seen = if waits.seen.0 == frame { (frame, waits.seen.1.max(size)) } else { (frame, size) };
        }
    }

    /// The most visible job, the longest waiting among equals.
    pub fn next(&self) -> Option<&T> {
        self.best().map(|at| &self.0[at].job)
    }

    pub fn take(&mut self) -> Option<T> {
        self.best().map(|at| self.0.remove(at).job)
    }

    fn best(&self) -> Option<usize> {
        (0..self.0.len()).reduce(|best, at| if self.0[at].seen.1 > self.0[best].seen.1 { at } else { best })
    }
}

#[cfg(test)]
#[test]
fn the_most_visible_job_goes_first() {
    let mut line = Line::default();
    for (key, size) in [("far", 0.1), ("near", 2.0), ("also near", 2.0), ("own", f32::INFINITY)] {
        line.put(key.to_string(), (1, size), key);
    }
    assert_eq!(line.take(), Some("own"));
    // Two parts of one frame: the larger counts. A frame later the camera turned.
    line.show("far", (2, 3.0));
    line.show("far", (2, 0.2));
    assert_eq!(line.next(), Some(&"far"));
    line.show("far", (3, 0.2));
    assert_eq!([line.take(), line.take(), line.take(), line.take()], [Some("near"), Some("also near"), Some("far"), None]);
}

/// Bytes of finished pictures that may wait in the page for their upload.
#[cfg(not(target_arch = "wasm32"))]
pub fn room() -> usize {
    if cfg!(any(target_os = "ios", target_os = "android")) { 16 << 20 } else { ROOM }
}

/// (an estimate: twelve frames' uploads)
const ROOM: usize = 192 << 20;

#[cfg(target_arch = "wasm32")]
pub use web::{available, chain, in_line, preview_colour, room, run, show_in_line, Outcome, Slot};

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

    /// A page with one decode worker (a touch screen or a small processor,
    /// preview.js) has a third of the room of others.
    pub fn room() -> usize {
        let one = pool().is_some_and(|pool| {
            js_sys::Reflect::get(&pool, &JsValue::from_str("workers")).ok().and_then(|count| count.as_f64()) == Some(1.0)
        });
        if one { super::ROOM / 3 } else { super::ROOM }
    }

    /// A job for [`in_line`].
    struct Job {
        /// What its answer will take in the page (an estimate).
        bytes: usize,
        kind: u32,
        args: u32,
        request: Box<dyn FnOnce() -> super::SurfaceRequest>,
        done: Box<dyn FnOnce(Result<js_sys::Uint8Array, String>, crate::texture::Waiting)>,
    }

    thread_local! {
        static LINE: std::cell::RefCell<super::Line<Job>> = std::cell::RefCell::default();
        static PUMP: Cell<bool> = const { Cell::new(false) };
    }

    /// Runs a job on a worker once `bytes` have room beside the other finished ones
    /// that wait for their upload, in half of [`room`]. It starts as soon as they went, between two
    /// frames too, and holds nothing but its files until then.
    pub fn in_line(
        key: &str,
        seen: (u64, f32),
        bytes: usize,
        (kind, args): (u32, u32),
        request: impl FnOnce() -> super::SurfaceRequest + 'static,
        done: impl FnOnce(Result<js_sys::Uint8Array, String>, crate::texture::Waiting) + 'static,
    ) {
        let job = Job { bytes, kind, args, request: Box::new(request), done: Box::new(done) };
        LINE.with(|line| line.borrow_mut().put(key.to_string(), seen, job));
        if PUMP.with(|on| on.replace(true)) {
            return;
        }
        wasm_bindgen_futures::spawn_local(async {
            // All queued pictures share the same slice. Giving every job a
            // full slice here would block several frames when four start together.
            let pace = crate::asset_work::Pace::in_slices(crate::asset_work::SLICE);
            while LINE.with(|line| line.borrow().next().is_some()) {
                let slot = Slot::acquire().await;
                // Waiting for a slot can change the front of the queue. Check
                // the actual winner immediately before reserving its memory.
                let Some(bytes) = LINE.with(|line| line.borrow().next().map(|job| job.bytes)) else { break };
                let held = crate::texture::Waiting::surfaces();
                if held > 0 && held.saturating_add(bytes) > room() / 2 {
                    drop(slot);
                    roblox_editor_account::web::web_http::sleep_ms(4).await;
                    continue;
                }
                let Some(job) = LINE.with(|line| line.borrow_mut().take()) else { break };
                let waiting = crate::texture::Waiting::surface(job.bytes);
                let promise = {
                    let request = (job.request)();
                    let frames = transfer(&request.files, &pace).await;
                    let _span = crate::profiler::scope("Send surface request", crate::profiler::Cat::Assets);
                    submit(job.kind, &request.command.0, job.args, &frames)
                };
                wasm_bindgen_futures::spawn_local(async move {
                    let answer = match receive(promise, std::convert::identity).await {
                        Outcome::Done(answer) => Ok(answer),
                        Outcome::Failed(error) => Err(error),
                        Outcome::Unavailable | Outcome::Died => Err("decode worker: gone".into()),
                    };
                    drop(slot);
                    (job.done)(answer, waiting);
                });
            }
            PUMP.with(|on| on.set(false));
        });
    }

    /// The job `key` is asked for again ([`super::Line::show`]).
    pub fn show_in_line(key: &str, seen: (u64, f32)) {
        LINE.with(|line| line.borrow_mut().show(key, seen));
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
    pub enum Outcome<T = Vec<u8>> {
        /// The bytes [`super::work`] made.
        Done(T),
        /// The asset failed to decode; decoding it here would fail the same way.
        Failed(String),
        /// No pool, or it broke: decode on the main thread.
        Unavailable,
        /// The worker broke at this very job; here it may well do the same.
        Died,
    }

    /// Decodes `bytes` on a worker. Callers hold a [`Slot`] while it runs.
    pub async fn run(kind: u32, bytes: &[u8], args: u32) -> Outcome {
        receive(submit(kind, bytes, args, &JsValue::UNDEFINED), |array| array.to_vec()).await
    }

    /// Prepare the same single-texel stand-in as a local read, during loading.
    pub async fn preview_colour(picture: &std::sync::Arc<crate::embedded_assets::picture::Picture>) -> Option<[u8; 4]> {
        let _slot = Slot::acquire().await;
        let mut command = super::Writer::default();
        picture.describe(&mut command);
        let pace = crate::asset_work::Pace::in_slices(crate::asset_work::SLICE);
        let frames = transfer(&[super::SurfaceFile::Packed(picture.clone())], &pace).await;
        let promise = submit(super::kind::PREVIEW_COLOUR, &command.0, 0, &frames);
        match receive(promise, std::convert::identity).await {
            Outcome::Done(bytes) if bytes.length() == 4 => bytes.to_vec().try_into().ok(),
            _ => None,
        }
    }

    /// Lend shared bytes or make single-use copies in the common time slice.
    /// Structured cloning a whole set in postMessage took up to 11 ms.
    async fn transfer(files: &[super::SurfaceFile], pace: &crate::asset_work::Pace) -> JsValue {
        use super::SurfaceFile;
        use crate::assets::surface::Bytes;
        if files.is_empty() {
            return JsValue::UNDEFINED;
        }
        let frames = js_sys::Array::new();
        for file in files {
            let data = match file {
                SurfaceFile::Whole(bytes) => Bytes::Local(bytes),
                SurfaceFile::Packed(picture) => picture.frame(),
            };
            #[cfg(not(target_feature = "atomics"))]
            if let Bytes::Page(frame) = data {
                if !frame.buffer().is_instance_of::<js_sys::ArrayBuffer>() {
                    frames.push(frame);
                    continue;
                }
            }
            let len = data.byte_len() as u32;
            let copy = js_sys::Uint8Array::new_with_length(len);
            let mut at = 0;
            while at < len {
                pace.breathe().await;
                let _span = crate::profiler::scope("Copy surface file", crate::profiler::Cat::Assets);
                let end = at.saturating_add(crate::mech::SURFACE_TRANSFER_BYTES).min(len);
                match data {
                    Bytes::Local(bytes) => copy.subarray(at, end).copy_from(&bytes[at as usize..end as usize]),
                    #[cfg(not(target_feature = "atomics"))]
                    Bytes::Page(frame) => copy.set(&frame.subarray(at, end), at),
                }
                at = end;
            }
            frames.push(&copy);
        }
        frames.into()
    }

    fn submit(kind: u32, bytes: &[u8], args: u32, files: &JsValue) -> Option<js_sys::Promise> {
        let pool = pool()?;
        let request = js_sys::Uint8Array::from(bytes);
        let promise = pool
            .call4(
                &JsValue::NULL,
                &JsValue::from(kind),
                &request,
                &JsValue::from(args),
                files,
            )
            .ok()
            .and_then(|p| p.dyn_into::<js_sys::Promise>().ok());
        if promise.is_none() {
            BROKEN.with(|b| b.set(true));
        }
        promise
    }

    async fn receive<T>(promise: Option<js_sys::Promise>, read: impl FnOnce(js_sys::Uint8Array) -> T) -> Outcome<T> {
        let Some(promise) = promise else { return Outcome::Unavailable };
        match wasm_bindgen_futures::JsFuture::from(promise).await {
            Ok(value) => match value.as_string() {
                Some(message) => Outcome::Failed(message),
                None => match value.dyn_into::<js_sys::Uint8Array>() {
                    Ok(array) => Outcome::Done(read(array)),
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
