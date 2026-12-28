# Offline place authoring

The Dacely fork adds `roblox-editor --nexa-edit`. By default each invocation reads a single JSON
object from standard input through EOF. It executes one transaction without
opening a window or using a GPU. The process enables Nexa offline mode itself
before loading data. It starts no plugins and does not play the place.

## Preview the delivery edit

An offline Play controller can pass `--nexa-prepare FILE` with `--play-only`
and `--headless` or `--no-render`. Supply the same delivery Luau used for
packing, in a private launch directory. Name the regular file
`prepare-<sha256>.luau` using the lowercase SHA-256 of its exact UTF-8 bytes.
The digest checks that the launch file matches the controller's request.
The controller must choose both the path and the program independently of
the place, just as it does for a normal edit.

The editor runs the program in the offline edit context before starting
any place scripts. Each launch applies it to the in-memory document once,
including places with an asset envelope. The original place and its mounts
stay unchanged on disk. Model previews keep their own staging.
A missing, malformed or changed preparation fails the launch before Play.

```sh
roblox-editor --nexa-edit <<'JSON'
{
  "output": "/tmp/lamp.rbxl",
  "script": "local p = Instance.new('Part', workspace) p.Name = 'Lamp' p.Anchored = true p.Position = Vector3.new(0,6,0) Instance.new('PointLight', p) print(p:GetFullName())",
  "depth": 3
}
JSON
```

All fields are optional. Extra fields cause errors.

| Field | Contract |
| --- | --- |
| `input` | Absolute path to a local place or model. A `.rbxm` or `.rbxmx` model is inserted under Workspace before any additional imports. Without it the worker creates an empty place with services and a camera. |
| `imports` | Objects with an absolute `path` to a local `.rbxm` or `.rbxmx` and an optional `parent` instance path such as `Workspace.Map`. The default is Workspace. The worker imports in order before running the script. |
| `settings` | Instance paths mapped to nonempty property maps. The editor validates these against the saved property types after running the script and applies the whole batch in one document transaction. Unknown properties are reported separately if at least one setting is valid. Invalid values abort the save. The normal request or framed header byte budget applies. |
| `script` | Luau command run in the edit DataModel. Use `print` or `warn` to inspect values. The worker discards return values. |
| `output` | Absolute path to a `.rbxl` or `.rbxlx` destination in an existing directory, or `.rbxm` or `.rbxmx` when using `selection`. After a successful edit, a same-directory rename replaces the destination. Omit to inspect or dry-run edits in memory. |
| `selection` | Export one instance and its descendants after the edit, such as `Workspace.Lamp` or `ReplicatedStorage["Wave.01"]`. Requires a model output. Missing names, ambiguous sibling names and services are rejected. |
| `depth` | Tree depth from the DataModel, 0–16, default 3. Set 0 to omit rows. |
| `without` | Paths of instances to leave out of `digest`, the SHA-256 that the reply then gives of the opened place. It stays the same while only those instances change, whatever the file's own bytes are. Of a prepared place only the place counts, not the assets packed with it. |

When a saved place has visible parts and its current camera has no stored
`CFrame`, the VM fits an opening view to the level before encoding it. An
explicit pose, including the identity at the origin, stays untouched. Model
exports and inspections skip this step. For existing places without a pose,
the browser and native previews compute the same view in memory. The opening
view affects the stopped viewport. Play still uses the spawn and game scripts.

The fit uses the middle 80 percent of visible part bounds and the same
oversized backdrop cutoff as `Game::frame_all`. The 45 degree view for flat
levels is an estimate for showing the playable surface and the height of
nearby structures. The fit assumes a square or wider preview.

The worker uses the same command identity and edit event loop as a Studio
command, with a 128 MiB Luau heap and a 10-second script timeout per resume.
Commands may yield for up to 600 edit frames at 60 Hz. Wait in the main
command for required asynchronous work. Processing ends when that command
returns. Scripts inserted into the DataModel can run later during Play.
Use a separate Play invocation to test them.

Successful calls exit 0 and write one JSON object with `ok: true`, `saved`,
`instances` (descendants excluding the DataModel), `tree` (rows containing
`path`, `class`, and direct child count `children`), `output` (console lines)
and `truncated`. Apart from the asset lists below, the reply fits in 64 KiB. The tree has at most 256 rows
and 40 KiB. Console output has a 20 KiB response budget and clips lines over
4 KiB. When either budget clips data, `truncated` is true. Request a shallower
tree or print a more specific query to inspect a large scene.

On a selection export, `inspectedSha256` identifies the saved bytes when
the Workspace importer reopens them and finds insertable objects. This
inspection runs no scripts. Check the digest against the published file.
Play and any asset bindings have their own evidence.

The optional `referencedAssetIds` list contains every distinct decimal ID
from passive content properties in the edited document, up to the players'
131,072-ID guard (ours, not Roblox's). `embeddedAssetIds` lists those the
place carries in its own asset store, and `materialPacks` lists every
built-in material pack the place uses, most used first. Each list takes at
most 22 bytes per ID, so a caller bounds the reply at 64 KiB plus 22 bytes
for each possible ID. A model export scans
only the selected subtree. This scan is independent of tree depth and console
output. It skips source code, arbitrary strings, local paths and explicit
version requests. Known classic `rbxasset://` paths use the player's
LegacyContentTable, including old WAV and OGG names for sounds now stored
as MP3. A distinct reference past the guard sets `assetReferencesTruncated`
to true. No account lookup happens here. The caller must separately authorize
the dependencies it supplies to the player. Runtime-only references may appear
in Play diagnostics.

A controller can ask about source framing by setting `ROBLOX_EDITOR_NEXA_EDIT_FORMATS=1`
for `--nexa-capabilities`. A second line of `edit-source-v1` advertises support.
The default probe still reports only `nexa.roblox-editor.v3`. Older workers can
continue receiving ordinary JSON. Never retry a dispatched edit in another format.

A framed edit starts with a record separator byte (0x1e), one JSON object and
a line feed. The object has three fields. `request` contains the normal request
without an inline script, `sourceBytes` gives the exact byte count and
`sourceSha256` gives the lowercase SHA-256 hex digest. The remainder of stdin
is the raw UTF-8 source through EOF. The worker validates the entire source
before executing one command. The script cannot supply a path to read source
bytes. Ordinary requests and framed headers, including both framing bytes,
each retain the 1 MiB budget.

Errors exit 1 and return `{"ok":false,"error":"..."}`. Input files together and the saved place each stay within the native
player's 2 GiB place bound (ours). File sizes do not bound the decoded DOM or host allocations. On Linux
the worker caps its address space at 3 GiB and preserves stricter inherited
limits. The caller owns workspace path authorization, process isolation and
wall-time limits. Treat abnormal termination or a missing reply as failure
and clean up the transaction directory if the worker was forcibly terminated.

## Standalone models on the VM

The worker reports `nexa.roblox-editor.v3` to `--nexa-capabilities`. Version 3
separates Play ticks from encoded frames for [video export](DEVELOPING.md#nexa-video-export).
In offline mode,
`--play-only` accepts a model directly with `--no-render` or `--headless`.
This uses the same bounded 32 MiB decoder, camera and simulated scene as the
web and native players. Standalone emitters get an invisible mount for playback.
No mount or camera staging is written back to the source file. A separate
`--nexa-edit` inspection can read a loose animation sequence without running it.
For playback, include a compatible rig. For multiple clients, import the model
into a place and play the saved place.

### New place lighting

For a new place the worker writes Voxel technology and its Unified Lighting
settings (Soft and lighting priority off), global shadows, and environment
diffuse and specular scales of 1. This occurs in the new document before
edit scripts run. Opening and saving an existing place preserves its lighting.

### Measuring visible geometry

An edit can use `nexaSurfaceRay(origin, direction, raycastParams)` to estimate
light along a ray. It returns a standard raycast result or nil. The editor
checks the same instance filters and terrain options as a workspace ray. It
uses staged triangles for a mesh even when physics uses a box, hull or
disabled queries. Mark a mesh double sided to include its back faces. The
lighting pass excludes hidden helpers from its camera and shadow queries.
When mesh data is absent the editor approximates the surface with its box.

The function belongs to the offline command environment. It does not change
collision settings, register assets or install a runtime script in the place.

### Disconnected scenery

Call `nexaSceneryMesh(part)` on a detached, anchored MeshPart created with
box fidelity and with CanCollide, CanTouch and CanQuery disabled. It stores
one box per connected piece so the lighting grid can see sky through gaps.
The original mesh, its size and its interaction flags stay unchanged. The
function returns the number of components. A single component retains its
original box, as does an unavailable mesh (zero components). The operation
is local to the offline editor and requires the source mesh to be staged.

For a texture-coordinate edit, create the replacement with box fidelity
and call `nexaReuseMeshPhysics(replacement, original)` before ApplyMesh.
It reuses the original collision and mass fields only for equal original
sizes and identical ordered triangles. A false result leaves the detached
replacement unchanged. Rebuild it using the original fidelity in that case.

## Persistent offline editor on Linux

For multiple calls against one document, the assigned VM can start the editor
with `--no-ui --no-plugins` and either `--headless` or `--no-render`. Set both
`ROBLOX_EDITOR_NEXA_OFFLINE=1` and `ROBLOX_EDITOR_NEXA_EDITOR=1` and pass an endpoint of a
private Unix socket pair as stdin. The editor writes `NEXA_EDITOR_READY` followed
by a newline on that socket. Exchange one newline-delimited MCP JSON-RPC
message at a time on the same socket. Closing the pipe terminates the editor.
Save the document with `save_place` first to retain changes.

The editor uses the same command handlers and frame loop as Studio. The
[local methods](../src/mcp/worker-tools.txt) include editing, animation, Play,
input, profiling and file operations. Image capture requires rendered mode.
No HTTP server starts, no window is advertised and account operations stay
disabled. Standard offline invocations never start this transport.

Run `python3 scripts/nexa-editor-test.py /path/to/roblox-editor` inside a disposable
Linux VM to verify the non-rendered workflow and its method list.
