"""Builds each check place and captures it, to be looked at.

    python3 checks/render-parity/run.py BINARY OUT_DIR [NAME ...]

A place is NAME.luau, run once in an empty place; its `-- camera:` line is a
JSON list of [eye xyz, target xyz, field of view]. `-- expect:` says what the
picture must show. Studio's own content has to be installed for the images."""
import json
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).parent


def capture(binary: str, out: pathlib.Path, script: pathlib.Path) -> None:
    source = script.read_text()
    said = {key: rest.strip() for line in source.splitlines() if line.startswith("-- ")
            for key, _, rest in [line[3:].partition(":")]}
    place = out / f"{script.stem}.rbxl"
    try:
        subprocess.run([binary, "--nexa-edit"], check=True, text=True, stdout=subprocess.DEVNULL,
                       input=json.dumps({"output": str(place), "script": source, "depth": 0}))
        shot = out / f"{script.stem}.png"
        views = [{"output": str(shot), "at": 2, "camera": json.loads(said["camera"])}]
        subprocess.run([binary, str(place), "--headless", "--play-only", "--from-play", "--fixed-dt", "60hz",
                        "--window", "1280x720", "--quality", "21", "--nexa-views", json.dumps(views)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if not shot.is_file():
            raise SystemExit(f"{script.stem}: no picture")
        print(f"{shot}: {said['expect']}")
    finally:
        place.unlink(missing_ok=True)


def main() -> None:
    binary, out, names = sys.argv[1], pathlib.Path(sys.argv[2]).resolve(), sys.argv[3:]
    out.mkdir(parents=True, exist_ok=True)
    for script in sorted(HERE.glob("*.luau")):
        if not names or script.stem in names:
            capture(binary, out, script)


main()
