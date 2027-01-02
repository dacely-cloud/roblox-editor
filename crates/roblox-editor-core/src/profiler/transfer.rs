//! Spans that cross from one instance of the engine to another. Each has its
//! own memory, clock and names, such as the browser player's script worker and
//! the worker that draws and shows the profiler.

use super::capture::TrackKind;
use super::record::{self, Name, Pending, RawSpan};
use super::Cat;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
struct Lane {
    thread: String,
    spans: Vec<Span>,
}

/// Times are nanoseconds before the packet was taken: the clocks differ.
#[derive(Serialize, Deserialize)]
struct Span {
    name: u32,
    cat: Cat,
    depth: u8,
    began: u64,
    ended: u64,
}

#[derive(Serialize, Deserialize)]
struct Packet {
    names: Vec<Arc<str>>,
    lanes: Vec<Lane>,
}

/// Takes the finished spans of every thread of this instance, for `book_spans`
/// in another. Nothing else may gather them here.
pub fn take_spans() -> Vec<u8> {
    let now = record::now_ns();
    let threads: Vec<_> = record::threads().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut names = Vec::new();
    let mut index = FxHashMap::<Arc<str>, u32>::default();
    let mut lanes = Vec::new();
    for thread in threads {
        // (counters, marks and frames describe this instance, which shows none)
        let Pending { spans, .. } = std::mem::take(&mut *thread.pending.lock().unwrap_or_else(|e| e.into_inner()));
        if spans.is_empty() {
            continue;
        }
        let spans = spans
            .iter()
            .map(|span| {
                let name = match span.name {
                    Name::Static(name) => Arc::from(name),
                    Name::Dyn(label) => record::label_name(label),
                };
                let cat = if span.cat == Cat::Auto { Cat::from_name(&name) } else { span.cat };
                let name = *index.entry(name).or_insert_with_key(|name| {
                    names.push(name.clone());
                    names.len() as u32 - 1
                });
                Span { name, cat, depth: span.depth, began: now.saturating_sub(span.start), ended: now.saturating_sub(span.end) }
            })
            .collect();
        lanes.push(Lane { thread: thread.name.lock().unwrap_or_else(|e| e.into_inner()).clone(), spans });
    }
    rmp_serde::to_vec(&Packet { names, lanes }).unwrap_or_default()
}

/// Books the spans of `take_spans` from another instance, taken `age`
/// nanoseconds ago, on lanes with the names of its threads.
pub fn book_spans(packet: &[u8], age: u64) -> Result<(), rmp_serde::decode::Error> {
    book_spans_at(packet, record::now_ns().saturating_sub(age))
}

/// Like `book_spans`, with the time of the send on this instance's profiler
/// clock. Sample it before copying or decoding the packet: that work belongs
/// to the receiver and must not shift the sender's spans into a later frame.
pub fn book_spans_at(packet: &[u8], taken: u64) -> Result<(), rmp_serde::decode::Error> {
    let packet: Packet = rmp_serde::from_slice(packet)?;
    if !record::active() {
        return Ok(());
    }
    let labels: Vec<_> = packet.names.iter().map(|name| record::intern(name)).collect();
    for lane in packet.lanes {
        let buf = record::virtual_lane(&lane.thread, TrackKind::Thread);
        let mut pending = buf.pending.lock().unwrap_or_else(|e| e.into_inner());
        for span in lane.spans {
            let Some(&label) = labels.get(span.name as usize) else { continue };
            record::add_external(&mut pending, RawSpan {
                start: taken.saturating_sub(span.began),
                end: taken.saturating_sub(span.ended),
                instr: 0,
                alloc: 0,
                loc: None,
                name: Name::Dyn(label),
                cat: span.cat,
                depth: span.depth,
            });
        }
    }
    Ok(())
}
