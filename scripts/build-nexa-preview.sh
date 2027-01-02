#!/usr/bin/env bash
# Build only the standalone player. No editor boot packs, CDN fetches, proxy or account UI.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/bin:$PATH"
export CARGO_INCREMENTAL=0

# Mismatched glue cannot read this module's descriptors. Fail before the builds.
bindgen="${WASM_BINDGEN:-wasm-bindgen}"
expected="$(awk -F '"' '/^name = "wasm-bindgen"$/ { getline; print $2; exit }' Cargo.lock)"
if [[ -z "$expected" || "$("$bindgen" --version)" != "wasm-bindgen $expected" ]]; then
  echo "Set WASM_BINDGEN to the wasm-bindgen $expected executable matching Cargo.lock." >&2
  exit 1
fi

# First the stock scripts: without Studio on disk, as in a browser, the player must
# answer every built-in file they name (docs/NEXA-PREVIEW.md, "Pictures of the stock
# controls"). HOME is empty so that an installed Studio cannot hide a gap.
record="$(realpath "${STUDIO_PLAY_RECORD:?set it to the NEXAAVT1 record the website plays with}")"
empty="$(mktemp -d)"
trap 'rm -rf "$empty"' EXIT
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$empty" \
  ROBLOX_EDITOR_CONTENT_DIR="$empty" ROBLOX_EDITOR_STUDIO_DOWNLOAD_DIR="$empty" STUDIO_PLAY_RECORD="$record" \
  cargo test --locked --profile agent -p roblox-editor-core --test preview_player -j "${CARGO_BUILD_JOBS:-6}" -- --ignored \
  | tee /dev/stderr | grep "1 passed" > /dev/null
rm -rf "$empty"
trap - EXIT

target=wasm32-unknown-unknown
profile=release-web
target_dir="${CARGO_TARGET_DIR:-target}/$target/$profile"
cargo rustc --locked --profile "$profile" --target "$target" -p roblox-editor-web \
  --bin roblox-editor-web --no-default-features --features preview -j "${CARGO_BUILD_JOBS:-6}" \
  -- -Clink-arg=--max-memory=4294967296

# The simulation again for places with Actors, with memory that workers share
# (docs/NEXA-PREVIEW.md, "Actors in parallel"). Stable Rust has no std with atomics,
# so this one builds std from the rust-src component. C++ comes out threaded
# too (vendor/luau0-src). A browser reserves all of a shared memory's maximum at
# once, and this one holds no meshes or pictures for drawing, so it stays at 2 GiB.
crew_dir="${CARGO_TARGET_DIR:-target}/crew"
crew_flags='"-Ctarget-feature=+atomics"'
for arg in --shared-memory --import-memory --max-memory=2147483648 \
  --export=__wasm_init_tls --export=__tls_size --export=__tls_align --export=__tls_base --export=__heap_base; do
  crew_flags+=",\"-Clink-arg=$arg\""
done
# (--config adds to the target's flags in .cargo/config.toml. RUSTFLAGS would replace them.)
RUSTC_BOOTSTRAP=1 CARGO_TARGET_DIR="$crew_dir" \
  cargo rustc --locked --profile "$profile" --target "$target" -Zbuild-std=std,panic_abort \
  --config "target.$target.rustflags=[$crew_flags]" \
  -p roblox-editor-web --bin roblox-editor-web --no-default-features --features preview -j "${CARGO_BUILD_JOBS:-6}"

# Generate bindings in temporary storage. Keep the last working preview on tool failure.
mkdir -p dist
stage="$(mktemp -d dist/.preview.XXXXXXXX)"
trap 'rm -rf "$stage" dist/.crew.bin' EXIT
"$bindgen" --target web --no-typescript --out-dir "$stage" --out-name player \
  "$target_dir/roblox-editor-web.wasm"
bindings="$stage/crew"
mkdir "$bindings"
"$bindgen" --target web --no-typescript --out-dir "$bindings" --out-name crew \
  "$crew_dir/$target/$profile/roblox-editor-web.wasm"
node scripts/package-nexa-crew.mjs "$bindings" dist/.crew.bin
rm -r "$bindings"
cp web/preview/{index.html,preview.css} "$stage/"
cat web/audio.js web/preview/{worker,page,preview}.js > "$stage/preview.js"
test -s "$stage/player.js"
test -s "$stage/player_bg.wasm"
chmod 755 "$stage"
rm -rf dist/preview
mv "$stage" dist/preview
mv dist/.crew.bin dist/crew.bin
du -sh dist/preview
