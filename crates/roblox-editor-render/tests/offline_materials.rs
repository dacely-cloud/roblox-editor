//! The isolated preview cannot turn networking back on. A separate integration
//! test process keeps that policy out of ordinary account and rendering tests.
#![cfg(not(target_arch = "wasm32"))]

use roblox_editor_core::{offline, studio_vfs};
use roblox_editor_render::matpack::{entry, maps, Lookup, Maps};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn load(material: u32) -> Arc<Maps> {
    let item = entry(material, true).expect("standard material");
    let start = Instant::now();
    loop {
        match maps(item) {
            Lookup::Ready(data) => return data,
            Lookup::Pending if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Lookup::Pending => panic!("material worker did not finish"),
            Lookup::Unavailable(reason) => panic!("{reason}"),
        }
    }
}

#[test]
fn isolated_player_keeps_available_color_maps_and_recovers_unavailable_materials() {
    offline::enable();
    // Explicit VFS entries make the result independent of the machine's cache.
    let wood = entry(512, true).unwrap().pack;
    let brick = entry(848, true).unwrap().pack;
    let id = 2387144;
    let xml =
        format!("<roblox><texturepack_version>2</texturepack_version><color>{id}</color><normal>2387145</normal></roblox>");
    let sample = image::Rgba([64, 119, 182, 255]);
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(4, 4, sample)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    studio_vfs::insert_rbx_asset(wood, Arc::new(xml.into_bytes()));
    studio_vfs::insert_rbx_asset(id, Arc::new(png.into_inner()));
    studio_vfs::insert_rbx_asset(2387145, Arc::new(Vec::new()));
    studio_vfs::insert_rbx_asset(brick, Arc::new(Vec::new()));

    let wood = load(512);
    assert_eq!(&wood.preview[..4], &sample.0);
    assert_eq!(wood.found, [true, false, false, false, false]);

    let brick = load(848);
    assert!(brick
        .preview
        .chunks_exact(4)
        .any(|p| p != &brick.preview[..4]));
    assert!(Arc::ptr_eq(&brick, &load(848)));
}
