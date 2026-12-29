use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

#[path = "src/api/dump.rs"]
mod dump;

fn pack(index: impl serde::Serialize) -> Vec<u8> {
    lz4_flex::block::compress_prepend_size(&rmp_serde::to_vec(&index).expect("serialize API index"))
}

/// Builds the workspace's api-dump.json into the crate (gzipped, `api.rs`'s
/// built-in copy) for every target: a binary built where its source tree
/// isn't later (wasm, a git dependency, a build host) still has the dump.
fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest_dir.join("../../api-dump.json");
    println!("cargo:rerun-if-changed={}", src.display());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dst = out_dir.join("api-dump.json.gz");
    let raw = fs::read(&src).expect("failed to read workspace api-dump.json");
    println!("cargo:rerun-if-changed=src/api/dump.rs");
    let text = std::str::from_utf8(&raw).expect("API dump must be UTF-8");
    fs::write(out_dir.join("api-dump.hash"), blake3::hash(&raw).as_bytes()).unwrap();
    fs::write(out_dir.join("api.index"), pack(dump::parse(text).expect("API index"))).unwrap();
    fs::write(out_dir.join("access.index"), pack(dump::access(text).expect("access index"))).unwrap();
    let file = File::create(&dst).expect("failed to create api-dump.json.gz");
    let mut enc = flate2::write::GzEncoder::new(file, flate2::Compression::best());
    enc.write_all(&raw).expect("failed to gzip api-dump.json");
    enc.finish().expect("failed to finish api-dump.json.gz");
}
