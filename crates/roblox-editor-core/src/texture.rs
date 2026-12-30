//! Texture decoding to RGBA8: PNG, JPEG, BMP and TGA through the `image`
//! crate, DDS (BC1/BC2/BC3 and uncompressed RGB(A)) with a small built-in
//! decoder.
//!
//! Only the top mip level / first array slice of a DDS is decoded. All reads
//! are bounds-checked; malformed input yields `Err(String)`, never a panic.

use crate::asset_work::{finish, Pace};

/// A decoded image: RGBA8 pixels, row-major, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// True when `bytes` begins with a valid BMP header (`BM` + known DIB header size).
pub fn is_bmp(bytes: &[u8]) -> bool {
    if bytes.len() < 26 || !bytes.starts_with(b"BM") {
        return false;
    }
    let dib = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124)
}

/// True when `bytes` looks like a valid TGA image (checked after fixed-magic
/// formats and Roblox XML/binary headers).
pub fn is_tga(bytes: &[u8]) -> bool {
    if bytes.len() < 18 {
        return false;
    }
    // Never mistake text/XML, binary .rbxm, or other container headers for TGA.
    if bytes.starts_with(b"<roblox")
        || bytes.starts_with(b"<?xml")
        || bytes.starts_with(b"GIF8")
        || bytes.starts_with(b"RIFF")
        || bytes.starts_with(b"\xabKTX")
    {
        return false;
    }
    let id_len = bytes[0] as usize;
    let color_map_type = bytes[1];
    let image_type = bytes[2];
    let cm_len = u16::from_le_bytes([bytes[5], bytes[6]]) as usize;
    let cm_depth = bytes[7];
    let width = u16::from_le_bytes([bytes[12], bytes[13]]) as usize;
    let height = u16::from_le_bytes([bytes[14], bytes[15]]) as usize;
    let bpp = bytes[16];
    let desc = bytes[17];
    if color_map_type > 1 || !matches!(image_type, 1 | 2 | 3 | 9 | 10 | 11) {
        return false;
    }
    if width == 0 || height == 0 || !matches!(bpp, 8 | 15 | 16 | 24 | 32) {
        return false;
    }
    if desc & 0xC0 != 0 {
        return false;
    }
    if color_map_type == 0 {
        if cm_len != 0 || cm_depth != 0 {
            return false;
        }
    } else if cm_len == 0 || !matches!(cm_depth, 15 | 16 | 24 | 32) {
        return false;
    }
    let palette_bytes = if color_map_type == 1 {
        cm_len.saturating_mul((cm_depth as usize).div_ceil(8))
    } else {
        0
    };
    let header_end = 18usize.saturating_add(id_len).saturating_add(palette_bytes);
    if bytes.len() <= header_end {
        return false;
    }
    if bytes.ends_with(b"TRUEVISION-XFILE.\0") {
        return true;
    }
    match image_type {
        // Uncompressed: require full pixel payload to avoid matching arbitrary blobs.
        1 | 2 | 3 => {
            let need = width
                .saturating_mul(height)
                .saturating_mul((bpp as usize).div_ceil(8));
            bytes.len() >= header_end.saturating_add(need)
        }
        // RLE: require valid origin/alpha bits and non-trivial payload.
        9 | 10 | 11 => (desc & 0x0F) <= 8 && bytes.len() > header_end + 1,
        _ => false,
    }
}

/// True when `bytes` matches an image format [`decode_with_orig_size`] supports
/// (PNG, JPEG, DDS, BMP or TGA).
pub fn is_supported_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"DDS ")
        || is_bmp(bytes)
        || is_tga(bytes)
}

/// A place of ours may hold a picture as lossless WebP. It is no file that
/// Roblox takes, so [`is_supported_image`] does not name it.
pub fn is_webp(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice())
}

/// Taken for an image whose size is not known yet: 1024x1024 (an estimate).
pub const UNKNOWN_BYTES: usize = 4 << 20;

/// How many bytes `file`'s pixels take once decoded, from its header.
pub fn decoded_bytes(file: &[u8]) -> usize {
    size(file).map_or(UNKNOWN_BYTES, |(w, h)| (w as usize).saturating_mul(h as usize).saturating_mul(4))
}

/// The width and height in `file`'s header.
pub fn size(file: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| file.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    if file.starts_with(b"DDS ") {
        word(16).zip(word(12))
    } else if is_tga(file) {
        word(12).map(|size| (size & 0xffff, size >> 16))
    } else {
        image::ImageReader::new(std::io::Cursor::new(file)).with_guessed_format().ok().and_then(|image| image.into_dimensions().ok())
    }
}

/// A colour picture that its file holds in 4x4 blocks already.
pub struct BlockPicture<'a> {
    pub width: u32,
    pub height: u32,
    /// Its first level, when that is in BC1.
    pub bc1: Option<&'a [u8]>,
}

/// `file` if its colours are in blocks and stay whole blocks at every size it is
/// drawn at (`texture_blocks::whole`).
pub fn block_picture(file: &[u8]) -> Option<BlockPicture<'_>> {
    if !file.starts_with(b"DDS ") {
        return None;
    }
    let (width, height, _, format, from) = parse_dds_header(file).ok()?;
    if !matches!(format, DdsFormat::Bc1 | DdsFormat::Bc2 | DdsFormat::Bc3) || !crate::texture_blocks::whole(width, height) {
        return None;
    }
    let level = file.get(from..)?.get(..dds_level_bytes(format, width as usize, height as usize).ok()?)?;
    Some(BlockPicture { width, height, bc1: matches!(format, DdsFormat::Bc1).then_some(level) })
}

/// Decodes PNG, JPEG, WebP, DDS, BMP or TGA bytes, detected by header, returning both
/// the decoded RGBA pixels (possibly downsampled on mobile browsers to
/// `mobile_max_dim`) and the original `[width, height]` of the source image
/// before downsampling.
pub fn decode_with_orig_size(bytes: &[u8], mobile_max_dim: u32) -> Result<(Rgba, [u32; 2]), String> {
    let img = if bytes.starts_with(b"\x89PNG") {
        decode_with_image(bytes, image::ImageFormat::Png)?
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        decode_with_image(bytes, image::ImageFormat::Jpeg)?
    } else if is_webp(bytes) {
        decode_with_image(bytes, image::ImageFormat::WebP)?
    } else if bytes.starts_with(b"DDS ") {
        decode_dds(bytes)?
    } else if is_bmp(bytes) {
        decode_with_image(bytes, image::ImageFormat::Bmp)?
    } else if is_tga(bytes) {
        decode_with_image(bytes, image::ImageFormat::Tga)?
    } else {
        let head: Vec<String> = bytes.iter().take(4).map(|b| format!("{b:02x}")).collect();
        return Err(format!(
            "texture: unrecognised format (first bytes: {})",
            head.join(" ")
        ));
    };
    let orig = [img.width, img.height];
    #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
    let img = if crate::roblox_editor_settings::mobile_ui() && mobile_max_dim > 0 {
        downsample_max(img, mobile_max_dim)
    } else {
        img
    };
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    let _ = mobile_max_dim;
    Ok((img, orig))
}

/// Decodes picture bytes, detected by magic number.
pub fn decode(bytes: &[u8]) -> Result<Rgba, String> {
    let max_dim = if cfg!(target_os = "ios") {
        if crate::platform::ios_is_low_ram() { 256 } else { 512 }
    } else if cfg!(target_os = "android") {
        512
    } else {
        256
    };
    decode_with_orig_size(bytes, max_dim).map(|(img, _)| img)
}

/// Halve straight RGBA8 as stored until the requested size or a single
/// texel. Keep only the source and the next level. A malformed image is
/// returned unchanged, as in the GUI and effects decoder.
pub fn downsample_max(mut img: Rgba, max_dim: u32) -> Rgba {
    let len = (img.width as usize).checked_mul(img.height as usize).and_then(|n| n.checked_mul(4));
    if img.pixels.is_empty() || len != Some(img.pixels.len()) {
        return img;
    }
    while (img.width > max_dim || img.height > max_dim) && (img.width > 1 || img.height > 1) {
        let nw = (img.width / 2).max(1);
        let nh = (img.height / 2).max(1);
        let mut out = vec![0u8; nw as usize * nh as usize * 4];
        half_rows::<false>(&img.pixels, img.width as usize, img.height as usize, 0, &mut out);
        img = Rgba { width: nw, height: nh, pixels: out };
    }
    img
}

fn decode_with_image(bytes: &[u8], format: image::ImageFormat) -> Result<Rgba, String> {
    let img = image::load_from_memory_with_format(bytes, format)
        .map_err(|e| format!("texture: {format:?} decode failed: {e}"))?
        .into_rgba8();
    Ok(Rgba {
        width: img.width(),
        height: img.height(),
        pixels: img.into_raw(),
    })
}

// ---------------------------------------------------------------------------
// DDS
// ---------------------------------------------------------------------------

const DDPF_ALPHAPIXELS: u32 = 0x1;
const DDPF_FOURCC: u32 = 0x4;
const DDPF_RGB: u32 = 0x40;
const DDPF_LUMINANCE: u32 = 0x20000;

/// Pixel layout of a DDS surface.
#[derive(Clone, Copy)]
enum DdsFormat {
    Bc1,
    Bc2,
    Bc3,
    /// One channel (ATI1), decoded as grey.
    Bc4,
    /// Two channels (ATI2): a tangent-space normal map's X and Y, Z rebuilt.
    Bc5,
    /// Uncompressed, `bytes` per pixel, channel masks R, G, B, A (A may be 0).
    Masked {
        bytes: usize,
        masks: [u32; 4],
        luminance: bool,
    },
}

const DDSD_MIPMAPCOUNT: u32 = 0x20000;

fn le32(b: &[u8], off: usize) -> Result<u32, String> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "dds: truncated header".to_string())
}

fn parse_dds_header(bytes: &[u8]) -> Result<(u32, u32, u32, DdsFormat, usize), String> {
    // Offsets below are relative to the file start (header begins at 4).
    if le32(bytes, 4)? != 124 {
        return Err("dds: bad header size".into());
    }
    let flags = le32(bytes, 8)?;
    let height = le32(bytes, 12)?;
    let width = le32(bytes, 16)?;
    let raw_mips = le32(bytes, 28)?;
    let pf_flags = le32(bytes, 80)?;
    let four_cc = bytes.get(84..88).ok_or("dds: truncated header")?;
    let bit_count = le32(bytes, 88)?;
    let masks = [
        le32(bytes, 92)?,
        le32(bytes, 96)?,
        le32(bytes, 100)?,
        le32(bytes, 104)?,
    ];
    let mut data_off = 128;
    if width == 0 || height == 0 {
        return Err(format!("dds: invalid size {width}x{height}"));
    }

    let format = if pf_flags & DDPF_FOURCC != 0 {
        match four_cc {
            b"DXT1" => DdsFormat::Bc1,
            b"DXT2" | b"DXT3" => DdsFormat::Bc2,
            b"DXT4" | b"DXT5" => DdsFormat::Bc3,
            b"ATI1" | b"BC4U" => DdsFormat::Bc4,
            b"ATI2" | b"BC5U" => DdsFormat::Bc5,
            b"DX10" => {
                let dxgi = le32(bytes, 128).map_err(|_| "dds: truncated DX10 header")?;
                bytes.get(128..148).ok_or("dds: truncated DX10 header")?;
                data_off = 148;
                match dxgi {
                    71 | 72 => DdsFormat::Bc1,
                    74 | 75 => DdsFormat::Bc2,
                    77 | 78 => DdsFormat::Bc3,
                    80 => DdsFormat::Bc4,
                    83 => DdsFormat::Bc5,
                    // R8G8B8A8 UNORM(/SRGB)
                    28 | 29 => DdsFormat::Masked {
                        bytes: 4,
                        masks: [0xFF, 0xFF00, 0xFF_0000, 0xFF00_0000],
                        luminance: false,
                    },
                    // B8G8R8A8 UNORM(/SRGB), B8G8R8X8 UNORM(/SRGB)
                    87 | 91 | 88 | 93 => DdsFormat::Masked {
                        bytes: 4,
                        masks: [
                            0xFF_0000,
                            0xFF00,
                            0xFF,
                            if matches!(dxgi, 87 | 91) {
                                0xFF00_0000
                            } else {
                                0
                            },
                        ],
                        luminance: false,
                    },
                    other => return Err(format!("dds: unsupported DXGI format {other}")),
                }
            }
            other => {
                return Err(format!(
                    "dds: unsupported FourCC {:?}",
                    String::from_utf8_lossy(other)
                ));
            }
        }
    } else if pf_flags & (DDPF_RGB | DDPF_LUMINANCE) != 0 {
        if bit_count == 0 || bit_count > 32 || bit_count % 8 != 0 {
            return Err(format!("dds: unsupported bit count {bit_count}"));
        }
        let mut masks = masks;
        if pf_flags & DDPF_ALPHAPIXELS == 0 {
            masks[3] = 0;
        }
        DdsFormat::Masked {
            bytes: bit_count as usize / 8,
            masks,
            luminance: pf_flags & DDPF_RGB == 0,
        }
    } else {
        return Err(format!("dds: unsupported pixel format flags {pf_flags:#x}"));
    };

    let max_mips = 32 - width.max(height).leading_zeros();
    let mip_count = if flags & DDSD_MIPMAPCOUNT != 0 && raw_mips > 1 {
        raw_mips.min(max_mips)
    } else {
        1
    };
    Ok((width, height, mip_count, format, data_off))
}

/// A one-texel stand-in for the browser while a worker makes a surface.
/// Sample the random-access formats carried by places directly, without
/// expanding a large picture or building a second mip chain on the draw
/// thread. Take the centre of each stratum, in whole compression blocks.
#[cfg(target_arch = "wasm32")]
pub(crate) fn preview_colour(file: &[u8]) -> Option<Rgba> {
    let (data, width, height, stride, format) = if file.starts_with(b"DDS ") {
        let (w, h, _, format, offset) = parse_dds_header(file).ok()?;
        let edge = if matches!(format, DdsFormat::Masked { .. }) { 1 } else { 4 };
        let stride = dds_level_bytes(format, edge, edge).ok()?;
        (file.get(offset..)?, (w as usize).div_ceil(edge), (h as usize).div_ceil(edge), stride, Some((format, edge)))
    } else if is_tga(file) && file[1] == 0 && file[2] == 2 && file[16] == 32 {
        let (w, h) = size(file)?;
        (file.get(18 + file[0] as usize..)?, w as usize, h as usize, 4, None)
    } else {
        return None;
    };
    let len = width.checked_mul(height)?.checked_mul(stride)?;
    if len == 0 || data.len() < len {
        return None;
    }
    let (nx, ny) = (width.isqrt(), height.isqrt());
    let centre = |i: usize, n: usize, span: usize| ((i as u64 * 2 + 1) * span as u64 / (2 * n as u64)) as usize;
    let mut samples = Vec::with_capacity(nx * ny * stride);
    for y in 0..ny {
        let row = centre(y, ny, height) * width;
        for x in 0..nx {
            let start = (row + centre(x, nx, width)) * stride;
            samples.extend_from_slice(&data[start..start + stride]);
        }
    }
    let pixels = if let Some((format, edge)) = format {
        decode_dds_level(format, &samples, nx * edge, ny * edge).ok()?
    } else {
        for px in samples.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        samples
    };
    // Average in linear light like mip_chain. Weight by coverage so
    // transparent padding doesn't change the colour of the visible part.
    let to_lin = linear_colours();
    let mut sum = [0.0; 3];
    let mut alpha = 0.0;
    for px in pixels.chunks_exact(4) {
        let a = f32::from(px[3]);
        alpha += a;
        for k in 0..3 {
            sum[k] += a * to_lin[px[k] as usize];
        }
    }
    let mut rgba = sum.map(|c| ((c / alpha.max(1.0)).powf(1.0 / 2.2) * 255.0).round() as u8).to_vec();
    rgba.push((alpha / (pixels.len() / 4) as f32).round() as u8);
    Some(Rgba { width: 1, height: 1, pixels: rgba })
}

fn dds_level_bytes(format: DdsFormat, w: usize, h: usize) -> Result<usize, String> {
    match format {
        DdsFormat::Bc1 | DdsFormat::Bc4 => w
            .div_ceil(4)
            .checked_mul(h.div_ceil(4))
            .and_then(|n| n.checked_mul(8))
            .ok_or_else(|| "dds: image too large".to_string()),
        DdsFormat::Bc2 | DdsFormat::Bc3 | DdsFormat::Bc5 => w
            .div_ceil(4)
            .checked_mul(h.div_ceil(4))
            .and_then(|n| n.checked_mul(16))
            .ok_or_else(|| "dds: image too large".to_string()),
        DdsFormat::Masked { bytes: bpp, .. } => w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(bpp))
            .ok_or_else(|| "dds: image too large".to_string()),
    }
}

fn decode_dds_level(format: DdsFormat, data: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    match format {
        DdsFormat::Bc1 => decode_bc(data, w, h, 8, |b, out| decode_bc1_color(b, out, true)),
        DdsFormat::Bc2 => decode_bc(data, w, h, 16, |b, out| {
            decode_bc1_color(&b[8..], out, false);
            let bits = u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8]));
            for (i, px) in out.iter_mut().enumerate() {
                px[3] = ((bits >> (4 * i)) & 0xF) as u8 * 17;
            }
        }),
        DdsFormat::Bc3 => decode_bc(data, w, h, 16, |b, out| {
            decode_bc1_color(&b[8..], out, false);
            decode_bc3_alpha(&b[..8], out);
        }),
        DdsFormat::Bc4 => decode_bc(data, w, h, 8, |b, out| {
            decode_bc3_alpha(b, out);
            for px in out.iter_mut() {
                *px = [px[3], px[3], px[3], 255];
            }
        }),
        DdsFormat::Bc5 => decode_bc(data, w, h, 16, |b, out| {
            let mut green = [[0u8; 4]; 16];
            decode_bc3_alpha(&b[..8], out);
            decode_bc3_alpha(&b[8..], &mut green);
            for (px, g) in out.iter_mut().zip(green) {
                *px = [px[3], g[3], bc5_blue(px[3], g[3]), 255];
            }
        }),
        DdsFormat::Masked {
            bytes: bpp,
            masks,
            luminance,
        } => decode_masked(data, w, h, bpp, masks, luminance),
    }
}

/// Parses the `DDS ` magic, 124-byte header and optional DX10 header, then
/// decodes the first mip level.
fn decode_dds(bytes: &[u8]) -> Result<Rgba, String> {
    let (width, height, _, format, data_off) = parse_dds_header(bytes)?;
    let data = &bytes[data_off.min(bytes.len())..];
    decode_dds_level(format, data, width as usize, height as usize).map(|pixels| Rgba {
        width,
        height,
        pixels,
    })
}

/// Decodes all pre-authored mip levels present in a DDS file (top level first).
pub fn decode_dds_mips(bytes: &[u8]) -> Result<Vec<Rgba>, String> {
    if !bytes.starts_with(b"DDS ") {
        return Err("dds: missing magic".into());
    }
    let (mut w, mut h, mip_count, format, mut off) = parse_dds_header(bytes)?;
    let mut out = Vec::with_capacity(mip_count as usize);
    for level in 0..mip_count {
        let need = dds_level_bytes(format, w as usize, h as usize)?;
        let Some(slice) = bytes.get(off..off + need) else {
            if level > 0 {
                break;
            }
            return Err(format!(
                "dds: truncated pixel data ({} of {need} bytes)",
                bytes.len().saturating_sub(off)
            ));
        };
        let pixels = decode_dds_level(format, slice, w as usize, h as usize)?;
        out.push(Rgba {
            width: w,
            height: h,
            pixels,
        });
        off += need;
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    Ok(out)
}

/// Decodes a block-compressed image: `block_bytes` per 4x4 block, rows of
/// blocks top to bottom. Edge blocks are clipped to the image size.
fn decode_bc(
    data: &[u8],
    w: usize,
    h: usize,
    block_bytes: usize,
    block: impl Fn(&[u8], &mut [[u8; 4]; 16]),
) -> Result<Vec<u8>, String> {
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let need = bw
        .checked_mul(bh)
        .and_then(|n| n.checked_mul(block_bytes))
        .ok_or("dds: image too large")?;
    if data.len() < need {
        return Err(format!(
            "dds: truncated pixel data ({} of {need} bytes)",
            data.len()
        ));
    }
    let mut out = vec![0u8; w * h * 4];
    let mut texels = [[0u8; 4]; 16];
    for (bi, src) in data[..need].chunks_exact(block_bytes).enumerate() {
        let (bx, by) = (bi % bw * 4, bi / bw * 4);
        block(src, &mut texels);
        for py in 0..4.min(h - by) {
            for px in 0..4.min(w - bx) {
                let o = ((by + py) * w + bx + px) * 4;
                out[o..o + 4].copy_from_slice(&texels[py * 4 + px]);
            }
        }
    }
    Ok(out)
}

/// Expands RGB565 to RGB888.
pub(crate) fn rgb565(c: u16) -> [u8; 3] {
    let (r, g, b) = ((c >> 11) & 31, (c >> 5) & 63, c & 31);
    [
        ((r << 3) | (r >> 2)) as u8,
        ((g << 2) | (g >> 4)) as u8,
        ((b << 3) | (b >> 2)) as u8,
    ]
}

/// BC1 index 3 can be transparent black. BC2 and BC3 always have four colours.
#[inline]
fn bc1_palette(b: &[u8], allow_alpha: bool) -> [[u8; 4]; 4] {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    bc1_colors(c0, c1, allow_alpha)
}

/// The encoder must score selectors using the same interpolants as the decoder.
#[inline]
pub(crate) fn bc1_colors(c0: u16, c1: u16, allow_alpha: bool) -> [[u8; 4]; 4] {
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    // Round 1/3 and 2/3 interpolants to nearest byte (matching hardware BC1
    // decompression instead of biasing down by truncating integer division).
    let mix = |a: u8, b: u8, wa: u16, wb: u16| {
        let sum = wa + wb;
        ((a as u16 * wa + b as u16 * wb + (sum - 1) / 2) / sum) as u8
    };
    let mut pal = [
        [p0[0], p0[1], p0[2], 255],
        [p1[0], p1[1], p1[2], 255],
        [0; 4],
        [0; 4],
    ];
    if c0 > c1 || !allow_alpha {
        for k in 0..3 {
            pal[2][k] = mix(p0[k], p1[k], 2, 1);
            pal[3][k] = mix(p0[k], p1[k], 1, 2);
        }
        pal[2][3] = 255;
        pal[3][3] = 255;
    } else {
        for k in 0..3 {
            pal[2][k] = mix(p0[k], p1[k], 1, 1);
        }
        pal[2][3] = 255; // pal[3] stays transparent black
    }
    pal
}

pub(crate) fn decode_bc1_color(b: &[u8], out: &mut [[u8; 4]; 16], allow_alpha: bool) {
    let pal = bc1_palette(b, allow_alpha);
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    for (i, px) in out.iter_mut().enumerate() {
        *px = pal[((idx >> (2 * i)) & 3) as usize];
    }
}

#[inline]
fn bc_alpha_palette(b: &[u8]) -> [u8; 8] {
    let (a0, a1) = (b[0] as u16, b[1] as u16);
    let mut pal = [0u8; 8];
    pal[0] = a0 as u8;
    pal[1] = a1 as u8;
    if a0 > a1 {
        for i in 1..7u16 {
            pal[i as usize + 1] = (((7 - i) * a0 + i * a1) / 7) as u8;
        }
    } else {
        for i in 1..5u16 {
            pal[i as usize + 1] = (((5 - i) * a0 + i * a1) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    pal
}

fn decode_bc3_alpha(b: &[u8], out: &mut [[u8; 4]; 16]) {
    let pal = bc_alpha_palette(b);
    let mut bits = [0u8; 8];
    bits[..6].copy_from_slice(&b[2..8]);
    let bits = u64::from_le_bytes(bits);
    for (i, px) in out.iter_mut().enumerate() {
        px[3] = pal[((bits >> (3 * i)) & 7) as usize];
    }
}

#[inline]
fn bc5_blue(red: u8, green: u8) -> u8 {
    let (x, y) = (red as f32 / 127.5 - 1.0, green as f32 / 127.5 - 1.0);
    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
    ((z * 0.5 + 0.5) * 255.0).round() as u8
}

/// One RGB texel in a validated 4×4 block. Used when only a sparse
/// measurement is needed and the original source file is unavailable.
#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub(crate) fn sample_bc(codec: crate::embedded_assets::block::Block, b: &[u8], index: usize) -> [u8; 3] {
    use crate::embedded_assets::block::Block;
    let color = |bytes: &[u8], alpha| {
        let id = (bytes[4 + index / 4] >> (2 * (index % 4))) & 3;
        let [r, g, b, _] = bc1_palette(bytes, alpha)[id as usize];
        [r, g, b]
    };
    let channel = |bytes: &[u8]| {
        let bits = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let id = (bits >> (16 + 3 * index)) & 7;
        bc_alpha_palette(bytes)[id as usize]
    };
    match codec {
        Block::Bc1 => color(b, true),
        Block::Bc3 => color(&b[8..], false),
        Block::Bc4 => [channel(b); 3],
        Block::Bc5 => {
            let (r, g) = (channel(b), channel(&b[8..]));
            [r, g, bc5_blue(r, g)]
        }
    }
}

/// Extracts a channel by mask and rescales it to 8 bits (`None` if no mask).
fn channel(px: u32, mask: u32) -> Option<u8> {
    if mask == 0 {
        return None;
    }
    let shift = mask.trailing_zeros();
    let max = (mask >> shift) as u64;
    let v = ((px & mask) >> shift) as u64;
    Some(((v * 255 + max / 2) / max) as u8)
}

/// Decodes tightly packed uncompressed pixels using the format's bit masks.
fn decode_masked(
    data: &[u8],
    w: usize,
    h: usize,
    bpp: usize,
    masks: [u32; 4],
    luminance: bool,
) -> Result<Vec<u8>, String> {
    let need = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or("dds: image too large")?;
    if data.len() < need {
        return Err(format!(
            "dds: truncated pixel data ({} of {need} bytes)",
            data.len()
        ));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for src in data[..need].chunks_exact(bpp) {
        let mut word = [0u8; 4];
        word[..bpp].copy_from_slice(src);
        let px = u32::from_le_bytes(word);
        let r = channel(px, masks[0]).unwrap_or(0);
        let (g, b) = if luminance {
            (r, r)
        } else {
            (
                channel(px, masks[1]).unwrap_or(0),
                channel(px, masks[2]).unwrap_or(0),
            )
        };
        out.extend_from_slice(&[r, g, b, channel(px, masks[3]).unwrap_or(255)]);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Independently intersect each output rectangle with the input grid.
    #[test]
    fn halved_chains_average_the_level_above() {
        for (w, h) in [(1usize, 1usize), (5, 3), (1, 9), (9, 1), (4, 5), (5, 4), (1024, 517)] {
            let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect();
            let mut want = rgba.clone();
            let (mut cw, mut ch, mut prev) = (w, h, rgba.clone());
            while cw > 1 || ch > 1 {
                let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
                let overlap = |x: usize, u: usize, w: usize, n: usize| {
                    ((x + 1) * w).min((u + 1) * n) - (x * w).max(u * n)
                };
                let mut next = Vec::new();
                for y in 0..nh {
                    for x in 0..nw {
                        let mut sum = [0usize; 4];
                        for v in y * ch / nh..((y + 1) * ch).div_ceil(nh) {
                            for u in x * cw / nw..((x + 1) * cw).div_ceil(nw) {
                                let weight = overlap(x, u, cw, nw) * overlap(y, v, ch, nh);
                                for c in 0..4 {
                                    sum[c] += usize::from(prev[(v * cw + u) * 4 + c]) * weight;
                                }
                            }
                        }
                        let area = cw * ch;
                        next.extend(sum.map(|v| ((v + area / 2) / area) as u8));
                    }
                }
                want.extend_from_slice(&next);
                (cw, ch, prev) = (nw, nh, next);
            }
            let (w, h) = (w as u32, h as u32);
            assert_eq!(data_mip_chain(w, h, &rgba), want);
            assert_eq!(finish(halved_chain::<false>(w, h, &rgba, 7, &Pace::unbroken())), want);
            let img = Rgba { width: w, height: h, pixels: rgba };
            assert_eq!(downsample_max(img, 1).pixels, prev);
        }
    }

    #[test]
    fn odd_tail_keeps_colour_and_straight_alpha() {
        let src = [255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 255, 255];
        for (w, h) in [(1, 3), (3, 1)] {
            assert_eq!(&mip_chain(w, h, &src)[src.len()..], &[155, 155, 155, 85]);
            assert_eq!(&data_mip_chain(w, h, &src)[src.len()..], &[85; 4]);
        }
        // A five-wide row shares the centre texel equally between the next two.
        let mut line = [0; 20];
        line[8..12].fill(255);
        assert_eq!(&data_mip_chain(5, 1, &line)[line.len()..], &[51; 12]);
    }

    #[test]
    fn colour_encoding_keeps_byte_boundaries() {
        let lut = Colour::get();
        for byte in 0..=255 {
            assert_eq!(lut.encode(lut.linear[byte as usize]), byte);
        }
        for i in 0..255 {
            let t = ((i as f32 + 0.5) / 255.0).powf(2.2);
            assert_eq!(lut.encode(t.next_down()), i);
            assert_eq!(lut.encode(t), i + 1);
            assert_eq!(lut.encode(t.next_up()), i + 1);
        }
    }

    /// Builds a DDS file: header with the given pixel format, then `data`.
    fn dds(
        w: u32,
        h: u32,
        pf_flags: u32,
        four_cc: &[u8; 4],
        bits: u32,
        masks: [u32; 4],
        data: &[u8],
    ) -> Vec<u8> {
        let mut v = b"DDS ".to_vec();
        let mut hdr = [0u32; 31];
        hdr[0] = 124;
        hdr[1] = 0x1007; // CAPS | HEIGHT | WIDTH | PIXELFORMAT
        hdr[2] = h;
        hdr[3] = w;
        hdr[18] = 32; // pixel format size
        hdr[19] = pf_flags;
        hdr[20] = u32::from_le_bytes(*four_cc);
        hdr[21] = bits;
        hdr[22..26].copy_from_slice(&masks);
        hdr[26] = 0x1000; // DDSCAPS_TEXTURE
        for x in hdr {
            v.extend_from_slice(&x.to_le_bytes());
        }
        assert_eq!(v.len(), 128);
        v.extend_from_slice(data);
        v
    }

    fn fourcc(w: u32, h: u32, cc: &[u8; 4], data: &[u8]) -> Vec<u8> {
        dds(w, h, DDPF_FOURCC, cc, 0, [0; 4], data)
    }

    fn px(img: &Rgba, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * img.width + x) * 4) as usize;
        img.pixels[o..o + 4].try_into().unwrap()
    }

    /// BC1 block: red (c0) / blue (c1); row 0 uses index 0, row 1 index 1,
    /// row 2 index 2, row 3 index 3.
    fn bc1_block(c0: u16, c1: u16) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&c0.to_le_bytes());
        b.extend_from_slice(&c1.to_le_bytes());
        b.extend_from_slice(&[0b00000000, 0b01010101, 0b10101010, 0b11111111]);
        b
    }

    const RED: u16 = 0xF800;
    const BLUE: u16 = 0x001F;

    #[test]
    fn png_round_trip() {
        let mut img = image::RgbaImage::new(3, 2);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([x as u8 * 80, y as u8 * 200, 7, 255 - x as u8]);
        }
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let out = decode(&png).unwrap();
        assert_eq!((out.width, out.height), (3, 2));
        assert_eq!(out.pixels, img.into_raw());
    }

    #[test]
    fn bc1_four_colour_block() {
        let out = decode(&fourcc(4, 4, b"DXT1", &bc1_block(RED, BLUE))).unwrap();
        assert_eq!(out.pixels.len(), 64);
        assert_eq!(px(&out, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&out, 3, 1), [0, 0, 255, 255]);
        assert_eq!(px(&out, 1, 2), [170, 0, 85, 255]); // 2/3 red + 1/3 blue
        assert_eq!(px(&out, 2, 3), [85, 0, 170, 255]);
    }

    #[test]
    fn bc1_thirds_round_to_nearest_like_hardware() {
        // RGB565 endpoints (17, 31, 17) and (15, 32, 15): hardware BC1 evaluates
        // (17/31 + 2*15/31)/3 = 47/93 (~128.87/255), which rounds to 129.
        let c0 = (17u16 << 11) | (31u16 << 5) | 17u16;
        let c1 = (15u16 << 11) | (32u16 << 5) | 15u16;
        let out = decode(&fourcc(4, 4, b"DXT1", &bc1_block(c0, c1))).unwrap();
        assert_eq!(px(&out, 0, 3), [129, 128, 129, 255]);

        // RGB565 endpoints (16, 32, 16) and (15, 31, 15): 2/3*c0 + 1/3*c1 = 47/93 -> 129.
        let c0 = (16u16 << 11) | (32u16 << 5) | 16u16;
        let c1 = (15u16 << 11) | (31u16 << 5) | 15u16;
        let out = decode(&fourcc(4, 4, b"DXT1", &bc1_block(c0, c1))).unwrap();
        assert_eq!(px(&out, 0, 2), [129, 128, 129, 255]);
    }

    #[test]
    fn bc1_punch_through_alpha() {
        // c0 <= c1 selects 3-colour mode with transparent index 3.
        let out = decode(&fourcc(4, 4, b"DXT1", &bc1_block(BLUE, RED))).unwrap();
        assert_eq!(px(&out, 0, 0), [0, 0, 255, 255]);
        assert_eq!(px(&out, 0, 1), [255, 0, 0, 255]);
        assert_eq!(px(&out, 0, 2), [127, 0, 127, 255]);
        assert_eq!(px(&out, 0, 3), [0, 0, 0, 0]);
    }

    #[test]
    fn bc1_non_multiple_of_four_and_dx10() {
        // 5x3 image = 2x1 blocks; second block is solid blue.
        let mut data = bc1_block(RED, BLUE);
        data.extend(bc1_block(BLUE, RED).iter().take(4));
        data.extend([0; 4]);
        let mut file = fourcc(5, 3, b"DX10", &[]);
        for x in [71u32, 3, 0, 1, 0] {
            file.extend_from_slice(&x.to_le_bytes());
        }
        file.extend_from_slice(&data);
        let out = decode(&file).unwrap();
        assert_eq!((out.width, out.height, out.pixels.len()), (5, 3, 60));
        assert_eq!(px(&out, 3, 0), [255, 0, 0, 255]);
        assert_eq!(px(&out, 4, 0), [0, 0, 255, 255]);
        assert_eq!(px(&out, 0, 2), [170, 0, 85, 255]);
        assert_eq!(px(&out, 4, 2), [0, 0, 255, 255]);
    }

    #[test]
    fn bc3_alpha_block() {
        // Alpha endpoints 255 / 0 (8-value mode); pixel i uses index i % 8.
        let mut bits = 0u64;
        for i in 0..16 {
            bits |= ((i % 8) as u64) << (3 * i);
        }
        let mut block = vec![255, 0];
        block.extend_from_slice(&bits.to_le_bytes()[..6]);
        block.extend(bc1_block(BLUE, RED)); // BC3 colour is always 4-colour mode
        let out = decode(&fourcc(4, 4, b"DXT5", &block)).unwrap();
        let alphas: Vec<u8> = (0..16).map(|i| out.pixels[i * 4 + 3]).collect();
        let expect8 = [255, 0, 218, 182, 145, 109, 72, 36];
        assert_eq!(&alphas[..8], &expect8);
        assert_eq!(&alphas[8..], &expect8);
        // c0 < c1 would mean punch-through in BC1, but BC3 keeps 4 colours.
        assert_eq!(&out.pixels[48..51], &[170, 0, 85]);

        // 6-value mode: a0 <= a1, indices 6 and 7 are 0 and 255.
        block[0] = 0;
        block[1] = 100;
        let out = decode(&fourcc(4, 4, b"DXT5", &block)).unwrap();
        let alphas: Vec<u8> = (0..8).map(|i| out.pixels[i * 4 + 3]).collect();
        assert_eq!(alphas, [0, 100, 20, 40, 60, 80, 0, 255]);
    }

    #[test]
    fn bc2_explicit_alpha() {
        let mut block = 0xFEDC_BA98_7654_3210u64.to_le_bytes().to_vec();
        block.extend(bc1_block(RED, BLUE));
        let out = decode(&fourcc(4, 4, b"DXT3", &block)).unwrap();
        for i in 0..16 {
            assert_eq!(out.pixels[i * 4 + 3], i as u8 * 17);
        }
        assert_eq!(&out.pixels[..3], &[255, 0, 0]);
    }

    #[test]
    fn uncompressed_bgra_and_rgb() {
        let masks = [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000];
        let data = [10, 20, 30, 40, 50, 60, 70, 80]; // B G R A per pixel
        let out = decode(&dds(
            2,
            1,
            DDPF_RGB | DDPF_ALPHAPIXELS,
            b"\0\0\0\0",
            32,
            masks,
            &data,
        ))
        .unwrap();
        assert_eq!(out.pixels, [30, 20, 10, 40, 70, 60, 50, 80]);
        // Same data without ALPHAPIXELS: alpha forced opaque.
        let out = decode(&dds(2, 1, DDPF_RGB, b"\0\0\0\0", 32, masks, &data)).unwrap();
        assert_eq!(out.pixels, [30, 20, 10, 255, 70, 60, 50, 255]);
        // RGBA byte order.
        let rgba = [0xFF, 0xFF00, 0xFF_0000, 0xFF00_0000];
        let out = decode(&dds(
            2,
            1,
            DDPF_RGB | DDPF_ALPHAPIXELS,
            b"\0\0\0\0",
            32,
            rgba,
            &data,
        ))
        .unwrap();
        assert_eq!(out.pixels, data);
    }

    #[test]
    fn truncated_dds_errors() {
        let full = fourcc(8, 8, b"DXT5", &[0; 64]);
        assert!(decode(&full).is_ok());
        for len in 0..full.len() {
            assert!(decode(&full[..len]).is_err(), "prefix {len} decoded");
        }
        let masks = [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000];
        assert!(decode(&dds(2, 2, DDPF_RGB, b"\0\0\0\0", 32, masks, &[0; 15])).is_err());
        assert!(decode(&fourcc(0, 4, b"DXT1", &[0; 8])).is_err());
        assert!(decode(&fourcc(u32::MAX, u32::MAX, b"DXT1", &[0; 8])).is_err());
        assert!(decode(&fourcc(4, 4, b"ATI2", &[0; 8])).is_err());
    }

    /// WebP keeps every pixel, also the colour of those that are clear.
    #[test]
    fn webp_without_loss_reads_every_pixel() {
        let image = image::RgbaImage::from_fn(67, 41, |x, y| image::Rgba([(x * 7) as u8, (y * 11) as u8, (x * y) as u8, (x * 4) as u8]));
        let mut file = std::io::Cursor::new(Vec::new());
        image.write_to(&mut file, image::ImageFormat::WebP).unwrap();
        let file = file.into_inner();
        let read = decode(&file).unwrap();
        assert_eq!((read.width, read.height), (67, 41));
        assert_eq!(read.pixels, image.into_raw());
        assert_eq!(size(&file), Some((67, 41)));
        assert!(!is_supported_image(&file));
        assert!(decode(b"RIFF\x04\0\0\0WEBPnot really").is_err());
    }

    #[test]
    fn garbage_errors() {
        assert!(decode(b"").is_err());
        assert!(decode(b"GIF89a....").unwrap_err().contains("unrecognised"));
        assert!(decode(b"\x89PNG\r\n\x1a\nnot really").is_err());
        assert!(decode(&[0xFF, 0xD8, 0xFF, 0x00, 1, 2, 3]).is_err());
        let mut seed = 0x9E37_79B9u32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for _ in 0..2000 {
            let len = 128 + (rnd() % 64) as usize;
            let mut data: Vec<u8> = (0..len).map(|_| rnd() as u8).collect();
            data[..8].copy_from_slice(b"DDS |\0\0\0");
            data[80] = [0x4, 0x40, 0x41, 0][(rnd() % 4) as usize];
            data[84..88]
                .copy_from_slice([b"DXT1", b"DXT5", b"DX10", b"DXT3"][(rnd() % 4) as usize]);
            data[12] %= 16;
            data[16] %= 16;
            for b in [13, 14, 15, 17, 18, 19] {
                data[b] = 0;
            }
            let _ = decode(&data);
        }
    }

    #[test]
    fn decode_dds_mips_reads_all_preauthored_levels() {
        // 8x8 -> 4x4 -> 2x2 -> 1x1 DXT1 with distinct solid RGB565 colors per mip:
        // mip 0 = red (0xF800), mip 1 = green (0x07E0), mip 2 = blue (0x001F), mip 3 = grey (0x8410).
        let solid_bc1 = |rgb565: u16| -> [u8; 8] {
            let c = rgb565.to_le_bytes();
            [c[0], c[1], c[0], c[1], 0, 0, 0, 0]
        };
        let mut data = Vec::new();
        for _ in 0..4 {
            data.extend_from_slice(&solid_bc1(0xF800)); // 8x8 = 2x2 blocks
        }
        data.extend_from_slice(&solid_bc1(0x07E0)); // 4x4 = 1x1 block
        data.extend_from_slice(&solid_bc1(0x001F)); // 2x2 = 1x1 block
        data.extend_from_slice(&solid_bc1(0x8410)); // 1x1 = 1x1 block

        let mut bytes = fourcc(8, 8, b"DXT1", &data);
        // Set DDSD_MIPMAPCOUNT flag (offset 8) and dwMipMapCount = 4 (offset 28).
        let flags = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) | DDSD_MIPMAPCOUNT;
        bytes[8..12].copy_from_slice(&flags.to_le_bytes());
        bytes[28..32].copy_from_slice(&4u32.to_le_bytes());

        let mips = decode_dds_mips(&bytes).expect("decode_dds_mips");
        assert_eq!(mips.len(), 4);
        assert_eq!((mips[0].width, mips[0].height), (8, 8));
        assert_eq!((mips[1].width, mips[1].height), (4, 4));
        assert_eq!((mips[2].width, mips[2].height), (2, 2));
        assert_eq!((mips[3].width, mips[3].height), (1, 1));
        // Pre-authored mip colors are preserved verbatim (not regenerated from mip 0).
        assert_eq!(&mips[0].pixels[..3], &[255, 0, 0]);
        assert_eq!(&mips[1].pixels[..3], &[0, 255, 0]);
        assert_eq!(&mips[2].pixels[..3], &[0, 0, 255]);
        assert!(mips[3].pixels[0] >= 120 && mips[3].pixels[0] <= 140);
    }

    #[test]
    fn decodes_bmp_and_tga() {
        let src = image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba([(x * 100 + 20) as u8, (y * 100 + 40) as u8, 200, 255])
        });
        let dyn_img = image::DynamicImage::ImageRgba8(src.clone());
        let mut bmp = Vec::new();
        dyn_img.write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp).unwrap();
        assert!(is_bmp(&bmp));
        assert!(is_supported_image(&bmp));
        let dec_bmp = decode(&bmp).unwrap();
        assert_eq!((dec_bmp.width, dec_bmp.height), (2, 2));
        assert_eq!(&dec_bmp.pixels[..4], &[20, 40, 200, 255]);

        let mut tga = Vec::new();
        dyn_img.write_to(&mut std::io::Cursor::new(&mut tga), image::ImageFormat::Tga).unwrap();
        assert!(is_tga(&tga));
        assert!(is_supported_image(&tga));
        let dec_tga = decode(&tga).unwrap();
        assert_eq!((dec_tga.width, dec_tga.height), (2, 2));
        assert_eq!(dec_tga.pixels, src.into_raw());

        // Non-image headers must not be misidentified as BMP or TGA.
        assert!(!is_supported_image(b"<roblox!binary>"));
        assert!(!is_supported_image(b"<roblox version=\"4\"></roblox>"));
        assert!(!is_supported_image(b"not an image"));
    }

    /// Shrinking averages what each texel covers (a checker turns grey,
    /// not black or white), growing blends the two nearest, and only the
    /// asked channels come out, in the asked order.
    #[test]
    fn resampled_channels_are_filtered_not_picked() {
        let checker: Vec<u8> = (0..16).flat_map(|i| {
            let v = if (i % 4 + i / 4) % 2 == 0 { 0 } else { 255 };
            [v, 255 - v, 7, 9]
        }).collect();
        assert_eq!(resample_channels(&checker, 4, 4, &[0, 1], 2, 2), [128u8; 8]);
        let ramp = [0u8, 0, 0, 0, 255, 0, 0, 0];
        assert_eq!(resample_channels(&ramp, 2, 1, &[0], 4, 1), [0, 64, 191, 255]);
        let three = [0u8, 0, 0, 0, 90, 0, 0, 0, 255, 0, 0, 0];
        assert_eq!(resample_channels(&three, 3, 1, &[0], 2, 1), [30, 200]);
        assert_eq!(resample_channels(&checker, 4, 4, &[3, 2], 4, 4), [9u8, 7].repeat(16));
    }
}


/// Decodes textures on a few worker threads (a map load asks for hundreds at
/// once; decoding them in the frame that asked froze it for seconds).
/// A decoded image and its mip chain (`mip_chain`), both made on a
/// decode worker so the upload on the main thread only copies.
pub type Decoded = Result<(Rgba, Option<Vec<u8>>, Option<Waiting>), String>;

/// Bytes decoded by the workers and not uploaded yet. The workers pause
/// above `offload::room`: they decode faster than frames upload, and a map
/// load's hundreds of images (each with its mip chain, ~10 MB at 1024²)
/// otherwise all sat in memory at once.
static WAITING_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The same for surfaces that decode workers made (`offload::in_line`), beside
/// it, so that neither kind waits for the other.
static WAITING_SURFACES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A decoded image's share of WAITING_BYTES, or a surface's of
/// WAITING_SURFACES, given back when it is dropped (uploaded, or its cache gone).
pub struct Waiting(usize, &'static std::sync::atomic::AtomicUsize);

impl Waiting {
    fn new(bytes: usize) -> Self {
        Self::among(bytes, &WAITING_BYTES)
    }

    pub fn surface(bytes: usize) -> Self {
        Self::among(bytes, &WAITING_SURFACES)
    }

    /// Bytes of all surfaces that are being made or wait now.
    pub fn surfaces() -> usize {
        WAITING_SURFACES.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn among(bytes: usize, all: &'static std::sync::atomic::AtomicUsize) -> Self {
        all.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        Waiting(bytes, all)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.1.fetch_sub(self.0, std::sync::atomic::Ordering::Relaxed);
    }
}

pub fn decode_async(bytes: std::sync::Arc<Vec<u8>>, done: std::sync::mpsc::Sender<(String, Decoded)>, id: String) {
    #[cfg(target_arch = "wasm32")]
    {
        use std::cell::RefCell;
        use std::collections::VecDeque;
        type Job = (std::sync::Arc<Vec<u8>>, std::sync::mpsc::Sender<(String, Decoded)>, String);
        thread_local! {
            static QUEUE: RefCell<VecDeque<Job>> = const { RefCell::new(VecDeque::new()) };
            static RUNNING: RefCell<bool> = const { RefCell::new(false) };
        }
        QUEUE.with(|q| q.borrow_mut().push_back((bytes, done, id)));
        let should_start = RUNNING.with(|r| {
            let mut b = r.borrow_mut();
            if *b {
                false
            } else {
                *b = true;
                true
            }
        });
        if should_start {
            wasm_bindgen_futures::spawn_local(async {
                let mobile = crate::roblox_editor_settings::mobile_ui();
                let budget_ms: u128 = if mobile { 4 } else { 5 };
                let yield_ms: u32 = if mobile { 16 } else { 16 };
                let mut batch_start = crate::time::Instant::now();
                let mut batch_count = 0usize;
                loop {
                    let limit = if mobile { 4 * 1024 * 1024 } else { crate::offload::room() };
                    if WAITING_BYTES.load(std::sync::atomic::Ordering::Relaxed) > limit {
                        roblox_editor_account::web::web_http::sleep_ms(32).await;
                        batch_start = crate::time::Instant::now();
                        batch_count = 0;
                        continue;
                    }
                    if crate::offload::available() {
                        // Wait for a place on the decode workers before taking the job,
                        // so the waiting-bytes pause above still holds back the queue.
                        let slot = crate::offload::Slot::acquire().await;
                        let job = QUEUE.with(|q| q.borrow_mut().pop_front());
                        let Some((bytes, done, id)) = job else {
                            RUNNING.with(|r| *r.borrow_mut() = false);
                            return;
                        };
                        let args = u32::from(mobile);
                        wasm_bindgen_futures::spawn_local(async move {
                            let r = match crate::offload::run(crate::offload::kind::TEXTURE, &bytes, args).await {
                                crate::offload::Outcome::Done(result) => crate::offload::texture_result(result),
                                crate::offload::Outcome::Failed(message) => Err(message),
                                crate::offload::Outcome::Unavailable | crate::offload::Outcome::Died => decode(&bytes).map(|img| {
                                    let mips = mip_chain_for(&img);
                                    (img, mips)
                                }),
                            };
                            drop(slot);
                            let r = r.map(|(img, mips)| {
                                let waiting = Waiting::new(img.pixels.len() + mips.as_ref().map_or(0, |m| m.len()));
                                (img, mips, Some(waiting))
                            });
                            let _ = done.send((id, r));
                        });
                        continue;
                    }
                    let job = QUEUE.with(|q| q.borrow_mut().pop_front());
                    let Some((bytes, done, id)) = job else {
                        RUNNING.with(|r| *r.borrow_mut() = false);
                        return;
                    };
                    let mut large = false;
                    let r = decode(&bytes).map(|img| {
                        large = img.width.max(img.height) > 256;
                        let waiting = Waiting::new(img.pixels.len());
                        (img, None, Some(waiting))
                    });
                    let _ = done.send((id, r));
                    batch_count += 1;
                    // Time-budget decodes (~4-6ms per slice) so small icons/decals
                    // decode quickly while large textures still yield cleanly each frame.
                    if large || batch_count >= 8 || batch_start.elapsed().as_millis() >= budget_ms {
                        roblox_editor_account::web::web_http::sleep_ms(yield_ms).await;
                        batch_start = crate::time::Instant::now();
                        batch_count = 0;
                    }
                }
            });
        }
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
    use std::sync::{mpsc, Mutex, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    static POOL: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = std::sync::Arc::new(Mutex::new(rx));
        let n = if cfg!(any(target_os = "ios", target_os = "android")) {
            // Single async decode worker on iOS avoids multi-thread 4K image
            // spikes and extra libmalloc per-thread magazine arenas.
            1
        } else {
            (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8) / 2).max(1)
        };
        for i in 0..n {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("tex-decode-{i}")).spawn(move || loop {
                let job = rx.lock().ok().and_then(|r| r.recv().ok());
                let Some(job) = job else { return };
                // (at most 15 s: images nothing asks for again, their parts
                // gone, must not stop the loading for good)
                let t0 = crate::time::Instant::now();
                while WAITING_BYTES.load(std::sync::atomic::Ordering::Relaxed) > crate::offload::room() && t0.elapsed().as_secs() < 15 {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                let _p = crate::profiler::scope("tex_decode", crate::profiler::Cat::Assets);
                job();
            });
        }
        Mutex::new(tx)
    });
    let job = crate::loading::counted(move || {
        let r = decode(&bytes).map(|img| {
            let waiting = Waiting::new(img.pixels.len());
            (img, None, Some(waiting))
        });
        let _ = done.send((id, r));
    });
    if let Ok(tx) = pool.lock() {
        let _ = tx.send(Box::new(job));
    }
    }
}

thread_local! {
    /// Mips made off the main thread for the image being uploaded (its
    /// pixels' address and the chain): see [`with_mips`].
    static READY_MIPS: std::cell::RefCell<Option<(usize, Vec<u8>)>> = const { std::cell::RefCell::new(None) };
}

/// The mip chain add_texture would make for `img` (None when it makes none).
pub fn mip_chain_for(img: &Rgba) -> Option<Vec<u8>> {
    let (w, h) = (img.width.max(1), img.height.max(1));
    (img.pixels.len() == (w * h * 4) as usize).then(|| mip_chain(w, h, &img.pixels))
}

/// A data map (packed normal, roughness, metalness or masks) and its
/// mip levels. Each channel is averaged as stored.
pub fn data_mip_chain(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    finish(data_mip_chain_paced(w, h, rgba, &Pace::unbroken()))
}

/// [`data_mip_chain`] for a thread that has more to do.
pub async fn data_mip_chain_paced(w: u32, h: u32, rgba: &[u8], pace: &Pace) -> Vec<u8> {
    halved_chain::<false>(w, h, rgba, frame_threads(), pace).await
}

/// Byte conversion for linear-light filtering. Threshold 255 is above 1,
/// so even pure white follows the same comparison as all other colours.
struct Colour {
    linear: &'static [f32; 256],
    thresholds: [f32; 256],
    shift: u32,
    first: u32,
    index: Vec<u8>,
}

impl Colour {
    fn get() -> &'static Self {
        static LUT: std::sync::OnceLock<Colour> = std::sync::OnceLock::new();
        LUT.get_or_init(|| {
            let thresholds: [f32; 256] = std::array::from_fn(|i| ((i as f32 + 0.5) / 255.0).powf(2.2));
            // For nonnegative f32, bits are ordered. Choose buckets narrow
            // enough that each contains at most one byte-rounding boundary.
            let gap = thresholds.windows(2).map(|t| t[1].to_bits() - t[0].to_bits()).min().unwrap();
            let shift = gap.ilog2();
            let bucket = |t: f32| t.to_bits() >> shift;
            let first = bucket(thresholds[0]);
            let mut index = Vec::with_capacity((bucket(thresholds[255]) - first + 1) as usize);
            for (i, &t) in thresholds.iter().enumerate() {
                // Fill through the bucket containing t. One comparison with
                // t then suffices for every value in those buckets.
                index.resize((bucket(t) - first + 1) as usize, i as u8);
            }
            Self { linear: linear_colours(), thresholds, shift, first, index }
        })
    }

    fn encode(&self, v: f32) -> u8 {
        let bin = (v.to_bits() >> self.shift).saturating_sub(self.first) as usize;
        let i = self.index[bin];
        i + u8::from(self.thresholds[i as usize] <= v)
    }
}

/// In source texel units, destination x spans [2x + x/m, 2x + 2 + (x+1)/m]
/// when 2m+1 shrinks to m. Multiplying by m makes every overlap integral.
fn overlaps(size: usize, x: usize) -> [f64; 3] {
    if size == 1 {
        [1.0, 0.0, 0.0]
    } else if size % 2 == 0 {
        [1.0, 1.0, 0.0]
    } else {
        let m = (size / 2) as u32;
        [f64::from(m - x as u32), f64::from(m), f64::from(x as u32 + 1)]
    }
}

/// Form each weighted column once. Odd widths share the last column of
/// one footprint with the first of the next. Keep all four sums integral.
fn raw_area_rows<const NX: usize, const NY: usize>(
    src: &[u8], w: usize, h: usize, first: usize, rows: &mut [u8], total: u32,
) {
    // D = total < 2^24. N = sum + floor(D/2) <= 255.5 D < 2^32.
    // Using ceil(2^56/D) adds less than N/2^56 < 1/D to N/D, so
    // flooring still gives the exact quotient. The product fits in u64.
    const SHIFT: u32 = u64::BITS - u8::BITS;
    let scale = (1u64 << SHIFT).div_ceil(u64::from(total));
    let pixels = src.as_chunks::<4>().0;
    for (j, row) in rows.chunks_exact_mut(4 * (w / 2).max(1)).enumerate() {
        let y = first + j;
        let lines: [&[[u8; 4]]; NY] = std::array::from_fn(|i| &pixels[(2 * y + i) * w..][..w]);
        let wy = overlaps(h, y).map(|v| v as u32);
        let column = |x: usize| {
            let mut sum = [0u32; 4];
            for i in 0..NY {
                for c in 0..4 {
                    sum[c] += u32::from(lines[i][x][c]) * wy[i];
                }
            }
            sum
        };
        let mut left = if NX == 3 { column(0) } else { [0; 4] };
        for (x, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sum = if NX == 1 {
                column(0)
            } else if NX == 2 {
                let (a, b) = (column(2 * x), column(2 * x + 1));
                std::array::from_fn(|c| a[c] + b[c])
            } else {
                let (middle, right) = (column(2 * x + 1), column(2 * x + 2));
                let [a, b, c] = overlaps(w, x).map(|v| v as u32);
                let sum = std::array::from_fn(|k| a * left[k] + b * middle[k] + c * right[k]);
                left = right;
                sum
            };
            *out = sum.map(|v| ((u64::from(v + total / 2) * scale) >> SHIFT) as u8);
        }
    }
}

/// A partial source texel can contribute to two outputs per axis.
/// Accumulate before dividing so data channels round only once per level.
fn area_rows<const COLOUR: bool, const NX: usize>(src: &[u8], w: usize, h: usize, first: usize, rows: &mut [u8]) {
    let colour = COLOUR.then(Colour::get);
    let n = (w / 2).max(1);
    let area = |size| overlaps(size, 0).iter().sum::<f64>();
    let total = area(w) * area(h);
    let pixels = src.as_chunks::<4>().0;
    let ny = if h == 1 { 1 } else { 2 + h % 2 };
    // Reserve one byte of each accumulator for the sample value and
    // rounding. Larger weights use the existing wide arithmetic below.
    if !COLOUR && total <= f64::from(u32::MAX >> u8::BITS) {
        let fill = match ny {
            1 => raw_area_rows::<NX, 1>,
            2 => raw_area_rows::<NX, 2>,
            _ => raw_area_rows::<NX, 3>,
        };
        return fill(src, w, h, first, rows, total as u32);
    }
    for (j, row) in rows.chunks_exact_mut(4 * n).enumerate() {
        let y = first + j;
        let wy = overlaps(h, y);
        for (x, out) in row.chunks_exact_mut(4).enumerate() {
            let wx = overlaps(w, x);
            let mut sum = [0f64; 4];
            for (dy, &sy) in wy[..ny].iter().enumerate() {
                let line = &pixels[(2 * y + dy) * w + 2 * x..][..NX];
                for (pixel, &sx) in line.iter().zip(&wx) {
                    let weight = sy * sx;
                    for c in 0..3 {
                        let v = colour.map_or_else(|| f64::from(pixel[c]), |col| f64::from(col.linear[pixel[c] as usize]));
                        sum[c] += weight * v;
                    }
                    sum[3] += weight * f64::from(pixel[3]);
                }
            }
            for c in 0..3 {
                let v = sum[c] / total;
                out[c] = colour.map_or_else(|| (v + 0.5) as u8, |col| col.encode(v as f32));
            }
            out[3] = (sum[3] / total + 0.5) as u8;
        }
    }
}

fn half_rows<const COLOUR: bool>(from: &[u8], cw: usize, ch: usize, first: usize, rows: &mut [u8]) {
    if (cw > 1 && cw % 2 != 0) || (ch > 1 && ch % 2 != 0) {
        // A single column, whole pairs, or partial triples. Specializing
        // the inner loop leaves the number of covered rows independent.
        let fill = match (cw, cw % 2) {
            (1, _) => area_rows::<COLOUR, 1>,
            (_, 0) => area_rows::<COLOUR, 2>,
            _ => area_rows::<COLOUR, 3>,
        };
        return fill(from, cw, ch, first, rows);
    }
    // Whole pairs retain their original f32 summation order. Packed row
    // pairs also let the compiler vectorize the integer data path.
    let nw = (cw / 2).max(1);
    let average = |a: &[u8; 8], b: &[u8; 8], out: &mut [u8; 4]| {
        let raw = |c: usize| {
            let sum = u16::from(a[c]) + u16::from(a[c + 4]) + u16::from(b[c]) + u16::from(b[c + 4]);
            ((sum + 2) / 4) as u8
        };
        if COLOUR {
            let col = Colour::get();
            let lin = |n: u8| col.linear[n as usize];
            let channel = |c: usize| col.encode((lin(a[c]) + lin(a[c + 4]) + lin(b[c]) + lin(b[c + 4])) * 0.25);
            *out = [channel(0), channel(1), channel(2), raw(3)];
        } else {
            for c in 0..4 {
                out[c] = raw(c);
            }
        }
    };
    for (y, row) in rows.chunks_exact_mut(nw * 4).enumerate() {
        let y = (first + y) * 2;
        let above = &from[y * cw * 4..][..cw * 4];
        let below = &from[(y + 1).min(ch - 1) * cw * 4..][..cw * 4];
        let row = row.as_chunks_mut::<4>().0;
        if cw == 1 {
            let twice = |a: &[u8]| std::array::from_fn(|i| a[i % 4]);
            average(&twice(above), &twice(below), &mut row[0]);
        } else {
            let pairs = above.as_chunks::<8>().0.iter().zip(below.as_chunks::<8>().0);
            for (out, (a, b)) in row.iter_mut().zip(pairs) {
                average(a, b, out);
            }
        }
    }
}

/// Full-size pixels followed by each halved level with floor-rounded sides.
async fn halved_chain<const COLOUR: bool>(
    w: u32,
    h: u32,
    rgba: &[u8],
    threads: usize,
    pace: &Pace,
) -> Vec<u8> {
    // Rows made before the work may give way.
    const ROWS: usize = 8;
    let (mut cw, mut ch) = (w as usize, h as usize);
    // (exactly the chain's size: growing a Vec of level 0 by doubling held
    // half as much again as the chain needs)
    let mut total = rgba.len();
    while cw > 1 || ch > 1 {
        (cw, ch) = ((cw / 2).max(1), (ch / 2).max(1));
        total += cw * ch * 4;
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(rgba);
    out.resize(total, 0);
    let (mut cw, mut ch) = (w as usize, h as usize);
    let (mut prev, mut rest) = out.split_at_mut(rgba.len());
    while cw > 1 || ch > 1 {
        let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
        let (next, after) = rest.split_at_mut(nw * nh * 4);
        let from: &[u8] = prev;
        // (a band of rows for each thread; a small level isn't worth one)
        let band = nh.div_ceil(if nw * nh >= 1 << 16 { threads } else { 1 });
        let fill = |first: usize, rows: &mut [u8]| half_rows::<COLOUR>(from, cw, ch, first, rows);
        if band >= nh {
            for (i, rows) in next.chunks_mut(ROWS * nw * 4).enumerate() {
                fill(i * ROWS, rows);
                pace.breathe().await;
            }
        } else {
            std::thread::scope(|scope| {
                for (i, rows) in next.chunks_mut(band * nw * 4).enumerate() {
                    let fill = &fill;
                    scope.spawn(move || fill(i * band, rows));
                }
            });
        }
        (prev, rest) = (next, after);
        (cw, ch) = (nw, nh);
    }
    out
}

/// How many threads image work of the frame may use: a capture's, which is
/// made in the frame that asks and holds it up (`assets::sync_decode`). One
/// otherwise: that work runs on the asset workers, several images at once.
pub fn frame_threads() -> usize {
    if cfg!(target_arch = "wasm32") || !crate::assets::sync_decode() {
        return 1;
    }
    static THREADS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *THREADS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8))
}

/// Decodes each of `files`, in that order, on up to `frame_threads` threads.
pub fn decode_many(files: &[std::sync::Arc<Vec<u8>>]) -> Vec<Result<Rgba, String>> {
    let threads = frame_threads().min(files.len());
    if threads <= 1 {
        return files.iter().map(|bytes| decode(bytes)).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done: Vec<std::sync::OnceLock<Result<Rgba, String>>> = files.iter().map(|_| std::sync::OnceLock::new()).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(bytes) = files.get(i) else { break };
                let _ = done[i].set(decode(bytes));
            });
        }
    });
    done.into_iter().map(|d| d.into_inner().unwrap_or_else(|| Err("texture: not decoded".into()))).collect()
}

/// One output texel's source texels along an axis: the first one and the
/// weight of each.
struct Taps {
    first: usize,
    weights: Vec<f32>,
}

/// How each of `n_out` texels is made from `n_in` along one axis: the
/// average of the source texels it covers when shrinking (a box filter,
/// edge texels by the share covered), the two nearest blended when growing
/// (bilinear, edges clamped).
fn axis_taps(n_in: usize, n_out: usize) -> Vec<Taps> {
    let scale = n_in as f64 / n_out as f64;
    (0..n_out)
        .map(|o| {
            if scale > 1.0 {
                let (x0, x1) = (o as f64 * scale, (o + 1) as f64 * scale);
                let first = x0.floor() as usize;
                let last = (x1.ceil() as usize).min(n_in);
                let weights = (first..last)
                    .map(|i| ((x1.min(i as f64 + 1.0) - x0.max(i as f64)) / scale) as f32)
                    .collect();
                Taps { first, weights }
            } else {
                let centre = (o as f64 + 0.5) * scale - 0.5;
                let below = centre.floor();
                let t = (centre - below) as f32;
                let a = (below.max(0.0) as usize).min(n_in - 1);
                let b = ((below + 1.0).max(0.0) as usize).min(n_in - 1);
                if a == b || t == 0.0 {
                    Taps { first: a, weights: vec![1.0] }
                } else {
                    Taps { first: a, weights: vec![1.0 - t, t] }
                }
            }
        })
        .collect()
}

/// The `channels` of an RGBA8 `iw`×`ih` data image (normal, roughness,
/// metalness: no sRGB) at `w`×`h`, interleaved in that order: box-filtered
/// along an axis that shrinks, bilinear along one that grows.
pub fn resample_channels(rgba: &[u8], iw: u32, ih: u32, channels: &[usize], w: u32, h: u32) -> Vec<u8> {
    let (iw, ih, w, h, nc) = (iw.max(1) as usize, ih.max(1) as usize, w.max(1) as usize, h.max(1) as usize, channels.len());
    let (across, down) = (axis_taps(iw, w), axis_taps(ih, h));
    let mut rows = vec![0f32; ih * w * nc];
    for y in 0..ih {
        let src = &rgba[y * iw * 4..(y + 1) * iw * 4];
        for (x, taps) in across.iter().enumerate() {
            let dst = &mut rows[(y * w + x) * nc..(y * w + x + 1) * nc];
            for (k, wt) in taps.weights.iter().enumerate() {
                let at = (taps.first + k) * 4;
                for (d, &c) in dst.iter_mut().zip(channels) {
                    *d += wt * f32::from(src[at + c]);
                }
            }
        }
    }
    let mut out = vec![0u8; w * h * nc];
    for (y, taps) in down.iter().enumerate() {
        let dst = &mut out[y * w * nc..(y + 1) * w * nc];
        for (i, d) in dst.iter_mut().enumerate() {
            let v: f32 = taps.weights.iter().enumerate().map(|(k, wt)| wt * rows[(taps.first + k) * w * nc + i]).sum();
            *d = (v + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Runs `upload` (which adds `pixels` as a texture) with `mips` already made
/// for it: add_texture takes them instead of building the chain itself.
pub fn with_mips<R>(pixels: &[u8], mips: Option<Vec<u8>>, upload: impl FnOnce() -> R) -> R {
    let Some(m) = mips else { return upload() };
    READY_MIPS.with(|c| *c.borrow_mut() = Some((pixels.as_ptr() as usize, m)));
    let r = upload();
    READY_MIPS.with(|c| c.borrow_mut().take());
    r
}

/// The chain `with_mips` made for these pixels, for the upload running now.
pub fn ready_mips(rgba: &[u8]) -> Option<Vec<u8>> {
    READY_MIPS.with(|c| {
        let mut c = c.borrow_mut();
        match c.as_ref() {
            Some((p, _)) if *p == rgba.as_ptr() as usize => c.take().map(|m| m.1),
            _ => None,
        }
    })
}

fn linear_colours() -> &'static [f32; 256] {
    use std::sync::OnceLock;
    static TO_LIN: OnceLock<[f32; 256]> = OnceLock::new();
    TO_LIN.get_or_init(|| std::array::from_fn(|i| (i as f32 / 255.0).powf(2.2)))
}

/// An RGBA8 sRGB image and its mip levels, averaged in linear light with straight alpha.
pub fn mip_chain(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    finish(mip_chain_paced(w, h, rgba, &Pace::unbroken()))
}

/// [`mip_chain`] for a thread that has more to do.
pub async fn mip_chain_paced(w: u32, h: u32, rgba: &[u8], pace: &Pace) -> Vec<u8> {
    halved_chain::<true>(w, h, rgba, frame_threads(), pace).await
}
