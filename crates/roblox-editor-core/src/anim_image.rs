//! AnimatedImage content: the frames of a 2D sprite animation and the named
//! clips over them, which an AnimationPlayer plays on its ImageLabel
//! (create.roblox.com/docs/ui/animated-images).
//!
//! Roblox publishes no format for its AnimatedImage assets, so the content
//! read here is what its importer takes in one step: a GIF, whose one clip is
//! `default`, and an Aseprite file, whose tags become clips
//! (github.com/aseprite/aseprite/blob/main/docs/ase-file-specs.md).
//! Frames are laid out on sheets, drawn as an ImageRect of them.

use std::io::Read;

/// Longest side of a sheet, and the most sheets one animation may take.
const SHEET: u32 = 4096;
const MAX_SHEETS: u32 = 4;
/// Pixels repeated round each frame, so filtering never reaches a neighbour.
const EDGE: u32 = 2;
/// A frame shown for less than this plays as browsers play it (a GIF delay of
/// 0 or 1 hundredth means 0.1 s there; estimate for Roblox).
const SHORTEST: f32 = 0.02;
const SHORT_PLAYS: f32 = 0.1;

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub name: String,
    pub duration: f32,
    pub sheet: usize,
    pub offset: [f32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub name: String,
    /// (index into `AnimatedImage::frames`, seconds)
    pub frames: Vec<(usize, f32)>,
}

impl Clip {
    pub fn length(&self) -> f64 {
        self.frames.iter().map(|f| f.1 as f64).sum()
    }

    /// The position in `frames` shown at `time`, from 0.
    pub fn at(&self, time: f64) -> usize {
        let mut end = 0.0;
        for (i, (_, seconds)) in self.frames.iter().enumerate() {
            end += *seconds as f64;
            if time < end - 1e-6 {
                return i;
            }
        }
        self.frames.len().saturating_sub(1)
    }

    /// When the frame at position `index` starts.
    pub fn start(&self, index: usize) -> f64 {
        self.frames.iter().take(index).map(|f| f.1 as f64).sum()
    }
}

pub struct AnimatedImage {
    pub size: [u32; 2],
    pub frames: Vec<Frame>,
    /// The file's own clips, then `default` with every frame in order.
    pub clips: Vec<Clip>,
    /// PNG files.
    pub sheets: Vec<Vec<u8>>,
}

struct Picture {
    size: [u32; 2],
    /// RGBA and seconds.
    frames: Vec<(Vec<u8>, f32)>,
    /// (name, positions in `frames`)
    tags: Vec<(String, Vec<usize>)>,
}

pub fn decode(bytes: &[u8]) -> Result<AnimatedImage, String> {
    let picture = if bytes.starts_with(b"GIF8") {
        gif(bytes)?
    } else if bytes.get(4..6) == Some(&[0xE0, 0xA5]) {
        aseprite(bytes)?
    } else {
        return Err("not a GIF or an Aseprite file (Roblox publishes no format for its own AnimatedImage assets)".into());
    };
    lay_out(picture)
}

/// Frames a sheet of this size holds per side, and how many frames may exist.
fn grid(size: [u32; 2]) -> Result<[u32; 2], String> {
    let [w, h] = size;
    if w == 0 || h == 0 || w + 2 * EDGE > SHEET || h + 2 * EDGE > SHEET {
        return Err(format!("frames of {w} x {h} pixels"));
    }
    Ok([SHEET / (w + 2 * EDGE), SHEET / (h + 2 * EDGE)])
}

fn room_for(size: [u32; 2], frames: usize) -> Result<(), String> {
    let [cols, rows] = grid(size)?;
    if frames == 0 {
        return Err("no frames".into());
    }
    if frames as u64 > cols as u64 * rows as u64 * MAX_SHEETS as u64 {
        return Err(format!("{frames} frames of {} x {} pixels are too many", size[0], size[1]));
    }
    Ok(())
}

fn lay_out(p: Picture) -> Result<AnimatedImage, String> {
    room_for(p.size, p.frames.len())?;
    let [w, h] = p.size;
    let [max_cols, max_rows] = grid(p.size)?;
    let (cell_w, cell_h) = (w + 2 * EDGE, h + 2 * EDGE);
    let per_sheet = (max_cols * max_rows) as usize;
    let mut frames = Vec::with_capacity(p.frames.len());
    let mut sheets = Vec::new();
    for (s, chunk) in p.frames.chunks(per_sheet).enumerate() {
        let n = chunk.len() as u32;
        // As square as the frames allow.
        let ideal = ((n as f32 * cell_h as f32 / cell_w as f32).sqrt().ceil() as u32).max(1);
        let cols = ideal.clamp(n.div_ceil(max_rows), max_cols).min(n);
        let rows = n.div_ceil(cols);
        let (sw, sh) = (cols * cell_w, rows * cell_h);
        let mut sheet = vec![0u8; (sw * sh * 4) as usize];
        for (i, (rgba, seconds)) in chunk.iter().enumerate() {
            let (x0, y0) = ((i as u32 % cols) * cell_w, (i as u32 / cols) * cell_h);
            for y in 0..cell_h {
                let from = y.saturating_sub(EDGE).min(h - 1);
                for x in 0..cell_w {
                    let at = ((from * w + x.saturating_sub(EDGE).min(w - 1)) * 4) as usize;
                    let to = (((y0 + y) * sw + x0 + x) * 4) as usize;
                    sheet[to..to + 4].copy_from_slice(&rgba[at..at + 4]);
                }
            }
            frames.push(Frame {
                name: (frames.len() + 1).to_string(),
                duration: *seconds,
                sheet: s,
                offset: [(x0 + EDGE) as f32, (y0 + EDGE) as f32],
            });
        }
        let mut png = Vec::new();
        image::write_buffer_with_format(
            &mut std::io::Cursor::new(&mut png),
            &sheet,
            sw,
            sh,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|e| e.to_string())?;
        sheets.push(png);
    }
    let clip = |name: String, at: Vec<usize>| Clip { name, frames: at.into_iter().map(|i| (i, frames[i].duration)).collect() };
    let mut clips: Vec<Clip> = p.tags.into_iter().filter(|t| !t.1.is_empty()).map(|(name, at)| clip(name, at)).collect();
    if !clips.iter().any(|c| c.name == "default") {
        clips.push(clip("default".into(), (0..frames.len()).collect()));
    }
    Ok(AnimatedImage { size: p.size, frames, clips, sheets })
}

fn seconds(s: f32) -> f32 {
    if s < SHORTEST { SHORT_PLAYS } else { s }
}

fn gif(bytes: &[u8]) -> Result<Picture, String> {
    use image::AnimationDecoder;
    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut size = [0, 0];
    let mut frames = Vec::new();
    for frame in decoder.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        let (num, den) = frame.delay().numer_denom_ms();
        let picture = frame.into_buffer();
        size = [picture.width(), picture.height()];
        room_for(size, frames.len() + 1)?;
        frames.push((picture.into_raw(), seconds(num as f32 / den.max(1) as f32 / 1000.0)));
    }
    room_for(size, frames.len())?;
    Ok(Picture { size, frames, tags: Vec::new() })
}

// ---------------------------------------------------------------- Aseprite

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.0.len() {
            return Err("the Aseprite file ends early".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap_or_default()))
    }
    fn i16(&mut self) -> Result<i16, String> {
        Ok(self.u16()? as i16)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap_or_default()))
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
}

/// Inflates exactly `size` bytes: a file cannot make it allocate more.
fn inflate(data: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data).take(size as u64).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() != size {
        return Err("an Aseprite cel is cut short".into());
    }
    Ok(out)
}

struct Layer {
    shown: bool,
    background: bool,
    blend: u16,
    opacity: u8,
    level: u16,
    tileset: Option<u32>,
}

#[derive(Clone)]
struct Cel {
    layer: usize,
    x: i32,
    y: i32,
    opacity: u8,
    order: i32,
    w: usize,
    h: usize,
    rgba: std::rc::Rc<Vec<u8>>,
}

struct Tiles {
    id: u32,
    w: usize,
    h: usize,
    count: usize,
    pixels: Vec<u8>,
}

struct Ase {
    depth: usize,
    clear: u8,
    palette: Vec<[u8; 4]>,
    layers: Vec<Layer>,
    tiles: Vec<Tiles>,
}

impl Ase {
    /// Pixels of the file's colour depth as RGBA.
    fn rgba(&self, pixels: &[u8], background: bool) -> Vec<u8> {
        match self.depth {
            4 => pixels.to_vec(),
            2 => pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            _ => pixels
                .iter()
                .flat_map(|&i| {
                    if i == self.clear && !background {
                        [0; 4]
                    } else {
                        self.palette.get(i as usize).copied().unwrap_or([0, 0, 0, 255])
                    }
                })
                .collect(),
        }
    }

    fn area(&self, w: usize, h: usize) -> Result<usize, String> {
        if w > SHEET as usize || h > SHEET as usize {
            return Err(format!("an Aseprite cel of {w} x {h} pixels"));
        }
        Ok(w * h * self.depth)
    }

    /// A layer shows when it and every group round it do.
    fn shows(&self, layer: usize) -> bool {
        let Some(l) = self.layers.get(layer) else { return false };
        if !l.shown {
            return false;
        }
        let mut level = l.level;
        for above in self.layers[..layer].iter().rev() {
            if above.level < level {
                if !above.shown {
                    return false;
                }
                level = above.level;
            }
        }
        true
    }

    fn tilemap(&self, b: &mut Bytes, layer: usize) -> Result<(usize, usize, Vec<u8>), String> {
        let (cols, rows, bits) = (b.u16()? as usize, b.u16()? as usize, b.u16()?);
        let (id_mask, flip_x, flip_y, turn) = (b.u32()?, b.u32()?, b.u32()?, b.u32()?);
        b.take(10)?;
        if bits != 32 {
            return Err("an Aseprite tilemap of an unknown kind".into());
        }
        let set = self.layers.get(layer).and_then(|l| l.tileset);
        let set = self.tiles.iter().find(|t| Some(t.id) == set).ok_or("an Aseprite tilemap without its tiles")?;
        let (w, h) = (cols * set.w, rows * set.h);
        self.area(w, h)?;
        let map = inflate(b.0, cols * rows * 4)?;
        let mut out = vec![0u8; w * h * self.depth];
        for (i, t) in map.chunks_exact(4).enumerate() {
            let t = u32::from_le_bytes(t.try_into().unwrap_or_default());
            let id = ((t & id_mask) >> id_mask.trailing_zeros().min(31)) as usize;
            if id == 0 || id >= set.count {
                continue;
            }
            for y in 0..set.h {
                for x in 0..set.w {
                    let (mut sx, mut sy) = (x, y);
                    if t & flip_x != 0 {
                        sx = set.w - 1 - sx;
                    }
                    if t & flip_y != 0 {
                        sy = set.h - 1 - sy;
                    }
                    if t & turn != 0 && set.w == set.h {
                        (sx, sy) = (sy, sx);
                    }
                    let from = ((id * set.h + sy) * set.w + sx) * self.depth;
                    let to = (((i / cols) * set.h + y) * w + (i % cols) * set.w + x) * self.depth;
                    out[to..to + self.depth].copy_from_slice(&set.pixels[from..from + self.depth]);
                }
            }
        }
        Ok((w, h, out))
    }
}

/// Aseprite's separable blend modes; the others are drawn as Normal.
fn blend(mode: u16, under: f32, over: f32) -> f32 {
    match mode {
        1 => under * over,
        2 => under + over - under * over,
        3 => blend(8, over, under),
        4 => under.min(over),
        5 => under.max(over),
        6 if under == 0.0 => 0.0,
        6 if over >= 1.0 => 1.0,
        6 => (under / (1.0 - over)).min(1.0),
        7 if under >= 1.0 => 1.0,
        7 if over <= 0.0 => 0.0,
        7 => 1.0 - ((1.0 - under) / over).min(1.0),
        8 if over < 0.5 => under * 2.0 * over,
        8 => blend(2, under, 2.0 * over - 1.0),
        10 => (under - over).abs(),
        11 => under + over - 2.0 * under * over,
        16 => (under + over).min(1.0),
        17 => (under - over).max(0.0),
        _ => over,
    }
}

fn aseprite(bytes: &[u8]) -> Result<Picture, String> {
    let mut b = Bytes(bytes);
    b.take(6)?;
    let count = b.u16()? as usize;
    let (w, h) = (b.u16()? as usize, b.u16()? as usize);
    let depth = b.u16()? as usize / 8;
    let flags = b.u32()?;
    b.take(10)?;
    let clear = b.u8()?;
    b.take(128 - 29)?;
    if !matches!(depth, 1 | 2 | 4) {
        return Err("an Aseprite file of an unknown colour depth".into());
    }
    let size = [w as u32, h as u32];
    room_for(size, count)?;
    let mut ase = Ase { depth, clear, palette: Vec::new(), layers: Vec::new(), tiles: Vec::new() };
    let mut frames: Vec<(Vec<u8>, f32)> = Vec::with_capacity(count);
    let mut cels: Vec<Vec<Cel>> = Vec::with_capacity(count);
    let mut tags = Vec::new();
    for _ in 0..count {
        let length = b.u32()? as usize;
        let mut f = Bytes(b.take(length.checked_sub(4).ok_or("an Aseprite frame of no length")?)?);
        f.take(2)?;
        let old = f.u16()? as u32;
        let ms = f.u16()?;
        f.take(2)?;
        let chunks = match f.u32()? {
            0 => old,
            n => n,
        };
        let mut here: Vec<Cel> = Vec::new();
        for _ in 0..chunks {
            let length = f.u32()? as usize;
            let kind = f.u16()?;
            let mut c = Bytes(f.take(length.checked_sub(6).ok_or("an Aseprite chunk of no length")?)?);
            match kind {
                0x2004 => {
                    let (shown, kind, level) = (c.u16()?, c.u16()?, c.u16()?);
                    c.take(4)?;
                    let (blend, opacity) = (c.u16()?, c.u8()?);
                    c.take(3)?;
                    c.string()?;
                    ase.layers.push(Layer {
                        shown: shown & 1 != 0,
                        background: shown & 8 != 0,
                        blend,
                        opacity: if flags & 1 != 0 { opacity } else { 255 },
                        level,
                        tileset: if kind == 2 { Some(c.u32()?) } else { None },
                    });
                }
                0x2005 => {
                    let layer = c.u16()? as usize;
                    let (x, y, opacity) = (c.i16()? as i32, c.i16()? as i32, c.u8()?);
                    let (kind, z) = (c.u16()?, c.i16()? as i32);
                    c.take(5)?;
                    let order = layer as i32 + z;
                    if kind == 1 {
                        let from = c.u16()? as usize;
                        let linked = cels.get(from).and_then(|l| l.iter().find(|c| c.layer == layer)).cloned();
                        if let Some(linked) = linked {
                            here.push(Cel { x, y, opacity, order, ..linked });
                        }
                        continue;
                    }
                    let (cw, ch, pixels) = match kind {
                        3 => ase.tilemap(&mut c, layer)?,
                        0 | 2 => {
                            let (cw, ch) = (c.u16()? as usize, c.u16()? as usize);
                            let size = ase.area(cw, ch)?;
                            let pixels = if kind == 0 { c.take(size)?.to_vec() } else { inflate(c.0, size)? };
                            (cw, ch, pixels)
                        }
                        _ => return Err("an Aseprite cel of an unknown kind".into()),
                    };
                    let rgba = std::rc::Rc::new(ase.rgba(&pixels, ase.layers.get(layer).is_some_and(|l| l.background)));
                    here.push(Cel { layer, x, y, opacity, order, w: cw, h: ch, rgba });
                }
                0x2019 => {
                    let size = (c.u32()? as usize).min(256);
                    let (first, last) = (c.u32()? as usize, c.u32()? as usize);
                    c.take(8)?;
                    ase.palette.resize(size.max(ase.palette.len()), [0, 0, 0, 255]);
                    for i in first..=last.min(255) {
                        let named = c.u16()?;
                        let colour = c.take(4)?;
                        if let Some(p) = ase.palette.get_mut(i) {
                            p.copy_from_slice(colour);
                        }
                        if named & 1 != 0 {
                            c.string()?;
                        }
                    }
                }
                // (files older than the palette chunk)
                0x0004 if ase.palette.is_empty() => {
                    let mut at = 0usize;
                    let mut palette = vec![[0, 0, 0, 255]; 256];
                    for _ in 0..c.u16()? {
                        at += c.u8()? as usize;
                        let n = match c.u8()? {
                            0 => 256,
                            n => n as usize,
                        };
                        for _ in 0..n {
                            let rgb = c.take(3)?;
                            if let Some(p) = palette.get_mut(at) {
                                *p = [rgb[0], rgb[1], rgb[2], 255];
                            }
                            at += 1;
                        }
                    }
                    ase.palette = palette;
                }
                0x2018 => {
                    let n = c.u16()?;
                    c.take(8)?;
                    for _ in 0..n {
                        let (from, to, way) = (c.u16()? as usize, c.u16()? as usize, c.u8()?);
                        c.take(12)?;
                        let name = c.string()?;
                        let forward: Vec<usize> = (from..=to.min(count - 1)).collect();
                        let back = || forward.iter().rev().copied();
                        // 0 forward, 1 reverse, 2 ping-pong, 3 ping-pong reverse
                        let at: Vec<usize> = match way {
                            1 => back().collect(),
                            2 => forward.iter().copied().chain(back().skip(1).take(forward.len().saturating_sub(2))).collect(),
                            3 => back().chain(forward.iter().copied().skip(1).take(forward.len().saturating_sub(2))).collect(),
                            _ => forward,
                        };
                        tags.push((name, at));
                    }
                }
                0x2023 => {
                    let (id, flags, n) = (c.u32()?, c.u32()?, c.u32()? as usize);
                    let (tw, th) = (c.u16()? as usize, c.u16()? as usize);
                    c.take(16)?;
                    c.string()?;
                    if flags & 1 != 0 {
                        c.take(8)?;
                    }
                    if flags & 2 != 0 {
                        c.u32()?;
                        let one = ase.area(tw, th)?;
                        // (a bound on what the tiles of one set may take)
                        let size = one.checked_mul(n).filter(|s| *s <= 256 << 20).ok_or("too many Aseprite tiles")?;
                        let pixels = inflate(c.0, size)?;
                        ase.tiles.push(Tiles { id, w: tw, h: th, count: n, pixels });
                    }
                }
                _ => {}
            }
        }
        // (the layer plus the cel's z-index, then the z-index)
        here.sort_by_key(|c| (c.order, c.order - c.layer as i32));
        let mut canvas = vec![0u8; w * h * 4];
        for cel in &here {
            if ase.shows(cel.layer) {
                draw(&mut canvas, w, h, cel, &ase.layers[cel.layer]);
            }
        }
        frames.push((canvas, seconds(ms as f32 / 1000.0)));
        cels.push(here);
    }
    Ok(Picture { size, frames, tags })
}

fn draw(canvas: &mut [u8], w: usize, h: usize, cel: &Cel, layer: &Layer) {
    let opacity = cel.opacity as f32 / 255.0 * layer.opacity as f32 / 255.0;
    for y in 0..cel.h {
        let ty = cel.y + y as i32;
        if ty < 0 || ty >= h as i32 {
            continue;
        }
        for x in 0..cel.w {
            let tx = cel.x + x as i32;
            if tx < 0 || tx >= w as i32 {
                continue;
            }
            let from = (y * cel.w + x) * 4;
            let over = &cel.rgba[from..from + 4];
            let alpha = over[3] as f32 / 255.0 * opacity;
            if alpha <= 0.0 {
                continue;
            }
            let at = (ty as usize * w + tx as usize) * 4;
            let below = canvas[at + 3] as f32 / 255.0;
            let out = alpha + below * (1.0 - alpha);
            for k in 0..3 {
                let (u, o) = (canvas[at + k] as f32 / 255.0, over[k] as f32 / 255.0);
                let mixed = (1.0 - below) * o + below * blend(layer.blend, u, o);
                let c = (alpha * mixed + (1.0 - alpha) * below * u) / out;
                canvas[at + k] = (c * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            canvas[at + 3] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
#[path = "anim_image_tests.rs"]
mod tests;
