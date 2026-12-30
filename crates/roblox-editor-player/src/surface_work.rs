//! A part's surface (colour, packed normal / roughness / metalness map, mask) made
//! from its image files by the asset workers or the page's decode workers
//! (`roblox_editor_core::offload`). Elsewhere, and for a surface a worker could
//! not make, `game_view` makes it from the decoded images (`surface_composite`).
use crate::game_view::{flat_surface_maps, mask_with_occlusion, pack_size, pack_surface_map};
use roblox_editor_core::assets::{AssetStore, Composed, Composite, SurfaceUpload, TextureCache};
use roblox_editor_core::offload::Reader;
use roblox_editor_core::texture::{self, Rgba};
use roblox_editor_core::texture_blocks;
use std::{path::Path, sync::Arc};

/// The images of a surface: its colour map, then the others that are there.
fn images<'a>(base: Option<&'a String>, maps: &'a [Option<String>]) -> Vec<&'a str> {
    base.into_iter().chain(maps.iter().flatten()).map(String::as_str).collect()
}

/// World parts and fitted garments use the same slot and upload budget.
/// Camera-sized files stream through the decode workers. For loose maps
/// (including EditableImages), full adapters can sample independent textures.
/// Reduced bindings and the paired occlusion mask use the packed format.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve(
    base: Option<&String>,
    maps: &[Option<String>],
    key: &str,
    side: u32,
    kind: roblox_editor_render::render::TexMode,
    textures: &mut TextureCache,
    dir: Option<&Path>,
    assets: &mut AssetStore,
    renderer: &mut roblox_editor_render::render::Renderer,
    device: &egui_wgpu::wgpu::Device,
    queue: &egui_wgpu::wgpu::Queue,
    wait: &mut Vec<String>,
) -> (Option<u32>, bool) {
    use roblox_editor_core::assets::SeparateSurfaceMaps;
    use roblox_editor_render::render::{self, SeparateMapInput, TexMode};

    if let Some(index) = textures.composite_index(key) {
        return (Some(index), false);
    }
    let inputs = images(base, maps);
    let tint_mask = kind == TexMode::TintMask;
    if textures.is_made_there(key, &inputs) {
        let form = Form { side, blocks: device.features().contains(egui_wgpu::wgpu::Features::TEXTURE_COMPRESSION_BC) };
        let composed = there(textures, key, &inputs, base.is_some(), maps, form, dir, assets, wait, &mut |c, slot, room| {
            if c.transferred == 0 {
                render::tint_mask_texture(tint_mask);
            }
            renderer.add_screen_surface(device, queue, c, slot, room)
        });
        textures.note_lowered(key, renderer.take_lowered());
        return composed.map_or((None, false), |c| (c.index(), c.pending()));
    }

    if !textures.gather(key, &inputs, usize::from(base.is_some()), dir, assets, wait) {
        return (None, false);
    }
    for id in &inputs {
        textures.want_pixels(id);
    }
    let mut pending = false;
    let mut fetch = |id: &String| {
        let pixels = textures.fetch_pixels(id, dir, assets);
        if pixels.is_none() && !textures.failed(id) {
            wait.push(id.clone());
            pending = true;
        }
        pixels
    };
    let color = match base {
        Some(id) => fetch(id),
        None => Some(Arc::new(Rgba { width: 1, height: 1, pixels: vec![0; 4] })),
    };
    let px: Vec<_> = maps.iter().map(|id| id.as_ref().and_then(&mut fetch)).collect();
    let Some(color) = color else { return (None, false) };
    if pending || (base.is_none() && px.iter().all(Option::is_none)) {
        return (None, false);
    }
    let separate = renderer.supports_separate_surface_maps() && maps.len() <= 4;
    let base = base.map(String::as_str);
    let mut channels = None;
    if separate {
        textures.follow_separate_surface(key, base, maps, tint_mask);
        channels = Some(SeparateSurfaceMaps {
            color_key: base.map(str::to_owned),
            emissive_key: maps.get(3).cloned().flatten(),
            normal_key: maps.first().cloned().flatten(),
            normal: px.first().cloned().flatten(),
            roughness_key: maps.get(1).cloned().flatten(),
            roughness: px.get(1).cloned().flatten(),
            metalness_key: maps.get(2).cloned().flatten(),
            metalness: px.get(2).cloned().flatten(),
            has_editable: inputs.iter().any(|id| roblox_editor_core::editable_source::image_key(id).is_some()),
        });
    } else {
        textures.follow_surface(key, base, maps);
    }
    let limit = renderer.texture_max_dim();
    let composed = textures.composite(
        key,
        &inputs,
        move || {
            let color = Arc::unwrap_or_clone(color);
            if channels.is_some() {
                let mut c = Composite::new(color);
                c.mask = px.get(3).cloned().flatten();
                c.separate = channels;
                Some(c)
            } else {
                let (w, h) = crate::game_view::surface_pack_size(&px, limit);
                Some(crate::game_view::surface_composite(color, &px, w, h))
            }
        },
        &mut |c, slot| {
            render::reuse_texture_slot(slot);
            render::tint_mask_texture(tint_mask);
            if let Some(sep) = &c.separate {
                fn input<'a>(key: Option<&'a str>, image: &'a Rgba) -> SeparateMapInput<'a> {
                    SeparateMapInput {
                        key,
                        width: image.width,
                        height: image.height,
                        rgba: &image.pixels,
                        editable: key.and_then(roblox_editor_core::editable_source::image_key).is_some(),
                    }
                }
                renderer.add_texture_separate_surface(
                    device, queue,
                    input(sep.color_key.as_deref(), &c.image),
                    c.mask.as_ref().map(|im| input(sep.emissive_key.as_deref(), im)),
                    sep.normal.as_ref().map(|im| input(sep.normal_key.as_deref(), im)),
                    sep.roughness.as_ref().map(|im| input(sep.roughness_key.as_deref(), im)),
                    sep.metalness.as_ref().map(|im| input(sep.metalness_key.as_deref(), im)),
                    sep.has_editable,
                )
            } else {
                renderer.add_texture_surface(
                    device, queue, c.image.width, c.image.height, &c.image.pixels,
                    c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                    c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice())),
                )
            }
        },
    );
    if !composed.pending() {
        textures.release_pixels(inputs);
    }
    (composed.index(), composed.pending())
}

/// What the graphics card is to get of a surface: no side longer than `side`, and
/// with `blocks` a colour map whose file is in 4x4 blocks in blocks again.
#[derive(Clone, Copy)]
struct Form {
    side: u32,
    blocks: bool,
}

impl Form {
    /// The side of a colour map of `w` by `h` when it is drawn.
    fn cut(self, (mut w, mut h): (u32, u32)) -> (u32, u32) {
        while w.max(h) > self.side.max(1) {
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        (w, h)
    }

    /// The colour map in `file`, when it is drawn in blocks.
    fn in_blocks(self, file: Option<&[u8]>) -> Option<texture::BlockPicture<'_>> {
        let picture = file.filter(|_| self.blocks).and_then(texture::block_picture)?;
        let (w, h) = self.cut((picture.width, picture.height));
        texture_blocks::whole(w, h).then_some(picture)
    }
}

/// The surface `key`, made by a decode worker; None while a file is on its way.
#[allow(clippy::too_many_arguments)]
fn there(
    textures: &mut TextureCache,
    key: &str,
    inputs: &[&str],
    has_base: bool,
    maps: &[Option<String>],
    form: Form,
    dir: Option<&Path>,
    assets: &mut AssetStore,
    wait: &mut Vec<String>,
    upload: &mut SurfaceUpload,
) -> Option<Composed> {
    #[cfg(target_arch = "wasm32")]
    {
        let present: Vec<bool> = std::iter::once(has_base).chain(maps.iter().map(Option::is_some)).collect();
        let sized = present.clone();
        let job = (roblox_editor_core::offload::kind::PART_SURFACE, form.side);
        textures.composite_there(
            key, inputs, has_base, job,
            move |files| answer_bytes(&sized, files, form), move |files| request(&present, files, form.blocks),
            |bytes| read_maps(bytes.length() as usize, |range| {
                bytes.subarray(range.start as u32, range.end as u32).to_vec()
            }),
            dir, assets, wait, upload,
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let present: Vec<bool> = std::iter::once(has_base).chain(maps.iter().map(Option::is_some)).collect();
        let make = move |files: &[Arc<Vec<u8>>]| {
            let mut given = files.iter();
            let files: Vec<_> = present.iter().map(|&there| if there { given.next().map(|file| file.as_slice()) } else { None }).collect();
            compose(&files, form)
        };
        textures.composite_from_files(key, inputs, form.side, make, dir, assets, wait, upload)
    }
}

/// What an answer takes, from the sizes in the files: colour and packed map with
/// their mips, and the mask.
#[cfg(any(test, target_arch = "wasm32"))]
fn answer_bytes(present: &[bool], files: &[Arc<Vec<u8>>], form: Form) -> usize {
    let blocks = present[0] && files.first().is_some_and(|file| form.in_blocks(Some(file.as_slice())).is_some());
    let mut files = files.iter();
    let sizes: Vec<_> = present.iter().map(|&there| if there { files.next().map(|file| texture::size(file).unwrap_or((1024, 1024))) } else { None }).collect();
    let chain = |size: (u32, u32)| {
        let (w, h) = form.cut(size);
        chain_bytes(w, h).unwrap_or(0)
    };
    let colour = |size: (u32, u32)| {
        let (w, h) = form.cut(size);
        if blocks { texture_blocks::Format::Bc7.chain_bytes(w, h) } else { chain(size) }
    };
    let emission = sizes.get(4).copied().flatten();
    let mask = if let Some(&occlusion) = sizes.get(5) {
        Some(crate::game_view::mask_layout(emission, occlusion).0)
    } else {
        emission
    };
    // compose omits the pack for colour alone. Its pack_size result
    // already has the final dimensions, including the shader minimum.
    let packed = if sizes.len() == 1 {
        0
    } else {
        let (w, h) = pack_size(sizes.iter().skip(1).take(3).flatten().copied(), form.side);
        chain_bytes(w, h).unwrap_or(0)
    };
    colour(sizes.first().copied().flatten().unwrap_or((1, 1))) + packed + mask.map_or(0, chain)
}

/// The job: whether colours may be in blocks, for the colour map and each other map
/// whether it is there, and the files.
#[cfg(any(test, target_arch = "wasm32"))]
fn request(present: &[bool], files: &[Arc<Vec<u8>>], blocks: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(files.iter().map(|file| file.len()).sum::<usize>() + present.len() * 8 + 8);
    out.extend_from_slice(&u32::from(blocks).to_le_bytes());
    out.extend_from_slice(&(present.len() as u32).to_le_bytes());
    let mut files = files.iter();
    for &there in present {
        let file = if there { files.next() } else { None };
        out.extend_from_slice(&u32::from(file.is_some()).to_le_bytes());
        let file = file.map_or(&[][..], |file| file.as_slice());
        out.extend_from_slice(&(file.len() as u32).to_le_bytes());
        out.extend_from_slice(file);
    }
    out
}

/// The levels of `chain` that are uploaded when no side may be longer than `side`
/// (render.rs `downscale_mip_chain`).
fn within(mut w: u32, mut h: u32, mut chain: Vec<u8>, side: u32) -> (u32, u32, Vec<u8>) {
    let mut from = 0;
    while w.max(h) > side.max(1) {
        from += w as usize * h as usize * 4;
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    if from > 0 {
        // Do not retain the entire decoded 4K allocation in a distant surface's queue.
        chain = chain.split_off(from);
    }
    (w, h, chain)
}

/// A surface from the files of its colour map, NormalMap, RoughnessMap, MetalnessMap,
/// emissive mask and, when there is a sixth, occlusion map, with no side longer than
/// `side`. Each of the three pictures it is drawn from unpacks one image at a time,
/// and keeps of it only what is drawn.
fn compose(files: &[Option<&[u8]>], form: Form) -> Result<Composite, String> {
    let side = form.side;
    let decoded = |at: usize| files.get(at).copied().flatten().map(|file| {
        // This job already has a screen and memory budget. The UI thumbnail
        // limit would also make the decoded normal map disagree with its header.
        texture::decode_with_orig_size(file, 0).map(|(image, _)| image)
    }).transpose();
    let colour = || -> Result<_, String> {
        let base = decoded(0)?.unwrap_or(Rgba { width: 1, height: 1, pixels: vec![0; 4] });
        let (w, h) = (base.width.max(1), base.height.max(1));
        let chain = texture::mip_chain(w, h, &base.pixels);
        drop(base);
        let (width, height, pixels) = within(w, h, chain, side);
        let Some(file) = form.in_blocks(files[0]) else { return Ok((width, height, pixels, false)) };
        let first = file.bc1.filter(|_| (width, height) == (w, h));
        let blocks = texture_blocks::colour(width, height, &pixels, first, texture::frame_threads())?;
        Ok((width, height, blocks.bytes, true))
    };
    let relief = || -> Result<_, String> {
        if files.len() == 1 {
            return Ok(None);
        }
        let sizes: Vec<_> = files.iter().skip(1).take(3).flatten().map(|file| texture::size(file)).collect::<Option<_>>().ok_or("surface: a map of unknown size")?;
        let (w, h) = pack_size(sizes.iter().copied(), side);
        let mut packed = flat_surface_maps(w, h);
        let mut sizes = sizes.into_iter();
        for k in 0..3 {
            if let Some(map) = decoded(k + 1)? {
                if sizes.next() != Some((map.width, map.height)) {
                    return Err("surface: a map isn't its size".into());
                }
                pack_surface_map(&mut packed, w, h, k, &map);
            }
        }
        Ok(Some((w, h, texture::data_mip_chain(w, h, &packed))))
    };
    let glow = || -> Result<_, String> {
        let mut mask = decoded(4)?;
        if files.len() > 5 {
            mask = Some(mask_with_occlusion(mask.as_ref(), decoded(5)?.as_ref()));
        }
        Ok(mask.map(|mask| Arc::new(mask_chain(mask, side))))
    };
    let (colour, relief, glow) = if texture::frame_threads() > 1 {
        std::thread::scope(|scope| {
            let (relief, glow) = (scope.spawn(relief), scope.spawn(glow));
            let colour = colour();
            let ended = |e| std::panic::resume_unwind(e);
            (colour, relief.join().unwrap_or_else(ended), glow.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
        })
    } else {
        (colour(), relief(), glow())
    };
    let (width, height, pixels, blocks) = colour?;
    Ok(Composite { image: Rgba { width, height, pixels }, blocks, mips: None, mask: glow?, packed: relief?, separate: None, waiting: None, transferred: 0 })
}

/// Build the complete mask on the same worker as the other maps.
fn mask_chain(image: Rgba, side: u32) -> Rgba {
    let (w, h) = (image.width.max(1), image.height.max(1));
    let chain = texture::data_mip_chain(w, h, &image.pixels);
    drop(image);
    let (width, height, pixels) = within(w, h, chain, side);
    Rgba { width, height, pixels }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn chain_bytes(mut w: u32, mut h: u32) -> Option<usize> {
    if w == 0 && h == 0 { return Some(0); }
    let mut bytes = 0usize;
    while w != 0 && h != 0 {
        bytes = bytes.checked_add((w as usize).checked_mul(h as usize)?.checked_mul(4)?)?;
        if w == 1 && h == 1 { return Some(bytes); }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    None
}

/// The decode worker's side. One image is unpacked at a time, so the worker's own
/// memory stays small too. An image that does not decode fails the job.
pub fn made(request: &[u8], side: u32) -> Result<Vec<u8>, String> {
    let mut from = Reader::new(request);
    let blocks = from.u32()? != 0;
    let count = from.u32()?;
    if !(1..=6).contains(&count) {
        return Err("surface: damaged request".into());
    }
    let mut files = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let there = from.u32()? != 0;
        let file = from.bytes()?;
        files.push(there.then_some(file));
    }
    let Composite { image: Rgba { width: w, height: h, pixels: mut out }, blocks, mask, packed, .. } = compose(&files, Form { side, blocks })?;
    let (pw, ph, packed) = packed.unwrap_or_default();

    // The page reads the sizes first, then copies each chain from its own
    // range in this one transferable buffer.
    let words = [u32::from(blocks), w, h, out.len() as u32, pw, ph, packed.len() as u32, mask.as_ref().map_or(0, |m| m.width), mask.as_ref().map_or(0, |m| m.height)];
    out.reserve_exact(packed.len() + mask.as_ref().map_or(0, |m| m.pixels.len()) + TRAILER);
    out.extend_from_slice(&packed);
    if let Some(mask) = mask {
        out.extend_from_slice(&mask.pixels);
    }
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    Ok(out)
}

/// The sizes at the end of an answer.
const TRAILER: usize = 9 * 4;

/// Read the trailer before allocating the maps. The browser already owns
/// the reply, so a combined Wasm copy would duplicate the other chains
/// while splitting them off the colour map. A bad reply falls back locally.
#[cfg(any(test, target_arch = "wasm32"))]
fn read_maps(len: usize, mut copy: impl FnMut(std::ops::Range<usize>) -> Vec<u8>) -> Option<Composite> {
    let end = len.checked_sub(TRAILER)?;
    let trailer = copy(end..len);
    let mut words = [0u32; 9];
    for (word, b) in words.iter_mut().zip(trailer.chunks_exact(4)) {
        *word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    let [blocks, w, h, colour, pw, ph, packed, mw, mh] = words;
    let blocks = blocks != 0;
    let (colour, packed) = (colour as usize, packed as usize);
    let mask = chain_bytes(mw, mh)?;
    let split = colour.checked_add(packed)?;
    let whole = if blocks { texture_blocks::Format::Bc7.chain_bytes(w, h) } else { chain_bytes(w, h)? };
    if colour == 0 || whole != colour || chain_bytes(pw, ph)? != packed || split.checked_add(mask)? != end {
        return None;
    }
    let image = Rgba { width: w, height: h, pixels: copy(0..colour) };
    let packed = (packed > 0).then(|| (pw, ph, copy(colour..split)));
    let mask = (mask > 0).then(|| Arc::new(Rgba { width: mw, height: mh, pixels: copy(split..end) }));
    Some(Composite { image, blocks, mips: None, mask, packed, separate: None, waiting: None, transferred: 0 })
}

#[cfg(test)]
#[test]
fn surface_chains_cross_into_wasm_once_and_only_after_validation() {
    let ranges = |words: [u32; 8], valid: bool| {
        let mut bytes: Vec<u8> = (0..28).collect();
        bytes.extend([0].into_iter().chain(words).flat_map(u32::to_le_bytes));
        let mut copied = Vec::new();
        let result = read_maps(bytes.len(), |range| {
            copied.push(range.clone());
            bytes[range].to_vec()
        });
        assert_eq!(result.is_some(), valid);
        copied
    };
    assert_eq!(ranges([2, 2, 20, 1, 1, 4, 1, 1], true), [28..64, 0..20, 20..24, 24..28]);
    // A bad split can still add up to the correct total size.
    for words in [[2, 2, 16, 1, 1, 8, 1, 1], [2, 2, 20, 2, 1, 4, 1, 1], [0, 0, 0, 2, 2, 20, 1, 1]] {
        assert_eq!(ranges(words, false), [28..64]);
    }
    assert!(read_maps(TRAILER - 1, |_| panic!("read a truncated trailer")).is_none());
}

/// A decode worker makes exactly the surface made here, cut to the side that is
/// uploaded, and refuses one whose map does not decode.
#[cfg(test)]
#[test]
fn a_worker_makes_the_same_surface() {
    use crate::game_view::{surface_composite, surface_pack_size};
    let read = |bytes: Vec<u8>| read_maps(bytes.len(), |range| bytes[range].to_vec());
    let png = |w: u32, h: u32, seed: u32| {
        let picture = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 7 + seed) as u8, (y * 11) as u8, (x * y + seed) as u8, 255 - (x + seed) as u8]));
        let mut file = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut file, image::ImageFormat::Png).unwrap();
        Arc::new(file.into_inner())
    };
    let base = png(32, 16, 1);
    let maps = [Some(png(16, 16, 2)), None, Some(png(8, 8, 3)), Some(png(4, 4, 4)), Some(png(8, 4, 5))];
    let pixels = |file: &Arc<Vec<u8>>| texture::decode(file).unwrap();
    for count in [4, 5] {
        let maps = &maps[..count];
        let present: Vec<bool> = std::iter::once(true).chain(maps.iter().map(Option::is_some)).collect();
        let files: Vec<_> = std::iter::once(base.clone()).chain(maps.iter().flatten().cloned()).collect();
        let decoded: Vec<_> = maps.iter().map(|file| file.as_ref().map(|file| Arc::new(pixels(file)))).collect();
        for side in [u32::MAX, 8] {
            let form = Form { side, blocks: true };
            let (w, h) = surface_pack_size(&decoded, side);
            let here = surface_composite(pixels(&base), &decoded, w, h);
            let there = read(made(&request(&present, &files, true), side).unwrap()).unwrap();
            let (width, height, chain) = within(32, 16, here.mips.clone().unwrap(), side);
            assert_eq!((there.image.width, there.image.height), (width, height));
            assert_eq!(there.image.pixels, chain);
            assert_eq!(there.packed, here.packed);
            let bytes = there.image.pixels.len() + there.packed.as_ref().map_or(0, |p| p.2.len()) + there.mask.as_ref().map_or(0, |m| m.pixels.len());
            assert_eq!(answer_bytes(&present, &files, form), bytes);
            let reference = here.mask.map(|m| mask_chain(Arc::unwrap_or_clone(m), side));
            let bytes = |m: Rgba| (m.width, m.height, m.pixels);
            assert!(there.mask.as_ref().is_none_or(|m| m.width.max(m.height) <= side));
            assert_eq!(there.mask.map(Arc::unwrap_or_clone).map(bytes), reference.map(bytes));
        }
    }
    let files = [png(8, 2, 1), png(4, 4, 2)];
    for (present, inputs) in [
        (&[true][..], &files[..1]),
        (&[false, false, false, false, true, true][..], &files[..]),
    ] {
        for side in [u32::MAX, 4, 1] {
            let answer = made(&request(present, inputs, true), side).unwrap();
            assert_eq!(answer_bytes(present, inputs, Form { side, blocks: true }), answer.len() - TRAILER);
            assert!(read(answer).is_some());
        }
    }
    let broken = [base, Arc::new(vec![1, 2, 3])];
    assert!(made(&request(&[true, true, false, false, false], &broken, true), 64).is_err());
    assert!(read(vec![0; 40]).is_none());
}

/// Only a colour map whose file is in blocks goes to the card in blocks, at every
/// size it is drawn at. Its other maps stay as they are.
#[cfg(test)]
#[test]
fn a_colour_map_in_blocks_stays_in_blocks() {
    use texture_blocks::Format::Bc7;
    let dds = |w: u32, h: u32, kind: &[u8; 4], block: usize| {
        let mut file = vec![0; 128];
        file[..4].copy_from_slice(b"DDS ");
        for (at, word) in [(4, 124), (12, h), (16, w), (80, 4)] {
            file[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        file[84..88].copy_from_slice(kind);
        file.extend((0..w.div_ceil(4) as usize * h.div_ceil(4) as usize * block).map(|i| (i * 37 % 251) as u8));
        Arc::new(file)
    };
    let normal = dds(16, 16, b"ATI2", 16);
    for (colour, blocks, side, size) in [
        (dds(64, 32, b"DXT1", 8), true, 4096, Some((64, 32))),
        (dds(64, 32, b"DXT5", 16), true, 16, Some((16, 8))),
        (dds(64, 32, b"DXT1", 8), true, 4, None),
        (dds(48, 32, b"DXT1", 8), true, 4096, None),
        (dds(64, 32, b"DXT1", 8), false, 4096, None),
    ] {
        let (present, files) = ([true, true], [colour, normal.clone()]);
        let answer = made(&request(&present, &files, blocks), side).unwrap();
        assert_eq!(answer_bytes(&present, &files, Form { side, blocks }), answer.len() - TRAILER);
        let drawn = read_maps(answer.len(), |range| answer[range].to_vec()).unwrap();
        let plain = compose(&[Some(&files[0]), Some(&files[1])], Form { side, blocks: false }).unwrap();
        assert_eq!(drawn.blocks, size.is_some());
        assert_eq!(drawn.packed, plain.packed);
        if let Some((w, h)) = size {
            assert_eq!((drawn.image.width, drawn.image.height, drawn.image.pixels.len()), (w, h, Bc7.chain_bytes(w, h)));
        } else {
            assert_eq!(drawn.image.pixels, plain.image.pixels);
        }
    }
}
