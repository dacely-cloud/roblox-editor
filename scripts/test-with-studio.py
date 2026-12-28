"""Run tests with Chat's pinned Studio character and control dependencies.

No installed Studio, credentials or permanent cache are required. Only the
child process sees the test directory. No Roblox files enter a release.
"""

import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from urllib.error import URLError
from urllib.request import urlopen
from zipfile import ZipFile


# Same Studio version as studio_vfs/avatar.rs. Exact archive hashes lock
# both the models and the scripts the tests will run.
RELEASE = "https://setup.rbxcdn.com/version-9b2d1d8c74404035-"
AVATAR = "2a8ae219e7b325a348f5f898ee7635b731117ec008549d900e228ec680c5932a"
SCRIPTS = "cbd320e4deb8b5f5ee9b758c1aa7eace912d01a2044cbb667e48f4ca6f0d0a31"


def archive(name: str, expected: str) -> ZipFile:
    for attempt in range(3):
        try:
            with urlopen(RELEASE + name, timeout=25) as response:
                data = response.read(4_000_000)
            if hashlib.sha256(data).hexdigest() != expected:
                raise ValueError(f"Unexpected contents of {name}")
            return ZipFile(io.BytesIO(data))
        except (URLError, TimeoutError):
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)


def install(files: ZipFile, root: Path, prefixes: tuple[str, ...]) -> None:
    for entry in files.infolist():
        name = entry.filename.replace("\\", "/").lstrip("/")
        if name.endswith("/") or not name.startswith(prefixes):
            continue
        path = (root / name).resolve()
        if root.resolve() not in path.parents:
            raise ValueError(f"Unexpected Studio path {name}")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(files.read(entry))


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="player-") as temp:
        root = Path(temp)
        with archive("content-avatar.zip", AVATAR) as files:
            install(files, root / "content/avatar", (
                "character.rbxm", "characterR15DynamicHeadV2.rbxm", "defaultDynamicHead.rbxm", "scripts/",
            ))
        with archive("extracontent-scripts.zip", SCRIPTS) as files:
            install(files, root / "ExtraContent/scripts", ("PlayerScripts/",))
        env = dict(os.environ, ROBLOX_EDITOR_STUDIO_DIR=temp, ROBLOX_EDITOR_TEST_STUDIO_DIR=temp)
        return subprocess.run(sys.argv[1:], env=env, check=False).returncode


if __name__ == "__main__":
    raise SystemExit(main())
