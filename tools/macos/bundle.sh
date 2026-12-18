#!/bin/sh
# Builds roblox-editor.app (and a zip of it) for macOS.
#
#   tools/macos/bundle.sh                # this Mac's architecture
#   tools/macos/bundle.sh --universal    # Apple Silicon + Intel in one app
#
# Output: target/macos/roblox-editor.app and target/macos/roblox-editor-<version>-macos-<arch>.zip
#
# The app is ad-hoc signed, not notarized: the first time, open it with
# right-click > Open (or System Settings > Privacy & Security > Open Anyway).
set -eu

cd "$(dirname "$0")/../.."
ROOT=$(pwd)

UNIVERSAL=0
for a in "$@"; do
    case "$a" in
        --universal) UNIVERSAL=1 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
# The oldest macOS the app runs on (Rust's own minimum for Apple Silicon).
export MACOSX_DEPLOYMENT_TARGET=11.0

OUT="$ROOT/target/macos"
APP="$OUT/roblox-editor.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

if [ "$UNIVERSAL" = 1 ]; then
    ARCH=universal
    for t in aarch64-apple-darwin x86_64-apple-darwin; do
        rustup target add "$t" >/dev/null 2>&1 || true
        cargo build --workspace --release --locked --target "$t"
    done
    lipo -create \
        target/aarch64-apple-darwin/release/roblox-editor \
        target/x86_64-apple-darwin/release/roblox-editor \
        -output "$APP/Contents/MacOS/roblox-editor"
else
    ARCH=$(uname -m)
    cargo build --workspace --release --locked
    cp target/release/roblox-editor "$APP/Contents/MacOS/roblox-editor"
fi

# Data files read at run time (platform::resource).
cp api-dump.json "$APP/Contents/Resources/"
[ ! -d plugins ] || cp -R plugins "$APP/Contents/Resources/plugins"

# Icon: an .iconset from the PNGs in assets/icons.
ICONSET="$OUT/roblox-editor.iconset"
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
    cp "assets/icons/roblox-editor-$s.png" "$ICONSET/icon_${s}x${s}.png"
    d=$((s * 2))
    cp "assets/icons/roblox-editor-$d.png" "$ICONSET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/roblox-editor.icns"
rm -rf "$ICONSET"

# Info.plist versions are three integers: a pre-release (0.3.3-alpha.1)
# carries its core version there and the full one in the zip name.
sed "s/@VERSION@/${VERSION%%[-+]*}/g" tools/macos/Info.plist > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" >/dev/null

# Ad-hoc signature: required to run on Apple Silicon; no Apple ID involved.
codesign --force --deep --sign - "$APP"
codesign --verify --strict "$APP"

ZIP="$OUT/roblox-editor-$VERSION-macos-$ARCH.zip"
rm -f "$ZIP"
(cd "$OUT" && ditto -c -k --keepParent roblox-editor.app "$ZIP")
echo "$APP"
echo "$ZIP"
