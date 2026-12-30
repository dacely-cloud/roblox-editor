//! AssetService:ComposeDecalAsync: up to eight layers of texture maps
//! flattened, bottom to top, into one set of maps on a Decal. The color map's
//! alpha blends a layer's every map; a map that a layer leaves out keeps what
//! lies below. Estimates, as Roblox publishes no more than that: the blending
//! is source-over on the stored values, the result has the size of the
//! largest texture of its kind (smaller ones are stretched over it), and
//! where no layer has a map it is a flat, matt, non-metal surface.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use rbx_dom_weak::types::Content;
use roblox_editor_core::texture::Rgba;

use super::*;
use crate::runtime::editable;

const MAX_LAYERS: usize = 8;

/// A layer's key, the Decal's property, and the map where nothing covers it.
const MAPS: [(&str, &str, [u8; 3]); 4] = [
    ("ColorMap", "TextureContent", [255; 3]),
    ("NormalMap", "NormalMapContent", [128, 128, 255]),
    ("MetalnessMap", "MetalnessMapContent", [0; 3]),
    ("RoughnessMap", "RoughnessMapContent", [255; 3]),
];

type Layer = [Option<String>; MAPS.len()];
type Composed = [Option<Vec<u8>>; MAPS.len()];

static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct Jobs {
    pending: HashMap<u64, (Ref, Receiver<Result<Composed, String>>)>,
    ids: Vec<String>,
}

impl Drop for Jobs {
    fn drop(&mut self) {
        for id in &self.ids {
            roblox_editor_core::assets::unregister_generated(id);
        }
    }
}

/// The colour (0..255) and alpha (0..1) of `t` at (x, y) of a `w` x `h` image.
fn sample(t: &Rgba, x: u32, y: u32, w: u32, h: u32) -> [f32; 4] {
    let texel = |x: u32, y: u32| {
        let i = (y as usize * t.width as usize + x as usize) * 4;
        [t.pixels[i], t.pixels[i + 1], t.pixels[i + 2], t.pixels[i + 3]].map(f32::from)
    };
    if (t.width, t.height) == (w, h) {
        let [r, g, b, a] = texel(x, y);
        return [r, g, b, a / 255.0];
    }
    let at = |i: u32, n: u32, size: u32| {
        let p = ((i as f32 + 0.5) * size as f32 / n as f32 - 0.5).clamp(0.0, (size - 1) as f32);
        (p as u32, (p as u32 + 1).min(size - 1), p.fract())
    };
    let ((x0, x1, fx), (y0, y1, fy)) = (at(x, w, t.width), at(y, h, t.height));
    let (a, b, c, d) = (texel(x0, y0), texel(x1, y0), texel(x0, y1), texel(x1, y1));
    let mut out = [0.0; 4];
    for (i, o) in out.iter_mut().enumerate() {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        *o = top + (bottom - top) * fy;
    }
    out[3] /= 255.0;
    out
}

/// Flattens the layers' (color map, map) pairs. A color map keeps its alpha;
/// any other map is opaque over `empty`.
fn flatten(layers: &[(&Rgba, &Rgba)], empty: [u8; 3], color: bool) -> Option<Rgba> {
    let width = layers.iter().map(|(_, m)| m.width).max()?;
    let height = layers.iter().map(|(_, m)| m.height).max()?;
    if layers.iter().any(|(c, m)| c.width.min(c.height).min(m.width).min(m.height) == 0) {
        return None;
    }
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let (mut value, mut covered) = ([0.0f32; 3], 0.0f32);
            for (alpha, map) in layers {
                let texel = sample(map, x, y, width, height);
                let a = if color { texel[3] } else { sample(alpha, x, y, width, height)[3] };
                let below = covered * (1.0 - a);
                covered = a + below;
                if covered > 0.0 {
                    for (v, t) in value.iter_mut().zip(texel) {
                        *v = (t * a + *v * below) / covered;
                    }
                }
            }
            let mut out = [0u8; 4];
            for i in 0..3 {
                let v = if color && covered > 0.0 {
                    value[i]
                } else {
                    value[i] * covered + f32::from(empty[i]) * (1.0 - covered)
                };
                out[i] = v.round() as u8;
            }
            out[3] = if color { (covered * 255.0).round() as u8 } else { 255 };
            pixels.extend_from_slice(&out);
        }
    }
    Some(Rgba { width, height, pixels })
}

fn compose(layers: &[Layer]) -> Result<Composed, String> {
    let mut textures: HashMap<&str, Rgba> = HashMap::new();
    for uri in layers.iter().flatten().flatten() {
        if !textures.contains_key(uri.as_str()) {
            let texture = roblox_editor_core::assets::script_content_blocking(uri)
                .and_then(|bytes| roblox_editor_core::texture::decode(&bytes))
                .map_err(|e| format!("could not load {uri}: {e}"))?;
            textures.insert(uri, texture);
        }
    }
    let mut out = Composed::default();
    for (i, (_, _, empty)) in MAPS.iter().enumerate() {
        let maps: Vec<(&Rgba, &Rgba)> = layers
            .iter()
            .filter_map(|l| Some((&textures[l[0].as_deref()?], &textures[l[i].as_deref()?])))
            .collect();
        let Some(flat) = flatten(&maps, *empty, i == 0) else { continue };
        let image = image::RgbaImage::from_raw(flat.width, flat.height, flat.pixels).ok_or("the image has no size")?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        out[i] = Some(png.into_inner());
    }
    Ok(out)
}

fn read_layers(layers: &mlua::Table) -> mlua::Result<Vec<Layer>> {
    let count = layers.raw_len();
    if count == 0 || count > MAX_LAYERS {
        return Err(rt_err(format!("expected 1 to {MAX_LAYERS} layers, got {count}")));
    }
    let mut out = Vec::with_capacity(count);
    for n in 1..=count {
        let maps: mlua::Table = layers.raw_get(n).map_err(|_| rt_err(format!("layer {n} is not a dictionary")))?;
        for pair in maps.pairs::<Value, Value>() {
            let key = pair?.0.to_string()?;
            if !MAPS.iter().any(|m| m.0 == key) {
                return Err(rt_err(format!("layer {n} has an unknown key: {key}")));
            }
        }
        let mut layer = Layer::default();
        for (slot, (key, ..)) in layer.iter_mut().zip(MAPS) {
            let value: Value = maps.raw_get(key)?;
            if value.is_nil() {
                continue;
            }
            let uri = editable::content_of(&value).and_then(|c| c.as_uri().map(str::to_owned));
            *slot = Some(uri.filter(|u| !u.is_empty()).ok_or_else(|| {
                rt_err(format!("{key} of layer {n} should be the Content of a texture asset"))
            })?);
        }
        if layer[0].is_none() {
            return Err(rt_err(format!("layer {n} has no ColorMap")));
        }
        out.push(layer);
    }
    Ok(out)
}

/// Nothing while a texture is still on its way here.
fn begin(lua: &Lua, decal: Ref, layers: &mlua::Table) -> mlua::Result<Option<u64>> {
    let layers = read_layers(layers)?;
    let mut jobs = lua.app_data_mut::<Jobs>().ok_or_else(|| rt_err("no place is running"))?;
    if jobs.pending.values().any(|(d, _)| *d == decal) {
        return Err(rt_err("a call for this Decal is still in progress"));
    }
    // (each is asked for now, and not only the first)
    let coming = layers.iter().flatten().flatten().filter(|uri| roblox_editor_core::studio_vfs::coming_from_beside(uri)).count();
    if coming > 0 {
        return Ok(None);
    }
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    jobs.pending.insert(token, (decal, rx));
    drop(jobs);
    let run = move || {
        // (nobody listens once the place has ended)
        let _ = tx.send(compose(&layers));
    };
    #[cfg(target_arch = "wasm32")]
    run();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(run);
    Ok(Some(token))
}

/// True once the Decal has its maps.
fn finish(lua: &Lua, token: u64) -> mlua::Result<bool> {
    let mut jobs = lua.app_data_mut::<Jobs>().ok_or_else(|| rt_err("no place is running"))?;
    let result = match jobs.pending.get(&token).map(|(_, rx)| rx.try_recv()) {
        Some(Err(TryRecvError::Empty)) => return Ok(false),
        Some(Ok(result)) => result,
        _ => Err("the textures were not composed".to_owned()),
    };
    let Some((decal, _)) = jobs.pending.remove(&token) else { return Err(rt_err("unknown call")) };
    let maps = result.map_err(rt_err)?.map(|png| {
        let id = format!("{}decal/{}", editable::OPAQUE_PREFIX, NEXT.fetch_add(1, Ordering::Relaxed));
        png.map(|png| {
            roblox_editor_core::assets::register_generated(&id, png);
            jobs.ids.push(id.clone());
            id
        })
    });
    drop(jobs);
    if !world(lua)?.d().exists(decal) {
        return Ok(true);
    }
    for ((_, property, _), id) in MAPS.iter().zip(maps) {
        store_prop(lua, decal, property, Variant::Content(id.map_or_else(Content::none, Content::from_uri)))?;
    }
    store_prop(lua, decal, "EmissiveMaskContent", Variant::Content(Content::none()))?;
    Ok(true)
}

pub fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_app_data(Jobs::default());
    let describe = |e: mlua::Error| format!("AssetService:ComposeDecalAsync: {}", crate::runtime::describe_error(&e));
    let begin = lua.create_function(move |lua, (decal, layers): (Value, mlua::Table)| {
        let decal = opt_inst(&decal).ok_or_else(|| rt_err("Decal expected"))?;
        Ok(match begin(lua, decal, &layers) {
            Ok(token) => (token, None),
            Err(e) => (None, Some(describe(e))),
        })
    })?;
    let finish = lua.create_function(move |lua, token: u64| {
        Ok(match finish(lua, token) {
            Ok(done) => (done, None),
            Err(e) => (true, Some(describe(e))),
        })
    })?;
    lua.load(
        r#"
local begin, finish = ...
function __rs_lua_methods.ComposeDecalAsync(self, decal, layers)
    if decal == nil then error("Argument 1 missing or nil", 2) end
    if typeof(decal) ~= "Instance" or not decal:IsA("Decal") then error("Unable to cast value to Decal", 2) end
    if layers == nil then error("Argument 2 missing or nil", 2) end
    if type(layers) ~= "table" then error("Unable to cast value to Array", 2) end
    local token, err = begin(decal, layers)
    while token == nil and err == nil do
        task.wait()
        token, err = begin(decal, layers)
    end
    if err then error(err, 0) end
    local done
    repeat
        task.wait()
        done, err = finish(token)
        if err then error(err, 0) end
    until done
end
"#,
    )
    .set_name("=roblox_editor.assets_cloud.compose")
    .call((begin, finish))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: u32, h: u32, p: [u8; 4]) -> Rgba {
        Rgba { width: w, height: h, pixels: p.repeat((w * h) as usize) }
    }

    /// Red below half transparent blue; the roughness of the upper layer
    /// alone, over the matt base; sizes from the largest.
    #[test]
    fn layers_blend_by_the_color_maps_alpha() {
        let (red, blue, dark) = (flat(2, 2, [255, 0, 0, 255]), flat(1, 1, [0, 0, 255, 128]), flat(4, 4, [0, 0, 0, 255]));
        let color = flatten(&[(&red, &red), (&blue, &blue)], [255; 3], true).unwrap();
        assert_eq!((color.width, color.height), (2, 2));
        assert_eq!(color.pixels[..4], [127, 0, 128, 255]);
        let rough = flatten(&[(&blue, &dark)], [255; 3], false).unwrap();
        assert_eq!((rough.width, rough.pixels[0], rough.pixels[3]), (4, 127, 255));
        let alone = flatten(&[(&blue, &blue)], [255; 3], true).unwrap();
        assert_eq!(alone.pixels, [0, 0, 255, 128], "a see-through color is not darkened");
        assert!(flatten(&[], [0; 3], false).is_none());
    }

    #[test]
    fn a_decal_gets_the_composed_maps_and_loses_the_others() {
        let png = |p: [u8; 4]| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba(p)))
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        roblox_editor_core::assets::register_generated("rbxtemp://compose-test/red", png([255, 0, 0, 255]));
        roblox_editor_core::assets::register_generated("rbxtemp://compose-test/blue", png([0, 0, 255, 128]));
        let mut d = roblox_editor_core::doc::Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let script = d.dom.insert(sss, rbx_dom_weak::InstanceBuilder::new("Script").with_property(
            "Source",
            r#"
local s = game:GetService("AssetService")
local red, blue = Content.fromUri("rbxtemp://compose-test/red"), Content.fromUri("rbxtemp://compose-test/blue")
local d = Instance.new("Decal")
local None = Enum.ContentSourceType.None
s:ComposeDecalAsync(d, { { ColorMap = red, MetalnessMap = red } })
assert(d.MetalnessMapContent.SourceType ~= None and d.RoughnessMapContent.SourceType == None)
local first = d.TextureContent
local function fails(text, ...)
    local ok, err = pcall(s.ComposeDecalAsync, s, ...)
    assert(not ok and string.find(tostring(err), text, 1, true), tostring(err))
end
fails("1 to 8 layers", d, {})
fails("1 to 8 layers", d, table.create(9, { ColorMap = red }))
fails("layer 2 has no ColorMap", d, { { ColorMap = red }, { NormalMap = red } })
fails("unknown key", d, { { ColorMap = red, Colour = red } })
fails("could not load", d, { { ColorMap = Content.fromUri("rbxtemp://compose-test/none") } })
assert(d.TextureContent == first and d.MetalnessMapContent.SourceType ~= None, "a failed call changes nothing")
task.spawn(s.ComposeDecalAsync, s, d, { { ColorMap = red, RoughnessMap = red }, { ColorMap = blue } })
fails("still in progress", d, { { ColorMap = red } })
while d.TextureContent == first do task.wait() end
assert(d.RoughnessMapContent.SourceType ~= None)
assert(d.MetalnessMapContent.SourceType == None)
assert(d.NormalMapContent.SourceType == None)
print("COMPOSED")
"#
            .to_owned(),
        ));
        let rt = crate::runtime::Runtime::new().unwrap();
        rt.enter(crate::runtime::World::new(d, crate::runtime::RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..200 {
            rt.step(1.0 / 60.0);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let out = rt.leave().output;
        assert!(out.iter().any(|(_, t)| t.contains("COMPOSED")), "{out:?}");
    }
}
