//! Whether a font file that a game names by asset ID can be drawn at all, and
//! in a time anyone waits for.
//!
//! The text engine stops the whole player at a file it can't open. It also
//! follows what a file repeats without counting it: a glyph made of others, a
//! PostScript subroutine that calls more of them, a colour glyph's layers.

use std::cell::Cell;
use std::collections::HashMap;

use skrifa::raw::ps::cff::blend::BlendState;
use skrifa::raw::ps::cff::index::Index;
use skrifa::raw::ps::cff::CffFontRef;
use skrifa::raw::ps::cs::{self, CharstringContext, CharstringKind, CommandSink};
use skrifa::raw::ps::error::Error;
use skrifa::raw::tables::colr::{Colr, Paint};
use skrifa::raw::tables::glyf::Glyph;
use skrifa::raw::types::{Fixed, Tag};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId};

use roblox_editor_core::offload::{Reader, Writer};

/// TrueType numbers a glyph's points with 16 bits, so no real glyph has more
/// points or parts than this, however its parts are nested. A colour glyph is
/// held to it with all its layers.
const MOST_POINTS: u32 = u16::MAX as u32;

/// What a colour layer counts for besides its points: each is filled on its
/// own (so about a thousand layers are the most).
const LAYER: u32 = 64;

/// How deep the text engine follows a colour glyph.
const DEEPEST: usize = 64;

/// The bytes of PostScript run for one glyph, as many as the text engine
/// allows TrueType instructions.
const MOST_STEPS: usize = 1_000_000;

/// How far a glyph is counted.
#[derive(Clone, Copy)]
enum Count {
    New,
    /// Being counted: found again, it contains itself.
    Open,
    Points(u32),
}

/// The character that stands for each run of characters the font has a ligature for.
pub(crate) type Ligatures = HashMap<String, char>;

/// The ligatures of a font the player can draw, and nothing for any other file.
pub(crate) fn read(file: &[u8]) -> Option<Ligatures> {
    drawable(file).then(|| crate::gui::parse_ttf_ligatures(file).unwrap_or_default())
}

/// [`read`] on a decode worker, for [`arrived`]: a large font takes longer
/// than a frame has.
pub fn work(file: &[u8]) -> Result<Vec<u8>, String> {
    let ligatures = read(file).ok_or("font: the file is damaged")?;
    let mut w = Writer::default();
    w.u32(ligatures.len() as u32);
    for (run, one) in &ligatures {
        w.bytes(run.as_bytes());
        w.u32(u32::from(*one));
    }
    Ok(w.0)
}

/// What [`work`] sent, or the error it reported.
pub(crate) fn arrived(result: Result<Vec<u8>, String>) -> Option<Ligatures> {
    let bytes = result.ok()?;
    let mut r = Reader::new(&bytes);
    (0..r.u32().ok()?)
        .map(|_| {
            let run = std::str::from_utf8(r.bytes().ok()?).ok()?;
            Some((run.to_string(), char::from_u32(r.u32().ok()?)?))
        })
        .collect()
}

/// Whether the player can open the font and draw each of its glyphs.
pub fn drawable(file: &[u8]) -> bool {
    FontRef::from_index(file, 0).is_ok_and(|font| {
        // (sizes are divided by the units of the em, and hinting stops at a
        // font without glyphs)
        if !font.head().is_ok_and(|head| head.units_per_em() > 0) || !font.maxp().is_ok_and(|maxp| maxp.num_glyphs() > 0) {
            return false;
        }
        // (variable composites: Roblox doesn't draw them, and nothing counts them)
        if font.table_data(Tag::new(b"VARC")).is_some() {
            return false;
        }
        // (the text engine takes the PostScript outlines when it can't use the others)
        let Some(mut sizes) = postscript(&font, file.len()) else { return false };
        if let (Ok(loca), Ok(glyf)) = (font.loca(None), font.glyf()) {
            let glyph = |id: u32| loca.get_glyf(GlyphId::new(id), &glyf).ok().flatten();
            let mut counts = vec![Count::New; loca.len()];
            // (each part takes six bytes and is read twice, so only glyphs that
            // lie over each other in a damaged file ever use this up)
            let mut reads = file.len();
            if !(0..loca.len() as u32).all(|id| points(id, &glyph, &mut counts, &mut reads)) {
                return false;
            }
            sizes.resize(sizes.len().max(counts.len()), 0);
            for (size, count) in sizes.iter_mut().zip(counts) {
                if let Count::Points(n) = count {
                    *size = n.max(*size);
                }
            }
        }
        font.colr().map_or(true, |colr| layers(&colr, &sizes, file.len()))
    })
}

/// Counts the points and parts of a glyph and of all it is made of, each
/// glyph once. False when it contains itself, has more than TrueType can
/// number or data for no points, or when `reads` runs out. A glyph that can't
/// be read counts as an empty one: it isn't drawn.
fn points<'a>(id: u32, glyph: &impl Fn(u32) -> Option<Glyph<'a>>, counts: &mut [Count], reads: &mut usize) -> bool {
    // (a list of its own instead of recursion: the depth is the file's word)
    let mut open = vec![id];
    while let Some(&id) = open.last() {
        let Some(count) = counts.get(id as usize).copied() else {
            open.pop();
            continue;
        };
        if matches!(count, Count::Points(_)) {
            open.pop();
            continue;
        }
        let mut sum = 0u32;
        match glyph(id) {
            // (reading points for an outline without any stops the player)
            Some(Glyph::Simple(simple)) if simple.num_points() == 0 && !simple.glyph_data().is_empty() => return false,
            Some(Glyph::Simple(simple)) => sum = simple.num_points() as u32,
            Some(Glyph::Composite(composite)) => {
                let before = open.len();
                for part in composite.components() {
                    let Some(left) = reads.checked_sub(1) else { return false };
                    *reads = left;
                    let part = u32::from(part.glyph.to_u16());
                    match counts.get(part as usize) {
                        Some(Count::Points(n)) => sum = sum.saturating_add(n + 1),
                        Some(Count::Open) => return false,
                        Some(Count::New) if part == id => return false,
                        Some(Count::New) => open.push(part),
                        None => {}
                    }
                }
                if open.len() > before {
                    counts[id as usize] = Count::Open;
                    continue;
                }
            }
            None => {}
        }
        if sum > MOST_POINTS {
            return false;
        }
        counts[id as usize] = Count::Points(sum);
        open.pop();
    }
    true
}

/// A PostScript glyph's surroundings, which count the bytes that run.
struct Counted<'a> {
    font: (&'a [u8], &'a Index<'a>, &'a Index<'a>, &'a Index<'a>),
    left: Cell<usize>,
    spent: Cell<bool>,
}

impl Counted<'_> {
    fn run<'b>(&self, code: &'b [u8]) -> Result<&'b [u8], Error> {
        match self.left.get().checked_sub(code.len() + 1) {
            Some(left) => {
                self.left.set(left);
                Ok(code)
            }
            None => {
                self.spent.set(true);
                Err(Error::CharstringNestingDepthLimitExceeded)
            }
        }
    }
}

impl CharstringContext for Counted<'_> {
    fn kind(&self) -> CharstringKind {
        self.font.kind()
    }

    fn seac_components(&self, base_code: i32, accent_code: i32) -> Result<[&[u8]; 2], Error> {
        let [base, accent] = self.font.seac_components(base_code, accent_code)?;
        Ok([self.run(base)?, self.run(accent)?])
    }

    fn global_subr(&self, index: i32) -> Result<&[u8], Error> {
        self.run(self.font.global_subr(index)?)
    }

    fn subr(&self, index: i32) -> Result<&[u8], Error> {
        self.run(self.font.subr(index)?)
    }
}

/// The points of an outline.
struct Points(u32);

impl CommandSink for Points {
    fn move_to(&mut self, _: Fixed, _: Fixed) {
        self.0 += 1;
    }

    fn line_to(&mut self, _: Fixed, _: Fixed) {
        self.0 += 1;
    }

    fn curve_to(&mut self, _: Fixed, _: Fixed, _: Fixed, _: Fixed, _: Fixed, _: Fixed) {
        self.0 += 3;
    }

    fn close(&mut self) {}
}

/// The points of each PostScript glyph, none for a font without them. `None`
/// when one takes too long.
fn postscript(font: &FontRef, length: usize) -> Option<Vec<u32>> {
    let mut sizes = Vec::new();
    // (every byte of a real font runs a few times: subroutines are shared)
    let mut left = MOST_STEPS + 32 * length;
    for name in [b"CFF ", b"CFF2"] {
        let Some(data) = font.table_data(Tag::new(name)) else { continue };
        let Ok(cff) = CffFontRef::new(data.as_bytes(), 0, None) else { continue };
        let version_2 = cff.version() == 2;
        for id in 0..cff.num_glyphs().min(MOST_POINTS) {
            let glyph = GlyphId::new(id);
            let Ok(code) = cff.charstrings().get(id as usize) else { continue };
            let Some(Ok(part)) = cff.subfont_index(glyph).map(|at| cff.subfont(at, &[])) else { continue };
            let local = match part.subrs_offset() {
                0 => Index::Empty,
                at => match cff.data().get(at as usize..).map(|data| Index::new(data, version_2)) {
                    Some(Ok(index)) => index,
                    _ => continue,
                },
            };
            let most = left.min(MOST_STEPS);
            let around = Counted {
                font: (cff.data(), cff.charstrings(), cff.global_subrs(), &local),
                left: Cell::new(most),
                spent: Cell::new(false),
            };
            let blend = cff.var_store().and_then(|store| BlendState::new(store.clone(), &[], part.vs_index()).ok());
            let mut points = Points(0);
            // (a glyph with a mistake in it isn't drawn)
            let _ = around.run(code).and_then(|code| cs::evaluate(&around, blend, code, &mut points));
            if around.spent.get() || points.0 > MOST_POINTS {
                return None;
            }
            left -= most - around.left.get();
            sizes.resize(sizes.len().max(id as usize + 1), 0);
            sizes[id as usize] = points.0.max(sizes[id as usize]);
        }
    }
    Some(sizes)
}

/// Whether each colour glyph has few enough layers and points in them.
fn layers(colr: &Colr, sizes: &[u32], length: usize) -> bool {
    if let (Some(Ok(glyphs)), Some(Ok(layers))) = (colr.base_glyph_records(), colr.layer_records()) {
        // (up to each layer: glyphs may share them)
        let mut before = vec![0u64];
        for layer in layers {
            let size = sizes.get(layer.glyph_id().to_u16() as usize).copied().unwrap_or(0);
            before.push(before[before.len() - 1] + u64::from(LAYER + size));
        }
        let last = before.len() - 1;
        for glyph in glyphs {
            let from = usize::from(glyph.first_layer_index()).min(last);
            let to = (from + usize::from(glyph.num_layers())).min(last);
            if before[to] - before[from] > u64::from(MOST_POINTS) {
                return false;
            }
        }
    }
    let Some(Ok(list)) = colr.base_glyph_list() else { return true };
    let mut paints = Paints { colr, sizes, known: HashMap::new(), reads: length };
    list.base_glyph_paint_records().iter().all(|record| match record.paint(list.offset_data()) {
        Ok(paint) => paints.count(&paint, 0).is_some(),
        Err(_) => true,
    })
}

/// The paints of version 1 colour glyphs, a graph: one paint may be in many.
struct Paints<'a> {
    colr: &'a Colr<'a>,
    sizes: &'a [u32],
    /// By where the paint is. `None`: being counted, it contains itself.
    known: HashMap<usize, Option<u32>>,
    /// Edges that may still be followed. Only paints that lie over each other
    /// in a damaged file use them up.
    reads: usize,
}

impl Paints<'_> {
    /// What a paint and all in it count for, `None` when that is too much.
    fn count(&mut self, paint: &Paint, depth: usize) -> Option<u32> {
        let at = paint.offset_data().as_bytes().as_ptr() as usize;
        if let Some(known) = self.known.get(&at) {
            return *known;
        }
        self.reads = self.reads.checked_sub(1)?;
        if depth > DEEPEST {
            return None;
        }
        self.known.insert(at, None);
        let mut sum = 1u32;
        let mut inside = Vec::new();
        match paint {
            Paint::ColrLayers(p) => {
                let from = p.first_layer_index() as usize;
                for layer in from..from.saturating_add(p.num_layers().into()) {
                    inside.push(self.colr.v1_layer(layer).map(|(paint, _)| paint));
                }
            }
            Paint::Solid(_) | Paint::VarSolid(_) => {}
            Paint::LinearGradient(p) => sum += p.color_line().map_or(0, |line| line.num_stops().into()),
            Paint::VarLinearGradient(p) => sum += p.color_line().map_or(0, |line| line.num_stops().into()),
            Paint::RadialGradient(p) => sum += p.color_line().map_or(0, |line| line.num_stops().into()),
            Paint::VarRadialGradient(p) => sum += p.color_line().map_or(0, |line| line.num_stops().into()),
            Paint::SweepGradient(p) => sum += p.color_line().map_or(0, |line| line.num_stops().into()),
            Paint::VarSweepGradient(p) => sum += p.color_line().map_or(0, |line| line.num_stops().into()),
            Paint::Glyph(p) => {
                sum += LAYER + self.sizes.get(p.glyph_id().to_u16() as usize).copied().unwrap_or(0);
                inside.push(p.paint());
            }
            Paint::ColrGlyph(p) => {
                if let Ok(Some((paint, _))) = self.colr.v1_base_glyph(p.glyph_id().into()) {
                    inside.push(Ok(paint));
                }
            }
            Paint::Transform(p) => inside.push(p.paint()),
            Paint::VarTransform(p) => inside.push(p.paint()),
            Paint::Translate(p) => inside.push(p.paint()),
            Paint::VarTranslate(p) => inside.push(p.paint()),
            Paint::Scale(p) => inside.push(p.paint()),
            Paint::VarScale(p) => inside.push(p.paint()),
            Paint::ScaleAroundCenter(p) => inside.push(p.paint()),
            Paint::VarScaleAroundCenter(p) => inside.push(p.paint()),
            Paint::ScaleUniform(p) => inside.push(p.paint()),
            Paint::VarScaleUniform(p) => inside.push(p.paint()),
            Paint::ScaleUniformAroundCenter(p) => inside.push(p.paint()),
            Paint::VarScaleUniformAroundCenter(p) => inside.push(p.paint()),
            Paint::Rotate(p) => inside.push(p.paint()),
            Paint::VarRotate(p) => inside.push(p.paint()),
            Paint::RotateAroundCenter(p) => inside.push(p.paint()),
            Paint::VarRotateAroundCenter(p) => inside.push(p.paint()),
            Paint::Skew(p) => inside.push(p.paint()),
            Paint::VarSkew(p) => inside.push(p.paint()),
            Paint::SkewAroundCenter(p) => inside.push(p.paint()),
            Paint::VarSkewAroundCenter(p) => inside.push(p.paint()),
            Paint::Composite(p) => inside.extend([p.source_paint(), p.backdrop_paint()]),
        }
        for paint in inside.into_iter().flatten() {
            sum = sum.saturating_add(self.count(&paint, depth + 1)?);
        }
        if sum > MOST_POINTS {
            return None;
        }
        self.known.insert(at, Some(sum));
        Some(sum)
    }
}
