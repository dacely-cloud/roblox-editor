"""Exercise offline authoring, Play, GPU readback and H.264 motion end-to-end."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def check(binary, work):
    width, height, fps = 322, 180, 20  # Include padding on every wgpu row.
    place, video, result = (work / name for name in ("test.rbxl", "out.mp4", "result.json"))
    script = Path(__file__).with_name("move.luau").resolve()
    env = dict(os.environ, HOME=str(work), XDG_RUNTIME_DIR=str(work),
               XDG_CACHE_HOME=str(work), XDG_CONFIG_HOME=str(work),
               XDG_STATE_HOME=str(work), ROBLOX_EDITOR_NEXA_OFFLINE="1",
               ROBLOX_EDITOR_DETERMINISTIC="1", ROBLOX_EDITOR_NO_SESSION="1")
    for variable in ("DISPLAY", "WAYLAND_DISPLAY"):
        env.pop(variable, None)
    subprocess.run([binary, "--nexa-edit"], text=True, env=env, check=True, timeout=30,
                   input=json.dumps({"output": str(place)}), stdout=subprocess.DEVNULL)
    env.update(ROBLOX_EDITOR_NEXA_VIDEO=str(video), ROBLOX_EDITOR_NEXA_FPS=str(fps),
               ROBLOX_EDITOR_NEXA_FRAMES=str(fps), ROBLOX_EDITOR_NEXA_TICKS="60")
    subprocess.run([binary, place, "--headless", "--play-only", "--from-play",
                    "--fixed-dt", "60hz", "--window", f"{width}x{height}",
                    "--luau", "client", f"{script}@0", "--result", result,
                    "--no-plugins", "--no-addons"], env=env, check=True, timeout=150)
    report = json.loads(result.read_text())
    if report["ended"] != "video" or report["state"] != "play" or abs(report["seconds"] - 1) > 0.001:
        raise ValueError(f"Unexpected harness result {report['ended']} at {report['seconds']} s")
    stream = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-show_streams", "-of", "json", video], timeout=10))["streams"][0]
    if (stream["codec_name"], stream["width"], stream["height"], stream["avg_frame_rate"]) != (
            "h264", width, height, f"{fps}/1"):
        raise ValueError(f"Unexpected video stream {stream}")
    rgb = subprocess.check_output(["ffmpeg", "-v", "error", "-i", video,
                                   "-frames:v", str(fps + 1), "-pix_fmt", "rgb24",
                                   "-f", "rawvideo", "pipe:1"], timeout=15)
    stride = width * height * 3
    if len(rgb) != fps * stride:
        raise ValueError(f"Expected {fps} decoded video frames, got {len(rgb) / stride}")
    positions = []
    for frame in range(fps):
        offset = frame * stride + width * (height // 2) * 3
        row = rgb[offset:offset + width * 3]
        reds = [x for x, (r, g, b) in enumerate(zip(row[::3], row[1::3], row[2::3]))
                if r > 150 and r > g + 80 and r > b + 80]
        if len(reds) > 12:
            positions.append(sum(reds) / len(reds))
    if len(positions) < fps - 3 or positions[-1] - positions[0] < width / 3:
        raise ValueError(f"Expected a red marker moving right across Play, got {positions}")
    print(f"Verified {fps} H.264 frames, marker x={positions[0]:.0f} to {positions[-1]:.0f}, "
          f"{video.stat().st_size} bytes")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="roblox-editor-video-") as directory:
        check(sys.argv[1], Path(directory))
