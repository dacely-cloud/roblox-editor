#!/usr/bin/env bash
# Build only the standalone player. No editor boot packs, CDN fetches, proxy or account UI.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/bin:$PATH"
export CARGO_INCREMENTAL=0
target=wasm32-unknown-unknown
profile=release-web
target_dir="${CARGO_TARGET_DIR:-target}/$target/$profile"
cargo rustc --locked --profile "$profile" --target "$target" -p roblox-editor-web \
  --bin roblox-editor-web --no-default-features --features preview -j "${CARGO_BUILD_JOBS:-6}" \
  -- -Clink-arg=--max-memory=2147483648

# Generate bindings in temporary storage. Keep the last working preview on tool failure.
mkdir -p dist
stage="$(mktemp -d dist/.preview.XXXXXXXX)"
trap 'rm -rf "$stage"' EXIT
wasm-bindgen --target web --no-typescript --out-dir "$stage" --out-name player \
  "$target_dir/roblox-editor-web.wasm"
cp web/preview/{index.html,preview.css} "$stage/"
cat web/audio.js web/preview/{worker,page,preview}.js > "$stage/preview.js"
test -s "$stage/player.js"
test -s "$stage/player_bg.wasm"
chmod 755 "$stage"
rm -rf dist/preview
mv "$stage" dist/preview
du -sh dist/preview
