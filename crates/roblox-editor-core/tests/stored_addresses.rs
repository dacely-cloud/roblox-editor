//! The entries of a place answer until the app shows another place. This is a
//! test program of its own, since the entries belong to the process.
use rbx_dom_weak::{types::Variant, InstanceBuilder, WeakDom};
use roblox_editor_core::{
    assets,
    embedded_assets::{self, address, pack},
};

const PLACE: u64 = 8812345678902001;
const MODEL: u64 = 8812345678902002;

/// A document that stores one sound, and the sound's address.
fn stored(id: u64) -> (WeakDom, String) {
    let mut bytes = b"OggS".to_vec();
    bytes.extend_from_slice(&id.to_le_bytes());
    let source = pack::Source {
        id,
        kind: pack::SourceKind::Sound,
        input: pack::Input::Bytes(bytes),
        priority: 0,
        max_size: None,
    };
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    pack::pack(&mut dom, vec![source], &pack::Options::default(), None).unwrap();
    let module = dom.descendants().find(|i| i.name == id.to_string()).unwrap();
    let Some(Variant::Attributes(attributes)) = module.properties.get(&"Attributes".into()) else {
        panic!("no attributes")
    };
    let Some(Variant::String(hash)) = attributes.get("Sha256") else { panic!("no hash") };
    let uri = format!("rbxasset://nexa/{}", address::file_name(id, hash, "ogg").unwrap());
    (dom, uri)
}

#[test]
fn entries_answer_until_another_place_is_shown() {
    let found = |uri: &str| assets::asset_ref(uri).map(|asset| asset.id);
    let (mut place, in_place) = stored(PLACE);
    assert_eq!(embedded_assets::install(&mut place), 1);
    address::keep(&place);
    assert_eq!(found(&in_place), Some(PLACE));

    let (mut model, in_model) = stored(MODEL);
    assert_eq!(embedded_assets::install(&mut model), 1);
    assert_eq!(found(&in_place), Some(PLACE));
    assert_eq!(found(&in_model), Some(MODEL));

    address::keep(&WeakDom::new(InstanceBuilder::new("DataModel")));
    assert_eq!(found(&in_place), None);
    assert_eq!(found(&in_model), None);
}
