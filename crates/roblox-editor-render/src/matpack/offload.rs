//! A material's layers made on a decode worker of the browser: decoded, sized and with
//! their mips, which at 1024² takes longer than several frames.
use super::{layer_image, layer_size, local_materials, pack_layers, preview, Held, Maps, Pixels, TERRAIN_BIT};
use roblox_editor_core::offload::{kind, run, Outcome, Reader, Slot, Writer};
use std::sync::Arc;

/// What the layers are made of.
pub(super) enum Source {
    /// One of Roblox's own materials as the page handed it over.
    Content(Arc<Vec<u8>>),
    /// A place's own material: the files of its colour, normal, roughness, metalness,
    /// height and glow.
    Files([Option<Arc<Vec<u8>>>; 6]),
    /// Our own drawing of a material that is not there.
    Drawn,
}

impl Source {
    /// A material without its colour's file is not made; one without another file is,
    /// where the place is all there is (a snapshot may lack some).
    pub(super) fn files(ids: [Option<u64>; 6]) -> Result<Source, String> {
        let mut files = [const { None }; 6];
        for (at, id) in ids.iter().enumerate() {
            let Some(id) = id else { continue };
            files[at] = match roblox_editor_core::assets::public_cached(*id) {
                Err(_) if at > 0 && files[0].is_some() && roblox_editor_core::offline::enabled() => None,
                file => Some(file?),
            };
        }
        Ok(Source::Files(files))
    }

    fn make(&self, pack: u64, color: u32) -> Result<([bool; 5], Pixels), String> {
        let (found, mut layers) = match self {
            Source::Content(content) => preview::decode(pack & !(TERRAIN_BIT | roblox_editor_core::texture_pack::ACR_BIT), content)?,
            Source::Files(files) => {
                let mut maps = [const { None }; 6];
                for (at, file) in files.iter().enumerate() {
                    let Some(file) = file else { continue };
                    maps[at] = match layer_image(pack, file) {
                        Err(_) if at > 0 && maps[0].is_some() => None,
                        map => Some(map?),
                    };
                }
                pack_layers(maps, color)
            }
            Source::Drawn => return local_materials::drawn(pack, color),
        };
        if pack & TERRAIN_BIT != 0 {
            layers.show_terrain();
        }
        Ok((found, layers))
    }

    fn write(&self, pack: u64, color: u32) -> Vec<u8> {
        let mut out = Writer::default();
        out.list(&[pack as u32, (pack >> 32) as u32, color]);
        match self {
            Source::Content(content) => {
                out.u32(0);
                out.bytes(content);
            }
            Source::Files(files) => {
                out.u32(1);
                for file in files {
                    out.u32(u32::from(file.is_some()));
                    out.bytes(file.as_ref().map_or(&[], |file| file.as_slice()));
                }
            }
            Source::Drawn => out.u32(2),
        }
        out.0
    }

    fn read(from: &mut Reader) -> Result<Source, String> {
        Ok(match from.u32()? {
            0 => Source::Content(Arc::new(from.bytes()?.to_vec())),
            1 => {
                let mut files = [const { None }; 6];
                for file in &mut files {
                    let there = from.u32()? != 0;
                    let bytes = from.bytes()?;
                    *file = there.then(|| Arc::new(bytes.to_vec()));
                }
                Source::Files(files)
            }
            _ => Source::Drawn,
        })
    }
}

/// A material's maps, on a decode worker; here if there is none.
pub(super) async fn maps(source: Source, pack: u64, color: u32) -> Result<Maps, String> {
    let _slot = Slot::acquire().await;
    let (found, layers) = match run(kind::MATERIAL, &source.write(pack, color), layer_size()).await {
        Outcome::Done(answer) => made(&answer)?,
        Outcome::Failed(error) => return Err(error),
        Outcome::Unavailable | Outcome::Died => source.make(pack, color)?,
    };
    Ok(Maps::new(pack, found, color, layers))
}

/// The decode worker's side of [`maps`].
pub(crate) fn offloaded(request: &[u8], side: u32) -> Result<Vec<u8>, String> {
    super::set_layer_size(side.clamp(1, 4096));
    let mut from = Reader::new(request);
    let [low, high, color]: [u32; 3] = from.list()?.try_into().map_err(|_| "material: damaged request")?;
    let (found, layers) = Source::read(&mut from)?.make(u64::from(high) << 32 | u64::from(low), color)?;
    let mut out = Writer(Vec::with_capacity(layers.albedo.len() * 3));
    out.list(&found.map(u32::from));
    for map in [&layers.albedo, &layers.surface, &layers.height, &layers.emission_tint] {
        out.bytes(map);
    }
    Ok(out.0)
}

fn made(answer: &[u8]) -> Result<([bool; 5], Pixels), String> {
    let mut from = Reader::new(answer);
    let found: [u32; 5] = from.list()?.try_into().map_err(|_| "material: damaged answer")?;
    let mut map = || from.bytes().map(<[u8]>::to_vec);
    let layers = Pixels {
        size: layer_size(),
        size_y: layer_size(),
        source_maps: None,
        albedo: map()?,
        surface: map()?,
        height: map()?,
        emission_tint: map()?,
        emissive: None,
        _held: Held::new(),
    };
    Ok((found.map(|found| found != 0), layers))
}
