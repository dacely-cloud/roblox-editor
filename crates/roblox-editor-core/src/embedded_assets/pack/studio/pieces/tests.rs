use super::*;
use std::collections::BTreeMap;

fn quad(low: Vec2, high: Vec2) -> MeshData {
    let corner = |x: f32, y: f32| (Vec3::new(x * 8.0, y * 4.0, 0.0), low + (high - low) * Vec2::new(x, y));
    let [a, b, c, d] = [corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 1.0), corner(0.0, 1.0)];
    let order = [a, b, c, a, c, d];
    MeshData {
        positions: order.iter().map(|v| v.0).collect(),
        normals: order.iter().map(|v| Vec3::new(v.0.x - 4.0, 0.0, 6.0).normalize()).collect(),
        uvs: order.iter().map(|v| v.1).collect(),
        colors: Vec::new(),
        colors_tint: false,
        projection_tags: Vec::new(),
        min: Vec3::ZERO,
        max: Vec3::new(8.0, 4.0, 0.0),
        skin: None,
    }
}

fn picture(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| image::Rgba([x as u8, y as u8, (x >> 8) as u8 * 16 + (y >> 8) as u8, 255]))
}

fn area(mesh: &MeshData) -> f32 {
    mesh.positions.chunks_exact(3).map(|p| (p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5).sum()
}

#[test]
fn windows_fit_one_editable_image() {
    for side in [64, 1000, 1024, 1025, 1536, 2048, 3000, 4096] {
        let axis = Axis::new(side);
        assert!(axis.window() <= SIDE, "{side}: {axis:?}");
        assert!(axis.cells * axis.cell >= side, "{side}: {axis:?}");
    }
}

/// Every point of the surface shows the pixel it showed before, also where
/// the picture repeats, and a window never reads outside its cut-out.
#[test]
fn pieces_show_the_same_pixels() {
    let grid = [Axis::new(2048), Axis::new(1024)];
    let map = picture(2048, 1024);
    let mesh = quad(Vec2::new(-0.3, 0.1), Vec2::new(2.4, 0.9));
    let pieces = cut(&mesh, grid).unwrap();
    assert_eq!(pieces.len(), 3);
    assert!((pieces.values().map(area).sum::<f32>() - 32.0).abs() < 1e-3);
    for (&cell, piece) in &pieces {
        let tile = crop(&map, grid, cell);
        assert_eq!([tile.width(), tile.height()], [grid[0].window(), 1024]);
        for (p, uv) in piece.positions.chunks_exact(3).zip(piece.uvs.chunks_exact(3)) {
            let (at, uv) = ((p[0] + p[1] + p[2]) / 3.0, (uv[0] + uv[1] + uv[2]) / 3.0);
            assert!((0.0..=1.0).contains(&uv.x));
            let before = Vec2::new(-0.3 + at.x / 8.0 * 2.7, 0.1 + at.y / 4.0 * 0.8);
            let old = map.get_pixel((before.x.rem_euclid(1.0) * 2048.0) as u32, (before.y * 1024.0) as u32).0;
            let new = tile.get_pixel((uv.x * tile.width() as f32) as u32, (uv.y * 1024.0) as u32).0;
            let (old_x, new_x) = (i32::from(old[2] / 16) * 256 + i32::from(old[0]), i32::from(new[2] / 16) * 256 + i32::from(new[0]));
            assert!((old_x - new_x).abs() <= 1, "{before} {old:?} {new:?}");
            assert!((i32::from(old[1]) - i32::from(new[1])).abs() <= 1, "{before} {old:?} {new:?}");
        }
    }
}

/// Both sides of a cut have the same points and normals, so no seam lights up.
#[test]
fn cuts_keep_their_edges_closed() {
    let grid = [Axis::new(2048), Axis::new(2048)];
    let pieces = cut(&quad(Vec2::ZERO, Vec2::ONE), grid).unwrap();
    assert_eq!(pieces.len(), 9);
    let mut seen: BTreeMap<[u32; 3], Vec3> = BTreeMap::new();
    for piece in pieces.values() {
        for (p, &n) in piece.positions.iter().zip(&piece.normals) {
            let before = *seen.entry(p.to_array().map(f32::to_bits)).or_insert(n);
            assert!(before.dot(n) > 0.99999);
        }
    }
    // Four corners, two cuts each way, and the diagonal where it meets them.
    assert!(seen.len() <= 16 + 5, "{} points", seen.len());
}

/// The gutter holds the true neighbours, around the picture's edge as well.
#[test]
fn gutters_hold_real_pixels_at_every_size() {
    let grid = [Axis::new(2048), Axis::new(2048)];
    for side in [2048, 1024, 256] {
        let map = picture(side, side);
        let share = 2048 / side;
        let tile = crop(&map, grid, [0, 1]);
        assert_eq!(tile.width(), grid[0].window() / share);
        assert_eq!(tile.get_pixel(0, 0), map.get_pixel(side - GUTTER / share, (grid[1].cell - GUTTER) / share));
        let middle = GUTTER / share + 5;
        assert_eq!(tile.get_pixel(middle, middle), map.get_pixel(5, grid[1].cell / share + 5));
    }
}

#[test]
fn one_value_maps_and_bent_meshes_are_left_sound() {
    let grid = [Axis::new(2048), Axis::new(2048)];
    let flat = RgbaImage::from_pixel(64, 64, image::Rgba([7, 7, 7, 255]));
    assert!(crop(&flat, grid, [2, 2]).pixels().all(|p| p.0 == [7, 7, 7, 255]));
    let mut mesh = quad(Vec2::ZERO, Vec2::ONE);
    mesh.uvs[2] = Vec2::new(f32::NAN, 0.0);
    assert!(cut(&mesh, grid).is_none());
}

/// Vertex colours tint a surface in pieces as they tint the whole one.
#[test]
fn pieces_keep_vertex_colours() {
    let mut mesh = quad(Vec2::ZERO, Vec2::ONE);
    mesh.colors = mesh.positions.iter().map(|p| Vec4::new(p.x / 8.0, 0.2, 1.0, 0.6)).collect();
    mesh.colors_tint = true;
    for piece in cut(&mesh, [Axis::new(2048), Axis::new(1024)]).unwrap().values() {
        let read = crate::mesh::parse(&file_mesh(piece)).unwrap();
        assert!(read.colors_tint);
        assert_eq!(read.colors.len(), read.positions.len());
        for (p, c) in read.positions.iter().zip(&read.colors) {
            assert!((*c - Vec4::new(p.x / 8.0, 0.2, 1.0, 0.6)).abs().max_element() < 0.003, "{p} {c}");
        }
    }
    mesh.colors.clear();
    mesh.colors_tint = false;
    assert!(crate::mesh::parse(&file_mesh(&mesh)).unwrap().colors.is_empty());
}

/// Two faces that meet where their texture coordinates have a seam are cut at
/// different places of one edge. Both have all of these points there, so
/// nothing shows through.
#[test]
fn a_seam_has_the_same_points_on_both_sides() {
    let grid = [Axis::new(2048), Axis::new(2048)];
    let left = quad(Vec2::ZERO, Vec2::ONE);
    let mut mesh = quad(Vec2::new(0.13, 0.05), Vec2::new(0.4, 2.3));
    mesh.positions.iter_mut().for_each(|p| p.x += 8.0);
    mesh.positions.extend(&left.positions);
    mesh.normals.extend(&left.normals);
    mesh.uvs.extend(&left.uvs);
    let pieces = cut(&mesh, grid).unwrap();
    assert!((pieces.values().map(area).sum::<f32>() - 64.0).abs() < 1e-3);
    let mut sides = [BTreeSet::new(), BTreeSet::new()];
    for piece in pieces.values() {
        for p in piece.positions.chunks_exact(3) {
            // A triangle without area closes nothing.
            if (p[1] - p[0]).cross(p[2] - p[0]).length() < 1e-6 {
                continue;
            }
            let side = usize::from(p.iter().any(|p| p.x > 8.0));
            sides[side].extend(p.iter().filter(|p| p.x == 8.0).map(|p| p.y.to_bits()));
        }
    }
    assert_eq!(sides[0], sides[1]);
    assert!(sides[0].len() > 6, "{}", sides[0].len());
}

/// Translating a mesh changes its source file. Centering each cut for Studio
/// produces the same local geometry for both sets of parts.
#[test]
fn different_source_meshes_share_generated_files_in_a_studio_kit() {
    use crate::embedded_assets::pack::{pack, write_studio_kit, Input, Options};
    const MESH: u64 = 8_800_000_000_000_101;
    const PICTURE: u64 = MESH + 10;
    let source = |id, kind, bytes| Source { id, kind, input: Input::Bytes(bytes), priority: 0, max_size: None };
    let mut png = std::io::Cursor::new(Vec::new());
    picture(2048, 128).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut sources = vec![source(PICTURE, SourceKind::Texture, png.into_inner())];
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let workspace = crate::embedded_assets::pack::service(&mut dom, "Workspace");
    let size = rv3(Vec3::new(8.0, 4.0, 0.001));
    for (id, z) in [(MESH, 0.0), (MESH + 1, 4.0)] {
        let mut mesh = quad(Vec2::ZERO, Vec2::ONE);
        mesh.positions.iter_mut().for_each(|p| p.z = z);
        mesh.min.z = z;
        mesh.max.z = z;
        sources.push(source(id, SourceKind::Mesh, file_mesh(&mesh)));
        let look = InstanceBuilder::new("SurfaceAppearance")
            .with_property("ColorMapContent", Content::from_uri(format!("rbxassetid://{PICTURE}")));
        let part = InstanceBuilder::new("MeshPart")
            .with_property("MeshContent", Content::from_uri(format!("rbxassetid://{id}")))
            .with_property("Size", size)
            .with_property("InitialSize", size);
        dom.insert(workspace, part.with_child(look));
    }
    pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
    let mut emitted = Vec::new();
    write_studio_kit(&mut dom, sources, &BTreeMap::new(), None, |file| {
        emitted.push(file.name.clone());
        Ok(())
    })
    .unwrap();
    let names: HashSet<_> = emitted.iter().map(String::as_str).collect();
    assert_eq!(emitted.len(), names.len(), "each ZIP and manifest entry must be unique");
    assert_eq!(names.len(), 6, "two source meshes, one texture and three shared cuts");
    let mut offsets: BTreeMap<&str, Vec<f32>> = BTreeMap::new();
    for part in dom.descendants().filter(|i| i.class == "MeshPart" && i.name == "Piece") {
        let uri = finish::uri(part, ["MeshContent", "MeshId"]).unwrap();
        let name = uri.strip_prefix("rbxasset://nexa/").unwrap();
        assert!(names.contains(name), "{uri} must resolve to a file in the kit");
        let Some(Variant::Vector3(offset)) = attribute(part, "Offset") else { panic!("missing offset") };
        offsets.entry(name).or_default().push(offset.z);
    }
    assert_eq!(offsets.len(), 3);
    for heights in offsets.values_mut() {
        heights.sort_by(f32::total_cmp);
        assert_eq!(*heights, [0.0, 4.0]);
    }
}

#[test]
fn a_conflicting_piece_id_rejects_the_set_without_claiming_its_other_files() {
    let mesh = quad(Vec2::ZERO, Vec2::ONE);
    let grid = [Axis::new(2048), Axis::new(128)];
    let mut written = HashMap::new();
    let mut files = Vec::new();
    make_set(&mesh, grid, &|_| false, &mut written, &mut files).unwrap();
    assert_eq!(files.len(), 3);
    let last = files.last().unwrap().id;
    files.clear();
    written.clear();
    assert!(make_set(&mesh, grid, &|id| id == last, &mut written, &mut files).is_none());
    assert!(files.is_empty() && written.is_empty());
    written.insert(last, hex(b"different mesh"));
    assert!(make_set(&mesh, grid, &|_| false, &mut written, &mut files).is_none());
    assert!(files.is_empty());
    assert_eq!(written, HashMap::from([(last, hex(b"different mesh"))]));
    written.clear();
    make_set(&mesh, grid, &|_| false, &mut written, &mut files).unwrap();
    assert_eq!(files.len(), 3);
}

/// A copy that is too large gives up the pieces that sharpen least, whole sets
/// at a time, and says how sharp each surface is then.
#[test]
fn a_smaller_copy_keeps_the_pieces_that_matter() {
    use crate::embedded_assets::pack::{pack, write_studio_kit, Input, Options};
    const MESH: u64 = 8_800_000_000_000_101;
    const PICTURE: u64 = MESH + 10;
    let source = |id, kind, bytes| Source { id, kind, input: Input::Bytes(bytes), priority: 0, max_size: None };
    let mut sources = Vec::new();
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let workspace = crate::embedded_assets::pack::service(&mut dom, "Workspace");
    let parts = [("Wall", 8.0f32), ("Sill", 1.0)].map(|(name, scale)| {
        let at = u64::from(scale == 1.0);
        let mut mesh = quad(Vec2::ZERO, Vec2::ONE);
        mesh.positions.iter_mut().for_each(|p| *p = (*p - Vec3::new(4.0, 2.0, 0.0)) * scale);
        sources.push(source(MESH + at, SourceKind::Mesh, file_mesh(&mesh)));
        let noise = RgbaImage::from_fn(2048, 1024, |x, y| {
            let v = (x * 31 + y * 17 + x * y * (at as u32 + 3)).wrapping_mul(2_654_435_761) >> 24;
            image::Rgba([v as u8, (v / 2) as u8, 90, 255])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        noise.write_to(&mut png, image::ImageFormat::Png).unwrap();
        sources.push(source(PICTURE + at, SourceKind::Texture, png.into_inner()));
        let size = rv3(Vec3::new(8.0, 4.0, 0.001) * scale);
        let look = InstanceBuilder::new("SurfaceAppearance")
            .with_property("ColorMapContent", Content::from_uri(format!("rbxassetid://{}", PICTURE + at)));
        let part = InstanceBuilder::new("MeshPart")
            .with_name(name)
            .with_property("MeshContent", Content::from_uri(format!("rbxassetid://{}", MESH + at)))
            .with_property("Size", size)
            .with_property("InitialSize", size);
        dom.insert(workspace, part.with_child(look))
    });
    pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
    let mut kit = write_studio_kit(&mut dom, sources, &BTreeMap::new(), None, |_| Ok(())).unwrap().pieces;
    let split = |dom: &WeakDom| parts.map(|part| attribute(dom.get_by_ref(part).unwrap(), PIECES).is_some());
    let inside = |dom: &WeakDom, name: &str| {
        let folder = dom.descendants().find(|i| i.name == name && i.class == "Folder").unwrap();
        folder.children().len()
    };
    // The wall has 32 pixels per stud, the sill 256.
    assert_eq!((split(&dom), kit.left_out()), ([true, true], 0));
    assert_eq!([inside(&dom, FOLDER), inside(&dom, TILES)], [2, 6]);
    assert!(kit.surfaces().iter().all(|s| s.shown == s.given));

    assert!(kit.leave_out(&mut dom, 1));
    assert_eq!((split(&dom), kit.left_out()), ([true, false], 1));
    assert_eq!([inside(&dom, FOLDER), inside(&dom, TILES)], [1, 3]);
    let [wall, sill] = &kit.surfaces()[..] else { panic!() };
    assert_eq!((wall.part.as_str(), wall.shown), ("Workspace.Wall", wall.given));
    assert!((sill.shown * 2.0 - sill.given).abs() < 0.01);

    assert!(kit.leave_out(&mut dom, u64::MAX));
    assert_eq!((split(&dom), inside(&dom, TILES)), ([false, false], 0));
    assert!(!kit.leave_out(&mut dom, 1));
}
