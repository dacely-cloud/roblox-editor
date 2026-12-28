#!/bin/sh
# Install roblox-editor for the current user on Linux: uses a bundled binary or builds,
# then adds it to your PATH, your app launcher and your icon theme.
#
#   ./install.sh                    install bundle (or build source) into ~/.local
#   ./install.sh --no-build         install the binary already in target/<profile>
#   ./install.sh --profile PROFILE  Cargo profile to build/install (default: release; e.g. agent)
#   ./install.sh --prefix DIR       install somewhere else (default: ~/.local)
#   ./install.sh --uninstall        remove everything this script installed
#
# Your places, settings, sign-in and the downloaded Studio content
# (~/.local/share/roblox-editor, ~/.config/roblox-editor) are never touched.
set -eu

if [ "$(uname -s)" = Darwin ]; then
    echo "On macOS, build the app instead: tools/macos/bundle.sh (then move" >&2
    echo "target/macos/roblox-editor.app to Applications)." >&2
    exit 1
fi

prefix="$HOME/.local"
profile="release"
build=1
repo=$(cd "$(dirname "$0")" && pwd)
[ ! -f "$repo/roblox-editor" ] || build=0
uninstall=0

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) [ -n "${2-}" ] || { echo "--prefix needs a folder" >&2; exit 1; }
                  prefix="$2"; shift ;;
        --prefix=) echo "--prefix needs a folder" >&2; exit 1 ;;
        --prefix=*) prefix="${1#--prefix=}" ;;
        --profile) [ -n "${2-}" ] || { echo "--profile needs a name" >&2; exit 1; }
                   profile="$2"; shift ;;
        --profile=) echo "--profile needs a name" >&2; exit 1 ;;
        --profile=*) profile="${1#--profile=}" ;;
        --no-build) build=0 ;;
        --uninstall) uninstall=1 ;;
        -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $1 (see --help)" >&2; exit 1 ;;
    esac
    shift
done

case "$prefix" in
    /*) ;;
    *) prefix="$PWD/$prefix" ;;
esac
# Reject characters that cannot safely appear in the generated launcher.
case "$prefix" in
    *'"'*|*'$'*|*'`'*|*'\'*|*'%'*|*'
'*) echo "unsupported character in installation prefix" >&2; exit 1 ;;
esac
bindir="$prefix/bin"
libdir="$prefix/lib/roblox-editor"
appdir="$prefix/share/applications"
icondir="$prefix/share/icons/hicolor"
sizes="16 24 32 48 64 128 256 512"

refresh() {
    # Let the desktop notice the launcher and icons; all of these are optional.
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$appdir" 2>/dev/null || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$icondir" 2>/dev/null || true
    for k in kbuildsycoca6 kbuildsycoca5; do
        command -v "$k" >/dev/null 2>&1 && { "$k" >/dev/null 2>&1 || true; break; }
    done
    return 0
}

if [ "$uninstall" = 1 ]; then
    rm -f "$bindir/roblox-editor" "$appdir/roblox-editor.desktop"
    rm -f "$libdir/roblox-editor" "$libdir/api-dump.json"
    rm -rf "$libdir/plugins"
    rmdir "$libdir" 2>/dev/null || true
    for s in $sizes; do rm -f "$icondir/${s}x${s}/apps/roblox-editor.png"; done
    rm -f "$icondir/scalable/apps/roblox-editor.svg"
    refresh
    echo "roblox-editor uninstalled from $prefix"
    exit 0
fi

if [ "$build" = 1 ]; then
    cargo=$(command -v cargo || true)
    [ -n "$cargo" ] || [ ! -x "$HOME/.cargo/bin/cargo" ] || cargo="$HOME/.cargo/bin/cargo"
    if [ -z "$cargo" ]; then
        echo "cargo not found: install stable Rust (https://rustup.rs) and try again" >&2
        exit 1
    fi
    if [ "$profile" = "release" ]; then
        (cd "$repo" && "$cargo" build --release --locked --bin roblox-editor)
    elif [ "$profile" = "debug" ] || [ "$profile" = "dev" ]; then
        (cd "$repo" && "$cargo" build --locked --bin roblox-editor)
    else
        (cd "$repo" && "$cargo" build --profile "$profile" --locked --bin roblox-editor)
    fi
fi

target=${CARGO_TARGET_DIR:-target}
case "$target" in
    /*) ;;
    *) target="$repo/$target" ;;
esac
profile_dir="$profile"
[ "$profile_dir" != "dev" ] || profile_dir="debug"
bin="$target/$profile_dir/roblox-editor"
[ ! -f "$repo/roblox-editor" ] || bin="$repo/roblox-editor"
if [ ! -x "$bin" ]; then
    echo "no build found at $bin (run without --no-build)" >&2
    exit 1
fi

# The binary and the API dump it reads at runtime live together, so the
# install keeps working after this folder is moved or deleted.
mkdir -p "$bindir" "$libdir" "$appdir"
install -m 755 "$bin" "$libdir/roblox-editor.new"
mv -f "$libdir/roblox-editor.new" "$libdir/roblox-editor"
install -m 644 "$repo/api-dump.json" "$libdir/api-dump.json"
rm -rf "$libdir/plugins"
if [ -d "$repo/plugins" ]; then
    cp -R "$repo/plugins" "$libdir/plugins"
fi

cat > "$bindir/roblox-editor" <<EOF
#!/bin/sh
# Installed by roblox-editor's install.sh; ./install.sh --uninstall removes it.
: "\${ROBLOX_EDITOR_API_DUMP:=$libdir/api-dump.json}"
: "\${ROBLOX_EDITOR_SUITE_PLUGINS_DIR:=$libdir/plugins}"
export ROBLOX_EDITOR_API_DUMP ROBLOX_EDITOR_SUITE_PLUGINS_DIR
exec "$libdir/roblox-editor" "\$@"
EOF
chmod 755 "$bindir/roblox-editor"

for s in $sizes; do
    install -D -m 644 "$repo/assets/icons/roblox-editor-$s.png" "$icondir/${s}x${s}/apps/roblox-editor.png"
done
install -D -m 644 "$repo/assets/icons/roblox-editor.svg" "$icondir/scalable/apps/roblox-editor.svg"

# Point the launcher at the full path, so it works even when $bindir
# isn't on the desktop session's PATH.
while IFS= read -r line; do
    case "$line" in
        Exec=roblox_editor*) printf 'Exec="%s/roblox-editor"%s\n' "$bindir" "${line#Exec=roblox_editor}" ;;
        *) printf '%s\n' "$line" ;;
    esac
done < "$repo/assets/linux/roblox-editor.desktop" > "$appdir/roblox-editor.desktop"
chmod 644 "$appdir/roblox-editor.desktop"

refresh

echo "roblox-editor installed to $prefix"
case ":$PATH:" in
    *":$bindir:"*) echo "run it from your app launcher, or type: roblox-editor" ;;
    *) echo "run it from your app launcher, or add $bindir to your PATH to type: roblox-editor" ;;
esac
