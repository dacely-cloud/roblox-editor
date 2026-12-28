//! UIGradient over a GuiObject's box. The Color and Transparency sequences
//! are read at a position `t` that Type sets:
//!
//! - Linear: along Rotation (degrees clockwise, starting from left to
//!   right), its two ends where that direction leaves the box, centred on
//!   the box's centre moved by Offset (a scale of the box's size);
//! - Radial: the distance from that centre over a radius of
//!   (width + height) / 4; Rotation has no effect;
//! - Elliptical: the same over an ellipse with radii width / 2 and
//!   height / 2, its axes turned by Rotation;
//! - Conical: the angle clockwise around that centre from Rotation (0
//!   points right) over a full turn.
//!
//! Scale (at least 0.001) multiplies the span (Linear), the radius or
//! radii, and the sweep (Conical, at most a full turn). TileMode fills what
//! the sequence leaves: Clamp holds its end values, Repeat starts it again,
//! Mirror runs it back and forth.
//!
//! [Sources: create.roblox.com engine reference, UIGradient (Rotation,
//! Offset, Scale, TileMode), GradientType and GradientTileMode; the Roblox
//! DevForum announcement "[Full Release] Upgraded UI Gradients". Estimates
//! where those say nothing: Linear's Scale is applied about the box's
//! centre, Conical's 0 points right (read from Rotation's "from left to
//! right") and its angle is measured in pixels.]
//!
//! Between two keypoints the colour mixes in linear space, for every Type:
//! the announcement's release notes say "Gradients now interpolate colors
//! in linear space instead of sRGB space", and its Linear / Radial /
//! Conical picture measures that way (`gradient_mixes_colours_in_linear_space`).
//! Decoding and encoding with the sRGB transfer curve is our assumption;
//! the post names no curve. Transparency mixes as a plain number.
//!
//! Meshes take the gradient as vertex colours. Their triangles are cut
//! along every keypoint line (and Repeat / Mirror's tile edges), so a hard
//! step stays hard; for the curved types they are first split along the
//! Conical seam and refined until straight edges follow `t` within a
//! quarter pixel.

use std::borrow::Cow;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use egui::epaint::{Mesh, Vertex};
use egui::{Color32, Pos2, Rect};
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::Document;
use roblox_editor_render::scene::enum_u32;

use super::{eff_prop, lerp_vertex, num, vec2};

/// A gradient's colour and transparency at one position.
pub(super) type GradSample = ([f32; 3], f32);

/// A mesh vertex with the gradient position `u` it is painted at.
type GVert = (Vertex, f32);

/// Refined triangle edges follow the curved types' `t` within this (px).
const REFINE_TOL_PX: f32 = 0.25;
/// Edges this short (px) are never split.
const REFINE_MIN_EDGE_PX: f32 = 1.0;
/// Edges longer than this (px) are always split for the curved types.
const REFINE_MAX_EDGE_PX: f32 = 128.0;
/// How many times one triangle may be halved.
const REFINE_MAX_DEPTH: u32 = 24;
/// Refined triangles one mesh may grow to.
const REFINE_BUDGET: usize = 1 << 16;
/// Repeat / Mirror cut lines one mesh may take; past that, only tile edges.
const MAX_LEVELS: usize = 4096;

/// `UIGradient.Type` (`Enum.GradientType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GradKind {
    Linear,
    Radial,
    Conical,
    Elliptical,
}

/// `UIGradient.TileMode` (`Enum.GradientTileMode`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GradTile {
    Clamp,
    Repeat,
    Mirror,
}

/// Which side of the Conical seam (the ray the sweep starts and ends on) a
/// triangle lies on: a point on the ray (or a rounding error off it) is at
/// the sweep's start on the clockwise side and at its end on the other.
/// `Free` takes the angle as it is: a point on the ray is at the start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Seam {
    Free,
    Start,
    End,
}

/// Where a point falls along a UIGradient over a box, before TileMode: `u`
/// is 0 at the sequence's start and 1 at its end, and runs on past them
/// (below 0 only for Linear).
#[derive(Clone, Copy, Debug)]
struct GradGeom {
    kind: GradKind,
    tile: GradTile,
    center: Pos2,
    /// Linear: the direction `u` grows in; Elliptical: the first axis;
    /// Conical: where the sweep starts.
    dir: egui::Vec2,
    /// Linear: 1 / the span (px); Radial: 1 / the radius; Elliptical:
    /// 1 / the radius along `dir`; Conical: 1 / the sweep (radians).
    inv_a: f32,
    /// Elliptical: 1 / the radius across `dir`.
    inv_b: f32,
    /// Pixels per unit of `u` (Radial, Elliptical: at most; Conical: unused).
    px_per_u: f32,
}

impl GradGeom {
    fn new(d: &Document, g: Ref, rect: Rect) -> GradGeom {
        let kind = match enum_u32(eff_prop(d, g, "Type")) {
            Some(1) => GradKind::Radial,
            Some(2) => GradKind::Conical,
            Some(3) => GradKind::Elliptical,
            _ => GradKind::Linear,
        };
        let tile = match enum_u32(eff_prop(d, g, "TileMode")) {
            Some(1) => GradTile::Repeat,
            Some(2) => GradTile::Mirror,
            _ => GradTile::Clamp,
        };
        let scale = num(d, g, "Scale", 1.0);
        let scale = if scale.is_finite() { scale.max(0.001) } else { 1.0 };
        let rot = num(d, g, "Rotation", 0.0).to_radians();
        let offset = vec2(d, g, "Offset", [0.0, 0.0]);
        let (center, dir, full_len) = grad_basis(rect, rot, offset);
        let (w, h) = (rect.width().max(1e-3), rect.height().max(1e-3));
        let (inv_a, inv_b, px_per_u) = match kind {
            GradKind::Linear => {
                let len = full_len * scale;
                (1.0 / len, 0.0, len)
            }
            GradKind::Radial => {
                let r = (w + h) * 0.25 * scale;
                (1.0 / r, 1.0 / r, r)
            }
            GradKind::Elliptical => {
                let (rx, ry) = (w * 0.5 * scale, h * 0.5 * scale);
                (1.0 / rx, 1.0 / ry, rx.max(ry))
            }
            GradKind::Conical => {
                let sweep = TAU * scale.min(1.0);
                (1.0 / sweep, 0.0, w.hypot(h) * 0.5 * sweep)
            }
        };
        GradGeom { kind, tile, center, dir, inv_a, inv_b, px_per_u }
    }

    /// `u` at `p` (on the Conical seam, its start).
    fn u(&self, p: Pos2) -> f32 {
        self.u_on(p, Seam::Free)
    }

    fn u_on(&self, p: Pos2, seam: Seam) -> f32 {
        let dp = p - self.center;
        match self.kind {
            GradKind::Linear => (dp.x * self.dir.x + dp.y * self.dir.y) * self.inv_a + 0.5,
            GradKind::Radial => dp.length() * self.inv_a,
            GradKind::Elliptical => {
                let x = (dp.x * self.dir.x + dp.y * self.dir.y) * self.inv_a;
                let y = self.across(p) * self.inv_b;
                x.hypot(y)
            }
            GradKind::Conical => {
                let x = dp.x * self.dir.x + dp.y * self.dir.y;
                let mut a = self.across(p).atan2(x);
                if a < 0.0 {
                    a += TAU;
                }
                match seam {
                    Seam::End if a < FRAC_PI_2 => a += TAU,
                    Seam::Start if a > TAU - FRAC_PI_2 => a -= TAU,
                    _ => {}
                }
                a.clamp(0.0, TAU) * self.inv_a
            }
        }
    }

    /// The signed distance of `p` across `dir` (positive clockwise of it).
    fn across(&self, p: Pos2) -> f32 {
        let dp = p - self.center;
        dp.y * self.dir.x - dp.x * self.dir.y
    }

    /// The sequence position for `u` in tile `k` (`u`'s floor, or for a
    /// piece of mesh between two tile edges the floor of its middle).
    fn tile_t(&self, u: f32, k: f32) -> f32 {
        match self.tile {
            GradTile::Clamp => u,
            GradTile::Repeat => (u - k).clamp(0.0, 1.0),
            GradTile::Mirror => {
                let f = (u - k).clamp(0.0, 1.0);
                if k.rem_euclid(2.0) >= 1.0 { 1.0 - f } else { f }
            }
        }
    }

    /// The sequence position at `p`.
    fn t(&self, p: Pos2) -> f32 {
        let u = self.u(p);
        self.tile_t(u, u.floor())
    }

    /// The range of `u` over a mesh whose vertices have `us`.
    fn u_range(&self, us: &[f32]) -> (f32, f32) {
        let hi = us.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        match self.kind {
            GradKind::Linear => (us.iter().copied().fold(f32::INFINITY, f32::min), hi),
            GradKind::Radial | GradKind::Elliptical => (0.0, hi),
            GradKind::Conical => (0.0, TAU * self.inv_a),
        }
    }

    /// Whether a triangle edge `a`–`b` strays from `u` by more than
    /// `REFINE_TOL_PX` between its ends. It depends on the edge alone (an
    /// edge on the Conical seam is judged from its start side), so two
    /// triangles sharing it split it alike and meet without cracks.
    fn needs_split(&self, a: Pos2, b: Pos2, seam: Seam) -> bool {
        let (p, q) = if (a.x, a.y) <= (b.x, b.y) { (a, b) } else { (b, a) };
        let len = (q - p).length();
        if len.is_nan() || len <= REFINE_MIN_EDGE_PX {
            return false;
        }
        if len > REFINE_MAX_EDGE_PX {
            return true;
        }
        let seam = if self.across(p) == 0.0 && self.across(q) == 0.0 { Seam::Free } else { seam };
        let (up, uq) = (self.u_on(p, seam), self.u_on(q, seam));
        [0.25f32, 0.5, 0.75].into_iter().any(|s| {
            let m = p + (q - p) * s;
            let err = (self.u_on(m, seam) - (up + (uq - up) * s)).abs();
            let px = match self.kind {
                GradKind::Conical => err / self.inv_a * (m - self.center).length(),
                _ => err * self.px_per_u,
            };
            px > REFINE_TOL_PX
        })
    }

    /// The triangles `tri` is drawn as, each vertex with its `u`: itself
    /// for Linear; for the curved types split along the Conical seam and
    /// refined (`needs_split`) while `budget` lasts.
    fn prepare(&self, tri: [GVert; 3], budget: &mut usize, out: &mut Vec<[GVert; 3]>) {
        if self.kind == GradKind::Linear {
            out.push(tri);
            return;
        }
        let corners = tri.map(|(v, _)| v);
        let mut halves: Vec<(Vec<Vertex>, Seam)> = Vec::with_capacity(2);
        if self.kind == GradKind::Conical {
            let poly: Vec<GVert> = corners.iter().map(|v| (*v, self.across(v.pos))).collect();
            let below = poly.iter().any(|p| p.1 < 0.0);
            let above = poly.iter().any(|p| p.1 > 0.0);
            if below && above {
                let (end, start) = cut_poly(&poly, 0.0);
                for (side, seam) in [(end, Seam::End), (start, Seam::Start)] {
                    if side.len() >= 3 {
                        halves.push((side.into_iter().map(|(v, _)| v).collect(), seam));
                    }
                }
            } else {
                halves.push((corners.to_vec(), if below { Seam::End } else { Seam::Start }));
            }
        } else {
            halves.push((corners.to_vec(), Seam::Free));
        }
        for (poly, seam) in halves {
            let at = |v: Vertex| (v, self.u_on(v.pos, seam));
            for k in 1..poly.len() - 1 {
                self.refine([at(poly[0]), at(poly[k]), at(poly[k + 1])], seam, 0, budget, out);
            }
        }
    }

    /// Halves `tri`'s longest edge that `needs_split` until none does.
    fn refine(&self, tri: [GVert; 3], seam: Seam, depth: u32, budget: &mut usize, out: &mut Vec<[GVert; 3]>) {
        if depth < REFINE_MAX_DEPTH && *budget > 1 {
            let mut best: Option<(usize, f32)> = None;
            for e in 0..3 {
                let (a, b) = (tri[e].0.pos, tri[(e + 1) % 3].0.pos);
                if self.needs_split(a, b, seam) {
                    let len = (b - a).length_sq();
                    if best.is_none_or(|(_, l)| len > l) {
                        best = Some((e, len));
                    }
                }
            }
            if let Some((e, _)) = best {
                let (i, j, k) = (e, (e + 1) % 3, (e + 2) % 3);
                let (a, b) = (&tri[i].0, &tri[j].0);
                let v = if (a.pos.x, a.pos.y) <= (b.pos.x, b.pos.y) { lerp_vertex(a, b, 0.5) } else { lerp_vertex(b, a, 0.5) };
                let m = (v, self.u_on(v.pos, seam));
                *budget -= 1;
                self.refine([tri[i], m, tri[k]], seam, depth + 1, budget, out);
                self.refine([m, tri[j], tri[k]], seam, depth + 1, budget, out);
                return;
            }
        }
        out.push(tri);
    }
}

/// Pixel-space UIGradient basis for `rect`: `(center, unit_dir, full_length_px)`.
/// Projects along the true geometric angle `rot` in pixel space, scaled so the
/// gradient span `[0, 1]` crosses the rectangle's bounding edge along `rot`.
pub(super) fn grad_basis(rect: Rect, rot: f32, offset: [f32; 2]) -> (Pos2, egui::Vec2, f32) {
    let w = rect.width().max(1e-3);
    let h = rect.height().max(1e-3);
    let (s, c) = rot.sin_cos();
    let dir = egui::vec2(c, s);
    let diag_sin = h / w.hypot(h);
    let half_len = if s.abs() <= diag_sin {
        0.5 * w / c.abs().max(1e-6)
    } else {
        0.5 * h / s.abs().max(1e-6)
    };
    let center = rect.center() + egui::vec2(offset[0] * w, offset[1] * h);
    (center, dir, (2.0 * half_len).max(1e-3))
}

/// An sRGB channel (0..1) in linear light.
pub(super) fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// A linear-light channel (0..1) in sRGB.
pub(super) fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// Two sRGB channels mixed `f` of the way in linear light (the ends come
/// back exactly).
fn mix_linear(a: f32, b: f32, f: f32) -> f32 {
    if f <= 0.0 || a == b {
        return a;
    }
    if f >= 1.0 {
        return b;
    }
    let (la, lb) = (srgb_to_linear(a.clamp(0.0, 1.0)), srgb_to_linear(b.clamp(0.0, 1.0)));
    linear_to_srgb(la + (lb - la) * f)
}

/// Colour and transparency at t (0..1) of a UIGradient's Color and
/// Transparency (read once by the caller), the colour mixed in linear
/// light between keypoints.
pub(super) fn sample_seqs(color: &Option<Variant>, transparency: &Option<Variant>, t: f32) -> GradSample {
    let t = t.clamp(0.0, 1.0);
    let c = match color {
        Some(Variant::ColorSequence(seq)) if !seq.keypoints.is_empty() => {
            let k = &seq.keypoints;
            let mut out = [k[0].color.r, k[0].color.g, k[0].color.b];
            for w in k.windows(2) {
                if t >= w[0].time && t <= w[1].time {
                    let f = if w[1].time > w[0].time {
                        (t - w[0].time) / (w[1].time - w[0].time)
                    } else {
                        0.0
                    };
                    let (a, b) = (&w[0].color, &w[1].color);
                    out = [mix_linear(a.r, b.r, f), mix_linear(a.g, b.g, f), mix_linear(a.b, b.b, f)];
                }
            }
            if t > k[k.len() - 1].time {
                let l = &k[k.len() - 1].color;
                out = [l.r, l.g, l.b];
            }
            out
        }
        _ => [1.0, 1.0, 1.0],
    };
    let a = match transparency {
        Some(Variant::NumberSequence(seq)) if !seq.keypoints.is_empty() => {
            let k = &seq.keypoints;
            let mut out = k[0].value;
            for w in k.windows(2) {
                if t >= w[0].time && t <= w[1].time {
                    let f = if w[1].time > w[0].time {
                        (t - w[0].time) / (w[1].time - w[0].time)
                    } else {
                        0.0
                    };
                    out = w[0].value + (w[1].value - w[0].value) * f;
                }
            }
            if t > k[k.len() - 1].time {
                out = k[k.len() - 1].value;
            }
            out
        }
        _ => 0.0,
    };
    (c, a)
}

/// A premultiplied colour multiplied by a gradient sample.
fn grad_tint(c: Color32, (g, t): GradSample) -> Color32 {
    let k = 1.0 - t;
    let m = |x: u8, f: f32| (x as f32 * f * k).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(m(c.r(), g[0]), m(c.g(), g[1]), m(c.b(), g[2]), m(c.a(), 1.0))
}

/// Cuts a convex polygon (each vertex with a scalar) where the scalar
/// crosses `level`: the part at or below it and the part at or above it.
/// A cut vertex is interpolated from the same end whichever triangle owns
/// the edge, so neighbours meet without a crack, and takes `level` exactly.
fn cut_poly(poly: &[GVert], level: f32) -> (Vec<GVert>, Vec<GVert>) {
    let (mut below, mut above) = (Vec::new(), Vec::new());
    for k in 0..poly.len() {
        let j = (k + 1) % poly.len();
        let ((vk, tk), (vj, tj)) = (poly[k], poly[j]);
        if tk <= level {
            below.push(poly[k]);
        }
        if tk >= level {
            above.push(poly[k]);
        }
        if (tk < level) != (tj < level) && tk != level && tj != level {
            let (p, q, tp, tq) = if (vk.pos.x, vk.pos.y) <= (vj.pos.x, vj.pos.y) { (vk, vj, tk, tj) } else { (vj, vk, tj, tk) };
            let v = (lerp_vertex(&p, &q, (level - tp) / (tq - tp)), level);
            below.push(v);
            above.push(v);
        }
    }
    (below, above)
}

/// A UIGradient over a rect, owned (sampled into a table), for text glyphs
/// and stroke paths whose colour callbacks outlive the walk's borrow.
#[derive(Clone)]
pub(super) struct GradLut {
    lut: Arc<Vec<GradSample>>,
    geom: GradGeom,
}

impl GradLut {
    const STEPS: usize = 256;
    pub(super) fn new(d: &Document, g: Ref, rect: Rect) -> GradLut {
        let (color, transparency) = (eff_prop(d, g, "Color"), eff_prop(d, g, "Transparency"));
        let step = |i: usize| sample_seqs(&color, &transparency, i as f32 / (Self::STEPS - 1) as f32);
        GradLut {
            lut: Arc::new((0..Self::STEPS).map(step).collect()),
            geom: GradGeom::new(d, g, rect),
        }
    }
    fn at(&self, p: Pos2) -> GradSample {
        let t = self.geom.t(p).clamp(0.0, 1.0);
        self.lut[(t * (Self::STEPS - 1) as f32).round() as usize]
    }
    /// A premultiplied colour times the gradient at p.
    pub(super) fn tint(&self, p: Pos2, c: Color32) -> Color32 {
        grad_tint(c, self.at(p))
    }
}

/// Applies a `Grad` (`UIGradient`) to a laid-out galley drawn at `pos`,
/// slicing glyph triangles along every gradient stop (`Grad::mesh_with`) so
/// sharp `NumberSequence` / `ColorSequence` transitions (e.g. liquid-fill
/// text masks) stay razor-sharp instead of blurring across glyph quad
/// corners. Colour glyphs (emoji) keep their own colours.
pub(super) fn recolor_galley_grad(
    galley: &Arc<egui::Galley>,
    pos: Pos2,
    grad: &Grad,
    base_tint: Option<Color32>,
) -> Arc<egui::Galley> {
    let mut g = (**galley).clone();
    for pr in &mut g.rows {
        let off = pos.to_vec2() + pr.pos.to_vec2();
        let row = Arc::make_mut(&mut pr.row);
        let starts = std::mem::take(&mut row.visuals.color_glyph_vertex_starts);
        let is_color = |vi: usize| starts.iter().any(|&s| vi >= s as usize && vi < s as usize + 4);
        let mesh = &mut row.visuals.mesh;
        if grad.is_plain() && !grad.cuts_any(mesh, off, &is_color) {
            for (vi, v) in mesh.vertices.iter_mut().enumerate() {
                if !is_color(vi) {
                    v.color = grad.tint(v.pos + off, base_tint.unwrap_or(v.color));
                }
            }
            row.visuals.color_glyph_vertex_starts = starts;
            continue;
        }
        let mut out = Mesh::with_texture(mesh.texture_id);
        let mut new_starts = Vec::with_capacity(starts.len());
        let mut kept: Vec<Option<u32>> = vec![None; mesh.vertices.len()];
        for &s in &starts {
            let su = s as usize;
            if su + 4 <= mesh.vertices.len() {
                new_starts.push(out.vertices.len() as u32);
                for k in 0..4 {
                    kept[su + k] = Some(out.vertices.len() as u32);
                    out.vertices.push(mesh.vertices[su + k]);
                }
            }
        }
        let mut plain = Mesh::with_texture(mesh.texture_id);
        plain.vertices = mesh.vertices.iter().map(|v| Vertex { pos: v.pos + off, ..*v }).collect();
        for tri in mesh.indices.chunks_exact(3) {
            if is_color(tri[0] as usize) {
                if let (Some(a), Some(b), Some(c)) = (kept[tri[0] as usize], kept[tri[1] as usize], kept[tri[2] as usize]) {
                    out.indices.extend_from_slice(&[a, b, c]);
                }
            } else {
                plain.indices.extend_from_slice(tri);
            }
        }
        let painted = grad.mesh_with(plain, |v, s| Vertex { pos: v.pos - off, uv: v.uv, color: grad_tint(base_tint.unwrap_or(v.color), s) });
        let base = out.vertices.len() as u32;
        out.vertices.extend(painted.vertices);
        out.indices.extend(painted.indices.iter().map(|i| i + base));
        *mesh = out;
        row.visuals.color_glyph_vertex_starts = new_starts;
    }
    Arc::new(g)
}

/// Geometry relative to the text being painted. A translation leaves the
/// glyphs reusable, but a change of tile mode, scale or either radius does not.
#[derive(Clone, Copy, PartialEq, Debug)]
struct GalleyGeom {
    kind: GradKind,
    tile: GradTile,
    center: [i32; 2],
    dir: egui::Vec2,
    inv_a: f32,
    inv_b: f32,
    px_per_u: f32,
}

#[derive(Clone, Debug)]
pub(super) struct GradGalleyKey {
    geom: GalleyGeom,
    base_tint: Option<Color32>,
    color: Option<Variant>,
    transparency: Option<Variant>,
}

/// A UIGradient over a rect: point → (colour, transparency).
pub(super) struct Grad {
    color: Option<Variant>,
    transparency: Option<Variant>,
    geom: GradGeom,
    /// Where a mesh is cut within one tile: every keypoint time, 0 and 1
    /// (past them the sequence is held or tiled), and between them enough
    /// more that the premultiplied colour the GPU interpolates linearly
    /// (`Grad::new`) stays within an 8-bit step of the gradient.
    cuts: Vec<f32>,
}

impl Grad {
    fn galley_geom(&self, pos: Pos2) -> GalleyGeom {
        let GradGeom { kind, tile, center, dir, inv_a, inv_b, px_per_u } = self.geom;
        // Match the text cache's 1/16 px quantization to absorb scroll rounding.
        let local = (center - pos) * 16.0;
        let center = [local.x.round() as i32, local.y.round() as i32];
        GalleyGeom { kind, tile, center, dir, inv_a, inv_b, px_per_u }
    }

    pub(super) fn galley_key_matches(&self, key: &GradGalleyKey, pos: Pos2, base_tint: Option<Color32>) -> bool {
        key.geom == self.galley_geom(pos)
            && key.base_tint == base_tint
            && key.color == self.color
            && key.transparency == self.transparency
    }

    pub(super) fn galley_key(&self, pos: Pos2, base_tint: Option<Color32>) -> GradGalleyKey {
        GradGalleyKey {
            geom: self.galley_geom(pos),
            base_tint,
            color: self.color.clone(),
            transparency: self.transparency.clone(),
        }
    }

    pub(super) fn new(d: &Document, g: Ref, rect: Rect) -> Grad {
        let geom = GradGeom::new(d, g, rect);
        let (color, transparency) = (eff_prop(d, g, "Color"), eff_prop(d, g, "Transparency"));
        let mut cuts = vec![0.0, 1.0];
        if let Some(Variant::ColorSequence(s)) = &color {
            cuts.extend(s.keypoints.iter().map(|k| k.time));
        }
        if let Some(Variant::NumberSequence(s)) = &transparency {
            cuts.extend(s.keypoints.iter().map(|k| k.time));
        }
        cuts.retain(|t| (0.0..=1.0).contains(t));
        cuts.sort_by(f32::total_cmp);
        cuts.dedup();
        // The premultiplied colour (colour mixed in linear light, times
        // opacity) curves between keypoints, and the GPU draws a straight
        // line between vertices: halve each span where it is more than one
        // 8-bit step off that line, down to 1/32 px (where the sRGB curve
        // near black turns straight).
        let px_per_t = geom.px_per_u;
        let pm = |t: f32| {
            let (c, a) = sample_seqs(&color, &transparency, t);
            [c[0] * (1.0 - a), c[1] * (1.0 - a), c[2] * (1.0 - a), 1.0 - a]
        };
        let mut fine = Vec::with_capacity(cuts.len());
        for w in cuts.windows(2) {
            Self::fine_cuts(&pm, w[0], w[1], px_per_t, 0, &mut fine);
        }
        fine.extend(cuts.last());
        Grad { color, transparency, geom, cuts: fine }
    }

    /// Pushes `t0` and the cuts inside (t0, t1) that keep `pm` (the
    /// premultiplied colour) within 1/255 of straight lines between them,
    /// checked at the span's quarter points.
    fn fine_cuts(pm: &dyn Fn(f32) -> [f32; 4], t0: f32, t1: f32, px_per_t: f32, depth: u32, out: &mut Vec<f32>) {
        let mid = 0.5 * (t0 + t1);
        let (a, b) = (pm(t0), pm(t1));
        let off = [0.25f32, 0.5, 0.75]
            .iter()
            .map(|&f| {
                let m = pm(t0 + (t1 - t0) * f);
                (0..4).map(|i| (m[i] - (a[i] + (b[i] - a[i]) * f)).abs()).fold(0.0, f32::max)
            })
            .fold(0.0, f32::max);
        if depth < 16 && off > 1.0 / 255.0 && (t1 - t0) * px_per_t > 1.0 / 32.0 {
            Self::fine_cuts(pm, t0, mid, px_per_t, depth + 1, out);
            Self::fine_cuts(pm, mid, t1, px_per_t, depth + 1, out);
        } else {
            out.push(t0);
        }
    }

    /// The gradient's colour and transparency at `p`.
    pub(super) fn at(&self, p: Pos2) -> GradSample {
        sample_seqs(&self.color, &self.transparency, self.geom.t(p))
    }

    /// The gradient position at `p` before TileMode.
    #[cfg(test)]
    pub(super) fn u(&self, p: Pos2) -> f32 {
        self.geom.u(p)
    }

    /// The gradient's colour and transparency at position `u` (before
    /// TileMode).
    #[cfg(test)]
    pub(super) fn at_u(&self, u: f32) -> GradSample {
        self.sample(u, u.floor())
    }

    /// A premultiplied colour multiplied by the gradient at `p`.
    fn tint(&self, p: Pos2, c: Color32) -> Color32 {
        grad_tint(c, self.at(p))
    }

    fn sample(&self, u: f32, k: f32) -> GradSample {
        sample_seqs(&self.color, &self.transparency, self.geom.tile_t(u, k))
    }

    /// Linear and Clamp: `t` is linear across a triangle no cut crosses.
    fn is_plain(&self) -> bool {
        self.geom.kind == GradKind::Linear && self.geom.tile == GradTile::Clamp
    }

    /// Whether a cut crosses a triangle of `m` (drawn at `off`) other than
    /// the colour glyphs' (`is_color`).
    fn cuts_any(&self, m: &Mesh, off: egui::Vec2, is_color: &dyn Fn(usize) -> bool) -> bool {
        m.indices.chunks_exact(3).any(|tri| {
            if is_color(tri[0] as usize) {
                return false;
            }
            let Some(us) = tri
                .iter()
                .map(|&i| m.vertices.get(i as usize).map(|v| self.geom.u(v.pos + off)))
                .collect::<Option<Vec<f32>>>()
            else {
                return false;
            };
            let lo = us.iter().copied().fold(f32::INFINITY, f32::min);
            let hi = us.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let first = self.cuts.partition_point(|&k| k <= lo + 1e-4);
            first < self.cuts.len() && self.cuts[first] < hi - 1e-4
        })
    }

    /// `m` (drawn in white, its vertex alpha the coverage: 0 on an
    /// anti-aliased fringe) coloured `col(gradient sample)`.
    pub(super) fn mesh(&self, m: Mesh, col: &dyn Fn(GradSample) -> Color32) -> Mesh {
        self.mesh_with(m, |v, s| {
            let c = col(s);
            let k = v.color.a() as f32 / 255.0;
            let s = |x: u8| (x as f32 * k).round() as u8;
            Vertex {
                pos: v.pos,
                uv: v.uv,
                color: Color32::from_rgba_premultiplied(s(c.r()), s(c.g()), s(c.b()), s(c.a())),
            }
        })
    }

    /// Modulates an already-coloured premultiplied mesh by `tint`, `alpha`,
    /// and this gradient, cutting triangles at gradient keypoints so steps
    /// stay sharp while preserving each vertex's own RGB and alpha (e.g. a
    /// black silhouette `ViewportFrame` inside a `CanvasGroup`).
    pub(super) fn modulate_mesh(&self, m: Mesh, tint: [f32; 3], alpha: f32) -> Mesh {
        self.mesh_with(m, |v, (gc, gt)| {
            let a = (alpha * (1.0 - gt)).clamp(0.0, 1.0);
            let r = (v.color.r() as f32 * tint[0] * gc[0] * a).round().clamp(0.0, 255.0) as u8;
            let g = (v.color.g() as f32 * tint[1] * gc[1] * a).round().clamp(0.0, 255.0) as u8;
            let b = (v.color.b() as f32 * tint[2] * gc[2] * a).round().clamp(0.0, 255.0) as u8;
            let ca = (v.color.a() as f32 * a).round().clamp(0.0, 255.0) as u8;
            Vertex {
                pos: v.pos,
                uv: v.uv,
                color: Color32::from_rgba_premultiplied(r, g, b, ca),
            }
        })
    }

    /// The lines a mesh spanning `u` in `lo..hi` is cut along: the cuts of
    /// one tile, for Repeat / Mirror repeated (Mirror's reversed in odd
    /// tiles) over every tile the mesh reaches.
    fn levels(&self, (lo, hi): (f32, f32)) -> Cow<'_, [f32]> {
        if self.geom.tile == GradTile::Clamp {
            return Cow::Borrowed(&self.cuts);
        }
        let k0 = lo.floor();
        let tiles = hi.ceil() - k0;
        if !(0.0..MAX_LEVELS as f32).contains(&tiles) {
            return Cow::Owned(Vec::new());
        }
        let tiles = tiles as usize;
        let per_tile: &[f32] = if tiles * self.cuts.len() <= MAX_LEVELS { &self.cuts } else { &[0.0, 1.0] };
        let mut v = Vec::with_capacity(tiles * per_tile.len());
        for i in 0..tiles {
            let k = k0 + i as f32;
            let mirrored = self.geom.tile == GradTile::Mirror && k.rem_euclid(2.0) >= 1.0;
            v.extend(per_tile.iter().map(|&c| k + if mirrored { 1.0 - c } else { c }));
        }
        v.sort_by(f32::total_cmp);
        v.dedup();
        Cow::Owned(v)
    }

    /// Paints every vertex of `m` with `paint(vertex, gradient sample)`.
    /// Vertex colours are interpolated linearly, so the triangles are first
    /// cut along every line where the gradient crosses a keypoint (and a
    /// tile edge): a hard step (a health bar cut by a 0.001-wide
    /// transparency step) stays a hard step instead of blurring across the
    /// whole triangle, and a narrow peak between two vertices isn't lost.
    /// The curved types' triangles are refined first (`GradGeom::prepare`).
    pub(super) fn mesh_with(&self, m: Mesh, paint: impl Fn(&Vertex, GradSample) -> Vertex) -> Mesh {
        let geom = &self.geom;
        let mut out = Mesh::with_texture(m.texture_id);
        let us: Vec<f32> = m.vertices.iter().map(|v| geom.u(v.pos)).collect();
        let levels = self.levels(geom.u_range(&us));
        // Linear and Clamp: a triangle no cut crosses keeps its shared
        // vertices, each coloured once.
        let plain = self.is_plain();
        let mut shared: Vec<Option<u32>> = if plain { vec![None; m.vertices.len()] } else { Vec::new() };
        let mut budget = REFINE_BUDGET;
        let mut tris: Vec<[GVert; 3]> = Vec::new();
        // A curved gradient repeatedly visits the same points while refining
        // triangles and cutting the color stops. Share only identical inputs to
        // the paint function, including the side of a seam. Limit scratch space
        // even for a highly tiled or very large input mesh.
        let mut painted = rustc_hash::FxHashMap::default();
        let mut emit = |out: &mut Mesh, poly: &[GVert]| {
            let k = (poly.iter().map(|v| v.1).sum::<f32>() / poly.len() as f32).floor();
            if plain {
                let base = out.vertices.len() as u32;
                out.vertices.extend(poly.iter().map(|(v, u)| paint(v, self.sample(*u, k))));
                for i in 1..poly.len() as u32 - 1 {
                    out.indices.extend_from_slice(&[base, base + i, base + i + 1]);
                }
                return;
            }
            let mut fan = poly.iter().map(|(v, u)| {
                let t = geom.tile_t(*u, k);
                let key = ([v.pos.x, v.pos.y, v.uv.x, v.uv.y, t].map(f32::to_bits), v.color);
                if painted.len() >= 4096 {
                    painted.clear();
                }
                *painted.entry(key).or_insert_with(|| {
                    let i = out.vertices.len() as u32;
                    out.vertices.push(paint(v, sample_seqs(&self.color, &self.transparency, t)));
                    i
                })
            });
            if let (Some(first), Some(mut prev)) = (fan.next(), fan.next()) {
                for next in fan {
                    out.indices.extend_from_slice(&[first, prev, next]);
                    prev = next;
                }
            }
        };
        for tri in m.indices.chunks_exact(3) {
            let (Some(a), Some(b), Some(c)) = (
                m.vertices.get(tri[0] as usize),
                m.vertices.get(tri[1] as usize),
                m.vertices.get(tri[2] as usize),
            ) else { continue };
            let [ua, ub, uc] = [0, 1, 2].map(|i| us[tri[i] as usize]);
            if plain {
                let (lo, hi) = (ua.min(ub).min(uc), ua.max(ub).max(uc));
                let first = levels.partition_point(|&k| k <= lo);
                if levels.partition_point(|&k| k < hi) <= first {
                    for &i in tri {
                        let o = *shared[i as usize].get_or_insert_with(|| {
                            let v = &m.vertices[i as usize];
                            let p = paint(v, self.sample(us[i as usize], 0.0));
                            out.vertices.push(p);
                            out.vertices.len() as u32 - 1
                        });
                        out.indices.push(o);
                    }
                    continue;
                }
            }
            tris.clear();
            geom.prepare([(*a, ua), (*b, ub), (*c, uc)], &mut budget, &mut tris);
            for t in &tris {
                let lo = t.iter().map(|v| v.1).fold(f32::INFINITY, f32::min);
                let hi = t.iter().map(|v| v.1).fold(f32::NEG_INFINITY, f32::max);
                // Sweep the levels strictly inside the triangle's span
                // upwards: what lies below one is done.
                let first = levels.partition_point(|&k| k <= lo);
                let inside = &levels[first..levels.partition_point(|&k| k < hi).max(first)];
                let mut rest: Vec<GVert> = t.to_vec();
                for &cut in inside {
                    if rest.iter().all(|v| v.1 >= cut) {
                        continue;
                    }
                    let (below, above) = cut_poly(&rest, cut);
                    if below.len() >= 3 {
                        emit(&mut out, &below);
                    }
                    rest = above;
                    if rest.len() < 3 {
                        break;
                    }
                }
                if rest.len() >= 3 {
                    emit(&mut out, &rest);
                }
            }
        }
        out
    }
}
