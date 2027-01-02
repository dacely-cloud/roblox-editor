use super::*;
use roblox_editor_core::profiler::{capture::FrameKindKey, export, SpanRec, Track};
use std::time::Instant;

#[test]
fn balance_reuses_only_complete_frames_and_ages_out_old_ones() {
    let mut cap = Capture::new();
    let mut window = ProfilerWindow::new();
    assert_eq!(balance(&mut window, &cap, 0, 1), None);
    cap.tracks.push(Track { max_dur: 1000, ..Default::default() });
    for i in 0..24 {
        let start = 1000 * i;
        let end = start + 1000;
        cap.tracks[0].spans.push_back(SpanRec {
            start, end: end - 1, depth: 0, instr: 0, alloc: 0, loc: 0, name: 0,
            cat: if i % 3 == 0 { Cat::Wait } else { Cat::Script },
        });
        cap.frames.entry(FrameKindKey::Render).or_default().push_back(FrameRec { start, end });
        if i > 5 {
            cap.frames.get_mut(&FrameKindKey::Render).unwrap().pop_front();
        }
        for lo in [0, start.saturating_sub(1200)] {
            let expected = analysis::cpu_gpu_balance(&cap, lo, end);
            assert_eq!(balance(&mut window, &cap, lo, end), expected);
            assert_eq!(balance(&mut window, &cap, lo, end), expected);
        }
        assert!(!window.breakdown.contains_key(&(start, end)));
        assert!(window.breakdown.len() <= cap.render_frames().len() * 2);
        cap.tracks[0].spans.back_mut().unwrap().cat = Cat::Render;
        assert_eq!(balance(&mut window, &cap, 0, end), analysis::cpu_gpu_balance(&cap, 0, end));
    }
}

/// Run against a real capture with PROFILE_CAPTURE=/path/to/input.rsprof
/// and cargo test -p roblox-editor-profiler-ui selection_cost -- --ignored --nocapture.
#[test]
#[ignore = "requires a local MicroProfiler capture"]
fn selection_cost() {
    let file = std::env::var_os("PROFILE_CAPTURE").expect("set PROFILE_CAPTURE");
    let cap = export::open(std::path::Path::new(&file)).unwrap();
    let mut window = ProfilerWindow::new();
    let frames = cap.render_frames();
    for len in [1, 60, frames.len()] {
        let lo = frames[frames.len().saturating_sub(len)].start;
        let hi = frames.back().unwrap().end;
        let table = || analysis::hot_list(&cap, lo, hi, |_| true);
        let summary = || analysis::hottest_scopes(&cap, lo, hi, |_| true);
        let original = || analysis::cpu_gpu_balance(&cap, lo, hi);
        let mut cached = || balance(&mut window, &cap, lo, hi);
        let expected: Vec<_> = table().iter().map(|e| analysis::ScopeTime {
            name: e.name, cat: e.cat, self_ns: e.stats.self_ns,
        }).collect();
        assert_eq!(summary(), expected);
        assert_eq!(cached(), original());
        println!("frames={len} self time {} -> {} us, balance {} -> {} us",
            median_us(table), median_us(summary), median_us(original), median_us(cached));
    }
}

fn median_us<T>(mut run: impl FnMut() -> T) -> u128 {
    let mut samples = [0; 9];
    for t in &mut samples {
        let start = Instant::now();
        std::hint::black_box(run());
        *t = start.elapsed().as_micros();
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}
