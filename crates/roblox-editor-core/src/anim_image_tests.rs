use super::*;
use std::io::Write;

fn gif_of(frames: &[([u8; 4], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = image::codecs::gif::GifEncoder::new(&mut out);
    for (c, ms) in frames {
        let picture = image::RgbaImage::from_pixel(6, 4, image::Rgba(*c));
        e.encode_frame(image::Frame::from_parts(picture, 0, 0, image::Delay::from_numer_denom_ms(*ms, 1))).unwrap();
    }
    drop(e);
    out
}

fn pixel(a: &AnimatedImage, frame: usize, x: u32, y: u32) -> [u8; 4] {
    let f = &a.frames[frame];
    let sheet = image::load_from_memory(&a.sheets[f.sheet]).unwrap().into_rgba8();
    sheet.get_pixel(f.offset[0] as u32 + x, f.offset[1] as u32 + y).0
}

#[test]
fn a_gif_is_one_default_clip_with_its_timing() {
    let a = decode(&gif_of(&[([255, 0, 0, 255], 200), ([0, 255, 0, 255], 400), ([0, 0, 255, 255], 0)])).unwrap();
    assert_eq!((a.size, a.frames.len(), a.sheets.len()), ([6, 4], 3, 1));
    assert_eq!(a.clips.len(), 1);
    let c = &a.clips[0];
    assert_eq!(c.name, "default");
    assert!((c.length() - 0.7).abs() < 1e-5, "{}", c.length());
    assert_eq!([0.0, 0.19, 0.2, 0.59, 0.6, 5.0].map(|t| c.at(t)), [0, 0, 1, 1, 2, 2]);
    assert!((c.start(2) - 0.6).abs() < 1e-6);
    assert_eq!(pixel(&a, 0, 5, 3), [255, 0, 0, 255]);
    assert_eq!(pixel(&a, 1, 0, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(&a, 2, 3, 2), [0, 0, 255, 255]);
}

fn zlib(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

fn chunk(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u32 + 6).to_le_bytes().to_vec();
    out.extend(kind.to_le_bytes());
    out.extend(body);
    out
}

fn text(s: &str) -> Vec<u8> {
    let mut out = (s.len() as u16).to_le_bytes().to_vec();
    out.extend(s.as_bytes());
    out
}

fn layer(flags: u16, kind: u16, level: u16, opacity: u8) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [flags, kind, level, 0, 0, 0] {
        b.extend(v.to_le_bytes());
    }
    b.extend([opacity, 0, 0, 0]);
    b.extend(text("layer"));
    chunk(0x2004, &b)
}

fn cel(layer: u16, x: i16, y: i16, kind: u16, rest: &[u8]) -> Vec<u8> {
    let mut b = layer.to_le_bytes().to_vec();
    b.extend(x.to_le_bytes());
    b.extend(y.to_le_bytes());
    b.push(255);
    b.extend(kind.to_le_bytes());
    b.extend([0; 7]);
    b.extend(rest);
    chunk(0x2005, &b)
}

fn square(w: u16, h: u16, c: [u8; 4]) -> Vec<u8> {
    let mut b = w.to_le_bytes().to_vec();
    b.extend(h.to_le_bytes());
    b.extend(zlib(&c.repeat(w as usize * h as usize)));
    b
}

fn aseprite_of(frames: &[(u16, Vec<Vec<u8>>)]) -> Vec<u8> {
    let mut out = vec![0u8; 128];
    out[4..6].copy_from_slice(&0xA5E0u16.to_le_bytes());
    out[6..8].copy_from_slice(&(frames.len() as u16).to_le_bytes());
    out[8] = 4;
    out[10] = 4;
    out[12] = 32;
    out[14] = 1;
    for (ms, chunks) in frames {
        let body: Vec<u8> = chunks.concat();
        out.extend((body.len() as u32 + 16).to_le_bytes());
        out.extend(0xF1FAu16.to_le_bytes());
        out.extend((chunks.len() as u16).to_le_bytes());
        out.extend(ms.to_le_bytes());
        out.extend([0; 2]);
        out.extend((chunks.len() as u32).to_le_bytes());
        out.extend(body);
    }
    out
}

/// Tags become clips; layers, hidden groups, opacity, offsets and linked cels
/// are drawn.
#[test]
fn an_aseprite_file_has_a_clip_for_each_tag() {
    let mut tags = 2u16.to_le_bytes().to_vec();
    tags.extend([0; 8]);
    for (from, to, way, name) in [(0u16, 1u16, 0u8, "Walk"), (0, 2, 2, "Sway")] {
        tags.extend(from.to_le_bytes());
        tags.extend(to.to_le_bytes());
        tags.push(way);
        tags.extend([0; 12]);
        tags.extend(text(name));
    }
    let red = [255, 0, 0, 255];
    let white = [255, 255, 255, 255];
    let file = aseprite_of(&[
        (
            100,
            vec![
                layer(1, 0, 0, 255),
                layer(0, 1, 0, 255), // a hidden group ...
                layer(1, 0, 1, 255), // ... and the layer in it
                layer(1, 0, 0, 128),
                chunk(0x2018, &tags),
                cel(0, 0, 0, 2, &square(4, 4, red)),
                cel(2, 0, 0, 2, &square(4, 4, white)),
            ],
        ),
        (250, vec![cel(0, 0, 0, 1, &0u16.to_le_bytes()), cel(3, 2, -1, 2, &square(2, 2, white))]),
        (300, vec![]),
    ]);
    let a = decode(&file).unwrap();
    assert_eq!(a.clips.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Walk", "Sway", "default"]);
    assert_eq!(a.clips[0].frames, [(0, 0.1), (1, 0.25)]);
    assert_eq!(a.clips[1].frames.iter().map(|f| f.0).collect::<Vec<_>>(), [0, 1, 2, 1]);
    assert_eq!(a.clips[2].frames.len(), 3);
    assert_eq!(pixel(&a, 0, 1, 1), red, "the hidden group's layer is not drawn");
    assert_eq!(pixel(&a, 1, 0, 0), red, "the linked cel");
    assert_eq!(pixel(&a, 1, 3, 0), [255, 128, 128, 255], "half white over red");
    assert_eq!(pixel(&a, 1, 3, 1), red, "outside the moved cel");
    assert_eq!(pixel(&a, 2, 0, 0), [0; 4]);
}

#[test]
fn broken_files_are_refused() {
    assert!(decode(b"\x89PNG").is_err());
    let good = aseprite_of(&[(100, vec![layer(1, 0, 0, 255), cel(0, 0, 0, 2, &square(4, 4, [9; 4]))])]);
    assert!(decode(&good).is_ok());
    for cut in 0..good.len() {
        assert!(decode(&good[..cut]).is_err(), "cut at {cut}");
    }
    let mut many = good.clone();
    many[6..8].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(decode(&many).is_err());
    let gif = gif_of(&[([1, 2, 3, 255], 100)]);
    assert!(decode(&gif[..20]).is_err());
}

/// An AnimationPlayer keeps what was set on it through both file formats.
#[test]
fn a_player_saves_and_loads() {
    use rbx_dom_weak::{types::{Content, Variant}, InstanceBuilder, WeakDom};
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let player = InstanceBuilder::new("AnimationPlayer")
        .with_name("Walk")
        .with_property("AnimationContent", Content::from_uri("rbxassetid://12"))
        .with_property("Speed", -0.5f32)
        .with_property("Loop", false)
        .with_property("Track", "Run");
    let r = dom.insert(dom.root_ref(), player);
    let (mut xml, mut binary) = (Vec::new(), Vec::new());
    crate::doc::xml_to_writer(&dom, &[r], &mut xml).unwrap();
    crate::doc::binary_to_writer(&mut binary, &dom, &[r]).unwrap();
    for file in [xml, binary] {
        let loaded = crate::doc::Document::decode(&file).unwrap();
        let p = loaded.descendants().find(|i| i.class == "AnimationPlayer").unwrap();
        assert_eq!(p.name, "Walk");
        for (key, want) in &dom.get_by_ref(r).unwrap().properties {
            assert_eq!(p.properties.get(key), Some(want), "{key}");
        }
        assert_eq!(p.properties.get(&"Speed".into()), Some(&Variant::Float32(-0.5)));
    }
}
