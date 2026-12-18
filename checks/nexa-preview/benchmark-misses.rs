// Compile this standalone check with rustc -O --edition 2021.
// Compare equal capacity and the same number of duplicate misses in each run.
#[path = "../../crates/roblox-editor-core/src/studio_vfs/preview.rs"]
#[allow(dead_code)]
mod preview;
use preview::{next_preview_miss, record, trace_preview_misses};

fn main() {
    use std::{hint::black_box, time::Instant};
    trace_preview_misses();
    for id in 1..=127 {
        record(id);
        assert_eq!(next_preview_miss(), Some(id));
    }
    for _ in 0..5 {
        let before = Instant::now();
        for _ in 0..10_000 {
            for id in 1..=127 {
                record(black_box(id));
            }
        }
        println!("1270000 repeat misses in {:?}", before.elapsed());
        assert_eq!(next_preview_miss(), None);
    }
}
