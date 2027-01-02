//! The frame strip: every display frame in the ring as a bar stacked by
//! category, budget and spike lines, spikes marked red. Click selects a
//! frame, drag selects a range, right-click goes back to following the
//! newest frame.

use egui::{Align2, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use roblox_editor_core::profiler::{analysis, Capture, Cat, FrameRec};

use crate::theme::*;
use crate::{ProfilerWindow, Sel};

/// Stacking order, bottom up (Wait on top, as idle time).
const STACK: [Cat; 15] = [
    Cat::Script,
    Cat::Render,
    Cat::Physics,
    Cat::Ui,
    Cat::Gui,
    Cat::Animation,
    Cat::Network,
    Cat::Assets,
    Cat::Audio,
    Cat::Input,
    Cat::Pathfinding,
    Cat::Gpu,
    Cat::Other,
    Cat::Frame,
    Cat::Wait,
];

/// A readable scale above `v` ms.
fn nice_max(v: f64) -> f64 {
    for s in [20.0, 25.0, 40.0, 50.0, 60.0, 80.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1000.0, 2000.0, 5000.0] {
        if v <= s {
            return s;
        }
    }
    10_000.0
}

pub(crate) fn breakdown_of(w: &mut ProfilerWindow, cap: &Capture, i: usize, f: FrameRec) -> [f32; Cat::ALL.len()] {
    times(w, cap, i, f).map(|ns| ns as f32 / 1e6)
}

/// Sum before converting to milliseconds. The chart's rounded floating
/// point heights would lose precision for the very frames we care about.
pub(crate) fn balance(w: &mut ProfilerWindow, cap: &Capture, t0: u64, t1: u64) -> Option<(f64, f64)> {
    analysis::main_track(cap)?;
    analysis::cpu_gpu_balance_with(cap, t0, t1, |i, f| {
        let mut by = times(w, cap, i, f);
        by[Cat::Wait as usize] = 0;
        by.into_iter().fold(0, u64::saturating_add)
    })
}

fn times(w: &mut ProfilerWindow, cap: &Capture, i: usize, f: FrameRec) -> [u64; Cat::ALL.len()] {
    let frames = cap.render_frames();
    let key = (f.start, f.end);
    if let Some(by) = w.breakdown.get(&key) {
        return *by;
    }
    let Some(main) = analysis::main_track(cap) else { return [0; Cat::ALL.len()] };
    let by = analysis::category_breakdown(main, f.start, f.end);
    // Late lanes can still add spans to the newest frames. Bound old
    // entries to the capture ring without walking the cache every frame.
    if i + 2 < frames.len() {
        if w.breakdown.len() >= frames.len().saturating_mul(2) {
            w.breakdown.retain(|&(start, _), _| start >= frames[0].start);
        }
        w.breakdown.insert(key, by);
    }
    by
}

/// The idle colour also covers gaps where no scope was recorded. Keep the
/// strip totals intact and expose the source of that time on the hovered bar.
fn show_waits(ui: &mut Ui, cap: &Capture, f: FrameRec) {
    let Some(main) = analysis::main_track(cap) else { return };
    let mut named = std::collections::BTreeMap::<u32, u64>::new();
    let uncovered = analysis::visit_self_time(main, f.start, f.end, |span, ns| {
        if span.cat == Cat::Wait && ns != 0 {
            *named.entry(span.name).or_default() += ns;
        }
    });
    let mut rows: Vec<_> = named.into_iter().map(|(id, ns)| (cap.name(id), ns)).collect();
    if uncovered != 0 {
        rows.push(("Uninstrumented", uncovered));
    }
    rows.sort_unstable_by_key(|&(_, ns)| std::cmp::Reverse(ns));
    for (label, ns) in rows {
        ui.label(egui::RichText::new(format!("{} · {label}", crate::ms(ns))).font(small()).color(crate::theme::muted()));
    }
}

/// A sample can include work on another thread that coincided with this
/// draw. Include only samples taken in this frame, never a stale last value.
fn show_timings(ui: &mut Ui, cap: &Capture, f: FrameRec) {
    let mut first = true;
    for track in &cap.counters {
        if track.unit != roblox_editor_core::profiler::Unit::Ms {
            continue;
        }
        let i = track.samples.partition_point(|&(t, _)| t < f.start);
        let Some(&(at, value)) = track.samples.get(i) else { continue };
        if at >= f.end {
            continue;
        }
        if first {
            ui.separator();
            ui.label(egui::RichText::new("Timings that may overlap").font(small()));
            first = false;
        }
        let row = format!("{} · {}", track.unit.format(value), track.name);
        ui.label(egui::RichText::new(row).font(small()).color(crate::theme::muted()));
    }
}

pub(crate) fn show(w: &mut ProfilerWindow, ui: &mut Ui, cap: &Capture, live: bool) {
    let r = ui.max_rect();
    fill(ui, r, crate::theme::deep());
    hline(ui, r.left(), r.right(), r.bottom() - 1.0, crate::theme::line());
    let chart = Rect::from_min_max(Pos2::new(r.left() + 46.0, r.top() + 6.0), Pos2::new(r.right() - 10.0, r.bottom() - 16.0));
    let frames = cap.render_frames();
    let n = frames.len();
    let p = ui.painter().clone();
    let foot_y = chart.bottom() + 9.0;
    if n == 0 {
        p.text(chart.center(), Align2::CENTER_CENTER, if live { "Waiting for frames…" } else { "This capture has no display frames" }, small(), crate::theme::faint());
        return;
    }
    // scale from the slow end of the ring
    // (the scale changes slowly: re-sorted at most 4 times a second)
    let p99 = match w.tl.strip_p99 {
        Some((at, n0, v)) if at.elapsed().as_millis() < 250 && (live || n0 == n) => v,
        _ => {
            let mut durs: Vec<u64> = frames.iter().map(|f| f.dur()).collect();
            durs.sort_unstable();
            let v = analysis::quantile_sorted(&durs, 0.99) as f64 / 1e6;
            w.tl.strip_p99 = Some((roblox_editor_core::time::Instant::now(), n, v));
            v
        }
    };
    let max_ms = nice_max((w.cfg.spike_ms as f64 * 1.4).max(p99 * 1.1));
    let y_of = |ms: f64| chart.bottom() - (ms / max_ms).min(1.0) as f32 * chart.height();

    // columns: one per frame when they are at least 3 px wide, else the
    // slowest frame of each group
    let per = ((n as f32 * 3.0) / chart.width()).ceil().max(1.0) as usize;
    let cols = n.div_ceil(per);
    let bw = chart.width() / cols as f32;
    let gap = if bw >= 3.0 { 1.0 } else { 0.0 };
    let sel_range = match w.sel {
        Sel::Range(a, b) => Some((a, b)),
        _ => None,
    };
    let sel_frame = w.sel_frame(cap).map(|x| x.1.start);
    let mut sel_col = None;
    let spike_ns = (w.cfg.spike_ms as f64 * 1e6) as u64;
    let width = (bw - gap).max(1.0);
    let spike_color = crate::theme::bad();
    // Each category uses one of two opacities throughout the strip.
    let colors = STACK.map(|cat| {
        w.prefs.cat_visible(cat).then(|| {
            let color = w.prefs.style.cat_color(cat);
            (cat, [color.gamma_multiply(0.92), color.gamma_multiply(0.35)])
        })
    });
    // The iterator runs under egui's graphics lock. Only read capture data
    // and construct shapes here. Submit the columns in paint order.
    p.extend((0..cols).flat_map(|c| {
        let i0 = c * per;
        let i1 = ((c + 1) * per).min(n);
        let (i, f) = (i0..i1).map(|i| (i, frames[i])).max_by_key(|x| x.1.dur()).unwrap_or((i0, frames[i0]));
        if (i0..i1).any(|j| Some(frames[j].start) == sel_frame) {
            sel_col = Some(c);
        }
        let b = breakdown_of(w, cap, i, f);
        let x = chart.left() + c as f32 * bw;
        let dim = sel_range.is_some_and(|(a, z)| f.end <= a || f.start >= z);
        let mut acc = 0.0f64;
        let bars = colors.iter().flatten().filter_map(move |&(cat, palette)| {
            let v = b[cat as usize] as f64;
            if v <= 0.0 {
                return None;
            }
            let y0 = y_of(acc);
            acc += v;
            let y1 = y_of(acc);
            let rect = Rect::from_min_max(Pos2::new(x, y1), Pos2::new(x + width, y0));
            Some(egui::Shape::rect_filled(rect, 0.0, palette[dim as usize]))
        });
        bars.chain((f.dur() > spike_ns).then(|| {
            let rect = Rect::from_min_size(Pos2::new(x, chart.top()), Vec2::new(width, 3.0));
            egui::Shape::rect_filled(rect, 0.0, spike_color)
        }))
    }));
    // budget and spike lines, axis
    let budget = w.cfg.budget_ms as f64;
    let spike = w.cfg.spike_ms as f64;
    dashed_h(&p, chart.left(), chart.right(), y_of(spike), crate::theme::bad().gamma_multiply(0.55));
    dashed_h(&p, chart.left(), chart.right(), y_of(budget), crate::theme::muted().gamma_multiply(0.55));
    // axis labels, bottom up; one too close to a drawn one is left out
    let mut drawn: Vec<f32> = Vec::new();
    let mut label = |y: f32, text: String| {
        if drawn.iter().all(|d| (d - y).abs() >= 11.0) {
            p.text(Pos2::new(r.left() + 6.0, y), Align2::LEFT_CENTER, text, tiny(), crate::theme::faint());
            drawn.push(y);
        }
    };
    label(chart.bottom(), "0 ms".into());
    label(y_of(budget), format!("{budget:.1}"));
    label(y_of(spike), format!("{spike:.1}"));
    if max_ms > spike * 1.6 {
        label(chart.top() + 4.0, format!("{max_ms:.0}"));
    }
    // selection
    let col_of_time = |t: u64| -> f32 {
        let i = frames.partition_point(|f| f.start < t).min(n - 1);
        chart.left() + (i / per) as f32 * bw
    };
    if let Some((a, b)) = sel_range {
        let x0 = col_of_time(a);
        let x1 = col_of_time(b.saturating_sub(1)) + bw;
        p.rect_filled(Rect::from_min_max(Pos2::new(x0, chart.top()), Pos2::new(x1, chart.bottom())), 0.0, crate::theme::accent().gamma_multiply(0.10));
        p.rect_filled(Rect::from_min_size(Pos2::new(x0, chart.top()), Vec2::new(1.5, chart.height())), 0.0, crate::theme::accent());
        p.rect_filled(Rect::from_min_size(Pos2::new(x1, chart.top()), Vec2::new(1.5, chart.height())), 0.0, crate::theme::accent());
    } else if let Some(c) = sel_col {
        let x = chart.left() + c as f32 * bw;
        p.rect_stroke(Rect::from_min_size(Pos2::new(x - 1.0, chart.top()), Vec2::new(bw + 1.0, chart.height())), 0.0, Stroke::new(1.5, crate::theme::white()), egui::StrokeKind::Middle);
    }

    // footer: span, what's selected, now
    let span_s = frames.back().map(|l| l.end).unwrap_or(0).saturating_sub(frames.front().map(|f| f.start).unwrap_or(0)) as f64 / 1e9;
    p.text(Pos2::new(chart.left(), foot_y), Align2::LEFT_CENTER, format!("−{span_s:.1} s"), tiny(), crate::theme::faint());
    p.text(Pos2::new(chart.right(), foot_y), Align2::RIGHT_CENTER, if live { "now" } else { "end" }, tiny(), crate::theme::faint());
    let mid = match w.sel {
        Sel::Range(a, b) => {
            let i0 = frames.partition_point(|f| f.start < a);
            let i1 = frames.partition_point(|f| f.start < b);
            format!(
                "Selection: frames {} – {} · {} frames · {:.2} s · right-click to clear",
                crate::spaced(cap.frames_trimmed + i0 as u64),
                crate::spaced(cap.frames_trimmed + i1.saturating_sub(1) as u64),
                i1 - i0,
                (b - a) as f64 / 1e9
            )
        }
        _ => match w.sel_frame(cap) {
            Some((i, f)) => format!(
                "Frame #{} {} · {:.1} ms · click a frame, drag for a range",
                crate::spaced(cap.frames_trimmed + i as u64),
                if w.sel == Sel::Latest && live { "(newest)" } else { "selected" },
                f.ms()
            ),
            None => "click a frame, drag for a range".into(),
        },
    };
    p.text(Pos2::new(chart.center().x, foot_y), Align2::CENTER_CENTER, mid, tiny(), crate::theme::faint());

    // input
    let resp = ui.interact(chart, ui.id().with("strip"), Sense::click_and_drag());
    let frame_at = |x: f32| -> usize {
        let c = (((x - chart.left()) / bw).floor().max(0.0) as usize).min(cols - 1);
        let i0 = c * per;
        let i1 = ((c + 1) * per).min(n);
        (i0..i1).max_by_key(|&i| frames[i].dur()).unwrap_or(i0)
    };
    if let Some(pos) = resp.hover_pos() {
        let i = frame_at(pos.x);
        let f = frames[i];
        let b = breakdown_of(w, cap, i, f);
        let x = chart.left() + (i / per) as f32 * bw;
        p.rect_filled(Rect::from_min_size(Pos2::new(x, chart.top()), Vec2::new(bw.max(1.0), chart.height())), 0.0, crate::theme::white().gamma_multiply(0.06));
        if !resp.dragged() {
            resp.clone().on_hover_ui_at_pointer(|ui| {
                ui.label(egui::RichText::new(format!("Frame #{} · {:.2} ms", crate::spaced(cap.frames_trimmed + i as u64), f.ms())).font(strong(13.0, ui)).color(crate::theme::white()));
                let mut parts: Vec<(Cat, f32)> = STACK.iter().map(|c| (*c, b[*c as usize])).filter(|x| x.1 > 0.05).collect();
                parts.sort_by(|a, b| b.1.total_cmp(&a.1));
                for (c, v) in parts {
                    kv_swatch(ui, w.prefs.style.cat_color(c), c.name(), &format!("{v:.2} ms"));
                    if c == Cat::Wait {
                        show_waits(ui, cap, f);
                    }
                }
                show_timings(ui, cap, f);
            });
        }
    }
    if resp.drag_started() {
        if let Some(pos) = resp.interact_pointer_pos() {
            w.tl.strip_drag = Some(frame_at(pos.x));
        }
    }
    if resp.dragged() {
        if let (Some(a), Some(pos)) = (w.tl.strip_drag, resp.interact_pointer_pos()) {
            let b = frame_at(pos.x);
            let (lo, hi) = (a.min(b), a.max(b));
            if lo != hi {
                w.sel = Sel::Range(frames[lo].start, frames[hi].end);
            }
        }
    }
    if resp.drag_stopped() {
        w.tl.strip_drag = None;
        w.table.invalidate();
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let i = frame_at(pos.x);
            w.sel = if i + 1 == n && live { Sel::Latest } else { Sel::Frame(frames[i].start) };
            w.tl.pinned = None;
            w.table.invalidate();
        }
    }
    if resp.secondary_clicked() {
        w.sel = Sel::Latest;
        w.table.invalidate();
    }
}

#[cfg(test)]
#[path = "strip_tests.rs"]
mod tests;
