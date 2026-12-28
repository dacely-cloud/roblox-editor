# Developing roblox-editor

## Viewport Fullscreen (desktop)

The maximize icon next to Device Simulator in the Test toolbar, or View >
Viewport Fullscreen (F11), opens an immersive borderless viewport on the
current monitor. Edit mode previews the scene; Client Play keeps the game
and its input running. The device simulator is bypassed while keeping the
user's saved Performance 3D resolution setting. F11 always exits; Escape
exits in Edit mode (while in Play mode Escape goes to the game so the
in-game menu stays reachable). Shift+F5 stops Play and restores the editor.
The entry and Escape bindings are listed in Customize Shortcuts.
The dock tree and saved preferences are not replaced or reset. Detached
panels reopen using their last reported geometry (positioning depends on the
window manager). Exclusive fullscreen and monitor selection are not included.

Validation on a real desktop (not the offscreen runner):

```sh
cargo check -p roblox-editor -j 4
cargo test --profile quick -p roblox-editor --lib viewport_fullscreen -j 4
# Replace the path with a local test place. Capture before, during and after.
roblox-editor /path/to/place.rbxl --play --key F11@2 --key F11@6 \
  --shots 1,4,8 --screenshot fullscreen.png
```

Compare the window and `.view.png` captures: during fullscreen the viewport
must fill the monitor's physical pixel dimensions; afterward the dock splits
and active tabs must match the first capture. Repeat with a second monitor,
a HiDPI display, a detached panel, the Device Simulator and a saved 50%
3D resolution setting. Manually test alt-tab, game keyboard/mouse, Escape
with and without a game TextBox/capture, Shift+F5, and closing/reopening while
fullscreen. Check that saved layout and resolution preferences are unchanged.

## Command-line options

Use `--play-host IP:PORT --play-invite NEW_FILE` with a place to start a
native network playtest. Join from a second process with
`--play-connect IP:PORT --play-invite FILE`. The invitation grants
access to the running session. Use the same build on both ends. The host
and guest use RPL7 for chat, controller updates and per-finger dragging.
Earlier clients need the matching host version. For a local test bind to
`127.0.0.1:0` and use the port reported by the host. The link, replication
and guest tests run with `cargo test -p roblox-editor-player --locked`.

Mostly for automated testing and benchmarking.

```sh
roblox-editor --screenshot out.png # draw ~120 frames, save the window, exit
# The same without a window or editor, and without waiting between the frames
# while nothing is loading (about 1.2 s instead of 2.9 s):
roblox-editor place.rbxl --headless --no-ui --screenshot out.png
roblox-editor --self-test out.json # drive the editor with scripted input, exit
roblox-editor place.rbxl --bench out.json [--play] [--seconds 10] # frame times (avg, 1% low, slowest frames)
roblox-editor --stats place.rbxl # what's in a place (counts by class)
roblox-editor --camera X,Y,Z,YAW,PITCH ... # start the camera somewhere (degrees)
# Play a place and look at it like Studio's 863×675 view: click at 40 s, run
# Luau on the client at 45 s, screenshot (plus FILE.view.png) and Output at 50 s
roblox-editor place.rbxl --play --window 1148x1072 --click 110,143@40 \
  --luau client probe.luau@45 --screenshot shot.png --shot-after 50 --log out.txt
# Several shots timed from the start of Play: shot-2s.png, shot-10s.png, ...
# (each with .view.png, the viewport alone) and shot.frames.json (frame times)
roblox-editor place.rbxl --play --from-play --shots 2,5,10,20,40 --screenshot shot.png
# The same shots on simulated time, as fast as the machine allows (a 10 s shot
# of the demo place: 7 s instead of 11 s; most of the rest is Play starting).
# See "Play on simulated time" below for what differs:
roblox-editor place.rbxl --headless --play-only --from-play --shots 2,5,10 --screenshot shot.png \
  --fixed-dt 1/60
# A fractional time keeps its decimals (--shots 2.5 -> shot-2.5s.png, 6 or 6.0
# -> shot-6s.png); every file written is printed as "[shot] /abs/path.png" on
# stdout and at the end of the --log file.
# Click a TextBox, type into it, press Enter; turn the wheel at a view position
# (over a ScrollingFrame) instead of the centre:
roblox-editor place.rbxl --play --from-play --shots 5 --screenshot t.png \
  --click 120,95@2 --type "hello"@2.5 --key Enter@3 --wheel -3@4:400,250
# The Device Simulator on one of Studio's devices (ids in
# crates/roblox-editor-core/src/devices.rs), upright; with a device, --click and
# --ldrag positions are the device screen's points; --action switches it
# mid-run (device:ID, device:none, device_rotate, device_simulator,
# device_form:mobile|desktop|console|headset, device_scaling:fit|actual|physical,
# device_popup:devices|scaling|lan|quality|touch, device_calibrate, device_manage,
# device_back, device_controller: the virtual controller, keys as a gamepad,
# device_pad_layout:generic|xbox); on a phone or tablet the left button is a finger, and
# --ldrag alt+X1,Y1>X2,Y2@S / alt+shift+… pinches / pans with two fingers:
roblox-editor place.rbxl --play-only --window 1914x718 --device iphone_14 --portrait \
  --action device:xbox@8 --screenshot d.png --shot-after 10
# Independent fingers in GuiObject.AbsolutePosition coordinates. Hold includes travel. A tap defaults
# to 0.05s, a drag to 0.6s. Explicit holds travel in the first 0.1s or half
# the hold, whichever is shorter. These are harness timings, not device physics.
# Each contact follows https://create.roblox.com/docs/reference/engine/classes/UserInputService#TouchStarted
# through TouchMoved and TouchEnded with the same InputObject.
roblox-editor place.rbxl --play-only --device iphone_14 --window 750x390 \
  --touch '100,295>100,125@1:4.7' --touch '689,276@1.6:3.9' --seconds 6
# A Roblox client at a device pixel scale (a HiDPI display, headless only):
# the GUI lays out in the 1200x900 logical view (--click positions too) and
# draws 1.5 device px per px, so the shots are 1800x1350. Text sizes, line
# heights and TextBounds follow the device px as Roblox's do.
roblox-editor place.rbxl --headless --play-only --window 1200x900 --device-scale 1.5 \
  --screenshot hidpi.png --shot-after 2
# One window straight into Play Solo, with only the game (no editor UI, plugins or
# addons) and your own settings, account and sound. Studio's shortcuts go to the
# game. The place file is read, never saved. Leave in the in-game menu or closing
# the window stops Play (BindToClose runs; closing again ends it at once) and exits
# 0. Startup failures exit 1. Invalid arguments or an unreadable place exit 2.
# A client or server crash exits 3 with details on stderr.
# Capture and input options work here. Use separate files for the input place
# and all outputs, including --log and --result. Combining this with another
# mode, --device, --action or --plugin is an error.
roblox-editor --playtest-only place.rbxl
roblox-editor --write-corpus tools/fidelity/corpus # regenerate the demo / control places
cargo test --workspace # unit tests (undo/redo, files, Luau runtime, physics, meshes, FBX, GUI, PKCE)
```
The tests don't look at your files: each test binary starts with an empty home
folder of its own (`isolate_tests!` at the crate root,
crates/roblox-editor-core/src/test_files.rs), so your settings, asset cache and
Roblox Studio install change neither their result nor their speed. Tests that
need Studio's files say `SKIPPED ...` and pass. `ROBLOX_EDITOR_TEST_REAL_FILES=1`
runs them with your files:
`ROBLOX_EDITOR_TEST_REAL_FILES=1 cargo test -p roblox-editor-player`. Do that after a
change to the default scripts, the PlayerModule's input or Studio's fonts. A new
crate whose tests use roblox_editor-core needs the `isolate_tests!` line too.

### Play on simulated time

Play runs in real time unless `--fixed-dt 1/60` is given. With it every frame
advances the game by 1/60 s, however long the frame took, and three runs of the
demo place gave the same pictures to the pixel. What differs from real time:

- `os.clock`, `tick`, `os.time`, `task.wait`, physics, tweens, animations and
  sound positions follow simulated time. The date starts at 2026-01-01.
- Downloads cost no simulated time: a frame waits for those in flight (up to
  60 s), so assets are never seen loading. HTTP requests of scripts are not
  waited for: in simulated time their answers come late.
- The server and the client run in turn on one thread, with no lag between them
  (`--rtt` adds some). Bugs of the threaded Play don't show.
- The automatic graphics quality still follows real frame times, so a glow or a
  shadow can differ from a real-time shot. `ROBLOX_EDITOR_PERF_QUALITY=manual` keeps
  both at full quality.
- Heavy frames don't slow the game down. Use real time or `--bench` for
  performance and stutter.
`ROBLOX_EDITOR_DETERMINISTIC=1` makes a run reproducible, for comparing with REE:
the Play VM's random seed is fixed, objects get ids in creation order, and
neither the settings file nor the game-settings file is read or written.
Off by default; only the value `1` enables it. Any other value no longer
skips loading the settings file, as it did before.
`ROBLOX_EDITOR_GUI_DEBUG=1` logs GUI clicks and remote calls to Output;
`ROBLOX_EDITOR_NO_GUI=1` hides every GUI (to tell GUI from 3D in a picture).
`ROBLOX_EDITOR_TEXT_SUBPIXEL` sets how GUI text advances from glyph to glyph.
Unset or `off`, the default, gives whole-pixel text: each glyph's exact
advance is rounded to a whole device pixel on its own. `on` (or `true`,
`1`) gives quarter-pixel text: one pen runs through the whole text and only
its position is rounded, so "11111" in Montserrat Bold at 18 px is 31 px
where whole pixels give 30. Whole pixels are the default because the Roblox
client captures roblox-editor is checked against were taken that way: RUR's
text and layout datasets and REE's text probes (text_fit is 232 of 238 lines
with whole pixels, 120 with the pen). The value is read once at startup.
`ROBLOX_EDITOR_HEADLESS_HZ=144` paces a headless run (and a `--bench` with it,
which is otherwise unpaced) at that display rate instead of 60 Hz, to see
how Play behaves on a faster monitor.
`ROBLOX_EDITOR_SERVER_THREAD=1` plays the native player's server on a thread
of its own, its client being a guest over an in-process link: a slow server
script then does not hold the player's own character. `0` keeps both on one
thread, as do `--fixed-dt`, Server Authority and leaving it unset
(crates/roblox-editor-player/src/play_worker/server_thread.rs, which says why).
`ROBLOX_EDITOR_MOTION_TRACE=FILE` writes how the player's character moves from
one displayed frame to the next, for finding stutter: a line for each
displayed frame, gameplay step and worker step
(crates/roblox-editor-core/src/motion_trace.rs).
`ROBLOX_EDITOR_PRESENT_TRACE=FILE` writes the window's frame timeline, for
finding missed refreshes: per frame, when its redraw came, the UI pass,
the swapchain acquire, submit and present, when the GPU finished it and,
on Wayland, when and on which vblank the compositor showed it
(`wp_presentation`), all in CLOCK_MONOTONIC µs (src/present_trace.rs).
On Wayland the window paces its frames to that presentation clock: one
frame starts each refresh, timed to be ready mid-refresh, while the frame
before it may still be on its way to the screen (src/present_pacing.rs;
without the protocol, winit's frame-callback pacing).
`WGPU_ADAPTER_NAME=NAME` (wgpu's own variable) runs roblox-editor, windowed or
`--headless`, on the GPU whose name contains NAME in any case, e.g. `7700S`
or `780M` on a hybrid laptop; `vulkaninfo --summary` lists the names.
Without it roblox-editor takes a discrete GPU before an integrated one, as
Studio runs on the high-performance GPU of a hybrid laptop (observed: it
uses the discrete GPU by default). A software rasterizer (llvmpipe, WARP)
is taken only when no real GPU can draw, even if named;
`WGPU_FORCE_FALLBACK_ADAPTER=1` picks it
(crates/roblox-editor-render/src/gpu_caps.rs). The diagnostic log's
`GPU:` line names the GPU in use.

Tests, examples and the programs they start draw in software, whatever cards
the machine has: another program may be working on them. On Linux Cargo starts
them through tools/test-runner.sh, which hides the cards' drivers; the choice
itself (`gpu_caps::software_only`) also holds for a test program started by
hand. Without a software adapter (Linux: package `mesa-vulkan-drivers`) such a
test fails and says so. `RUSTUDIO_TEST_GPU=1 cargo test ...` requests hardware
only. Tests that need a graphics card report when none is available and
return before drawing. Pass `-- --show-output` to see these messages. On
Windows the DX12 test uses WARP by default and the graphics card in hardware
mode. macOS requires hardware mode. New tests get their adapter from
`gpu_caps::test_adapter`. An installed
editor or player and `cargo run` choose the graphics card as always.

To run the hosted Windows x64 suite locally, use `python scripts/test-windows.py`
from the repository root with Python 3.11 or later, curl and 7-Zip on PATH.
The script checks pinned downloads of WARP for DirectX and Mesa llvmpipe
for OpenGL. It links the libraries beside Cargo's test outputs for the run,
then removes the links. The hosted runner uses Windows' FXC compiler for the
full suite. With the extra DXC libraries, the same WARP adapter lost its
device while creating render pipelines. Set `WGPU_DX12_COMPILER=dxc` to
reproduce that configuration and run an additional offline view with FXC.
Release packages use their usual graphics setup.

The `--bench` report (round 20) has, besides avg / 1%-low fps and the
section timers per frame (`play_tick`, `p6b_lua`, `gui_walk`, `gui_mesh`,
`ray_parts`, … and `between_frames`, the time outside the frame's own work),
`lua`: the slowest Lua by connection ("Chunk:line Event"), by resumed
thread ("(resume) Chunk:line" where it waits) and by script start, and
`api`: the slowest engine members called from Lua ("call
FindPartOnRayWithIgnoreList", "index Position") with their call counts.
`ROBLOX_EDITOR_HITCH=1` prints every Lua resume over 10 ms (with the engine
calls inside one over 300 ms) and every engine call over 5 ms, to find
hitches.
`ROBLOX_EDITOR_BENCH_SLOW=MS` prints `BENCH_SLOW <end> <ms> <work ms>` for each
measured frame of MS or more, `<end>` in CLOCK_MONOTONIC seconds, so samples
from `perf record -k CLOCK_MONOTONIC` can be matched to the slow frames.
The cost of script execution per operation (pure Luau, property reads and
writes, methods, datatypes, event handlers, task.spawn / defer / wait) is
measured offline by an ignored engine test, in ns and user-space
instructions per op (crates/roblox-editor-engine/src/luau_bench.rs; `_FILTER`,
`_OUT=file.json` and `_MS` settings there):
`cargo test --profile agent -p roblox-editor-engine --lib luau_bench -- --ignored --nocapture`.
`ROBLOX_EDITOR_SAVE_PLACE=FILE.rbxl` writes the Workspace and Lighting as
drawn at the first `--shots` / `--screenshot` shot (a played map, for
offline repros; PackageLinks left out). `ROBLOX_EDITOR_CULL_OFF=LIST` switches
culling stages off (`occlusion`, `frustum`, `lod`, `distance` or `all`),
and `ROBLOX_EDITOR_CULL_OFF_FILE=PATH` reads the same list from PATH every
frame while it exists, to compare one view with and without a stage.
`ROBLOX_EDITOR_RESHADE_PATH=FOLDERS` and `ROBLOX_EDITOR_RESHADE_PRESET=FILE.ini` run
ReShade effects on the 3D view for one run, instead of the ones chosen in
Window > 3D > ReShade Effects, and save nothing: the folders hold `.fx` and
`.fxh` files and textures (several are separated as in `PATH`), and the
preset is ReShade's own format, e.g. `Techniques=Invert@Invert.fx`. Both are
needed, and a place never turns effects on. What an effect does wrong is in
the panel and in the diagnostic log. Vulkan, DirectX 12 and Metal only
(crates/roblox-editor-render/src/reshade, crates/roblox-editor-player/src/reshade.rs).

On macOS there is no gamescope: `--screenshot`, `--self-test` and `--bench`
open a normal window (keep it in front; macOS slows down hidden windows).
On Linux, `--screenshot`, `--self-test` and `--bench` run inside a headless gamescope,
so they never open a window on your screen (`ROBLOX_EDITOR_VISIBLE_TESTS=1` shows
them). gamescope's own lines (and its Xwayland's and Vulkan WSI layer's) stay
out of the console: roblox-editor's stdout / stderr come through, gamescope's are
shown only when the run fails. The self-test's last step opens your place
(set `ROBLOX_EDITOR_PERF_PLACE` to a local place file) read-only,
plays it for 5 s and records the average and 1%-low frame times.

Use `roblox-editor --quality 21 --self-test out.json` when comparing lighting,
bloom and material samples with the Studio reference captures. Automatic quality
can change the draw distance and effects during a run, especially on a software
adapter. Check each step's `passed` field in the JSON report.

## Nexa offline workers

Use a dedicated process with an empty home and isolated configuration and
cache directories. The [edit command](NEXA-EDIT.md) selects offline mode
automatically. For local Play, set `ROBLOX_EDITOR_NEXA_OFFLINE=1` before launch.

```sh
ROBLOX_EDITOR_NEXA_OFFLINE=1 roblox-editor place.rbxl --no-render --play-only \
  --fixed-dt 60hz --seconds 2 --fail-on-error --result play.json
```

Use `--headless` in place of `--no-render` for GPU capture. Both modes
start signed out, skip Studio content and update downloads, and exclude
external plugins, addons, network Play, Team Create and the Roblox editor MCP
server. An enabled HttpService still cannot contact any host. Studio local
secrets stay in memory. The browser preview calls
`roblox_editor_core::offline::enable()` before creating the player.

A Play result names the scripts Play added itself, because a place's own
script of the same name wins. `default_scripts` has `player` (what went into
StarterPlayer), `characters` (one row per spawn with its Health and Animate)
and `studio` (read from Roblox's files, or Roblox editor's own stand-ins).
It is null when Play adds none. Inside a `--luau` chunk
`default_script(instance)` says whether that script, with every script under
it, is still one Play added. It is nil where nothing records that.
`touch(id, "Begin" | "Change" | "End", x, y)` puts a finger on the glass in
the next frame, at GuiObject.AbsolutePosition coordinates like `--touch`.

Bundled assets, the local asset store and previously cached files remain
available. Missing cloud assets produce explicit failures. Supply approved
assets to the worker separately. The older `ROBLOX_EDITOR_OFFLINE=1` option
only controls asset fetching and related engine behavior. Keep network
and account work in a separate, authorized process. The host still owns
file permissions, system-level isolation and resource limits.

Run `cargo test -p roblox-editor --test nexa_offline` to exercise the policy.

## Nexa film

`--nexa-film` records one shot of a film: exactly `frames` pictures, each one
complete, however slow the machine is. Everything of the shot loads first and
Play's clock stands still meanwhile, before the shot and whenever a later
frame shows something new, so nothing pops in and no frame is dropped or
doubled. The same place and shot give the same bytes.

```sh
ROBLOX_EDITOR_NEXA_OFFLINE=1 roblox-editor place.rbxl --headless --play-only --from-play \
  --fixed-dt 60hz --window 1080x1920 --quality 21 --result play.json --nexa-film \
  '{"output":"/tmp/s3.mp4","sound":"/tmp/s3.wav","report":"/tmp/s3.json","fps":30,"frames":72,
    "shot":"s3","start":8.2,"lead":0.2,"actors":{"mia":"Workspace.Cast.Mia"}}'
```

| Field | Meaning |
| --- | --- |
| `output`, `sound`, `report` | New files: silent MP4, WAV (48 kHz stereo, same first and last frame, left out without `sound`), JSON |
| `depth` | New file: how far each pixel is from the camera, for work on the picture afterwards. Lossless 16-bit grey (Matroska, FFV1), one picture for each frame, taken in the middle of the shutter. `v` > 0 stands for `near * (far / near) ^ ((v - 1) / 65534)` studs along the view, 0 is the sky. Glass, water and effects have no depth. The report then has `depth` with `near`, `far` and the `cameras` of all frames |
| `fps`, `frames` | Rate (a divisor of the `--fixed-dt` rate) and number of pictures |
| `shot` | Sets the Workspace attribute `ShortShot` before Play |
| `after` | Seconds of Play before the first picture, for a take of ordinary gameplay. `--key` and the other scripted input count from Play start as usual. Without it the film starts when the place sets the Workspace attribute `ShortReady`, at most 60 s of Play later |
| `start`, `lead` | Film second at which the shot starts, less `lead`, is the first picture's. Only for the report and for `drift` |
| `samples` | Play ticks averaged in one picture: motion blur. 4 at 240hz and 30 fps is a shutter of 180 degrees |
| `smooth` | Pictures of each tick, the camera turned by parts of a pixel, averaged: finer edges |
| `gui` | Keeps the game's own ScreenGuis and the names over Humanoids. SurfaceGuis, BillboardGuis and adornments stand in the world and are always in it. Roblox's top bar, chat, player list, touch controls and the cursor are never in a film |
| `actors` | Models the report follows, name to path |
| `things` | The same for objects and effects. The path is looked up for each picture. What has only invisible parts, such as the space of an effect, is measured by them |

The report has `count`, `size`, `sound` (whether any was heard), `drift` (the
farthest the attribute `ShortTime` was from the picture's own second, if the
place writes it), `unloaded`, `undrawn` (when a picture lacked a mesh or a
texture: the `count` of parts, how many for each reason in `why`, and the ten
largest in `parts`), script `errors`, `seconds` spent, and `frames`,
ten a second: `t`, the `camera`, and for each actor in the picture the boxes
of `head` and `body` as shares of the picture, `hidden` and `covered`,
`facing` (1 looks into the camera, -1 away), `mouth` (the share of the mouth behind
something, null from beside and behind) and `at`. A person's own body counts in none of
these. While their own arms, or what they hold, are before the face, `own` has `covered`
and `mouth` with these counted as well; it is null otherwise. `parts` has the limbs
(`head`, `torso`, `left arm`, `left hand` and so on, the same for R6 and R15)
as `[share, x0, y0, x1, y1]`: how much of the limb is in the picture (1 whole,
0 outside or behind something, between is cut by an edge) and its box. `hidden` follows what is
drawn: the back of a single-sided mesh hides nothing.

## Nexa captures

`--nexa-views` takes up to eight pictures in one Play. Each has an absolute
`output`, the time `at` in seconds from Play start and optionally a `camera`
(eye XYZ, target XYZ and field of view) and `core_ui`. Without a camera it
shows the player's own view.

```sh
ROBLOX_EDITOR_NEXA_OFFLINE=1 roblox-editor place.rbxl --headless --play-only --from-play \
  --fixed-dt 60hz --window 1280x720 --result play.json --nexa-views \
  '[{"output":"/tmp/a.png","at":3},{"output":"/tmp/b.png","at":3,"camera":[0,40,60,0,5,0,70]}]'
```

Nothing is drawn until a view is due. A view then draws two frames, and up to
twelve while meshes, textures or GUI pictures are still loading. Every such
frame redraws all shadows its lights need. The views use one frame buffer in
turn. When the machine is short of memory a view halves its sides, down to a
quarter, and the following ones keep that size.

A picture appears under its name only when it is complete, so finished ones
can be kept if the process ends early. The result's `views` lists each output
with its `time`, `width`, `height` and `stats`, or an `error`.

`--quality N` draws at graphics quality N, from 1 (lowest) to 21 (highest);
without it a Nexa run draws at 21. Scripts read the level as
`UserSettings().GameSettings.SavedQualityLevel` (QualityLevel1 to 10: our
level divided by two, rounded up). After each `[shot]` line a `[render]` line
gives what that frame cost, the same object as a view's `stats`:

```json
{"quality":21,"draw_calls":412,"drawn_instances":3180,"triangles":1520344,
 "shadow_casters":96,"texture_mib":88.5,"material_mib":40.0}
```

`shadow_casters` counts the instances in the sun's shadow maps the picture is
shadowed by (summed over its cascades, whichever frame drew them),
`texture_mib` is the part textures (SurfaceAppearance, decals, MeshPart
textures) and `material_mib` the material arrays. A view's line also gives
the picture's `width` and `height`. The web preview takes the level as
`?quality=N` or a `{type: 'quality', level}` message; the desktop preview as
`NEXA_PLAYER_QUALITY=N`.

`--nexa-surround` draws the place around a point into the six pictures of its own
Sky, for metal, glass and water outdoors, which mirror nothing else:

```sh
roblox-editor place.rbxl --headless --play-only --from-play --fixed-dt 60hz \
  --result play.json --nexa-surround \
  '{"output":"/tmp/sky","at":1,"point":[0,6,0],"far":300,"without":["Workspace.Car"]}'
```

It writes `/tmp/sky-Bk.png` and the other five sides. Below the horizon it draws
the open ground and lays it over what stands on it, above it only what is farther than
`far` studs, and there the Sky's own texels stay as they are, under the haze of the place. Figures and what `without` names are left out. `size` is the
side (the Sky's own without it), `ground` (0 to 1) how much of the old lower half is
replaced, `seam` the degrees over which the ground fades into the sky, `soft` the
degrees below the horizon down to which it is softened, `lift` how many times brighter
the Sky may light what faces sideways, and `reach`
false leaves the gap between the edge of the ground and the horizon as it is. The
result's `surround` has the files, the Sky's light on surfaces before and after, how
far below the horizon the ground ends and what was too bright: a Sky shows at most
the level of its hour. `haze` true means that an Atmosphere with Haze above 0 hides
everything below the horizon. It is drawn into the pictures then, which need Haze 0.

`--frame-time N` (1 to 1200) times N frames before each picture. The view
draws 30 warm-up frames, then the N timed ones as in play: its camera walks
forward, level, at 16 studs a second so the sun's cascades are redrawn as
they follow it, and lights' shadows are spread over frames. The picture is
then taken from where the camera stood. The `[render]` line gains
`frame_ms`:

```json
"frame_ms":{"frames":120,"cpu_median":6.1,"cpu_p95":7.4,"cpu_p99":8.0,
 "gpu_frames":118,"gpu_median":5.2,"gpu_p95":5.9,"gpu_p99":6.3,"loading":false}
```

`gpu_*` is the GPU time of each frame from timestamp queries (the sum of the
timed passes; null on adapters without them) and `cpu_*` the wall-clock time
from one frame's start to the next. `--headless --fixed-dt` runs without
vsync, so that is the frame's real length, the CPU's or, once the GPU is the
slower, the GPU's. `loading` says something was still loading when the
picture was asked for. A view without a camera does not walk.

## Nexa video export

For a silent H.264 clip, provide FFmpeg with libx264 and FFprobe on PATH.
Use a new absolute output path in a private staging directory. For example,
this captures three seconds of local Play at 30 frames per second.

```sh
ROBLOX_EDITOR_NEXA_OFFLINE=1 ROBLOX_EDITOR_DETERMINISTIC=1 \
ROBLOX_EDITOR_NEXA_VIDEO="$PWD/play.mp4" ROBLOX_EDITOR_NEXA_FRAMES=90 ROBLOX_EDITOR_NEXA_FPS=30 \
ROBLOX_EDITOR_NEXA_TICKS=180 roblox-editor place.rbxl --headless --play-only --from-play --fixed-dt 60hz \
  --window 1280x720 --no-plugins --no-addons --result play.json
```

Simulation always runs at 60 Hz, matching the VM playtest clock. A camera change made by
timed Luau may take several frames to become visible. Use timed input or
`--luau client FILE@0` to exercise the scene. The tick count ends the run.
Omit `--seconds` and screenshot options. Supported rates are integers from
1 through 60. For duration D in seconds, set ticks to ceil(D × 60) and
frames to ceil(D × FPS). Request 1–1800 frames up to
60 seconds. Each device dimension must be even and within 16–1920 pixels,
with at most 2,073,600 pixels per frame.

To see only a later part, add `ROBLOX_EDITOR_NEXA_SKIP=N`. The first N frames are
simulated but neither drawn nor written, so the file has FRAMES − N frames and its
sound starts with the first of them. TICKS and FRAMES still count from Play start.

The mix follows the simulation, not the clock on the wall, so a slow machine films
the same sound. A game that plays nothing gives an MP4 without a soundtrack, and
`sound` in the `--result` file is false. ROBLOX_EDITOR_NEXA_REQUIRE_AUDIO=1 makes that an error.

The worker streams mapped GPU rows to FFmpeg and decodes the finished MP4
with FFprobe to verify frame count. It rejects output over 128 MiB, removes
incomplete output on error and never overwrites a file. Check the process
exit code before using the MP4. A supervisor cancelling the worker must
terminate the process group and remove its staging directory.

Run `python3 checks/nexa-video/check.py target/debug/roblox-editor` to exercise
authoring, timed Luau, Play, GPU readback and the encoded motion.

## Which crate do I edit?

| Package | Edit here for |
|---|---|
| `roblox-editor` (root) | Studio UI, editing tools, plugins, and project workflows |
| `roblox-editor-core` | Documents, undo, file I/O, math, assets, meshes, and terrain data |
| `roblox-editor-fonts` | The built-in fonts and icons, and the test that they cover every character in the UI |
| `roblox-editor-physics` | Rigid bodies, collisions, queries, and humanoid physics |
| `roblox-editor-render` | Rendering, shaders, lighting, skinning, and world-space GUIs |
| `roblox-editor-reshade-fx` | The ReShade FX compiler: `.fx` effect files to WGSL (no GPU code) |
| `roblox-editor-engine` | Luau APIs, simulation, replication, GUIs, avatar, and audio |
| `roblox-editor-luau-analysis` | Native Luau type checker, Roblox class bindings and editor queries |
| `roblox-editor-player` | Play and Run, game input, the game menu, and the standalone window |
| `roblox-editor-net` | Team Create connections and live synchronization |
| `roblox-editor-account` | Sign-in, avatars, asset access, and publishing |

Build the standalone player with `cargo build -p roblox-editor-player`.
Use `cargo check --workspace --all-targets` and `cargo test --workspace` to check the full workspace.

## Script type checking

The native editor runs Luau Analysis on a worker in `src/script_editor/luau.rs`.
The worker caches the last checked script and discards results for obsolete
edits. It uses the API dump for class inheritance, primitive properties and
class results. Literal class names in `Instance.new`, `GetService` and `IsA`
participate in Luau inference. Method parameters and unmodeled datatypes
remain permissive. Luau checks one document at a time. Roblox editor still handles
ModuleScript exports, Explorer paths, plugins and API documentation.
WebAssembly uses the local editor analysis only.

On native builds, **Studio Settings → roblox-editor → Script Editor → Advanced
Luau analysis** controls the worker. It defaults to on. Set
`ROBLOX_EDITOR_LUAU_ANALYSIS=off` to force local analysis for a run. Closing a
script tab drops its buffer and retires the worker after its current query.
The next request starts a new worker. Turning the option off also clears
pending results and refreshes local diagnostics in open tabs.

While typing a member name, the editor filters the existing list or reuses
the pending request. Changes outside the prefix or to the place invalidate
that list. Diagnostics still check the full source after typing pauses.
Run `cargo test --release --locked -p roblox-editor --lib benchmark_luau_member_edits -- --ignored --nocapture`
to measure the first request and subsequent prefix edits on a large script.

Update `vendor/luau-analysis` with `vendor/luau0-src` so Luau's headers and
linked libraries agree. Run `cargo test --locked -p roblox-editor-luau-analysis`
and `cargo test --locked --lib -- script_editor::` to check both layers.

## Build profiles

| For | Command |
|---|---|
| Focused tests while you work | `cargo test --profile quick -p CRATE --lib NAME` |
| A binary to try out | `cargo build --profile agent` (`target/agent/roblox-editor`) |
| Benchmarks and installs | `cargo build --release` |

`quick` compiles the workspace's crates without optimisation or debug info.
Tests run slower than in the default profile, and a backtrace names functions
but not lines. The panic message itself still has the file and line. A few
Play tests depend on real time and can fail in `quick`, mostly when the whole
`roblox-editor-player` suite runs at once: run whole suites, and any test that only
fails in `quick`, without `--profile quick`.

For the full suite, run the player crate with the same Studio character and
control scripts as the browser preview. The wrapper downloads two pinned archives,
checks their hashes and removes its temporary directory when the tests finish.
The test runner uses `ROBLOX_EDITOR_TEST_STUDIO_DIR` to keep those fixtures
available while it isolates user settings and account data.

```sh
cargo test --workspace --exclude roblox-editor-player --locked
python3 scripts/test-with-studio.py cargo test -p roblox-editor-player --locked
```

Both `quick` and `agent` reuse what the last build compiled. That only works
while `CARGO_INCREMENTAL=0` is not set, and while each line of work keeps its
own target directory and build folder. Cargo goes by file times, so a new
checkout, or a copy that brings its file times along, rebuilds every crate in
the workspace and `vendor/`. Update a build folder by content instead:

```sh
rsync -rlp --checksum --delete --exclude=/target --exclude=/.git ./ HOST:BUILD_FOLDER/
```

## Source paths

| Path | What it does |
|---|---|
| `crates/roblox-editor-core/src/doc.rs` | the document: DOM, undo/redo, copy/paste, group, file I/O |
| `crates/roblox-editor-render/src/render.rs`, `crates/roblox-editor-render/src/shader.wgsl` | wgpu renderer (offscreen MSAA texture shown in egui) |
| `crates/roblox-editor-render/src/scene.rs` | turns parts and Lighting into draw data |
| `src/viewport.rs` | camera input, picking, selection boxes, gizmos |
| `src/play_tools.rs` | the editing tools during Play: put away at Play, back at Stop, one set of drags and selection per client view |
| `src/explorer.rs`, `src/properties.rs` | the Explorer and Properties panels |
| `src/app.rs` | menus, toolbar, shortcuts, docking, screenshot harness |
| `src/account_ui.rs` | the account window (background threads) |
| `src/selftest.rs` | `--self-test` scripted input driver |
| `crates/roblox-editor-engine/src/runtime.rs`, `crates/roblox-editor-engine/src/ltypes.rs` | Luau runtime: Instance API, signals, scheduler; Roblox datatypes |
| `crates/roblox-editor-player/src/play.rs`, `crates/roblox-editor-physics/src/physics.rs` | Play / Run / Stop, character, physics; `physics::move_humanoid` is Studio's Humanoid controller (floor rays, hip spring, body box; docs/MECHANICS.md "Round 22") |
| `crates/roblox-editor-player/src/editor_edits.rs` | the editor's changes to a Play view's copy of a DataModel, applied to the live one |
| `src/script_editor.rs` | script tabs: highlighting, line numbers, syntax check |
| `crates/roblox-editor-engine/src/replicate.rs` | server → client copy and per-frame replication |
| `crates/roblox-editor-engine/src/rig.rs`, `crates/roblox-editor-engine/src/avatar.rs` | R15 / R6 rigs, posing from Motor6D.Transform, states; avatar loading and dressing |
| `crates/roblox-editor-core/src/authority.rs` | Workspace.AuthorityMode: the five settings Server needs, set together in Properties and forced on in Play |
| `crates/roblox-editor-core/src/fixed_sim.rs`, `crates/roblox-editor-player/src/play_fixed_sim.rs` | the fixed simulation: the 60 Hz clock, and Play's frame of simulation frames (BindToAnimation / BindToSimulation, the Humanoids, four world ticks each) |
| `crates/roblox-editor-engine/src/sim_access.rs` | what a simulation callback may touch: the API dump's SimulationAccess / ThreadSafety and Studio's two messages |
| `crates/roblox-editor-engine/src/input_stream.rs`, `crates/roblox-editor-engine/src/prediction.rs` | Server Authority: the client's inputs, ControlStates and camera reaching the server each simulation frame; GetPredictionStatus / SetPredictionMode |
| `crates/roblox-editor-engine/src/stitch.rs` | Server Authority: keys for instances made in simulation callbacks; replicate.rs `stitch_arrive` makes the client's one the server's copy |
| `crates/roblox-editor-core/src/default_scripts.rs` | Roblox's default player / character scripts, read from the Studio install at Play |
| `crates/roblox-editor-core/src/mesh.rs`, `crates/roblox-editor-core/src/texture.rs`, `crates/roblox-editor-core/src/assets.rs` | mesh parsing (Roblox mesh 1–7, OBJ), PNG/JPEG/DDS, asset download and cache, clothing |
| `crates/roblox-editor-engine/src/runtime_ext.rs`, `crates/roblox-editor-engine/src/library.luau` | engine members beyond the core API (ClickDetector, Sound, Mouse, tags, raycasts…) and services written in Luau (TweenService, Debris, DataStores…) |
| `crates/roblox-editor-player/src/play_game.rs` | in-game interaction in Play: clicks, chat, tools, explosions, sounds, NPC MoveTo |
| `crates/roblox-editor-engine/src/domains/core_*.luau`, `players_hud.luau`, `players_chat_ui.luau` | the player's own interface without Roblox's CoreScripts: top bar and controls menu, player list, backpack, notifications, health, chat (loaded together by `players_chat.rs`) |
| `crates/roblox-editor-player/src/game_menu.rs`, `game_menu_pages.rs`, `pad_menu.rs` | the Esc menu, its pages, and a controller in it |
| `crates/roblox-editor-core/src/terrain.rs`, `crates/roblox-editor-engine/src/audio.rs` | voxel terrain (SmoothGrid) decoding and meshing; sound playback (rodio) |
| `crates/roblox-editor-core/src/bench.rs` | frame-time measurement and the section timers |
| `crates/roblox-editor-engine/src/gui.rs`, `crates/roblox-editor-engine/src/gui_walk.rs`, `crates/roblox-editor-engine/src/gui_input.rs` | GUIs: fonts, images, rich text; layout and drawing of one GUI; placing GUIs on screen / surfaces / billboards and the mouse and keyboard |
| `crates/roblox-editor-core/src/fbx.rs` | binary FBX reader and the Roblox-style import for `LoadAsset` |
| `crates/roblox-editor-core/src/devices.rs`, `crates/roblox-editor-player/src/device_view.rs`, `crates/roblox-editor-player/src/touch.rs`, `crates/roblox-editor-player/src/virtual_pad.rs`, `src/device_sim/` | the Device Simulator: Studio's devices and their input, where the device screen sits in the view, the mouse as a finger, the virtual controller's key map, the editor's simulator state and panels |
| `crates/roblox-editor-account` | the Roblox session (cookie, keyring, CSRF), profile and avatar, experiences, downloads, publishing |

