"""Run the workspace tests on a Windows x64 host without a graphics card.

Use the same software backends as wgpu's Windows tests. The test executables
and their editor/player children need to find their own graphics libraries,
including when Cargo puts each test in a separate directory. The release
job never runs this script.
"""

from collections.abc import Iterator
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


WARP = (
    "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.warp/1.0.20/microsoft.direct3d.warp.1.0.20.nupkg",
    "e5fe5de661ce98b58ef9cfb736e73c0a7a2623d3bbf5f14839b2d55566d87e40",
    ["build/native/bin/x64/d3d10warp.dll"],
)
DXC = (
    "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.9.2602.24/dxc_2026_05_27.zip",
    "cf658aacf070d3045e31b8f1f8a696c2945f37c1095019481ef7c513368db3b4",
    ["bin/x64/dxcompiler.dll", "bin/x64/dxil.dll"],
)
MESA = (
    "https://github.com/pal1000/mesa-dist-win/releases/download/26.3.3/mesa3d-26.3.3-release-msvc.7z",
    "13e1eac06eae95235d9fc539479e76249aae620073db2a9f3724c25a4d92f48c",
    ["x64/opengl32.dll", "x64/libgallium_wgl.dll"],
)


def libraries(directory: Path, package: tuple[str, str, list[str]]) -> list[Path]:
    url, digest, members = package
    archive = directory / url.rsplit("/", 1)[1]
    print(f"Preparing {archive.name}", flush=True)
    subprocess.run([
        "curl.exe", "--proto", "=https", "--proto-redir", "=https", "--fail", "--silent", "--show-error",
        "--location", "--max-time", "90", "--max-filesize", "75000000", "--retry", "2", "-o", archive, url,
    ], check=True)
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
            raise ValueError(f"Unexpected contents of {archive.name}")
    subprocess.run(["7z", "e", "-bso0", f"-o{directory}", archive, *members], check=True)
    archive.unlink()
    return [directory / Path(member).name for member in members]


def executables(root: Path, suite: list[str]) -> Iterator[tuple[Path, str, bool]]:
    # Cargo unifies features across the selected packages. The standalone
    # player's test binaries have different hashes (and Windows directories)
    # from those of an all-workspace build. Query exactly what we will run.
    command = [*suite, "--no-run", "--message-format=json-render-diagnostics"]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as cargo:
        for line in cargo.stdout:
            item = json.loads(line)
            if item["reason"] != "compiler-artifact" or not item["executable"]:
                continue
            target = item["target"]
            if not item["profile"]["test"] and target["kind"] != ["bin"]:
                continue
            binary = Path(item["executable"]).resolve()
            if not binary.is_relative_to(root) or not binary.is_file():
                raise ValueError(f"Unexpected test binary {binary}")
            yield binary, target["name"], item["profile"]["test"]
        if cargo.wait():
            raise SystemExit(cargo.returncode)


def build(root: Path, workspace: list[str], player: list[str]) -> tuple[set[Path], Path]:
    directories = set()
    opengl = editor = player_test = None
    for suite in (workspace, player):
        for binary, name, test in executables(root, suite):
            directories.add(binary.parent)
            if name == "opengl" and test:
                opengl = binary.parent
            if name == "roblox-editor" and not test:
                editor = binary
            if name == "roblox_editor_player" and test:
                player_test = binary
    if opengl is None or editor is None:
        raise RuntimeError("Missing the OpenGL test or editor executable")
    if player_test is None:
        raise RuntimeError("Missing the standalone player library tests")
    print(f"Preparing graphics for player tests in {player_test.relative_to(root)}", flush=True)
    return directories, opengl


def main() -> int:
    if sys.platform != "win32":
        raise SystemExit("Run this script on Windows x64")
    compiler = os.environ.get("WGPU_DX12_COMPILER", "fxc").lower()
    if compiler not in ("fxc", "dxc", "dynamicdxc"):
        raise ValueError("Choose fxc or dxc for the Windows software graphics suite")
    root = Path("target/debug").resolve()
    player = "roblox-editor-player"
    options = ["--tests", "--locked", "--no-fail-fast"]
    workspace_suite = ["cargo", "test", "--workspace", "--exclude", player, *options]
    player_suite = ["cargo", "test", "-p", player, *options]
    directories, opengl = build(root, workspace_suite, player_suite)
    # Only a complete test build is worth caching when a test fails.
    if "GITHUB_ENV" in os.environ:
        with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
            print("CACHE_ON_FAILURE=true", file=env)

    with tempfile.TemporaryDirectory(dir=root) as temp, ExitStack() as links:
        # Hard links share one copy and fail if an existing file is in the
        # way. Remove only links we made, even if a later install/test fails.
        # Use the compiler available with the desktop package. Installing DXC
        # beside every executable changes wgpu's automatic compiler selection.
        packages = [(WARP, directories), (MESA, {opengl})]
        if compiler != "fxc":
            packages.append((DXC, directories))
        for package, targets in packages:
            for source in libraries(Path(temp), package):
                for destination in targets:
                    link = destination / source.name
                    link.hardlink_to(source)
                    links.callback(link.unlink)

        print(f"Testing WARP with {compiler.upper()} and Mesa with llvmpipe", flush=True)
        env = dict(os.environ, RUSTUDIO_SOFTWARE_GPU="1", RUSTUDIO_TEST_GPU="0",
                   GALLIUM_DRIVER="llvmpipe", WGPU_DX12_COMPILER=compiler)
        workspace_status = subprocess.run(workspace_suite, env=env).returncode
        player_status = subprocess.run([
            sys.executable, "scripts/test-with-studio.py", *player_suite,
        ], env=env).returncode
        # The full FXC run already includes every offline view.
        if compiler == "fxc":
            return workspace_status or player_status
        # When testing DXC, also exercise the desktop's FXC path.
        legacy_status = subprocess.run([
            "cargo", "test", "--workspace", "--exclude", player, "--test", "nexa_views", "--locked",
            "--", "a_view_names_the_parts_it_lacks", "--exact",
        ], env=dict(env, WGPU_DX12_COMPILER="fxc")).returncode
        return workspace_status or player_status or legacy_status


if __name__ == "__main__":
    sys.exit(main())
