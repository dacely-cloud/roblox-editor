# Nexa embedded playtest

Dacely's fork builds a separate offline browser player from Roblox editor's
`Game`, Luau runtime and GPU renderer. The default `roblox-editor-web` feature
continues to run the full editor. The preview build leaves out the editor,
plugins, Studio account restoration, MCP, proxy and CDN boot sequence.

## Play controls

Places use Roblox editor's in-game UI in both players. Use Escape, a
controller's Start button or the top-left button to open the menu: People,
Settings, Captures, Report and Help, with Leave (L), Respawn (R) and Resume.
Tab toggles the player list, which opens by default in wide panels and has a
column for each leaderstat. Chat opens by default on wide screens without
touch and stays in the offline simulation; the button beside the controls menu
folds it. Damage shows the health bar until the character recovers. The
backpack has ten slots (keys 1 to 0), and the ` key opens the tools that do not
fit, with a search box; slots can be dragged onto each other.
What needs Roblox's servers (reports, captures, friends) says so in its place.
Scripts can hide these elements using `StarterGui:SetCoreGuiEnabled`, and turn
Respawn off or take it over using `SetCore("ResetButtonCallback")`.
Game-authored UI is independent. Model previews omit the player HUD.

To follow performance, open the menu's Settings page. Performance Stats
(also Ctrl+Shift+F7) shows FPS and the mean and worst frame time over the
last second in the top bar. Micro Profiler (also Ctrl+F6) opens the
profiler over the lower part of the frame. Escape leaves Settings and
resumes play while recording continues. Use Ctrl+F6, the profiler's close
button or its Settings toggle to stop recording.

The GPU frame runs from the first timestamp to the last. It can include
gaps between passes. To measure the time covered by the named passes,
count overlapping timestamps only once. The WebAssembly renderer runs
on the calling worker, so it submits the scene and its effects together
in order. The interface and canvas follow that submission.

For a slow frame, compare the GPU pass times with `Render queue callback`.
This is the elapsed time until the worker hears a submission finished,
including earlier submissions and delivery of the notification. For a
scene drawn apart, `Deferred canvas callback` measures the separate canvas
submission. Samples belong to the frame that receives the callback, which
can follow the submitted frame. `Page refresh gap` and `Worker refresh gap`
give the longest gaps between consecutive animation callbacks on the page
and between those messages reaching the renderer, respectively. A long gap
only on the worker points to delivery or work on that thread. These timing
counters use the existing notifications and run only during recording.

To check these controls, play `checks/nexa-preview/hud.rbxlx`. The server
sets health to 47 and changes Score from 111 to 222. Press 1 to equip Ball.
Press H to hide the list, health, chat and backpack, keeping the place's own
label visible. Press H again to restore them. Run
`node checks/nexa-preview/check.mjs checks/nexa-preview/hud.rbxlx` to check
the chat control, health bar, hotbar slot and game label across both toggles,
and that Ctrl+Shift+F7 and Ctrl+F6 open and close Performance Stats and the
MicroProfiler.

Run `node checks/nexa-preview/check.mjs checks/nexa-preview/twins.rbxlx` for
every new player: parts without a UniqueId in one place, a clone and a part made
during Play among them. The page rebuilds the tree that the scripts' worker
sends, which no native run does, and stops at two equal ids.

Run `node checks/nexa-preview/check.mjs checks/nexa-preview/occlusion.rbxlx`
to check depth on a SurfaceGui. A blue pillar should hide the center of the
red panel until H turns on AlwaysOnTop. A second press restores occlusion.

Run `node checks/nexa-preview/check.mjs checks/nexa-preview/glass.rbxlx` after a
change to how see-through things are drawn: one, two and many panes of glass,
water behind a pane and particles before one. Two see-through surfaces draw
against a copy of the scene's depth, and WebGL2 needs a copy of its own
(depth_copy.rs), so run it without `PREVIEW_GPU`, which draws with WebGL2, and
with `PREVIEW_GPU=webgpu`, which uses WebGPU on Chrome's software adapter.

Before a release, play as a phone does: with Roblox's own scripts (the record
from [Pictures of the stock controls](#pictures-of-the-stock-controls)), drawn in
the page, upright and sideways. The check looks for the thumbstick and the jump
button, walks, turns the camera, jumps and restarts:

```sh
STUDIO_PLAY_RECORD=/tmp/record.bin PREVIEW_THREAD=frame PREVIEW_SIMULATION=apart \
  node checks/nexa-preview/check.mjs checks/nexa-preview/mobile.rbxlx
```

`checks/nexa-preview/fingers.rbxlx` checks several fingers at once: one walks while
others look round, jump and press buttons, and each is taken away by itself, by
another window and by turning the phone. Run it with `PREVIEW_THREAD=frame`, as
an iPhone plays, and without.

## Build and serve

Install the Rust WASM target and WASI SDK as described in [WEB.md](WEB.md).
Use the wasm-bindgen CLI version matching Cargo.lock. Set WASM_BINDGEN to its
path if the default installation is a different version.

```sh
STUDIO_PLAY_RECORD=/tmp/record.bin scripts/build-nexa-preview.sh
node --test scripts/nexa-preview.test.mjs
CHROME=google-chrome node checks/nexa-preview/check.mjs
PREVIEW_GPU=reject-software node checks/nexa-preview/check.mjs
# Linux with hardware Vulkan available
PREVIEW_GPU=hardware node checks/nexa-preview/check.mjs
PREVIEW_GPU=hardware node checks/nexa-preview/check.mjs checks/nexa-preview/prop.rbxmx
# Exercise the website player with the specified backend during Play
PREVIEW_GPU=hardware PREVIEW_GPU_LOSS=webgl2 node checks/nexa-preview/check.mjs
PREVIEW_GPU=hardware PREVIEW_GPU_LOSS=webgpu node checks/nexa-preview/check.mjs
```

Every browser check starts Chrome through `checks/browser.mjs`: it draws with SwiftShader,
WebGL2 and WebGPU alike, and never opens a graphics card. Only `PREVIEW_GPU=hardware`
draws on the real one. Chrome's flags alone are not enough: with WebGPU it loads every
installed Vulkan driver to list the adapters, and the driver opens the cards.
`VK_LOADER_DRIVERS_SELECT` leaves them out.

Before every push that touches `web/preview`, `web/audio.js` or the player, open a
packed player: a page that parses and passes its tests can still fail to load.

```sh
node --test scripts/nexa-preview.test.mjs
CHROME=google-chrome PREVIEW_SIMULATION=apart node checks/nexa-preview/check.mjs
CHROME=google-chrome PREVIEW_SIMULATION=apart PREVIEW_THREAD=frame node checks/nexa-preview/check.mjs
```

If only the page's scripts changed since the last build, put them into it instead
of building again: `cat web/audio.js web/preview/{worker,page,preview}.js > dist/preview/preview.js`.

With a GPU the scripts run in a worker of their own, `preview-simulation`, with a
memory of its own. The player that draws knows only what the frames carry: the
tree, and in `gui_link.rs` what the two sides otherwise share in `GuiShare`,
editable images and meshes. A new field there has to be added to the notes, or
it works only where both sides run together, as they do with software rendering.
The check therefore plays each fixture twice, `together` and `apart`;
`PREVIEW_SIMULATION=apart` (or `together`) runs one of them. With
`PREVIEW_GPU=hardware` they are always apart.

`checks/nexa-preview/sides.rbxlx` covers what crosses: hover, drags, style
sheets, pages, paths, custom order, editable content and the top bar's menu.

The terrain registry belongs to one worker. The first snapshot carries the
full grid, then later snapshots carry changed chunks and the keys of removed
chunks. A gap requires a new full snapshot. Run `checks/nexa-preview/glass.rbxlx`
in both layouts to check that water drawn behind glass survives the transfer.

When lamps change, the renderer keeps each light's field of weights. A tint
or brightness change reuses that field. For a large update the renderer
sends the affected boxes to a decode worker along with the lights that can
reach the filter and the occupancy needed to cast their shadows. A worker
can take the job without having seen the previous frame. It returns the
changed texels, including direction tiles, and any new fields the renderer
needs. A refused job or incomplete reply follows the same local update path.
Run `./tools/agent-cargo.sh test --profile agent -p roblox-editor-render --lib lightgrid::`
to compare these updates byte for byte with a full rebuild.

Pass `checks/nexa-preview/materials.rbxlx` to the same check to verify the four
Studio pack requests and the eight patterns drawn while those packs are absent.

The browser check runs Chromium headless with SwiftShader on two ephemeral
loopback origins. It checks for a red part created in Luau after preloading an
unavailable asset, animation, restart, pixel-identical restoration on Stop,
and no requests beyond the static files. Pass a binary conversion of
`checks/nexa-preview/play.rbxlx` as its first argument to exercise .rbxl.

Serve only `dist/preview/` at `/preview/` on a dedicated, cookieless origin.
Set `VITE_ROBLOX_EDITOR_PREVIEW_ORIGIN` in the Nexa site build to that origin.
For development, `python3 -m http.server 4843 --bind 127.0.0.1 --directory dist`
serves a local build. Use HTTPS in production. Keep the five files together
when deploying, with JS module MIME types and `application/wasm` for the
WASM file. Revalidate the stable names on each visit. Compress on the server
if possible. Preserve [GPLv3](../LICENSE), upstream credits and corresponding
source when distributing the build.

Set an HTTP `Content-Security-Policy: frame-ancestors https://your-chat-origin`
header using the real embedding origin. The page sets its own restrictive
content policy. Use an iframe with `referrerpolicy="origin"` and
`sandbox="allow-scripts allow-same-origin allow-pointer-lock"`. The player
checks the immediate parent window and the referrer's exact origin. A web
parent must be HTTPS or loopback HTTP and separate from the player. Desktop
embeds use `#windows` for `https://nervachat.localhost` or `#desktop` for
`nervachat://localhost`, since custom webviews can lack a referrer.
Use one frame per file revision and discard the frame on error or close.

## Player thread

The player runs in a Web Worker and draws to an OffscreenCanvas, so opening a
large place or starting Play never holds the page or an embedding page that
shares its process. The worker unpacks and compiles the runtime, reads the
place, runs the game and starts the workers that decode textures, meshes and
animation clips, each only when there is something to decode (it holds the
runtime's memory again). The scripts' worker asks this one for its clips. It comes
up while this one reads the place, takes over the same bytes instead of a copy, and then
compiles the engine's own Luau, which no Play has to do again. After that it makes
the shapes that meshes and unions collide with, a few milliseconds at a time
(`PREVIEW_SHAPES_MS`), and takes up those whose meshes the host delivers later. Play
makes what is still missing. The page
(`web/preview/page.js`) forwards input and the canvas size, polls gamepads,
holds the pointer lock and the hidden text field for game text boxes, and
plays sound, which workers cannot do. `web/preview/worker.js` is the other
side. The functions it names are copied into the worker as source, so they
may use only the glue, each other and their arguments.

Embedded surface maps stay compressed until a decode worker needs them.
The drawing worker sends each map's format, dimensions and compressed frame.
It can share immutable frames when the browser allows shared memory. Otherwise
it copies them a slice at a time, yielding between slices when the time budget
runs out. Ordinary files, including PNGs, use the same sliced transfer.
The decoder also computes the initial colour samples during load.

The completed mip chains stay in the transferred browser buffer. Only rows
inside the current upload budget cross into WebAssembly, and levels too large
for the available texture memory never cross. The reservation for a result
lasts until upload or cancellation. On WebGL, the material maps share an
8 MiB allowance per frame. Three 1024×1024 maps with their smaller levels
would otherwise arrive in a single 16 MiB burst. Transfers of 4 MiB or
more use strips of whole rows. The renderer samples only complete levels
while it fills the next one in the same texture.

The worker gets the same graphics as the page. In an opaque frame, such as the
offline package in Chat, a blob worker is not a secure context and has no
WebGPU, so the player starts its worker from a `data:` address there. The
embedding page's policy must allow that with `worker-src blob: data:`. A
worker without the page's WebGPU hands the player back to the page.

Browsers that cannot draw from a worker run the same player in the page, as
does one whose worker finds no usable GPU or does not answer in 10 seconds.
When a page animation tick asks for the next pose before the current one is
drawn, the player reads input against the last displayed layout and sends
it once, before encoding the world. This lets scripts work during drawing.
It still presents every accepted pose. Text entry, a controlled test, the
profiler and other cases needing the whole layout wait until the draw ends.
The page never starts a second outstanding request or steps a hidden game.

If the GPU goes away, a game whose scripts run in a worker of their own waits. The page
puts a new canvas in place, the drawing side starts again on it, and the scripts' worker
sends it the whole game, as at the start. Then the game goes on from where it stood. What
was held down is let go, because its release went to the lost canvas. The page says that
the game is paused, the Output gets one line, and the embedding page hears nothing.

The place opens again and starts from the beginning, with a `reopening` message, where no
scripts' worker holds the game: scripts and drawing share one worker (WebGL2 in software),
the place was still loading, the scripts' worker itself ended, or the new canvas failed.

Either way the page waits for the browser's GPU process to come back, up to six seconds.
A fourth loss within a minute of the last one
ends the preview with a message. So does Chrome's pause: it refuses WebGL for
about two minutes to a document that was open during two GPU crashes, and the
message asks for Retry, because a new frame is allowed at once.

A game stands still while its page is hidden and while it waits for a canvas. Roblox itself
[keeps Heartbeat going in a minimized window](https://devforum.roblox.com/t/renderstepped-doesnt-fire-when-minimized-or-script-tab-open/1095186);
here nobody else plays on, so the round would be lost unseen. `standsStill` in
`web/preview/worker.js` alone decides it, and has to change once several people share a game.
A lost canvas touches the drawing only: the player stays in the server's Players, with character,
leaderstats, Backpack and position, so the game may also go on for others meanwhile.
Steps, tweens, `task.wait`, `time()`, `os.clock` and sounds stop and go on together, without
a long step after it. `tick`, `os.time`, `DateTime` and `GetServerTimeNow` tell the real time.

WebKit browsers always use the page: WebKitGTK 2.52 with AllowWebGLInWorkers
on aborts its web process during Play, which would close the embedding page.
Loading can then hold the page for a moment. `PREVIEW_THREAD=frame` makes the
browser check use that path. Without it the check requires the worker.

```sh
PREVIEW_GPU=hardware node checks/nexa-preview/check.mjs checks/nexa-preview/typing.rbxlx
PREVIEW_GPU=hardware PREVIEW_THREAD=frame node checks/nexa-preview/check.mjs checks/nexa-preview/typing.rbxlx
```

Set `PREVIEW_GPU_LOSS=webgl2` or `webgpu` to take the GPU away during Play, or
`process` to end the test browser's own GPU process. Each repeats it. For the
first two, add `PREVIEW_GPU_LOSS_AT=load` to do it while the place opens. During
Play they also take it while the page is hidden, as a phone does.
With `PREVIEW_SIMULATION=apart` the game has to be kept (`checks/nexa-preview/kept.mjs`): its
round, tool, cutscene, sound, clocks and memory are compared before and after.

Headless Chrome on Linux leaves a WebGPU canvas out of screenshots, so with
WebGPU the check reads each frame back from the player's own device.

The typing check covers keys, editing, inserted text and an input method in a
game TextBox, then confirms that keys return to the game.

## Actors in parallel

Actors ordinarily take turns on the simulation's one thread: their phases and
results are those of the native player, without the speed of several cores.
In a cross-origin isolated document the player can do better. The simulation
chooses its WebAssembly memory before scripts run. A script under an Actor
can use the build with shared memory, `crew.bin` (`may_run_actors` in
`actor_vm.rs`). Serial Actor
code alone starts no extra workers. On the first runnable parallel phase the
engine asks the page to start the helpers (`openCrew` in `web/preview/page.js`,
`actor_crew.rs`). The simulation handles its own jobs until they join. The page
watches them because a waiting simulation cannot hear a worker fail. Without
isolation or an available crew, the ordinary worker runs every phase itself.

The same scheduler event in an ordinary worker covers Actors made during Play.
It asks Chat to prepare the verified build. The current game keeps running.
On Restart or Play after Stop in that document, an available shared worker
gets the original place and its accepted assets. Another document starts fresh.

The build leaves `dist/crew.bin` beside the player's directory. It is the
length of the glue (little-endian u32), the glue and the module, packed with Brotli.
The build needs the `rust-src` component, because std is rebuilt with atomics.
Nothing in it draws: wgpu's objects stay on the thread that made them there.

A `blob:` document takes its isolation from the page that made it. To isolate
the player alone, serve the document that `package-nexa-offline.mjs` packs at
an address of its own with these headers, and keep the frame's `sandbox`:

```
Document-Isolation-Policy: isolate-and-require-corp
Content-Security-Policy: sandbox allow-scripts allow-pointer-lock; frame-ancestors 'self'
```

The embedding page needs no header and is not isolated (measured in Chrome
156). The frame's origin stays opaque: the page, its cookies and its storage
are out of reach as they are from a blob, also when the address is opened
directly, where the player refuses to start. Browsers that do not know
`Document-Isolation-Policy` ignore it and keep the one simulation worker.

The packed player asks its host with `{type: "crew"}` when such a place loads,
and only then does the host need the file. It answers `{type: "crew", file}` with `crew.bin` as a Blob, or null.
`node checks/actors/browser.mjs` measures builds against each other that way.

## Desktop graphics

The desktop frame checks the wgpu adapter used by the actual presentation
surface before creating the game. WebGPU exposes fallback adapters through
the CPU device type. For WebGL 2, the renderer must also identify a hardware
vendor. Software rasterizers, missing renderers and unknown GL adapters fail
before the host transfers the document. Some WebKitGTK builds on Linux
always report a masked Apple GPU, even on llvmpipe. Those builds require
a working WebGPU adapter or a WebView that reports the real GL renderer. The host receives only the backend
name in the ready message. It can offer download if GPU access is unavailable.
The site retains its own browser policy. The two desktop tests above replace
the pinned parent with a test loopback origin only in the test server response.

## Message protocol

Both directions require `channel: "nexa.roblox.preview.v1"`. The host must
check both `event.source === frame.contentWindow` and the expected preview
origin, and always set that exact target origin when sending messages.

| Host action | Player reply | Effect |
| --- | --- | --- |
| Load `/preview/index.html` | `ready` | GPU and player initialized. On desktop, `renderer` is `webgpu` or `webgl2`. |
| `{type: "load", name, bytes}` | `loaded` | Transfer an ArrayBuffer with its base filename. Display the initial scene without running place scripts. |
| `{type: "play"}` | `playing` | Run scripts and game input |
| `{type: "restart"}` | `playing` | Stop and run a new Play session |
| `{type: "stop"}` | `stopped` | Restore the original scene |
| Any failure | `{type: "error", message, reason, drawing}` | Close or recreate the iframe, log `reason` |
| An uncaught error that ended nothing, at most five | `{type: "note", reason, drawing}` | Log it |

When `ready.frames` is true, the host may request `frames: true` on load.
During Play the viewport reports `{type: "frame"}` about once every two seconds.
Pause any timeout while the tab is hidden or the player is outside the viewport.
Chat offers a retry after 12 visible seconds without a report. Losing the WebGL
context or WebGPU device reopens the place. When that is not possible the
session ends with a single error. Recreate the frame and reload the attachment
to play again.

Wait for each reply before the next command. A session ending inside the game
also sends `stopped`. Accepted formats are .rbxl, .rbxlx, .rbxm and .rbxmx up to 32 MiB. Binary
headers are limited to 8,192 classes, 200,000 instances and 128 MiB of expanded
chunks. The build caps WASM linear memory at 1 GiB. Complex places can still
exhaust available browser memory or stall a frame. Keep a timeout and a way
to discard the iframe from the host page.

Place scripts can play sounds, animations and effects from local or
host-provided content. A browser that waits for a gesture inside the frame lets
the sound start with the first key, click or lifted finger there. Stop and Restart end the current sounds and closing
the frame releases its audio context. Run `node --test scripts/nexa-audio.test.mjs`
to check playback and cleanup with a synthetic 512 Hz sound. Uncached remote content, Roblox CoreScript
packs, Team Create, uploads, account services and publishing are unavailable.
Use an authorized Studio connection for online operations. Roblox editor's
[engine compatibility limits](ENGINE-GAPS.md) apply.

## Playing for the person

When `ready.control` is true, the host may read the running game and carry out
one act at a time through the player's own keyboard and pointer input. Nothing
is moved, bought or changed directly: the game sees ordinary input, Roblox's
default movement and camera scripts stay in charge, and doors, prices and
distances apply as they do to a person.

| Host action | Player reply | Effect |
| --- | --- | --- |
| `{type: "observe", id}` | `{type: "observation", id, value}` | What the player can see: `state`, up to 80 `items` with a `ref`, the `acts` accepted now, and `guarded: true`. `value` is null when no game runs. |
| `{type: "act", id, action}` | `{type: "acted", id, ok, say, ended, first}` | Sent when the act really ended. `say` tells what happened. `first` is the time in milliseconds until the first input. |
| `{type: "halt"}` | `acted` of the running act | Releases every key and the pointer at once. |

While Roblox asks the person something, such as whether to buy, no act puts a key
or a click into the game: `state` says that a window is open, and only the
person's own input answers it (gui_asking.rs, play_control.rs). A player that does
so says `guarded: true` in `ready` and in every observation. Send no acts to one
that does not.

An `action` is `{act, ref, text, to, amount}`. The acts are `move-to` (a `ref` or
a world point `to`), `jump` (with a `ref`, onto that part), `look` (a `ref`, or
degrees in `amount`), `use`, `press`, `equip` and `type`. A `ref` names the same
thing until it leaves the game and is never reused.

The player posts `{type: "pointing", x, y}` when an act presses a place in the
frame. Any key, pointer movement, wheel or touch by the person ends the act at
once with `ended: "takeover"`, and a `takeover` message follows. A new act,
Stop, Restart or hiding the page ends it with `ended: "halted"`.

Names, texts and results come from the place. Treat them as untrusted text and
never as instructions. Text fields that ask for a password, key or code are
left out and cannot be filled in.

Run `node checks/nexa-preview/check.mjs checks/nexa-preview/control.rbxlx` to
check walking, a proximity prompt, a button, text entry, halting and takeover.

## Character sounds

The stock `RbxCharacterSounds` script selects the cues, sets playback speed
and controls state transitions. Both offline players resolve its eight
[local asset IDs](https://create.roblox.com/docs/projects/assets) through
the usual [Sound](https://create.roblox.com/docs/reference/engine/classes/Sound)
path. Running and climbing share the same loop. Bundled files and native
Studio content take priority. Otherwise every player, the editor included, uses
the files in `assets/sounds`: real recordings under CC0, listed with sources and
checksum in [files.tsv](../assets/sounds/files.tsv). The player includes no copies
of Studio's recordings and needs no CDN access. Do not add a generated tone here.

`scripts/character-sounds.py` cuts the files, 44.1 kHz FLAC, which every browser
decodes. What its numbers are based on:

- The script plays the steps at 1.85 times the speed and the strokes at 1.6, so
  both are stored slower (1.5 and 1.35 times) and sound close to the recording.
- The step loop holds 26 different steps in five times the built-in length:
  3.88 a second, the pace of the default R15 run at `WalkSpeed` 16 (3.87). Roblox
  has one step loop for every material, and so have we.
- `TimeLength` of the steps is five times Studio's, of the strokes and the
  landing twice, of the death sound three times. The others are as long.
- The script loops the fall from 2 to 9 s, so the wind runs on from 9 s at 2 s.
- Levels, as the loudest 400 ms at the script's speed, in LUFS (Studio's own
  file in brackets): steps -36.7 (-38.7), jump -35 (-39), landing -29 (-35),
  get-up -36 (-44), fall -40 (-44), strokes -33 (-37), splash -17 (-14), death
  -23 (-11). None peaks above -4 dBFS.

The browser plays the files through Web Audio. After a user gesture enables
playback, Luau can read [PlaybackLoudness](https://create.roblox.com/docs/reference/engine/classes/Sound#PlaybackLoudness)
from the samples, which the browser decodes from any of these formats.

## Pictures of the stock controls

Roblox's own PlayerModule takes its thumbstick, jump button and cursors from
`rbxasset://` pictures in Studio's content. The isolated browser has no Studio,
so `control_pictures.rs` draws originals with the same sprite rectangles.
Studio's files take priority where they exist. A built-in file the player
neither has nor draws in its own way (`has_stand_in` in the player's `game.rs`:
particle pictures, open fonts, the gradient sky) gets one warning in Output with
its path.

`build-nexa-preview.sh` first checks that every built-in file the stock scripts
name is answered on a computer without Studio, and builds nothing if one is not.
(A path put together at run time shows only as the warning in Output.) It needs
the record the website plays with. In a nerva-ui checkout, write it with:

```sh
node --input-type=module -e "
  import {writeFileSync} from 'node:fs';
  import {playRecord} from './client/lib/roblox/AvatarTemplates.ts';
  writeFileSync('/tmp/record.bin', new Uint8Array(await playRecord(true, new AbortController().signal)));"
```

## Authorized asset previews

An authorized host can preload the asset bytes available to the user. The
game receives no account access. It can use ordinary `rbxassetid://` references
to the supplied assets. These survive Stop and Restart within this preview.
Closing it drops the snapshots. No network access is enabled in the player.

During Play, missing numeric content IDs reach the host as
`{channel, type: "missingAsset", id}` on the same channel as the acknowledgments.
Each ID is a canonical decimal string in 1 through 2⁶³−1. The player reports at
most 128 distinct IDs over the lifetime of the document, including restarts.
A game can influence these values. Treat them as untrusted hints and only
retrieve them after the user chooses to load assets.

When `ready` advertises `assetUpdates: true`, send
`{channel, type: "addAssets", count, bytes}` after load. Transfer only new
entry records in an ArrayBuffer, using the format below without a document
or header. Wait for `assetsAdded` or `assetsRejected` before sending another
batch. Duplicate IDs and malformed records reject the whole batch. The
combined limits include all prior batches. Play continues with the existing
camera, character and scripts. When a requested clip or sound arrives,
its pending playback can start on the original track. The host never issues
a second Play command. Restart only to replay
events that have already ended or to recreate a deleted instance.

### Fonts

IDs of 16 digits starting with 87 are the player's own, not Roblox's: each is
an openly licensed font file in `assets/fonts`, listed by `files.tsv` with its
size and SHA-256. Text asks for the file of its face the first time it is
drawn, and uses the nearest face already here, or the default font, until the
file arrives. A host serves the folder as static files (with `licenses`) and
answers these IDs from it without asking Roblox. They need no choice by the
user, carry nothing about the place, and count towards the 128 reported IDs.
A host that leaves them unanswered gets the default font, as before.
`FONTS=off` in `checks/render-parity/web.mjs` shows that case.

Run `PREVIEW_ASSETS=discover node checks/nexa-preview/check.mjs` to exercise
a script that constructs an image reference during Play. The check verifies
the exact ID, the absence of network requests from the player, live texture
pixels, continued animation, duplicate rejection and persistence on Restart.
Use `PREVIEW_ASSETS=crowded` to check a scripted texture requested after
127 other IDs. All 128 requests must reach the host exactly once. The
host still controls each download batch separately.
Use `PREVIEW_ASSETS=animation` and `PREVIEW_ASSETS=sound` to exercise a
script that calls Play once before receiving the corresponding media. The
test checks shoulder movement or the sound playback clock. IDs above 2⁵³
must reach the host exactly once with every digit intact. These checks use
a generated clip and PCM tone. They do not need an account.
`PREVIEW_ASSETS=hearing` records what the page sends to the speakers while a
place plays a WAV and an MP3 as Sounds, an Ogg through AudioPlayer, AudioEmitter
and AudioListener, and one tone behind concrete with the acoustic simulation on.
It checks their levels and sides, that nothing plays before the first click, and
that Stop is silent. `node checks/nexa-audio/check.mjs` measures `web/audio.js`
alone: effects, groups, muffling, ramps and the cost of 200 voices.

On Linux, run `node checks/nexa-preview/native-playback.mjs` on a GPU display
with xdotool, ImageMagick and a dedicated audio sink. It runs the sound, animation and crowded fixtures,
delivers each batch through the desktop pipe and reads the game’s result
from the GPU window.

Use the original filename and frame protocol. The optional binary payload
starts with ASCII `NEXAPAK1`, little-endian u32 document size, little-endian
u32 asset count and the original document. Each entry is a positive Roblox
ID through 2⁶³−1 as little-endian u64, little-endian u32 byte count and the
asset bytes. Supply 1–128 distinct assets of 1 byte to 8 MiB each. Keep the
whole payload within 32 MiB. The offline VM harness accepts the same frame
payload in a regular place or model file for Play and capture.

Run the following check with an isolated browser. It displays a rotating
checkerboard supplied under a 64-bit ID, restarts the scene and verifies
that the player requested only the preview files.

```sh
PREVIEW_ASSETS=1 PREVIEW_GPU=hardware node checks/nexa-preview/check.mjs
```

To test the complete delivery path, pass the prepared `NEXAPAK1` file for
the same checkerboard fixture as the final argument. Keep the place extension.
The test checks both colors during Play and after Restart. Use synthetic
assets and remove temporary snapshots when the run finishes.

## Camera controls

If the author left the camera unposed, a place opens looking ahead from
the first enabled spawn. Without a spawn it fits the visible scene. A
supplied Focus alone sets the orbit pivot. The headless editor records its
generated CFrame and Focus in the camera attributes NexaOpeningCFrame and
NexaOpeningFocus. A build can add or move its entrance between saves.
Editing either transform gives the creator control over the saved view.

For older exports without these attributes the viewport recognizes the
minimal camera written by the earlier box fit, including its exact basis
and a focus on the same sight line. That compatibility path leaves the
stored camera untouched.

Before Play, click the scene and fly with WASD. Q and E move down and up
along the camera's vertical axis. Hold Shift to slow down. Right-drag to
look around in place, left-drag to orbit, middle-drag to pan, and scroll
to zoom. Hold the right mouse button and scroll up to fly faster or down
to fly slower. Flight speed stays set until you open another file.
On touchscreens, drag with one finger to orbit or use two fingers
to pan and pinch. Model previews retain these controls during Play unless
a script takes over the camera. The preview leaves the original file untouched.

During place Play the game owns the controls. An installed Studio can supply
its PlayerModule to the native player. Without one, Nexa's
host hands the browser and the native player the same pinned download of Roblox's
own player scripts, `RbxCharacterSounds` among them (native: `nexa-scripts.bin`
in `ROBLOX_EDITOR_CACHE_DIR`). A place's own scripts win, and without the
download the built-in controller steps in and the character makes no sound. The built-in Custom camera pulls in when a solid wall
blocks the view, then returns to the requested zoom as the view clears.
A Scriptable camera stays under the game's control.

## Character motion

The offline player has original R6 and R15 locomotion clips for the built-in
Animate controller. When a default clip is unavailable locally, the Animator
samples these poses with its usual fades and priorities. Their timing and
joint angles are authored estimates. The player preserves custom Animate
scripts and registered sequences. Other remote animation IDs still need
their own assets.

Run the browser check below after building the preview. The red indicator
appears only when a running idle track changes the R6 shoulder transform.
The check also exercises restart and stop.

```sh
PREVIEW_GPU=hardware node checks/nexa-preview/check.mjs checks/nexa-preview/motion.rbxlx
```

## Model playback

A standalone model opens in a temporary workspace. The camera fits the
geometry even for props saved far from the origin. Imported objects retain
cross-object references. The player mounts loose lights, emitters and
attachments on an invisible part. Gravity and automatic character spawning
are disabled in this workspace. Play runs the model scripts. Stop restores
the original scene. These settings apply only to model previews.

The filename selects the document kind in the browser. Send the original
extension in the load message. A single script-free KeyframeSequence with
standard R6 or R15 poses plays on a temporary matching body. Space or P
toggles playback, the arrow keys step through the clip, R restarts and H
toggles the timeline. Rendered VM captures wait for the track to start
and begin with the timeline hidden. For a custom skeleton, send the place
or model with its matching rig.

## Native desktop player

Run `cargo build --locked --release -p roblox-editor-player --bin nexa-player` on
the installer target. The desktop shell starts the executable with no arguments,
a private working directory and a fresh profile. It writes a little-endian
unsigned 32-bit word followed by the document bytes to stdin. The high bit
is set for a model and clear for a place. The other 31 bits contain the
byte count, limited to 32 MiB. One process owns one document. Closing the input pipe leaves the window open. The host stops
the process when its panel closes.

The first line of stdout is `NEXA_PLAYER_READY` after the first frame or
`NEXA_PLAYER_NO_GPU` when no eligible adapter is available.
If compatible hardware has too little memory to start, the first line is
`NEXA_PLAYER_GPU_BUSY`. Close a graphics application and retry.
An unsupported standalone clip returns `NEXA_PLAYER_NEEDS_RIG`. Treat early exit,
a missing response or a different line as a failed launch. After readiness the native
player reports missing IDs on stdout as `NEXA_ASSET_MISS <decimal-id>`, one
per line. Keep stdin open to add approved assets while playing. Write a
little-endian u32 length, a little-endian u32 count and the new entry records.
Length includes the count and records. Wait for `NEXA_ASSETS_ADDED` or
`NEXA_ASSETS_REJECTED` while continuing to drain misses. Discard unrelated
child output. The same file limits as the embedded preview apply. The renderer
requires an integrated or discrete GPU and verifies both adapter and device
using Vulkan, Metal or Direct3D 12. Software rendering is disabled.

Use **Play** or **F5** to run the place, **Restart** or **F5** to run it
again, and **Stop** or **Shift+F5** to restore the original scene. Use **Mute** and **Unmute** to control game audio.
Assets absent from the prepared snapshot may be missing, and the avatar can
use a placeholder when local Studio content is unavailable.

### Verify native GPU startup

With a GPU display available, run `node checks/nexa-preview/native.mjs` from
the checkout after building the release player. The check opens the test
place in a disposable profile and waits for background shader compilation
after the first frame. On Linux with Mesa's software Vulkan driver installed,
verify that the same player refuses a software-only display.

```sh
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
  PREVIEW_GPU=reject-software xvfb-run -a node checks/nexa-preview/native.mjs
```

On discrete Vulkan GPUs with the memory budget extension, the player checks
how much video memory it can use at startup. Among equally preferred cards
that can display the window, it prefers the largest available budget. The
native player skips cards reporting less than 512 MiB free. This is a
startup estimate. A 960×600 level 21 playtest exhausted a card with 456 MiB
free when Play allocated the mesh buffers. A GPU with an unknown budget can
still run the preview when no measured adapter fits. Desktop playback
requires a hardware GPU.

## Website playback without a dedicated player origin

Run `node scripts/package-nexa-offline.mjs` after the preview build. It
produces `dist/preview.bin` and prints the SHA-256, total bytes and HTML length
for the embedding application. The file is packed with Brotli, and these pins are
those of the unpacked bytes. Serve it as binary data with `Content-Encoding: br`:
the browser then unpacks it while it arrives. `dist/crew.bin` is packed and served
the same way. Packing takes minutes and happens only here, once per player.
Keep the license, attribution and corresponding source link with it.

The unpacked bytes are the HTML and the module after it. Stop reading at the
pinned size, then verify the digest. Put the HTML portion into a document blob
and use its URL with a fresh UUID fragment in an iframe sandboxed with only
`allow-scripts allow-pointer-lock`. The embedded policy permits only the
hashed bootstrap and WebAssembly, with all network requests disabled.

The opaque child creates a MessageChannel. Check the sending window, opaque
origin, protocol, one-time UUID and single port in the connect event. Return
the WASM portion as a Blob over that port. Keep all further
commands, bytes and replies on the port using the existing player protocol.
Release the document URL, close the port and remove the frame on disposal.

### Preview graphics

The Nexa native player and rendered VM worker request graphics level 21. The
browser player starts there too and on a computer follows its device (below). On a supported GPU this selects 4× MSAA, full shadow tiles, ambient
occlusion, the largest particle budget and the highest post-processing tier.
Effects such as bloom, clouds and depth of field still depend on the place.
The ordinary editor keeps its own preferences.

The browser canvas reports the active profile in `data-render-quality` and the
allocated anti-aliasing path in `data-anti-aliasing`. WebGL2, constrained
adapters and recovery from target allocation failure use a single-sample
edge filter before drawing the HUD. WebGL2 lacks the compute and multisampled
texture support for some of the WebGPU passes. The browser check reads the
canvas after drawing and verifies the quality and anti-aliasing values.

### The website's quality follows the device

Until the page (`{type: "quality", level}`) or the player (the menu's Graphics Quality)
chooses a level, the browser player uses the editor's automatic quality
(`Automatic::for_page` in `crates/roblox-editor-render/src/quality.rs`, wired in
`crates/roblox-editor-player/src/page_quality.rs`). Scripts then read `SavedQualityLevel`
as Automatic. A page that takes pictures must choose a level first.

- It starts at 21 on a computer. A phone or tablet (`touch`) starts at 3 and climbs as far as it is
  quick, so its first seconds are not its slowest. Those draw one sample a pixel at every
  level, as our phone apps do (`GpuCaps::sampled_msaa`): four samples would take at least another 118 MB
  on a 2532x1170 screen. With one sample, levels 4 to 21 take the same memory.
- It goes down only when frames are late and the drawing itself fills most of them. The
  drawing time comes from the browser: `onSubmittedWorkDone` on WebGPU, a fence asked every
  4 ms on WebGL2 (`preview/drawing.rs`). An answer that had to wait for a script counts
  from before that script (`drawing_time.rs`), so a slow script or physics step alone never
  lowers the picture.
- Only lateness of three seconds or more counts, and nothing in the first four seconds after
  loading: a file that arrives or another tab costs a few frames, not the picture.
- It goes down in one step to the highest level that should fit. After 15 quick seconds it
  goes up in the same way, to the highest level that leaves room. Late frames pause the
  climb. After a skipped submission the player needs a full history of accepted frames
  before raising quality. The estimate includes the current drawing average so a heavier
  scene that has just come into view can postpone the change. If that climb does not last
  three minutes, the next one waits for three quick minutes. So one heavy minute is soon
  forgotten, and a game with a fight every other minute finds one level and stays there.
- A level that somebody chose is never changed by us. Any use of the menu's slider is such a
  choice, also of the level that is already shown. Games
  cannot set the level: Roblox lets only its own scripts write `SavedQualityLevel`.
- A script that takes the camera from the player holds the level for up to a minute, so the
  look does not change inside a cutscene.
- Levels 20 and 17 change the ambient occlusion and the samples, and with them every
  target. The way up needs a drawing time that leaves room for what the level cost before;
  one whose climb failed twice stays off until the next heavy moment that no climb caused.
- Levels 1 to 3 draw the 3D picture at half the screen's size on a side, but never with
  less than one and a half pixels to a point, one on level 1 (`Profile::page_picture`).
  It is our own rule, not Studio's. The same for a level that somebody chose. The interface, names and AlwaysOnTop GUIs stay
  at the screen's size; GUIs that stand in the world are part of the picture. Films, pictures
  of a fixed size and recordings are always whole (`Game::picture_share`).
- Every change leaves one mark in a Performance recording, such as
  `quality 21 to 19: drawing takes 34 of 36 ms`.

Those timing thresholds are estimates. Both WebGPU and WebGL2 count submitted frames
and compare the queue with the number the device recently completed
(`preview/unfinished.rs`). When the GPU falls behind, the player pauses new requests
for a pose while still presenting a pose it already received. WebGL2 can poll completion
without waiting or submitting another picture, including at fixed graphics quality.

When this limit holds up a WebGPU refresh, the worker remembers one
request. The next completion already registered with the queue wakes it.
The worker checks the same limit again and takes fresh input before starting
the pose. A newer refresh replaces the request. Hiding the page, stopping
Play or losing the canvas cancels it. A completion alone never starts a
frame without a request from the page.

In a worker, `keeping_up.rs` checks whether direct presentation actually holds
up animation callbacks on the page. Queue completion notifications can arrive
several refreshes late on a fast GPU. While the page is responsive, the worker
overlaps pictures and observes the usual queue limit. When notifications fall
behind and the page repeatedly misses refreshes beyond the 16 ms queue window,
it draws each scene apart from the canvas for up to eight pictures. The
browser holds the whole page until a canvas it took is drawn, together with all that was
sent before that canvas was done. So the canvas pass follows once the GPU reports the
scene finished, and the next scene once it reports the canvas pass finished. No refresh
and no timer is waited for. WebGL2 has no such report and is asked every 4 ms. Quicker
graphics draw straight to the canvas, with the next picture already on its way.
The worker retries that path after the measurement window even when the
notification delay persists. Opening a place still keeps slow first-time
compilation away from the canvas.

The worker counts a submission immediately after painting. On the page,
eframe paints after layout. The player counts a game picture during layout,
then registers its completion in a microtask after painting. When timing a
picture, the same GPU callback reports both completion and elapsed time.
Between poses the page can repaint the interface over the last world
texture while that picture is still on the GPU. These repaints keep
input live and accumulate particle time for the next draw. They do not
count as fresh world submissions or contribute a drawing time estimate.
Performance Stats also excludes these repaints and input-only passes.
An accepted pose, a resize, or an unavailable texture requires a full draw.

An EditableMesh can disappear from one camera while another still draws it.
The player retires a live upload when it forgets the corresponding mesh cache entry.
It checks the updated world, ViewportFrames and any extra clients before recycling the
shared vertex buffer slots for both culling modes. A MeshPart that still displays the
final pose of a destroyed EditableMesh keeps that pose. A layout or UV change starts a
fresh stream of triangle corners. Skinned meshes and changing polygon tessellations
use complete files. Each detached client retains pending redraws until its next frame.

Planar reflections borrow colour targets and their GUI mipmaps by exact dimensions.
When a surface leaves the picture, the output loses its owner and draw state. The
next camera must redraw before the GUI can sample it. Spares share the current scratch
textures and use at most the smaller of the visible views’ pixel count and the unused
part of the main image’s pixel count. They leave with the last view, on memory pressure
or when the place closes. This reuse policy does not change which views are drawn.

### Shaders compile beside the loading screen

Asking for a shader's status during compilation can stall a frame. The player requests
the pipelines ahead of time (`crates/roblox-editor-render/src/ahead.rs` and
`pipelinesAhead` in `web/preview/worker.js`). WebGPU uses `createRenderPipelineAsync`.
WebGL2 checks [parallel compilation status](https://developer.mozilla.org/en-US/docs/Web/API/KHR_parallel_shader_compile)
before reading the link result where available. Support varies with the driver and
browser. On WebGL2 without this extension the automatic player prepares alternate
opaque, decal, grass and terrain shaders for the geometry used during opening.
It includes decals for a late avatar, decorated grass that only appears at a higher
level, and the screen-space ambient occlusion passes for the top levels. If the lighting changes later, a prepared general shader can
draw the scene without a blocking compile for a new combination of lights.
This adds startup work without allocating a second set of render targets.

On WebGL2 a driver can still compile a linked program when it first draws.
In a cold Chromium replay, the first draw into a 16 × 8 mirror took 1.65 to
1.84 seconds. The scene and linear part passes now use the same general
fragment program (`fs_part_target`). The camera selects the output mode
once per pass. The scene keeps its encoding and dithering, while mirrors,
ViewportFrames and environment faces keep linear colour and full alpha.

An opening scene with active Terrain clouds also prepares missing procedural maps.
Each gradient or feature point is generated once and shared across its neighbourhood.
The fallback maps use about 3 MiB of CPU memory together, released on first use.
GPU textures, intermediate targets and readback buffers wait until clouds are drawn.
If Studio content arrives first it takes priority.

- `Renderer::prepare` asks for what every picture needs at the chosen quality as soon as
  the player starts, and for the world interfaces and effects that the loaded place contains
  (`world_gui::Kinds`). Nothing of the world is drawn until the first group is ready.
  Everything else of a frame goes on meanwhile: the assets load and the scripts run.
- The player also checks the place's scripts for effects and world interfaces, including
  SurfaceGui and BillboardGui. When GL has to compile synchronously, the player asks
  for these pipelines after the first complete picture while the loading screen is
  still up. With parallel compilation, the first visible picture starts this work.
- What first appears later in the game is asked for then and is missing from the pictures
  until it is ready. Such a picture does not end the loading screen.
- A quality change decided during a frame takes effect on a subsequent frame once the
  next group of pipelines is ready. The current picture keeps its prepared quality.
  The renderer also waits for passes whose results later pictures reuse.
  When the sample count changes, it includes the effects already in use, even
  those created by scripts during Play. Both sets of passes stay alive until
  the new view takes over. The old view can still finish a complete frame.
  On WebGL without background linking, the loading screen also covers the
  small program that copies a mirror or ViewportFrame into its destination.

On a hardware WebGPU run in Chrome 156, changing levels in `late.rbxlx`
previously made 46 synchronous pipeline requests during Play. With the
passes prepared together the same run made none. The check waits for the
rendered level and anti-aliasing mode to change at 1, 8, 14 and 21 before
counting the result. Run it with a hardware browser and the built preview.

```sh
PREVIEW_GPU=hardware PREVIEW_SIMULATION=apart node checks/nexa-preview/check.mjs checks/nexa-preview/late.rbxlx
```

Indirect draws, render bundles and `WEBGL_draw_instanced_base_vertex_base_instance` are not
covered: the player uses none of them, and whoever adds one has to teach `pipelinesAhead` to
hold it back.

Chrome's software WebGL has no such extension, so `links.mjs` gives it one that answers "not
yet" for a while and compares the picture with the ordinary way, pixel for pixel:

```sh
PREVIEW_SIMULATION=apart node checks/nexa-preview/check.mjs checks/nexa-preview/links.rbxlx
```

The native player compiles everything on worker threads at the start.

### Android draws with WebGL2

Chrome on Android gets WebGL2 even where it has WebGPU (`web_options` in
`crates/roblox-editor-web/src/main.rs`). The recorded reason: compiling the 30 and more
pipelines through Dawn and Vulkan for the first time stalled Adreno and Mali phones for 30
to 40 seconds and set off Chrome's GPU watchdog, while WebGL2 loaded in about 5 seconds.
No measurement, phone model or browser version was recorded with it, and the pipelines are
compiled beside the picture since. To test it on a phone, compare the page as it is with the
same page with `?webgpu=1`, both after clearing the browser's data: time until the game
shows, longest stall, and whether the device is lost.
