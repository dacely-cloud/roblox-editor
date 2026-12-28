use super::*;
use crate::embedded_assets::{
    attribute,
    pack::{pack, Input, Options, SourceKind},
    text,
};
use rbx_dom_weak::{
    types::{Color3, Content},
    InstanceBuilder,
};

const MAP: u64 = 8_800_000_000_000_012;
const ORIGINAL: &str = "rbxassetid://345";

fn source(id: u64, bytes: Vec<u8>) -> Source {
    Source {
        id,
        kind: SourceKind::Texture,
        input: Input::Bytes(bytes),
        priority: 0,
        max_size: None,
    }
}

fn image(opaque: bool, alpha: bool) -> Source {
    let rgb = RgbImage::from_raw(2, 1, vec![200, 180, 160, 80, 60, 40]).unwrap();
    let mut image = DynamicImage::ImageRgb8(rgb);
    if alpha {
        let mut rgba = image.into_rgba8();
        if !opaque {
            rgba.get_pixel_mut(1, 0)[3] = 254
        }
        image = DynamicImage::ImageRgba8(rgba);
    }
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    source(MAP, out.into_inner())
}

fn surface(dom: &mut WeakDom, tint: Color3) -> Ref {
    let look = InstanceBuilder::new("SurfaceAppearance")
        .with_property("Color", Variant::Color3(tint))
        .with_property(
            "ColorMapContent",
            Variant::Content(Content::from_uri(format!("rbxassetid://{MAP}"))),
        );
    let part = InstanceBuilder::new("MeshPart")
        .with_property("MeshContent", Variant::Content(Content::from_uri("rbxassetid://123")))
        .with_property("TextureContent", Variant::Content(Content::from_uri(ORIGINAL)))
        .with_property("CanCollide", Variant::Bool(false));
    dom.insert(dom.root_ref(), part.with_child(look))
}

fn texture(dom: &WeakDom, part: Ref) -> &str {
    let properties = &dom.get_by_ref(part).unwrap().properties;
    let Variant::Content(c) = &properties[&"TextureContent".into()] else {
        panic!()
    };
    c.as_uri().unwrap()
}

fn export(dom: &mut WeakDom, sources: &[Source]) -> BTreeMap<u64, Vec<u8>> {
    let mut files = BTreeMap::new();
    let loose = write_studio_files(dom, sources.to_vec(), |file| {
        assert!(files.insert(file.id, file.bytes.clone()).is_none());
        assert_eq!(file.source_sha256, file.sha256());
        Ok(())
    })
    .unwrap();
    assert!(loose.is_empty());
    let table = dom
        .descendants()
        .find(|item| item.name == "NexaAssets" && item.class == "Folder")
        .unwrap();
    assert_eq!(table.children().len(), files.len());
    for &child in table.children() {
        let row = dom.get_by_ref(child).unwrap();
        let id = row.name.parse::<u64>().unwrap();
        assert_eq!(text(row, "Sha256"), Some(hex(&files[&id]).as_str()));
    }
    files
}

#[test]
fn preview_tints_only_the_fallback_and_repacks_without_accumulating_files() {
    let original = image(true, false);
    let tint = Color3::new(0.5, 0.25, 1.0);
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let repair = surface(&mut dom, tint);
    let other = surface(&mut dom, tint);
    let street = surface(&mut dom, Color3::new(1.0, 1.0, 1.0));
    pack(&mut dom, vec![original.clone()], &Options::default(), None).unwrap();
    let pbr = attribute(dom.get_by_ref(repair).unwrap(), "NexaPBRColor").unwrap().clone();
    let files = export(&mut dom, std::slice::from_ref(&original));
    assert_eq!(files.len(), 2);
    let preview = address::parse(texture(&dom, repair)).unwrap();
    assert_eq!(texture(&dom, repair), texture(&dom, other));
    assert_ne!(preview.id, MAP);
    assert_eq!(address::parse(texture(&dom, street)).unwrap().id, MAP);
    let pixels = image::load_from_memory(&files[&preview.id]).unwrap().into_rgb8();
    assert_eq!(pixels.as_raw(), &[100, 45, 160, 40, 15, 40]);
    let part = dom.get_by_ref(repair).unwrap();
    assert_eq!(attribute(part, "NexaPBRColor"), Some(&pbr));
    assert_eq!(
        part.properties[&"MeshContent".into()],
        Variant::Content(Content::from_uri("rbxassetid://123"))
    );
    assert_eq!(part.properties[&"CanCollide".into()], Variant::Bool(false));
    let name = text(part, "NexaMaterial").unwrap();
    let row = dom.descendants().find(|r| r.name == name && r.class == "Configuration").unwrap();
    assert_eq!(attribute(row, "Color"), Some(&Variant::Color3(tint)));
    assert_eq!(text(row, "ColorMap"), Some(texture(&dom, street)));

    // A user can supply all files from the preceding ZIP, including previews.
    let previous = files.iter().map(|(&id, bytes)| source(id, bytes.clone())).collect::<Vec<_>>();
    pack(&mut dom, previous.clone(), &Options::default(), None).unwrap();
    assert_eq!(texture(&dom, repair), ORIGINAL);
    assert_eq!(export(&mut dom, &previous), files);
    pack(&mut dom, previous.clone(), &Options::default(), None).unwrap();
    for part in [repair, other] {
        let look = dom.get_by_ref(part).unwrap().children()[0];
        let properties = &mut dom.get_by_ref_mut(look).unwrap().properties;
        assert_eq!(properties[&"Color".into()], Variant::Color3(tint));
        properties.remove(&"Color".into());
    }
    let plain = export(&mut dom, &previous);
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[&MAP], files[&MAP]);
}

#[test]
fn rgba_preview_requires_every_texel_to_be_opaque() {
    for opaque in [true, false] {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let reader = dom.insert(
            dom.root_ref(),
            InstanceBuilder::new("LocalScript").with_property(
                "Attributes",
                Variant::Attributes(super::super::attributes(&[("NexaSolidReader", Variant::String("interior-v1".into()))])),
            ),
        );
        let part = surface(&mut dom, Color3::new(0.5, 0.5, 0.5));
        let white = surface(&mut dom, Color3::new(1.0, 1.0, 1.0));
        let sources = vec![image(opaque, true)];
        pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
        let files = export(&mut dom, &sources);
        assert_eq!(files.len(), if opaque { 2 } else { 1 });
        assert_eq!(address::parse(texture(&dom, part)).unwrap().id != MAP, opaque);
        let rows = dom.get_by_ref(reader).unwrap().children();
        assert_eq!(rows.len(), if opaque { 2 } else { 0 });
        for &id in rows {
            let row = dom.get_by_ref(id).unwrap();
            assert_eq!(text(row, "NexaOpaqueTexture"), Some("interior-v1"));
            let Some(Variant::String(uri)) = row.properties.get(&"Value".into()) else { panic!("missing texture") };
            assert!([texture(&dom, part), texture(&dom, white)].contains(&uri.as_str()));
        }
        pack(&mut dom, sources, &Options::default(), None).unwrap();
        assert!(dom.get_by_ref(reader).unwrap().children().is_empty());
    }
}

#[test]
fn generated_id_never_replaces_an_authored_asset_or_resolves_a_missing_one() {
    let tint = Color3::new(0.5, 0.5, 0.5);
    let original = image(true, false);
    let map = preview_image(opaque_source(&original.input.read().unwrap()).unwrap());
    let candidate = tinted(&map, [0.5f32.to_bits(); 3]).unwrap();
    for supplied in [false, true] {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let part = surface(&mut dom, tint);
        let mut sources = vec![original.clone()];
        if supplied {
            let mut other = image(false, true);
            other.id = candidate.id;
            sources.push(other);
        } else {
            let uri = format!("rbxassetid://{}", candidate.id);
            dom.insert(
                dom.root_ref(),
                InstanceBuilder::new("Decal").with_property("Texture", Variant::ContentId(uri.into())),
            );
        }
        pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
        let files = export(&mut dom, &sources);
        assert_eq!(files.len(), sources.len());
        assert_eq!(address::parse(texture(&dom, part)).unwrap().id, MAP);
        if supplied {
            assert_eq!(files[&candidate.id], sources[1].input.read().unwrap().as_ref());
        }
    }
}
