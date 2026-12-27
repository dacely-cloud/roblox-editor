//! Measure the current frame of editable geometry. The construction mesh and
//! its bounds can be unrelated to the triangles sent to the renderer. Rasterize
//! those triangles at the existing picture sample centres, then read all their
//! colour-map opacities together while the frame's texture bindings are current.
use super::{Camera, Game, Grid, Ref, Variant, FORCE_FIELD};
use glam::{Mat3, Mat4, Vec2, Vec3, Vec4, Vec4Swizzles};
use roblox_editor_engine::runtime::editable;
use roblox_editor_render::render::{shows, PartAlpha, PartDraw, TexMode, Vertex};
use std::collections::HashMap;
use std::sync::Arc;

struct Mesh {
    vertices: Arc<[Vertex]>,
    draw: Option<PartDraw>,
    double_sided: bool,
}

/// Include an empty or hidden live mesh here as well, to keep the original
/// file out of the static ray queries.
#[derive(Default)]
pub(super) struct Meshes(HashMap<Ref, Mesh>);

impl Meshes {
    pub(super) fn collect(game: &Game) -> Self {
        let mut meshes = Self::default();
        let Some(renderer) = game.renderer.as_ref() else { return meshes };
        if editable::live_stats().0 == 0 {
            return meshes;
        }
        let mut shared: HashMap<String, Arc<[Vertex]>> = HashMap::new();
        for part in &game.scene.parts {
            let Some(asset) = &part.mesh_asset else { continue };
            let shown = editable::shown_mesh(part.r);
            let id = shown.as_deref().unwrap_or(&asset.id);
            let vertices = match shared.get(id) {
                Some(v) => Arc::clone(v),
                None => {
                    let Some(v) = editable::drawn_vertices(id) else { continue };
                    shared.insert(id.to_owned(), Arc::clone(&v));
                    v
                }
            };
            let draw = renderer.item_draws(part.r).and_then(|items| items.first()).copied();
            let double_sided = matches!(game.doc.prop(part.r, "DoubleSided"), Some(Variant::Bool(true)));
            meshes.0.insert(part.r, Mesh { vertices, draw, double_sided });
        }
        meshes
    }

    pub(super) fn contains(&self, r: Ref) -> bool {
        self.0.contains_key(&r)
    }

    pub(super) fn resolve(
        &self,
        game: &Game,
        camera: &Camera,
        size: [u32; 2],
        grid: &mut Grid,
        mut report: impl FnMut(usize, Ref, f32, f32, Option<usize>),
    ) {
        if self.0.is_empty() {
            for (i, &cell) in grid.cells.iter().enumerate() {
                if let Some((r, distance)) = cell {
                    report(i, r, distance, 1.0, None);
                }
            }
            return;
        }
        let mut samples = Samples {
            projection: camera.proj_reverse_z(size[0] as f32 / size[1] as f32) * camera.view_rel(),
            dimensions: Vec2::new(grid.cols as f32, grid.rows as f32),
            pixel: Vec2::new(2.0 / size[0] as f32, -2.0 / size[1] as f32),
            layers: vec![Vec::new(); grid.cells.len()],
            maps: Vec::new(),
        };
        // Iterate in scene order so coincident surfaces resolve consistently.
        for part in &game.scene.parts {
            let Some(mesh) = self.0.get(&part.r) else { continue };
            if let Some(draw) = mesh.draw.filter(|d| shows(d) && d.material_id != FORCE_FIELD) {
                samples.rasterize(grid, camera, part.r, mesh, draw);
            }
        }
        let opacity = samples.read(game);
        for (i, (cell, layers)) in grid.cells.iter_mut().zip(samples.layers.iter_mut()).enumerate() {
            layers.sort_by(|a, b| a.distance.total_cmp(&b.distance));
            let mut remaining = 1.0;
            let mut front = None;
            let triangles = |r| self.0.get(&r).map(|m| m.vertices.len() / 3);
            for layer in layers {
                if remaining == 0.0 || cell.is_some_and(|(_, depth)| depth <= layer.distance) {
                    break;
                }
                let alpha = layer.map.and_then(|j| opacity.get(j)).copied().unwrap_or(1.0);
                let share = remaining * (layer.opacity * alpha).clamp(0.0, 1.0);
                if share > 0.0 {
                    front.get_or_insert((layer.owner, layer.distance));
                    report(i, layer.owner, layer.distance, share, triangles(layer.owner));
                    remaining -= share;
                }
            }
            if let Some((r, distance)) = *cell {
                if remaining > 0.0 {
                    report(i, r, distance, remaining, triangles(r));
                }
            }
            *cell = front.or(*cell);
        }
    }
}

#[derive(Clone)]
struct Layer {
    owner: Ref,
    distance: f32,
    opacity: f32,
    map: Option<usize>,
}

struct Samples {
    projection: Mat4,
    dimensions: Vec2,
    pixel: Vec2,
    layers: Vec<Vec<Layer>>,
    maps: Vec<PartAlpha>,
}

impl Samples {
    fn read(&self, game: &Game) -> Vec<f32> {
        if self.maps.is_empty() {
            return Vec::new();
        }
        let (Some(renderer), Some(rs)) = (game.renderer.as_ref(), game.render_state.as_ref()) else { return Vec::new() };
        renderer.sample_part_alpha(rs, &self.maps).unwrap_or_else(|err| {
            eprintln!("Close-ups could only sample part and vertex opacity: {err}");
            Vec::new()
        })
    }

    fn rasterize(&mut self, grid: &mut Grid, camera: &Camera, owner: Ref, mesh: &Mesh, draw: PartDraw) {
        let linear = draw.xf.rot * Mat3::from_diagonal(draw.size);
        let offset = draw.xf.pos - camera.pos;
        let map = draw.texture.filter(|_| match draw.tex_mode {
            TexMode::Cutout | TexMode::Decal => true,
            TexMode::Opaque | TexMode::OpaqueTinted => !draw.opaque_alpha(),
            _ => false,
        });
        for face in mesh.vertices.chunks_exact(3) {
            let vertices = [&face[0], &face[1], &face[2]];
            let positions = vertices.map(|v| offset + linear * Vec3::from_array(v.pos));
            let clip = positions.map(|p| self.projection * p.extend(1.0));
            let Some((start, end)) = bounds(clip, self.dimensions) else { continue };
            // The homogeneous system also works for a triangle crossing the
            // camera plane, where dividing each corner by w would invert it.
            let [a, b, c] = clip;
            let projected = Mat3::from_cols(a.xyw(), b.xyw(), c.xyw());
            let det = projected.determinant();
            if !det.is_finite() || det == 0.0 || (det < 0.0 && !mesh.double_sided) {
                continue;
            }
            let inv = projected.inverse();
            let z = Vec3::new(a.z, b.z, c.z);
            let alpha = Vec3::from_array(vertices.map(|v| {
                let a = v.color[3];
                if !draw.opaque_alpha() && a < -0.5 {
                    -a - 1.0
                } else {
                    1.0
                }
            }));
            let uv = map.map(|_| vertices.map(|v| texture_uv(&draw, v)));
            for y in start[1]..=end[1] {
                for x in start[0]..=end[0] {
                    let k = y * grid.cols + x;
                    let at = (Vec2::new(x as f32, y as f32) + 0.5) * 2.0 / self.dimensions - 1.0;
                    let raw = inv * Vec3::new(at.x, -at.y, 1.0);
                    if raw.min_element() < 0.0 || !(0.0..=1.0).contains(&raw.dot(z)) {
                        continue;
                    }
                    let bary = raw / raw.element_sum();
                    let rel = positions[0] * bary.x + positions[1] * bary.y + positions[2] * bary.z;
                    let distance = if camera.ortho.is_some() { rel.dot(camera.forward()) } else { rel.length() };
                    let opacity = if alpha == Vec3::ONE { draw.alpha } else { draw.alpha * bary.dot(alpha) };
                    if !distance.is_finite() || opacity <= 0.0 || grid.cells[k].is_some_and(|(_, depth)| depth <= distance) {
                        continue;
                    }
                    if map.is_none() && opacity >= 1.0 {
                        grid.cells[k] = Some((owner, distance));
                        continue;
                    }
                    let map = map.zip(uv).map(|(texture, corners)| {
                        let [a, b, c] = corners;
                        let sample = |w: Vec3| (a * w.x + b * w.y + c * w.z) / w.element_sum();
                        let uv = sample(raw);
                        let slope = |delta: Vec3| {
                            let step = sample(raw + delta) - uv;
                            if step.is_finite() {
                                step.to_array()
                            } else {
                                [0.0; 2]
                            }
                        };
                        self.maps.push(PartAlpha {
                            texture,
                            uv: uv.to_array(),
                            dx: slope(inv.x_axis * self.pixel.x),
                            dy: slope(inv.y_axis * self.pixel.y),
                            clamp: draw.tex_mode == TexMode::Decal && draw.surfaces & 1 != 0,
                        });
                        self.maps.len() - 1
                    });
                    self.layers[k].push(Layer { owner, distance, opacity, map });
                }
            }
        }
    }
}

/// Restrict work to sample centres inside the projected bounds. When a
/// triangle straddles the eye, test against the clip volume per sample.
fn bounds(clip: [Vec4; 3], dimensions: Vec2) -> Option<([usize; 2], [usize; 2])> {
    if clip.iter().all(|p| p.x > p.w)
        || clip.iter().all(|p| p.x < -p.w)
        || clip.iter().all(|p| p.y > p.w)
        || clip.iter().all(|p| p.y < -p.w)
        || clip.iter().all(|p| p.z > p.w)
        || clip.iter().all(|p| p.z < 0.0)
    {
        return None;
    }
    let last = dimensions - 1.0;
    let mut min = Vec2::ZERO;
    let mut max = last;
    if clip.iter().all(|p| p.w > 0.0) {
        let [a, b, c] = clip.map(|p| (Vec2::new(p.x, -p.y) / p.w * dimensions + last) * 0.5);
        min = min.max(a.min(b).min(c).ceil());
        max = max.min(a.max(b).max(c).floor());
    }
    if min.x > max.x || min.y > max.y {
        return None;
    }
    Some(([min.x as usize, min.y as usize], [max.x as usize, max.y as usize]))
}

/// Same tiling, offset and packed decal rotation as the part vertex shader.
fn texture_uv(draw: &PartDraw, v: &Vertex) -> Vec2 {
    let [sx, sy, ox, oy] = draw.uvt;
    let uv = Vec2::from_array(v.uv) * Vec2::new(sx, sy) + Vec2::new(ox, oy);
    if draw.tex_mode != TexMode::Decal {
        return uv;
    }
    let turn = (draw.surfaces >> 1) as f32 * std::f32::consts::TAU / 131072.0;
    let (s, c) = turn.sin_cos();
    let d = uv - 0.5;
    Vec2::new(c * d.x + s * d.y, c * d.y - s * d.x) + 0.5
}
