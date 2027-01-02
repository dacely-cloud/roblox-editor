## Editor and player updates from 0.11.4

The entries in `mechanics.json` follow `crates/roblox-editor-core/src/mech.rs`.
The sources below refer to upstream measurements. Implementation limits and
timing choices are estimates unless a source is given.

- Native Luau analysis uses the editor's 220 ms idle interval and a 16 MiB stack. Plugin thumbnail batches wait up to 500 ms. A touch on a selected part can start a drag after 250 ms.
- Avatar setup follows Studio's AvatarCompatibilityPreviewer limit of 25,000,000 bytes and native polling at 120 s, then every 20 s, with a 600 s timeout. The local generator's cage clearance, five face landmarks, falloff and travel are estimates. Studio 0.751's TriangleCountBounded allows 10% tolerance for body parts.
- The player steps early clients every 4 ms, checks for client shutdown every 100 ms and trims memory 400 ms after Stop. Instance tables of at most 150,000 objects detach at 3, 4 and 5 seconds for views, server and clients. Parallel world setup starts at 20,000 instances. The library cache holds 16 MiB and the clip cache holds 200,000 keys. WebSocket shutdown waits 5 seconds for a peer.
- Studio limits unpacked CSGPHS data to 64 MiB. The 262,144-vertex and one-million-stud coordinate limits bound the local hull decoder.
- Android's 32-bit Vulkan block follows wgpu 30's 8 MiB default. ReShade textures have a budget of 512 MiB or one eighth of video memory, whichever is smaller. A technique allows 256 passes. One pass allows 16,777,216 vertices and 1,048,576 compute groups. Each document queues at most 4,096 particle commands.
- Pixelated surfaces use a 0.6-pixel edge filter and the emissive strength limit is 255. [Sky reflection observations](../checks/parity/sky-reflections.md) give the two 21-level reach curves. The 1,200-stud limit comes from `ENV_SPEC_FADE`. Preview uses the existing relative depth bias of 0.0000004.
- Name visibility uses the 0.99 transparency threshold from Roblox's character display rules and a two-stud terrain sample interval. Disabled buttons use half opacity based on the Studio 0.751 Respawn label. The text shadow fit from upstream issue 266 uses 1.5 times the blur radius, capped at 48 device pixels. Wheel glide uses a 3.5 Hz spring.
- Selection boxes use a 0.005-stud fill pad and a distance factor of 1,500 line thicknesses. The 18 by 9 sphere's vertex scale of 1.0158886 follows its polar quad geometry. Selection spheres use a 0.2-stud offset and one-stud shell. Surface selection uses a 0.2-stud border. Headless screenshots wait for 20 quiet frames.

## Playtest motion diagnostics

Our fixed-step, non-rendering Play harness measures client pose changes per simulated second. It traces Luau assignments, PivotTo, tween creation and constraint targets to their writers. We ignore one-off placements, require four intervals between changes and exclude pauses over 0.5 seconds so a parked vehicle does not dilute a drive. These are diagnostic heuristics for finding sustained stepping. Each line reports a representative moving object. Test deliberate steps separately. Missing, stationary or unexercised motion gives no evidence of smoothness. The rate does not measure GPU throughput or live network delivery.

## Sweep of fast parts

A part that moves more than 0.2 studs, and half its smallest half-extent, in one solve is swept along its way, so that it does not pass through a thin wall. The engine adds this sweep, Roblox documents none. The sweep only stops the part at what it meets, and the contacts of the next solve bounce, rub and turn it as they do a slower one, so a throw goes the same way at every frame rate. A character that its Humanoid holds upright takes the blow of the sweep through its middle instead (our own rule): from 400 studs up the first limb to touch turned the fall into a push of up to 1.4 studs aside. A sweep that ends no deeper in what it met than half that half-extent is left to the contacts, as a shorter step is: a part that rolls or slides fast over floor parts meets them that way on every solve. Parts already in contact are not swept against each other at all: a part made around another is pushed out by the contacts, and a sweep that met the part it was in struck it away at up to 68 studs/s.

## Order of parts

The solver takes bodies and contacts in the order of the parts: the document's order when a place starts, then the order in which parts come in. It is the same on every run, so the same place with the same input goes the same way. (Before, the order came from the parts' random references, and a part made around another went up on one run and down on the next.) The order itself is an estimate: Roblox documents none.

## Adaptive solver estimates

The fork requests 120 Hz at twice default gravity and 240 Hz at four times default gravity or three island joints. These cutoffs are estimates. [Adaptive timestepping](https://create.roblox.com/docs/physics/adaptive-timestepping) lists speed, acceleration and mechanism complexity without thresholds.

## Read from Studio's program (Studio)

| Rule | What the code does | Where |
|---|---|---|
| Player network ping | Sample transport statistics every 0.5 seconds on the periodic path. | Studio 0.750 |
| Streaming radii | Clamp the effective minimum to 64 through 2,097,088 studs. Clamp the target between the effective minimum and the same upper bound. | Studio 0.750 Workspace validators |
| Streaming focus | PauseOutsideLoadedArea uses the rigid assembly's transformed local box center and half diagonal on all three axes. Studio clamps each occupied coordinate to ±1,000,000 studs before converting to 64-stud regions. | Studio 0.750 |
| Frustum streaming | Player.FrustumStreaming adds the camera's view to the primary cube and the replication foci, up to the client's draw distance or 100,000 studs; off when that is within the target radius; what leaves the view stays 1.5 s (Opportunistic) or until memory runs low, and in low memory only what is in view already stays. Estimates: a new selection after the camera moved 16 studs or turned 2°, at most every 0.1 s; the middle of the view first in rings of 4° at their whole depth; Automatic below a 40° field of view, above 60 studs/s within 32° of the look, or with the camera 256 studs from the focus, each for 0.5 s | [Frustum Streaming](https://create.roblox.com/docs/workspace/streaming/frustum); `stream_sight.rs` |
| Predictive streaming | Workspace.PredictiveStreamingMode Enabled adds temporary foci at the spawns a player who died may get, at the place a CFrame took them away from, and ahead of a fast one; none in low memory or where a focus or a request is. Estimates: radius 64 studs, 10 s; moved by a CFrame = 128 studs or more at over 1,000 studs/s; ahead = one radius past the target radius, above 60 studs/s | [Predictive streaming](https://create.roblox.com/docs/workspace/streaming#predictive-streaming); `stream_sight.rs` |
| Editable assets | Blank image sides can reach 1024 pixels in an experience and 2048 in Edit. Clients reserve four bytes per pixel, 10 MiB per resizable mesh and 1024 bytes per fixed triangle. The revised cost switch uses 10,480,000 bytes and 524 bytes. The compiled budget is 25 MiB through 3072 MiB of RAM and 50 MiB above. | Studio 0.750 AssetService and EditableService |
| WrapTextureTransfer UV matching | Match cage UVs at squared distance below 2⁻²⁰. | Studio 0.750 |
| WrapTextureTransfer UV bounds | Snap UV tile edges within 10⁻⁶ of an integer before rescaling. | Studio 0.750 |
| Rain on exposed anchored meshes at export | Sample the shared surface every 0.25 stud. Add relief of up to 0.125 stud at a 4 stud scale. Water reaches 85% coverage at 0.015 stud depth. Maximum grade 9%, minimum footprint 6 studs². The Studio export splits the surface at 11% coverage, leaving solid terrain around each pool. Opposing internal walls match within 0.02 stud vertically and 1/1024 stud horizontally. | Art estimates for shallow irregular pooling. |
| Standing water on generated meshes | Inverse vertex alpha encodes half the coverage for Studio blending. The player levels the normal at Studio’s 11% contour, fading over one vertex alpha step on either side. Reflected strength grows with depth up to 58% coverage. Water attenuates substrate light by up to 48% in linear space. | Art estimates using Tokyo views facing into bright storefronts and into the night sky. |
| WrapTarget raster area | Skip triangles when the absolute pixel determinant is at most 10⁻⁵ times one plus its magnitude. | Studio 0.750 |
| Animation Clip Editor IK | Scale inverse inertia by 0.1 in the position solve. Use the level-one 3° orientation cap and 0.7 correction fraction. | Studio 0.750, verified with the [clip editor probe](../checks/parity/clip-ik.md) |
| IKControl solver | Two segments are solved exactly, longer chains by 24 FABRIK rounds, joint limits by up to 24 correction rounds, until one brings the end less than 0.0001 studs nearer. A chain has at most 64 joints; nearer its line than 0.001 of its length it is straight, and a limb with a natural bend starts from 0.01. A constraint counts for a joint when its attachments are within 0.05 studs of C0 and C1. | Estimates: Roblox publishes the behaviour (creator docs, devforum 1999010, 2227050), not the solver |
| Client Animator throttling | An Animator of another player's or a server's rig is evaluated every 3rd step from 100 studs and every 6th from 220 studs of the camera. | Estimate: the Workspace.ClientAnimatorThrottling reference names visibility, frame rate and the number of animations, no figures |
| Camera settings |  |; values; getters |
| Fly step per camera tick | step = 0.5 studs; if Shift is not held and the keys have been held for more than 120 ticks, step = min(ticks / 240, 15). The key direction (W/S, A/D, Q/E, each ±1) is normalised and scaled by the step | |
| Fly move | the step is multiplied by Camera Speed (1.5), and by Camera Shift Speed (0.2) while Shift is held, turned into camera space and added to the camera and its focus | |
| Fly hold counter | +1 each camera tick a movement key is down; reset to 0 as soon as no movement key is down, and while Shift is held | , counter at |
| Fly tick rate | Studio ticks the camera once per rendered frame, so its fly speed follows the frame rate. roblox-editor uses a fixed 142.7 ticks/s, the rate that reproduces the offline Studio's measurement: 107 studs/s at first, then 300 studs after 2 s (measured 300) and 1 065 after 4 s (measured 1 070) | inferred from the rule above and the offline Studio measurement |
| Wheel zoom | each notch moves the camera and its focus together by Camera Mouse Wheel Speed (15 studs) × notches, or by Camera Shift Speed (0.2 studs) with Shift (KeyCode 303/304) held. With Zoom to Mouse Position on (default) the direction is the ray under the mouse, otherwise straight ahead. There is no slow-down or stop near what is under the cursor |– |
| Standalone preview, collision shapes | made between loading and Play, about 4 ms at a time (`PREVIEW_SHAPES_MS`); Play makes the missing ones | engine loading, not a Roblox behaviour; the 4 ms is estimated |
| Standalone preview free camera | Steady 32 studs/s with 0.1725°/px look. Right button + wheel scales speed by 1.25 per notch (1/16× to 16×). Scrolling alone scales focus distance by 1/1.1 per notch near the focus and moves at most 4 studs per notch farther away. Count 100 browser pixels or 3 browser lines as one notch. | [Studio speed gesture](https://create.roblox.com/docs/reference/engine/enums/CameraSpeedAdjustBinding), estimated preview tuning |
| Snap increments | typing a move increment above 0 turns move snapping on; same for the rotate increment and rotate snapping | ("Linear snap increment change -> enable linear snap"), ("Angle snap increment change -> enable angle snap") |
| ScrollingFrame wheel | each wheel notch adds wheel × ScrollWheelDeltaAmount (100) × a per-frame scale to CanvasPosition, then clamps it to the canvas. roblox-editor scrolls 100 px per notch | flag name set, default 100 (FInt values sit 8 bytes before their name slot);, clamp |
| Top bar inset | the FInt InGameGlobalGuiInset defaults to 36 (the older top bar) and is handed to the inset; Studio's current top bar makes GuiService:GetGuiInset report 58 at run time, so roblox-editor keeps the measured 58 |, |
| AutoButtonColor | a GuiButton bool, read by getter and written (fires Changed); GuiState is what hover / press change. The code that darkens the colour wasn't found, so roblox-editor's 30% / 50% stay estimated | (registration) |
| Light Range | the Range setters clamp to [0, 120] before storing; roblox-editor used 60 before | SpotLight, PointLight/SurfaceLight |
| Light Angle | SpotLight.Angle and SurfaceLight.Angle clamp to [0, 180] | |
| ClockTime | the setter clamps to [0, 24], multiplies by 3600, truncates to whole seconds and stores microseconds (× 1 000 000) as the time of day; so values outside 0–24 clamp rather than wrap, and fractions of a second are dropped |, then |
| EnvironmentDiffuseScale | clamped to [0, 1] | (, category "Appearance") |
| ShadowSoftness | clamped to [0, 1] | |
| Lighting.Brightness, ExposureCompensation | stored as given, no clamp in the setter | (, category "Exposure") |
| Light.Brightness | the Light base setter passes the value through a per-class virtual before storing (limit not visible statically); roblox-editor stores as given | |
| GeographicLatitude |  |, getter |
| GetSunDirection |  | |
| Humanoid jump speed | GetJumpVelocity: if UseJumpPower return JumpPower; else v = √(2·g·JumpHeight) / 1.06, clamped to [0, 1000], g from Workspace. Its inverse gives the jump height of a speed as (1.06·v)² / (2g), and is √(2·a·b) / 1.06: the Humanoid leaves the ground at 1.06 × the commanded speed. roblox-editor: take-off = 1.06 × commanded (JumpPower 50 → 7.16 studs; an offline Studio measured 7.27, the rest is the hip spring settling) |, inverse |
| Humanoid jump fields |  | ("Jump Settings"), |
| Turning with the camera | each step the Humanoid sets its "face the camera" flag = AutoRotate && UserGameSettings.RotationType is CameraRelative; the Running state reads it. roblox-editor faces the camera only then. The turn toward MoveDirection itself sits in split state code the lifter can't follow: roblox-editor keeps the measured exp(−7 t) |, reader |
| Default character scripts | a new character's Animate: R6 → avatar/scripts/humanoidAnimatePlayEmote.rbxm; R15 → avatar/scripts/humanoidAnimateR15_DEPRECATED_20260813.rbxm unless the flag picks the Lua / server-authority Animate (off in this build: Studio offline inserted the.rbxm); Health from avatar/scripts/humanoidHealthRegenScript.rbxmx through the content-model loader | |
| Default player scripts | StarterPlayerScripts' children are compared by name with "PlayerScriptsLoader", "PlayerModule" and "RbxCharacterSounds"; only the missing ones are inserted (a place's own of the same name wins) | |
| Legacy surfaces | the part shader: VARYING1 = (uv.x · 4, uv.y, surface − 1) from the vertex (surface code in NORMAL.w); texel = StudsMapTexture((u, (fract(v) + band) · 0.25)).r; colour × texel × 2, then squared. With the vertex stud coordinates that is 2 studs across and 8 per band. roblox-editor: the same, red channel only | Studio's shaders (StudsMapTexture fragment and vertex shaders); texture bound |
| Wheel input | no conversion constant for PointerAction's wheel (120 / 240 next to an int-to-float) was found: the 0.5 per notch stays measured | searched .text for cvtsi2ss + mulss/divss by 120, 240, 1/120, 1/240 |
| FBX | Studio's only FBX code is the rig / animation importer (ImportFbxRig, ImportFbxAnimation, FbxMemoryAllocator); FBX model uploads are converted by Roblox's servers, not by Studio, so roblox-editor's import rules come from Place A' records of what its uploads became (FBX section below) | strings… |
| Mesh collision decomposition | Studio decomposes Default / PreciseConvexDecomposition MeshParts with HACD tuned by fast-ints: HACDConcavityMillionth 10 000 000 over HACDNormalizationDistanceMillionth 1 000 000 000 (concavity 1% of the mesh size), HACDQuantizationDistanceMillionth 100 000, HACDSpatialGridSizeTenths 1000, HACDPointSampleDistApartTenths 300, HACDPreprocessNaiveMultiplierTenth 5, HACDNumPreprocessSteps 4, HACDMaximumQuickhullReprocessAttempts 2. roblox-editor decomposes with V-HACD at concavity 0.01 | registrations.. |
| Part material tables | one function builds three tables of 43 entries (0x58 bytes each): PartMaterialInfosPre2022, then — when the bool RenderEnablePartBaseMaterial4K (default 1) is set — the 4K 2022 table, else the plain 2022 table. Each entry: texture pack id string, detail (normal-only) pack id string, average colour 0xAABBGGRR, one 16-bit word. Slot order is the Enum.Material list (Plastic, SmoothPlastic, Snow, Sandstone, Neon, Wood, …, Rubber). Ids and colours in matpack.rs |..; id strings.. |
| Material colour | the table colour is the material's average: pre-2022 Fabric 0x666869 against its colour map's mean 101, 100, 98; squared, the pre-2022 colours equal the darkening measured on offline Studio's flat materials within 0.013 (CorrodedMetal 0.39 / 0.22 / 0.14 vs 0.38 / 0.22 / 0.14). roblox-editor draws it when a material's maps aren't loaded | colour map 7547100606 measured; matcal.json |
| Material texture coordinate | every part shader samples the material maps at TEXCOORD0, the same vertex coordinate the studs use at × 4 with 2-stud stud tiles, i.e. studs ÷ 8: a material repeats every 8 studs (× the pack's tiling). The 2022 shader: albedo = (DiffuseMap × colour)², normal from NormalMap .wy (x, y; z rebuilt), SpecularMap .x metalness and .y roughness (0.089 + 0.911 r) | Studio's shaders (part vertex shaders: VARYING0 = TEXCOORD0; PBR fragment shaders) |
| WrapLayer.Puffiness / ShrinkFactor | The default puffiness is FInt WrapPuffinessDefaultPercent = 100 (%). roblox-editor clamps Puffiness the same way (its fitting multiplies the garment's height above the inner cage by it); ShrinkFactor is read but not used | setters, flag name set, |
| Mesh 7.00 COREMESH v2 | the chunk must hold at least 4 bytes (else "COREMESH chunk too small to hold the compressed mesh data size"); a u32 compressed size follows, which must fit in the rest (else "Compressed mesh data size exceeds COREMESH chunk size"); the Draco stream is decoded into the same 40-byte vertices and 12-byte faces as COREMESH v1 | |
| Draco attributes |  | |
| Play avatar | Studio asks avatar.roblox.com/v2/avatar/avatar-fetch/?placeId={place}&userId={user} and takes the rig from `resolvedAvatarType` ("R6" or "R15"; anything else or missing is an error): Roblox's server resolves the place's avatar setting with the person's avatar. A universe whose `universeAnimationType` is missing or "PlayerChoice" leaves it to the player. roblox-editor loads the Play avatar from the same request (place 0 for a local file) | request built ("placeId=%s&userId=%s"), parsed by AvatarFetchParser::parseUseR15; PlayerChoice check |
| CSRF | after a reply, a 403 (0x193) to a method other than GET, HEAD, OPTIONS or TRACE is retried when its `X-CSRF-TOKEN` header is non-empty and differs from the token sent, at most 3 times; roblox-editor does the same | |
| Secret cookies | Studio keeps a set of cookie names it treats as secrets:.ROBLOSECURITY,.RBXIDCHECK,.RBXID. roblox-editor never shows any of them (a reply naming one is left out of error text) | |

## Play, Run and Stop

| Value | Number | Source |
|---|---|---|
| Play / Run / Stop | F5 / F8 / Shift+F5 (also toolbar "Test" group) | person's request |
| Session | the edit DataModel is deep-copied; Stop discards the copy and restores the edit DataModel unchanged | person's request |
| Play | two DataModels: a server and one local client. The server creates Players.Player (Studio's offline name; Backpack from StarterPack, PlayerGui from StarterGui); the client gets Players.LocalPlayer and PlayerScripts from StarterPlayerScripts; then a character spawns | Roblox docs (Players, Player, StarterPlayer, client-server model) |
| Run | server only: scripts and physics, no client, no character, editor camera stays free | Roblox docs ("Run" mode) |
| Start order | server Scripts start → the player joins (Players.Player made, PlayerAdded) → Backpack scripts → client copy made → client LocalScripts → character + CharacterAdded (server, then client) → character scripts. Server scripts see an empty Players:GetPlayers() at first, so a script handling "players already here" plus PlayerAdded sees the player once | Roblox docs; Place A (its Parties made two parties for one player when the player existed first) |
| Join delay | the player joins once the server has run 0.077 s of game time (`PLAY_JOIN_DELAY_S`; five frames at 60 Hz): the server's scripts get its first frames to themselves, as in Studio, where the client connects after the server is running | Studio 0.679 logs, 187 Play sessions: PlaySolo waypoint kPSMServerRanCB to the server's "Player … added", median 77 ms (p10 55, p90 104); the client's join snapshot at a median 101 ms |
| Characters | only when Players.CharacterAutoLoads is on (default); otherwise none until a script calls Player:LoadCharacter, and none after a death | Roblox docs (CharacterAutoLoads); Place A' lobby has no character in Studio |
| Character spawn height | the root above the spawn point (a SpawnLocation's top, else (0, 100, 0): `NO_SPAWN_BASE_Y`) by 0.01 (`SPAWN_LIFT`) plus its height above the model's lowest point, in float32 steps: 3.0000112 for the default R15 body (`R15_SPAWN_HEIGHT`), another model's from its parts' boxes | measured, Studio 0.747 (REE server.luau Place; loopback/character_r15, character_load) |
| Character loads with no web | a load taking the appearance waits for the avatar's answer: 128 frames at a join (`NO_WEB_JOIN_APPEARANCE_FRAMES`), 121 for LoadCharacter (`NO_WEB_LOAD_APPEARANCE_FRAMES`); GetHumanoidDescriptionFromUserId fails after 2 s (`NO_WEB_REQUEST_S`) | measured, Studio 0.747 offline (REE server.luau AppearanceWait; loopback/character_appearance_offline, character_load) |
| A player leaving | Players.DescendantRemoving; CharacterRemoving, the character unparented, Character nil; the PlayerGui destroyed; the rest of DescendantRemoving; PlayerRemoving; ChildRemoved; then its Parent locks, the character goes 1 s on and the Player 5 s on (Workspace.PlayerCharacterDestroyBehavior Disabled keeps both); each client sees CharacterRemoving with the Character change and PlayerRemoving before the player's ChildRemoved; a kicked player leaves the same way (one with no client of the session about a second on: 62 frames at 60 Hz) | measured, Studio 0.747 (REE services/players.rs; loopback/player_leaving) |
| View while playing | the client's (Studio's Play shows the client); the Explorer's Server / Client toggle switches | Roblox Studio (offline Studio) |
| Scripts started later | a Script / LocalScript parented (or cloned) into a place where it runs starts at the next dispatch, once; e.g. Place A starts each match by cloning a folder of Scripts into an Actor under ServerScriptService | Roblox docs; Place A (Server/Matches) |
| Scripts under an Actor | run apart from the main Luau VM: each Actor has its own `_G` and `shared`, and a module its scripts require runs again there, once for that Actor. A nested Actor's scripts belong to the nearest one | the Actor reference ("ModuleScripts required by an Actor are not shared or cached across Actors or with the main thread"); Roblox engineers on the DevForum (topics 2619278, 2746571: `_G` / `shared` belong to a VM, which several Actors may share as the engine picks; never sharing them is estimated) |
| Actors' Luau VMs | a side has at most one per CPU core, made as Actors with scripts turn up (all those about to start at once), then each new Actor goes to the VM with the fewest; no limit on Actors. A parallel phase runs the VMs at once on a crew of threads (one thread in the browser and the wasm player, where Actors take turns), each VM's Actors in turn, then the serial phase resumes them in order | Roblox engineers on the DevForum (2746571: "The number of VMs is limited and depends on the number CPU cores"; 2399970: all of a phase's workers end before the next resumption point); the exact number is the engine's |
| Parallel phase, what is allowed | functions the API dump marks Safe (raycasts, spatial queries, ReadVoxels, FindFirst*, GetAttribute, BindableEvent:Fire, SendMessage…) and every property it does not mark Unsafe to read. No write, no other function, no event and no `require`: `Function Instance.Destroy is not safe to call in parallel`, `Property BasePart.CFrame is not safe to write in parallel`, `Event RunService.Heartbeat is not safe to access in parallel`. `Instance.new` without a parent works; the instance joins the DataModel when the phase ends. A BindableEvent fired there is heard by every VM once the phase ends | api-dump.json ThreadSafety; Roblox's Parallel Luau page (its hit-detection sample makes an Explosion before synchronizing); error texts from Studio as quoted on the DevForum (3224823 for events); staff on `require` (1836187). Estimated: the wording for `require` and for an unsafe read, and when the fire is heard |
| An engine fault under an Actor's script | that Actor's scripts stop with an error in Output; other Actors go on | engine safety, not a Roblox behaviour |
| TeleportAsync in the preview player | as in the editor's Play: the session ends and a new one starts on the destination, Output kept, the player arriving with the teleport's data. A file without an experience id has no place to go to and refuses, as an unpublished place does | [Teleport between places](https://create.roblox.com/docs/projects/teleport), Studio 0.748 (`tests/teleport.rs`) |
| Script teleports | when a script moves the HumanoidRootPart (PivotTo / CFrame) more than 0.5 studs from where the character controller put it, on either side, the character carries on from there | Roblox behaviour; threshold estimated |
| Scripts that run | Script (RunContext Legacy) under Workspace / ServerScriptService, Script with RunContext Server anywhere replicated or server-only, Script with RunContext Client on the client; LocalScript only in StarterPlayerScripts (as PlayerScripts), StarterCharacterScripts (copied into the character), PlayerGui, Backpack, the character, and ReplicatedFirst. Disabled / Enabled=false scripts skip | Roblox docs (Script, LocalScript, RunContext) |
| Instance collector | every 0.5 s of Play (`GC_INTERVAL`) a pass looks at up to 20 000 unparented instances per side (`GC_BUDGET`) and frees those no script holds; a pass stops after 4 ms per side (`GC_PASS_MS`) and the next one runs the following frame | Roblox frees destroyed instances incrementally (its per-frame LuauGc job is bounded by FInt LuaGcMaxKb); the 4 ms is estimated (a map destroyed piece by piece made 37–57 ms passes) |

## Client and server (Play)

| Value | Setting | Source |
|---|---|---|
| Never sent to the client | ServerStorage, ServerScriptService (and everything inside) | Roblox docs (ServerStorage, ServerScriptService) |
| Sent to the client | everything else the client sees: Workspace, ReplicatedStorage, ReplicatedFirst, Lighting, Players, StarterGui/StarterPack/StarterPlayer, Teams, SoundService… | Roblox docs |
| Server → client | new instances, destroys / reparents, Name and every property change stream over once per frame, after the server's scripts and physics; client-side events (Changed, ChildAdded…) fire for them | Roblox docs; "once per frame" estimated |
| Client → server | The client moves its character. In classic Play, the owning client's CFrame, velocity, impulse and mover writes drive loose assemblies in the shared solver. | Roblox docs (network ownership), [Play checks](../checks/parity/network-ownership.md) |
| Moving parts | The server ranks players by root distance and checks that the loose assembly fits strictly inside the simulation region. At stable load the radius starts at 10 studs. Every second it increases by 5% or enough to add 500 square studs of area, whichever is larger, up to 1000 studs. Ties favor the current owner. The transfer buffer is 100 ms. | Studio 0.750 |
| RemoteEvent | FireServer (client only) → OnServerEvent(player, …); FireClient / FireAllClients (server only) → OnClientEvent(…); calling from the wrong side errors | Roblox docs (RemoteEvent) |
| UnreliableRemoteEvent | same as RemoteEvent, nothing is ever dropped locally | Roblox docs; no packet loss to simulate |
| RemoteFunction | InvokeServer yields until OnServerInvoke returns (errors are passed back to the caller); InvokeClient not supported | Roblox docs (RemoteFunction) |
| Remote delivery | at the end of the frame, after both sides ran; values passed by copy, instances mapped to the other side's copy (nil when the other side doesn't have it) | Roblox docs ("argument limitations"); timing estimated |
| BindableEvent / BindableFunction | same side only, deferred like other signals; Invoke runs OnInvoke and returns its results. Between Actors the callback runs in the VM of the script that set it last, with arguments and results passed by copy; Invoke is not safe in a parallel phase | Roblox docs; between VMs from developers' reports ([DevForum 3920730](https://devforum.roblox.com/t/3920730)), its frame timing estimated |
| RunService | IsServer / IsClient by side, IsStudio true, IsRunning; server: Stepped, Heartbeat; client: RenderStepped, Stepped, Heartbeat | Roblox docs (RunService) |
| BindToRenderStep | bound functions run every frame in priority order (lowest first; Enum.RenderPriority values or numbers), each in its own thread so one that yields doesn't hold up the rest | Roblox docs (BindToRenderStep, RenderPriority) |
| Attributes | a replicated attribute change fires AttributeChanged and GetAttributeChangedSignal on the client, as a local SetAttribute does | Roblox docs |
| Buffers | a buffer passed through a remote arrives as a copy | Roblox docs (buffer, remote argument limits) |
| Camera | every DataModel has Workspace.CurrentCamera; a Play client's own is made with its DataModel, before its plugins and first scripts run (a server's never replicates). At each Heartbeat a CurrentCamera that is nil, destroyed or outside Workspace is replaced by Workspace's first Camera child, else a new Camera | Studio 0.747 binary (`Workspace::onHeartbeat` → `replenishCamera`); user report (plugins index it as the client loads them) |
| Output | every script line is tagged [Server] or [Client] while Play runs | person's request |
| Explorer | Server / Client toggle at the top while Play runs; the viewport shows the side you pick | person's request |
| Display pacing | with the gameplay step on its worker thread, each display frame waits up to 33 ms for the step in flight, so a frame shows a new state instead of the last one again; while a step overruns that, frames poll for it | Studio draws the state its DataModel step left; the bound is estimated |
| Window frame pacing (Wayland) | with the compositor's `wp_presentation` clock, a frame may begin while the compositor has yet to show the one before it (`PRESENT_FRAMES_IN_FLIGHT` 2 frame callbacks; winit's 1 otherwise) and one frame begins each refresh, timed so a frame of the recent redraw time (`PRESENT_CHAIN_QUANTILE` 0.75 of the last `PRESENT_CHAIN_SAMPLES` 32, plus `PRESENT_GPU_MARGIN_MS` 1.0 for the GPU) is ready `PRESENT_READY_PHASE` 0.5 of a refresh after a vblank (a frame of a refresh or more: the next begins a refresh after it at the earliest); an earlier redraw (input, resize) waits for that start unless it is within `PRESENT_SLOT_EARLY_MS` 0.5 | measured on niri, 165 Hz, RX 7700S: niri latches a commit ~0.5 ms after the vblank, and 5 ms frames ran every other refresh with one callback in flight (103 fps presented, 201 offscreen); the phase, quantile and tolerance are estimated |
| CoreScript flags | with Roblox's CoreScripts on, Play reads Roblox's served client flags (`clientsettingscdn.roblox.com`, PCDesktopClient, no sign-in), kept on disk and fetched again once a day old (`client_flags::MAX_AGE`); a flag reads Studio's measured value first, then the served one, then the CoreScript's own default | Roblox's clients read the same document at every launch; the day is estimated |
| Two halves in one process (local Play) | The server's half and the player's step the same world in turn, and each moves only the bodies it owns. A body of the other half that touches or is joined to one of its own, with the rest of that body's mechanism, is solved in it too with its own mass, so that it gives way; what the solve makes of it is dropped, as its own half moves it (`StudioSolver::mark_guests`). A character met so stands on the leg force its own half last gave it. Bodies further along a pile stay immovable for that tick | Roblox's docs, [Network ownership](https://create.roblox.com/docs/physics/network-ownership) (Visualizing ownership): a part in the "buffer zone" is one "where your client is simulating it but it's still owned by something else". [DevForum 163363, post 13](https://devforum.roblox.com/t/163363/13): an object one does not simulate "is essentially infinitely massive", and the client is supposed to start simulating it locally to prevent that. Estimate: that the zone is the touching mechanism (its size is not published), and the leg force. Before, each half took the other's bodies for immovable: a server's loose plank squeezed a player's block out at up to 54 studs/s and fell through a player's head (`a_loose_plank_made_in_a_players_block_does_not_throw_it`, `a_tower_of_alternating_owners_stands`, `a_servers_loose_plank_gives_way_to_what_the_player_owns`, `a_plank_made_around_a_players_part_does_not_throw_it`, `a_players_stack_stands_on_the_servers_part`) |
| Kept impulses worse than none | A step starts from the last step's impulses. Where joints and contacts press against each other (a limp character's thigh against its own HumanoidRootPart) and one of them ends, the rest alone can put far more energy into the bodies than the sweeps take out. Per group of bodies that joints connect, the impulses inside the group and between it and what does not move are scaled down to the lowest value of what the solve minimises, where dropping them would be better than keeping them; every other start is used unchanged, and so are islands without joints, as stacks (`DualBatch::weaken_wound_up_groups`, `a_limp_rig_wins_no_energy_from_its_own_root_part`, `a_ragdoll_split_over_both_halves_stays_joined`) | Estimate: Roblox does not publish how it handles this. Derived from the solve's own minimum, no tuned number |
| Networked client | a client whose server simulates the place in another process (`Physics::make_all_external`) simulates its own character and the parts the server gave it (`set_owned`, network ownership) and reports their states (`owned_assemblies`); every other part is a fixed collider moved by its CFrame writes. Its frame's world steps as a job beside the gameplay thread, and a constraint or mover on fixed parts alone makes no connector | Roblox's network ownership (Roblox docs "Network ownership": the owner simulates a part and sends its state); Studio's `PhysicsJob` is a DataModel job of its own |
| A guest's character against what its host steps | the host moves its copy as the guest drives it for one step, at most `PUSH_REACH` 0.5 studs, then puts it where the guest said; blocked, the drive turns towards the loose bodies it touches (`Physics::push_humanoid`) | estimate: matches the pushes of the one-process loop, not measured in Studio |
| Replication apply budget | each frame applies replicated changes for an allowance, the rest waits for the next frame in order (a remote call waits for the changes sent before it): healthy, max(15 % of the frame-time average, 1.6 ms) with frames counted up to 48 ms and each new frame weighted 0.05; catch-up, min(min(waiting, 5) × max(steps, 1), 10) × 1/120 s (at most 83 ms), steps accruing at 60 a second, at most 5 a frame and 15 kept. A step is unhealthy when data is left waiting or it ran 0.5 ms over; after one, healthy turns to catch-up when the oldest waiting data is over 100 ms old or unhealthy steps have taken more than 300 ms a second (a 0.3 s bucket draining over 2 s); after a healthy step, catch-up ends once healthy steps fill a 0.75 s bucket draining over 2 s. A budget starts in catch-up; a frame with nothing waiting is no step and its time joins the next (`roblox_editor_core::apply_budget`, `mech::APPLY_*`, used by Play's replication) | matches Roblox's client packet budget [verified: matches Roblox], with its DFInt defaults: ClientPacketHealthyAllocationPercent 15, ClientPacketMinMicroseconds 1600, ClientPacketMaxFrameMicroseconds 48000, ClientPacketExcessMicroseconds 500, ClientPacketMaxDelayMs 100, ClientPacketHealthyMsPerSecondLimit 300, ClientPacketUnhealthyContEscMsPerSecond 750, MaxProcessPacketsStepsPerCyclic 5, MaxProcessPacketsStepsAccumulated 15, MaxProcessPacketsJobScaling 10 |

### Input actions, haptics, prompts and drags

| Mechanic | Value | Basis |
|---|---|---|
| InputContexts of one Priority, actions of one context | in the order they were made | estimated |
| Bool action on a whole stick | how far it is pushed, against PressedThreshold | estimated |
| Modifiers | a binding without its modifiers held takes nothing, and letting one go ends it | estimated |
| UIButton binding under a context that sinks | sinks as a key does | estimated |
| Built-in haptic effects | how long each plays is Studio's (35 ms to 0.8 s); its intensities are estimated from the enum's descriptions | Studio 0.746; estimated |
| HapticEffect Position and Radius | full at Position, 1 − (distance / Radius)² | estimated |
| Analog trigger rest (native) | 0.05 | estimated (the browser player's) |
| ProximityPrompt indicators | the nearest MaxIndicatorsVisible within IndicatorShown's distance, as a dot | order and look estimated |
| UIDragDetector with a selection | ButtonA or Return holds; the left stick (rest 0.2), D-pad or arrows move | estimated; speeds are the properties' |
| DragDetector RotateTrackball past the ball's rim | the turn about the view × TrackballRollFactor, and rolling out by (distance past the rim / radius) × TrackballRadialPullFactor | parts from the reference page, amounts estimated |
| A detector somebody drags | takes no second player | estimated |
| ToolPunchThroughDistance | from the character's root to the nearest point of the canvas | estimated |
| AirTurbulenceIntensity | three waves an axis, a root mean square of 0.3 × intensity × wind speed; without wind up to 20 studs/s, growing as e^(4 × intensity). AtmosphereSensor reads the steady wind alone | shape from the property's page (linear in the wind; exponential without), numbers estimated |

## Server Authority

Workspace.AuthorityMode Server (crates/roblox-editor-core/src/authority.rs). Studio
0.749 was measured with small test places (one per behaviour,
2026-12-03).

| Value | Setting | Source |
|---|---|---|
| AuthorityMode of a place without it | Automatic | rbx-dom's reflection database (Studio 0.741's defaults); Studio 0.749's Properties window |
| Setting Server in Properties | also sets NextGenerationReplication Enabled, PlayerScriptsUseInputActionSystem Enabled, SignalBehavior Deferred, UseFixedSimulation Enabled, StreamingEnabled true, in one undo step; setting Automatic changes nothing else | Roblox docs (Server authority model, Setup); Automatic's behaviour estimated |
| Play of a Server place whose file disagrees | plays with the five values (signals Deferred, streaming on, the Input Action System PlayerModule), while scripts read the file's StreamingEnabled and the file is not changed | estimate (Studio 0.749 measured a consistent place only) |
| PlayerModule.ServerAuthority scripts | ServerAuthorityServer and ServerAuthorityClient Enabled at Play under Server (disabled in Roblox's project file) | measured in Studio 0.749 |
| Workspace.AuthorityMode from a game script | readable (Enum.AuthorityMode.Server on both sides), writing refused | measured in Studio 0.749 (writing not measured) |
| Simulation rate (fixed simulation: UseFixedSimulation Enabled, or AuthorityMode Server) | 60 frames a second (`SIM_HZ`), each four 240 Hz world ticks; a rendered frame runs the whole frames its time covers (a plain accumulator) | Roblox docs (Enum.StepFrequency: "the Roblox simulation pipeline runs at 60 Hz"); measured in Studio 0.749 (frames of 17 / 16 ms ran 2 / 0) |
| Most simulation frames in one rendered frame | 4 (`SIM_MAX_FRAMES_PER_TICK`); the time past them is dropped, not owed | measured in Studio 0.749 (frames of 0.9–1.0 s ran 4 on the server) |
| Frame order under fixed simulation | PreAnimation and PreSimulation (dt = k/60), then per simulation frame the BindToAnimation callbacks, the Animators (1/60), the Humanoids, the BindToSimulation callbacks and the world's ticks; then PostSimulation (k/60) and Heartbeat (the rendered frame's dt). A frame with no simulation frame fires only Heartbeat (and the client's RenderStepped / PreRender). Server callbacks run before the client's in each frame | measured in Studio 0.749; server-before-client is Roblox editor's (one process, no network delay) |
| StepFrequency | Hz60 / 30 / 15 / 10 / 5 / 1 call every 1 / 2 / 4 / 6 / 12 / 60 simulation frames (`SIM_STEP_FRAMES`), when the frame number is a multiple; deltaTime = that / 60 | Roblox docs ("divides that base rate"); measured in Studio 0.749 (mean dt 0.0167 … 1.0) |
| Callback order | lower priority first (default 2000, frequency Hz60: API dump of Studio 0.751; Hz30 in 0.749); at equal priority the faster frequency first, and at the same frequency the binding made later first; a binding made during a frame starts on the next | measured in Studio 0.749 (p1000, p2000second, p2000first, p3000; six frequencies bound Hz60 … Hz1 ran in that order); the frequency rule is inferred from the two, the last part estimated |
| Callback errors, yields, Disconnect | an error is reported like a script error and the binding stays; a callback may yield (each runs in its own thread, like task.spawn); Disconnect inside the callback stops the next call | measured in Studio 0.749 (241 calls after 3 errors; self-disconnect: 1 call) |
| time() under fixed simulation | the simulation frame × 1/60 in single precision, on both sides, inside callbacks and out (between frames: the frames run so far); 0 at the server's first frame. tick(), os.clock() and task.wait keep their clocks | measured in Studio 0.749 (0.7500000596 at frame 45); Roblox docs (time() fixed-step) |
| Simulation access (inside a BindToSimulation / BindToAnimation callback) | property reads always pass; a property write passes when the property has SimulationAccess in the API dump, or when the instance is not in the DataModel (unconditionally on the server, and on the client only if tracked as a speculative stitched instance), else `Writing to {Class}.{Property} is not allowed for simulation callbacks on Instances in the DataModel`; a method call passes when the method has SimulationAccess or ThreadSafety Safe, else `Function {Class}.{Method} is not allowed for simulation callbacks` ({Class}: the declaring class). A Parent write to an instance in the DataModel is refused, even to the same parent. roblox-editor's own Lua acting for a script is not checked; a member the dump lacks is allowed | Studio binary RE (, ; see `docs/Studio`) |
| What runs "inside" a callback | its code until it first yields, and task.spawn threads it starts; not task.defer threads, not the part after a yield, not deferred signal handlers | measured in Studio 0.749; deferred handlers estimated |
| Server Authority input backlog | The Play host accepts up to eight ordered samples per guest. A full buffer rejects the incoming sample, keeping the earliest accepted press and release. | Studio 0.750 compiled capacity 4 × 2 |
| Inputs reaching the server | at the start of every simulation frame, before the callbacks: the state of each InputAction under the client's Player becomes the server copy's (its Pressed / Released / StateChanged fire on a change), each ControlState the player owns gives the server copy its fields (the client's staged values over its committed ones, set as the server's state at once, OnStateChanged on a change), and the client's camera becomes the server's `GetCameraState`. With `sa_latency_frames > 0` (`ROBLOX_EDITOR_SA_LATENCY_FRAMES`), inputs queue for delayed delivery and are recorded for forward resimulation replay | Roblox docs; Studio binary RE |
| GetCameraState | `{ CFrame, FieldOfView, ViewportSize }`; on the server identity / 70 / (1, 1) until the client's first camera; a client answers its own camera, for its LocalPlayer only (else `GetCameraState can only be called on the local player from the client`) | Studio binary RE |
| Prediction status, misprediction, rollback & resimulation | per instance: the server answers Authoritative; a client Predicted for an instance set On, the root part of a predicted assembly, its Model and that Model's Humanoid; None for other parts, anchored parts, folders, Workspace, Terrain and its own parts. `SetPredictionMode` warns on server, non-SA, or non-predictable classes and propagates to the assembly root. Predicted assemblies: the character's, those holding an instance set On, and unanchored ones within a radius growing 5.3 studs/s from spawn (`SA_PREDICTION_RADIUS_GROWTH`) up to 1024 (`SA_PREDICTION_RADIUS_MAX`). Aurora physics tolerances (`SA_MISPREDICT_TOLERANCE = 0.1`, `SA_MISPREDICT_STEP_WINDOW = 4`, `SA_MISPREDICT_ROT_SCALE = 0.5`): position `0.1`, linvel `6.0`, angvel `3.0`, rotation `(\|q\|+1)·0.05`. Divergences reconcile to authoritative state, roll back speculative stitches, fire `RunService.Misprediction(rollbackTime, reports, { ResimulationTime })` and `RunService.Rollback(rollbackTime)`, and forward-resimulate with `RunService:IsResimulating == true` | Studio binary RE (, ; see `docs/Studio`) |
| The character under Server Authority | moved from the server's Humanoid (MoveDirection, AutoRotate, Jump from the ControlState); its WalkSpeed, JumpPower / JumpHeight / UseJumpPower, MaxSlopeAngle, HipHeight, Health, Sit, PlatformStand, CollisionGroup and part CanCollide are the server's; the client's velocity writes, movers, CFrame writes, `follow_client`, `link_client_bodies`, `Motor6D.Transform`, `MoveTo`, `Jump`, `ChangeState`, `Seat:Sit`, `SetStateEnabled` and CameraRelative turn move nothing on the server; `SetNetworkOwner` / `SetNetworkOwnershipAuto` throw Studio's exact Server Authority errors, `CanSetNetworkOwnership` returns `(false, msg)`, and `GetNetworkOwner` is `nil` / auto `true` | Studio binary RE |
| Physics CFrame replication gate (`AssemblyRootPart`) | Physics assembly updates are keyed by `AssemblyRootPart` and skipped for any peer that cannot receive the assembly's root part (e.g. a high-`RootPriority` welded part inside a server-only `Camera`, as used by Chrono's `NATIVE_WITH_LOCK` / `CFrameLock`); authored script `CFrame` writes still replicate via property replication | Roblox Studio behavior |
| Instances made in simulation callbacks | `Instance.new`, `Clone` (each surviving archivable instance) and `Instance.fromExisting` get a deterministic key (`studio_guid_hash`): class, source (the script; the source instance), simulation frame, a counter per source and frame. Same-frame chained creations resolve dynamically. On stitch, client keeps its object with full property/default-reset, `Attributes`, and `Tags` reconciliation. On rollback, speculative instances at `>= rollback_frame` are temporarily unparented and preserved; during resimulation matching keys recycle the exact same `Ref`. Unmatched parented instances at or before the confirmed frame are removed; never-parented ones stay parentless | Studio binary RE |
| Attribute limits (NextGenerationReplication, the server's SetAttribute) | server only (skipped on Client, in Edit mode, for internal/CoreScripts, and for `TestService` descendants): at most 64 attributes (`SA_ATTR_MAX`), names and string values of 50 UTF-8 bytes (`SA_ATTR_NAME_MAX`, `SA_ATTR_STRING_MAX`), and Σ (name byte length + 6 + value bytes) ≤ 1024 (`SA_ATTR_PAYLOAD_MAX`, `SA_ATTR_ENTRY_OVERHEAD`, `SA_ATTR_VALUE_BYTES`: bool 1, Vector2int16 2, Color3uint8 3, Int32/Float32/BrickColor/EnumItem 4, Vector3int16 6, Float64/Int64/Vector2/UDim/NumberRange 8, Vector3/Color3 12, UDim2/Rect 16, Font 21, CFrame 49, string 4 + len, ColorSequence 4 + 20n, NumberSequence 4 + 12n) | Studio binary RE |
| A character root moved in a simulation callback | a CFrame or PivotTo of the player's root from a BindToSimulation callback (which runs after stepHumanoid) is where that frame's world step moves it from, Anchored or not (including unanchoring in the same callback), on both sides | Studio 0.749 + RE |
| Seat:Sit on a Disabled seat | seats the character, which stays seated (Disabled stops touch-sitting only), with or without Server Authority | measured in Studio 0.749 (a racing template keeps its driver's seat Disabled and seats the driver with Sit) |
| Seats for Humanoids that aren't a player's | the player's rules (play_npc.rs `npc_seats`): a touch that begins with an enabled, empty seat, Seat:Sit or a SeatWeld seats it; it rides an unanchored seat as one assembly; a jump, Sit = false, a disabled or removed seat, a removed weld and dying get it up. Seat:Sit on a seat someone else sits in does nothing (player characters too) | Roblox docs (Seat, Humanoid.Seated: the seat is its second argument); the same rules as measured for the player's |
| Limbs in the water | a Humanoid entering Swimming makes its limbs CanCollide, any other state unmakes them, for a player's character and for every other Humanoid; water carries only colliding parts, so without it a character sinks (R15 10.7, R6 34 studs/s down) | Studio: limbs' CanCollide by state (probe T17), swim speeds of round 22 / 23's movement_probe |
| Animate under Server Authority | Roblox's server-authority Animate (a ModuleScript started by RunAnimate.Server / RunAnimate.Client Scripts, with the classic configuration children and `MoodsEnabled` = `"Moods are currently disabled for server authority"`); each side plays its own tracks, the server's are not mirrored onto the client's predicted Animator | Studio binary RE |
| BindToSimulation without fixed simulation | runs at most once a rendered frame before PostSimulation, as before; no error | measured in Studio 0.749 (it runs about once per rendered frame; the reference page says it needs UseFixedSimulation) |
| UseFixedSimulation / NextGenerationReplication Default | off (`USE_FIXED_SIMULATION_DEFAULT`, `NEXT_GEN_REPLICATION_DEFAULT`) | Roblox's RolloutState docs: Default follows the rollout phase, and both are opt-in today (the Server Authority "Full Release" post); flip when Roblox does |

## Character (Play)

| Value | Number | Source |
|---|---|---|
| Rig | R15 by default (toolbar R15 / R6 picker, or the avatar's own type); a Humanoid Model with HumanoidRootPart and Motor6D joints | StarterPlayer default R15; joint names from the Roblox docs |
| R15 parts | HumanoidRootPart 2×2×1, LowerTorso 2×0.4×1, UpperTorso 2×1.6×1, Head 1.2³, arms 1 wide (upper 1, lower 0.95, hand 0.3 tall), legs 1 wide (upper 1.15, lower 1.15, foot 0.3 tall) | joint layout from the Roblox docs; sizes estimated |
| R15 joints | Root, Waist, Neck, Left/Right Shoulder, Elbow, Wrist, Hip, Knee, Ankle; each part has its …RigAttachment | Roblox docs |
| R6 parts / joints | Torso 2×2×1, Head 1.2³, arms and legs 1×2×1; RootJoint, Neck, Left/Right Shoulder, Left/Right Hip | The offline rig uses the same C0 and C1 frames as the classic character loader. Body sizes are estimates. |
| Hip height | R15 2 studs × height scale, R6 0 (R6 uses its legs) | estimated |
| Body | Humanoid properties from StarterPlayer (CharacterWalkSpeed, CharacterJumpPower/Height, CharacterUseJumpPower, CharacterMaxSlopeAngle) | Roblox docs (StarterPlayer) |
| Physics shape | one dynamic assembly: the HumanoidRootPart with every part the joints hold; Head, torso parts and the root collide as their own boxes at the animated pose, limbs don't (R15 CanCollide false); mass, centre and inertia from the joints' own pose. See "Round 27" | Studio code and measurements, checks/humanoid-physics |
| Upright | the character never tips over; with Humanoid.AutoRotate it turns toward its MoveDirection, the angle left shrinking as exp(−7 t); with UserGameSettings.RotationType CameraRelative (shift-lock, first person) it faces the camera at once | Studio: turning to a new direction left 1.48 → 0.93 / 0.38 / 0.12 rad after 0.10 / 0.22 / 0.35 s |
| Walk speed | Humanoid.MoveDirection × WalkSpeed (16), full speed from the first frame; the client's Humanoid counts (a LocalScript changing WalkSpeed moves the player at once) | Studio: 15.8 studs/s from the first frame |
| Jump | while Humanoid.Jump is set (the ControlModule holds it while Space is down): commanded speed JumpPower with UseJumpPower, else √(2·g·JumpHeight) / 1.06 clamped to [0, 1000]; it leaves the ground at 1.06 × that | Studio code Studio (table at the top); Studio: JumpPower 50 → 7.27 studs, 100 → 28.86; JumpHeight 7.2 → 7.31, 3 → 3.07; 0.51 s in the air at 50 |
| States | Running ↔ Jumping → Freefall → Landed (0.1 s) → Running; Dead on death. GetState, StateChanged, Jumping, FreeFalling, Running events | Roblox docs (HumanoidStateType); Landed duration estimated; Climbing: see Climbing below |
| When a state is told | on the character's own client before Stepped and before the step, as on the server for its NPCs: a Landed handler reads the speed of the fall (45.8 studs/s from 8 studs, 121 from 40), and the default sound script plays the landing from 75 studs/s on. Before, it came after the step, when the legs had taken the speed. Seats are told after the step | two reports on the developer forum: Landed fires before the ground is touched ([1434548](https://devforum.roblox.com/t/1434548)) and before the fall's velocity is gone ([1757017](https://devforum.roblox.com/t/1757017)); the exact place in the frame is estimated |
| Bounce after a great fall | the legs catch every fall up to about 250 studs, at any frame rate: a body that will be too low for them at the next look, one frame later, looks for the floor along the way of this frame (at 15 frames a second it can slide up to 2.3 studs down a slope of 20 degrees as it lands). From about 300 studs on two studs of leg are too short for the speed: the body strikes the floor and its parts' elasticity can throw it up (3 studs after 385; not measured above 500). A body that falls that far onto another one can still hop, 41 studs seen: its torso and root strike the other's head, and the parts' elasticity throws it up | the same is reported of Roblox after high falls ([1434548](https://devforum.roblox.com/t/1434548), 1,000 studs; [2200264](https://devforum.roblox.com/t/2200264)), cured there by elasticity 0 or Massless parts; from which height on and how far is not published |
| A ragdoll at rest sleeps | a Humanoid in PlatformStanding, Physics, Ragdoll, FallingDown or Dead applies nothing, so it does not keep its character awake; when it acts again (another state, buoyancy) the character wakes in the same step. A HumanoidRootPart left colliding overlaps thighs that a script made collide: contact and hip then push against each other, and such a ragdoll can twitch for some seconds. Turn the root part's CanCollide off, as with Roblox | Roblox docs: Physics "doesn't apply any force on its own"; [sleep system](https://create.roblox.com/docs/physics/sleep-system) (only a seated character keeps a seat awake). Developers report ragdolled characters asleep ([3522254](https://devforum.roblox.com/t/3522254)) and the root part's overlap shaking ragdolls ([5035769](https://devforum.roblox.com/t/5035769)). Which states count is an estimate |
| Animation | each joint is posed by its Motor6D.Transform (Part1 = Part0 · C0 · Transform · C1⁻¹) as the client has it; AnimationTracks write it ("Animation" below), and so can a game's own scripts. No procedural swing: Studio offline can't load the default animations (their tracks report Length 0) and its character stands still, as roblox-editor's does | Studio: Animate's idle tracks playing with Length 0 |
| Network owner | the client moves its own character and sends the pose to the server | Roblox docs (network ownership) |
| Nexa player | A place’s StarterCharacter wins. Otherwise the host can mount Studio’s R6 and R15 templates and the public default dynamic head before Play. The isolated player accepts only the pinned files, retains them through Restart and loads no Studio scripts from the mount. Without those files it uses Roblox editor’s plain block rig. | Studio version 9b2d1d8c74404035, content-avatar.zip and R6 face from content-textures2.zip. The five R6 limb meshes (content-avatar.zip) may follow; without them those limbs are plain boxes. See studio_vfs/avatar.rs and the R15 body entry below. |
| Default look (no avatar) | blocky parts in Studio's offline colours: head and arms (245, 205, 48), torso (13, 105, 172), legs (164, 189, 71) | Roblox Studio: the Play character's Head / UpperTorso / RightUpperArm / RightUpperLeg Color |
| Avatar | signed in (or Account → avatar username): body type, BodyColors, scales, Shirt / Pants / T-shirt, face decal, rigid accessories by attachment name | Roblox docs (avatar API, HumanoidDescription) |
| Avatar not supported | layered clothing, body-part / head meshes, dynamic heads, emotes, animations | not implemented |
| Acceleration | Running's force: 150 × (target − velocity) per mass, at most mass × g × the floor's friction, on the 240 Hz steps (level 2: every 2nd tick over 2h) | Studio code Studio; "Round 27" |
| Step-up height | what the hip-height spring and the floor rays give (no number of its own) | Studio code; probes T5 |
| Max slope | 89° | Humanoid.MaxSlopeAngle default (Roblox docs) |
| Movement keys | Roblox's own ControlModule (Keyboard): ContextActionService PlayerActions CharacterForward W / Up, Backward S / Down, Left A, Right D, Jump Space; Player:Move relative to the camera's heading. The Left / Right arrows turn the camera (CameraInput) | PlayerModule source (Studio install); Studio's key tool can't send arrow keys, so that part is from the scripts |
| Health / death | Humanoid.Health 100; at 0 (or below FallenPartsDestroyHeight −500) limbs fall apart, respawn after 5 s | Players.RespawnTime default 5; Workspace.FallenPartsDestroyHeight default −500 |
| MaxHealth | a write below 0 or NaN stores 0, and Health is left as it was until its next write, which clamps it to 0..MaxHealth | Studio 0.750 (server Script in Play): MaxHealth = -1 and 0/0 read back 0 with Health still 100; Health = 5 then reads 0 |
| Look | Studio's offline colours: head and arms (245, 205, 48), torso (13, 105, 172), legs (164, 189, 71); Place A's viewmodel arms take their colour from these | Roblox Studio |
| Camera | the client's Workspace.CurrentCamera, moved by Roblox's CameraModule (Classic camera, Poppercam, ZoomController, MouseLockController, TransparencyController); see "Player controller" | Studio: starts 12.5 studs from the head, pitch −15°, both matched |

The offline fallback for both classic and Server Authority uses the same
12.5 stud starting zoom, 15° downward pitch, ±80° pitch range, 0.5°/pixel
mouse sensitivity (vertical × 0.77), 4.5 Hz zoom spring and 0.5 stud first
person view below 1 stud as Studio's CameraModule. It approximates Popper
by sweeping the near plane out from the character, ignoring water and
noncollidable parts, trusses and parts with at least 25% local transparency.
The 32 cast limit per frame is an estimated work bound. Zoom beyond the
shapecast limit uses a centre ray. The fallback does not predict movement.
A gamepad drives it as well: the left stick walks, ButtonA jumps, the right
stick turns the camera and ButtonR2 is bound with BindActivate. The sticks' 0.2 dead zone and the camera's 180° per
second at full tilt (vertical × 0.77) are estimates. ButtonR3 does not zoom.

The fallback camera focuses 1.5 studs above the humanoid root (an estimate
from the existing offline controller). An unposed place preview uses that
same height over the default R15 spawn and faces the entry's horizontal
heading. It looks forward from that point, so a ceiling or a wall behind
the player cannot block the opening view.

### Avatar rules

Humanoid:ApplyAvatarRulesAsync, Player:LoadCharacterWithAvatarRulesAsync,
HumanoidDescription.UseAvatarSettings and the place's Avatar Settings at a
spawn (`avatar_place_rules.luau`). From Roblox's reference pages of the rule
classes and DevForum 5022403.

| Rule | What Play does | Basis |
|---|---|---|
| Order | asset overrides, the build's ranges, then one scale for the whole body to CustomWorldHeight; accessories and clothing; collision | reference pages; 5.5 studs = height scale 1.0078301 (Studio 0.746) |
| Single collider | CollisionPart, with its top at the body's; one taller than the body stands on the floor. Body parts carry no mass and never collide, whatever a script sets, while EvaluateStateMachine is true. Taking its weld away kills | DevForum 5022403 |
| HumanoidRootPart under a single collider | X, 2/3 of Y and Z of SingleColliderSize; HipHeight moves so that the character stands where it stood | estimated |
| A Tool in the hand | stops colliding under a single collider; under UseCollider and UseHitbox touches and queries do not find it either. Its parts get their own settings back when it leaves the hand | [AvatarCollisionRules](https://create.roblox.com/docs/reference/engine/classes/AvatarCollisionRules) names equipped Tools among the character's parts; the way back is estimated |
| HitboxPart | stands on the floor; goes before the handlers of Died | place estimated |
| Accessory beyond LimitBounds | measured as the box around its Handle against the body's, in percent of the body's size on each axis; Scale shrinks it about its attachment, or removes it below 5 % | [AvatarAccessoryRules](https://create.roblox.com/docs/reference/engine/classes/AvatarAccessoryRules) |
| Clothing beyond LimitBounds | hidden (Transparency 1) | estimated |
| Overrides of a place saved with 0 in every one | not overridden | estimated |
| Animation rules (R15 rigs) | write AnimationId of the Animations in the character's Animate: an id is that clip, 0 the standard R15 clip, -1 the character's own clip, or the standard one under StandardR15. Each application sets StarterPlayer.AllowCustomAnimations: false for StandardR15, except the place's own rules with a custom clip | [AvatarAnimationRules](https://create.roblox.com/docs/reference/engine/classes/AvatarAnimationRules); "mutates an existing Animation child's AnimationId in place": a comment in Studio's humanoidAnimateR15.lua |
| CustomBuild bounds of width, height and head | 0 and below do not count, others are kept within 0.01 to 512, each with a warning | [version 750 notes](https://create.roblox.com/docs/release-notes/release-notes-750); the warning's words are ours |
| AnimationPacksMode back to PlayerChoice | a character that spawned with the standard clips gets its player's own pack, where no script and no override wrote another clip | [AvatarAnimationRules](https://create.roblox.com/docs/reference/engine/classes/AvatarAnimationRules) names the modes; that a script's own clips stay is estimated |
| AnimationPacksMode StandardR6 | the standard R15 clips and a warning: the ids of the R6-style clips are not published | gap |

## Player controller (Roblox's default scripts, Play)

Studio's own scripts run unchanged, read from the Studio install at Play
start (nothing copied into roblox-editor). Checked in Studio by listing the
client's PlayerScripts and the character during Play and matching each
script's source length with the files.

| Value | Setting | Source |
|---|---|---|
| Which scripts | StarterPlayerScripts gets PlayerScriptsLoader, PlayerModule (CameraModule, ControlModule, CommonUtils; `*.spec.lua` left out) from ExtraContent/scripts/PlayerScripts/StarterPlayerScripts, and RbxCharacterSounds (+ AtomicBinding) from StarterPlayerScriptsCommon. Each character gets Health (content/avatar/scripts/humanoidHealthRegenScript.rbxmx) and Animate (R15: content/avatar/scripts/humanoidAnimateR15_DEPRECATED_20260813.rbxm; R6: humanoidAnimatePlayEmote.rbxm) | Studio: PlayerModule 793, CameraModule 25 338, ControlModule 24 195, Animate 28 802, Health 703 characters, equal to those files; the R6 / R15 choice and the name rule from Studio code Studio (table at the top) |
| Overrides | a place's own script of the same name in StarterPlayerScripts / StarterCharacterScripts wins; Place A keeps the defaults and turns the controls off itself (GetControls():Disable()) | Roblox behaviour |
| Not inserted | Studio's legacy ChatScript / BubbleChat; roblox-editor keeps its own chat box | roblox-editor |
| Handle adornments | Shading Default: plain colour, hidden behind the scene unless AlwaysOnTop with ZIndex 0 or more; Shaded / XRayShaded: lit; XRay, XRayShaded, AlwaysOnTop: over the scene. Those over the scene draw by ZIndex. Cylinder InnerRadius and Angle, cone Hollow (open base, inside visible) and pyramid Sides give the real shape | Roblox's documentation, not measured against Studio (`checks/render-parity/adornments.luau`). XRay and AlwaysOnTop draw alike here: how Roblox tints the hidden part of an XRay adornment isn't documented. The light on Shaded is an estimate. |
| Overhead names behind walls | Humanoid.NameOcclusion: OccludeAll (default) hides a name and health bar while a ray from the camera to the Head meets a part or solid terrain; EnemyOcclusion only for another team or no team; NoOcclusion never. The viewer's Humanoid decides, or the shown one when the viewer has none. Parts over 0.99 transparent and Models holding a Humanoid don't hide names | Roblox's documentation (Enum.NameOcclusion, Humanoid.NameOcclusion, characters/name-health-display), not measured against Studio (`checks/render-parity/names.luau`) |
| Player settings | each Player copies StarterPlayer's CameraMaxZoomDistance, CameraMinZoomDistance, CameraMode, DevCameraOcclusionMode, DevComputerCameraMovementMode → DevComputerCameraMode, DevComputerMovementMode, DevTouchCameraMovementMode → DevTouchCameraMode, DevTouchMovementMode, EnableMouseLockOption → DevEnableMouseLock, AutoJumpEnabled, Health / NameDisplayDistance | Roblox docs (StarterPlayer) |
| Core services | Play makes Players, ReplicatedStorage, ReplicatedFirst, StarterGui, StarterPack, StarterPlayer (with its two script folders) when the file has none | Roblox: every DataModel has them |
| Device | keyboard and mouse: TouchEnabled, GamepadEnabled, VREnabled false; PreferredInput KeyboardAndMouse; touch and gamepad modules load but stay idle | Studio's Play on a desktop |
| User feature flags | UserSettings():IsUserFeatureEnabled answers as Studio does for the 22 flags the scripts read (UserFixStuckShiftLock, UserRaycastUpdateAPI2, UserCurrentCameraUpdate2… true; UserPSSinkUnknownTouchEvents, UserFixVRImmersionAutoRotate, UserAnimateRemoveEmoteChatHook, UserAnimationAbilityManagerFixed false); unknown names error, like Studio's | Studio, 2026-11-01 |
| Input order | every key, mouse button, mouse move and wheel becomes one InputObject per device (a userdata: typeof gives "InputObject"); ContextActionService's bound actions see it first, highest priority first (newest first among equal), nil / Sink stops it, Pass hands it on, End goes to the actions that took the Begin; then UserInputService InputBegan / InputChanged / InputEnded, and PointerAction for the wheel | Roblox docs |
| Mouse motion | InputObject.Delta and GetMouseDelta are non-zero only while the cursor is locked (MouseBehavior LockCenter or LockCurrentPosition); the view grabs the cursor then (Locked, Confined where locking isn't possible) and lets go when the game sets Default. A right press that no GUI took locks it at once, unless the camera is Scriptable: all motion from that press to its release counts, once, however few pictures there are, and none before or after. Scripts hear press, motion, release in that order | Roblox docs (GetMouseDelta "Only works if the mouse is locked"; LockCurrentPosition); CameraInput relies on it. The lock by the button itself: commit 4c0c2a49. That none of the motion after the press is lost was not measured in Studio at few pictures per second |
| Wheel | a MouseWheel InputObject per system wheel event, Position.Z its delta (1 a notch); UserInputService.PointerAction gets 0.5 a notch | Studio: one wheel event of −3 / +2 / −1 notches zoomed the camera (PointerAction) 12.5 → 23.375 → 14.917 → 19.146 studs, ZoomController's step for 0.5 per notch; Roblox ("Upcoming changes to scroll delta behavior", devforum 3505033): "On Windows, wheel delta = 0.5 for PointerAction but 1 for InputObjects", now proportional to the system's scroll event |
| Client frame order | input → RenderStepped / PreRender (BindToRenderStep: ControlModule at Input 100, CameraModule at Camera 200) → PreAnimation (AnimationTracks) → Stepped / PreSimulation → PostSimulation / Heartbeat; the character moves next frame from what the client's Humanoid holds | Roblox docs (RunService); Place A moves its player on PreSimulation |
| Humanoid:Move / Player:Move | sets MoveDirection (length at most 1), turned by the camera's heading when relative | Roblox docs |
| Root constraints | a LinearVelocity (Plane, World) on the player's HumanoidRootPart sets its horizontal velocity, a rigid one-attachment AlignOrientation its facing, a script setting AssemblyLinearVelocity its vertical speed; AssemblyLinearVelocity / AssemblyMass read back the character's | Roblox physics (roblox-editor's character is kinematic); Place A' "pmove" |
| Shift-lock / first person | MouseLockController (LeftShift) and zooming in to 0.5 studs set MouseBehavior LockCenter and RotationType CameraRelative; the head and accessories fade (LocalTransparencyModifier) | the scripts; self-test "player-module" |
| Right-drag | CameraInput turns 0.5° per pixel (vertical × 0.77) while MouseBehavior is LockCurrentPosition | CameraInput source |
| Place A match | its own movement now gets its keys and frame events, but the player stays put: Nacht's collision MeshParts collide as boxes in roblox-editor's physics (and some hull brushes fall back to boxes offline), so the capsule starts inside them | open; physics shapes, not the controller |

## Animation

| Value | Setting | Source |
|---|---|---|
| Classic animation graph parameters | Coalesce changed numeric and boolean overrides at 15 Hz per playing track. Cap the transport snapshot at 16 keys per track. | Studio 0.750 `AnimationGraphParamSendRateHz`. Roblox editor uses `AnimGraphMaxParameterCount` as a local packet bound. |
| Incoming graph updates | Drop changes above 300 accumulated updates per Animator. Debt caps at 360 and drains by 360 per second. | Studio 0.750. Play counts changed track snapshots and uses simulation time. |
| Graph limits | 256 nodes, depth 16, 32 inputs of a Blend2D, 64 states, 8 transitions out of a state, 50 characters for a parameter name or text. Beyond a hard limit the graph does not load. More than 16 parameters only warn. | [Graph editor](https://create.roblox.com/docs/animation/graph-editor) |
| Graph node defaults | Clip: Speed 1, PlayMode Loop, no trim. Layers: Weight 1. OneShot: blends of 0.15 s, starts out when Finished. State transition: 0.15 s Linear, Priority 0. Blends: PhaseSync Synced. Random sequence: Seed -1 is random. | [AnimationNodeType](https://create.roblox.com/docs/reference/engine/enums/AnimationNodeType). The 0.15 s of Select, PrioritySelect, Sequence and RandomSequence is an estimate. |
| Graph transitions | Highest Priority wins, equal ones by chance. A looping state finishes at each loop. BeforeFinished starts one Duration early. An invalid expression is reported in the Output. | [State machines and expressions](https://devforum.roblox.com/t/4997058), 19 November 2026. Without WaitFor an expression decides, if there is one: estimate. |
| End of a once-only clip | It finishes in the update that passes its end, not in one that lands on it exactly. | Studio 0.750, marker at the endpoint. |
| Synced blends | All inputs share one phase. The cycle lasts the average of the active cycles by weight. The heaviest input leads and alone sends markers. | [AnimationNodeType](https://create.roblox.com/docs/reference/engine/enums/AnimationNodeType) |
| Root motion of a graph | The movement of each clip passes the same weights, layers and masks as its pose. A trimmed clip starts anew at its trim points. An input that catches up with the phase of a blend does not move the root. | Estimate. Roblox documents neither `Animator.RootMotion` nor root motion in a graph. |
| Blend1D | Linear between two neighbours. Outside the range the last two go on beyond them. Of several inputs at one position only the first plays. | [AnimationNodeType](https://create.roblox.com/docs/reference/engine/enums/AnimationNodeType) |
| Blend2D weights | Gradient band interpolation. In Polar mode a direction counts twice as much as a magnitude. | Estimate. Roblox names no method. Each input has full weight at its own point and weights change without steps. |
| Interrupted graph blend | The new input blends over the visible pose. At most 4 blends stack, then the oldest is dropped. An input that returns while it fades keeps its clock. | Estimate. |
| CubicV2 fade | InOut | Estimate. The style is documented, its direction is not. |
| Unknown Selection | Keeps the input that plays, or starts with the first one. | Estimate. |
| Masks | Joints that are not listed weigh 0. The rest shows the base, or the tracks below. FACS controls are not masked. | [AnimationNodeType](https://create.roblox.com/docs/reference/engine/enums/AnimationNodeType). The FACS part is an estimate. |
| One draw of RandomSequence | Weighted, never the same input twice in a row. One draw is a cycle of an endless sequence. | [AnimationNodeType](https://create.roblox.com/docs/reference/engine/enums/AnimationNodeType). The cycle and the order that a seed gives are estimates. |
| Graph state for observers | With server authority the whole state at 10 Hz. A client takes it when it went another way or drifted by 0.15 s. | The [documentation](https://create.roblox.com/docs/animation/graph-editor) promises the state without a rate. Both numbers are estimates. |
| Animator | spawned characters carry Humanoid.Animator; Humanoid / AnimationController:LoadAnimation go through their Animator (made on first use); AnimationPlayed fires on the Animator and its Humanoid; GetPlayingAnimationTracks reads the Animator | Roblox docs; humanoidClassicAnimate.lua (FindFirstChildOfClass("Animator")) |
| Assets | an AnimationId (rbxassetid://, …?id=) loads from KeyframeSequenceProvider registrations, the local asset store, the cache, else public asset delivery in the background; the track has Length 0 until it arrives, then plays; KeyframeSequence decoded from the asset's rbxm / rbxmx (Keyframes → Pose trees, Weight 0 poses skipped, KeyframeMarkers) | Roblox docs (Length is 0 until loaded); verified: 507766388 (R15 idle, 227 keyframes), 180435571 (R6 idle) download without a login |
| Default ids | Roblox's Animate scripts from the Studio install pick them: R15 idle 507766388 / 507766666, walk 913402848, run 913376220, jump 507765000, fall 507767968, climb 507765644, sit 2506281703, swim 913384386; R6 idle 180435571 / 180435792, walk 180426354, jump 125750702, fall 180436148, climb 180436334, sit 178130996 | humanoidAnimateR15_DEPRECATED_20260813.rbxm, humanoidAnimatePlayEmote.rbxm |
| Animate without installed content | Description rigs and classic characters have their rig's editable animation groups, idle weights, PlayEmote and ScaleDampeningPercent even offline. A built-in controller plays locomotion and emotes if the installed script is unavailable; the full installed script and user overrides still take precedence. | Studio 0.747 R6 and R15 model captures and [default character animations](https://create.roblox.com/docs/animation/using#default-character-animations). Built-in playback is an approximation, not the installed controller's blending. |
| Blending | per joint, priorities layer from Core up (Core, Idle, Movement, Action, Action2–4): a level's tracks blend by weight (normalised past a total of 1) and cover the levels below by min(total weight, 1); Play / Stop / AdjustWeight fade over fadeTime (0.1 s default) | Roblox docs (AnimationPriority, weights) |
| Easing | a pose eases to the next keyframe by its EasingStyle: Linear, Constant (holds), Cubic, Elastic, Bounce with EasingDirection reversed against TweenService's, CubicV2 the TweenService way | Roblox docs (PoseEasingStyle: CubicV2 added because Cubic's direction was reversed) |
| Events and values | KeyframeReached (named keyframes), GetMarkerReachedSignal, DidLoop, Stopped, Ended; Length, TimePosition, Looped, Priority, Speed, WeightCurrent / WeightTarget | Roblox docs |

## Materials

Studio's install only holds the textures for legacy surfaces (studs.dds),
Plastic and water. Every other material's textures are TexturePack assets
Studio downloads at run time (ids in its three material tables, see "Read
from Studio's program"); offline Studio can't, and draws them flat
in the table's colour. roblox-editor downloads them the way MATERIALS.md
describes (public asset delivery, no login, gzip, two hops) and caches them
by id.

| Value | Setting | Source |
|---|---|---|
| Legacy surfaces | Studs, Inlet, Weld (Glue drawn the same), Universal on block parts, from Studio's PlatformContent/pc/textures/studs.dds: 128 px wide, four 512 px bands (studs, weld, inlet, universal) of 2 × 8 studs, counted from the face's corner; its grey 0.5 leaves the colour, the bevels scale it (squared) | Studio (offline Studio) at the same view (mat.rbxlx, 607 × 522 from (−3, 9, 18)): face level / contrast studs 125 / 16.8, inlet 121 / 18.9, weld 103 / 34.1, universal 123 / 18.8; roblox-editor 126 / 12.6, 126 / 14.5, 110 / 32.4, 126 / 16.7 |
| Terrain colours | Studio's PlatformContent/pc/terrain/materials.json base_color per material (Grass 106, 127, 63 …) unless the place sets Terrain.MaterialColors; materials2022.json and materialTransitions.json (texture tiling, transitions) need the texture packs and aren't used | Studio (offline Studio): Terrain:GetMaterialColor equals them for Grass, Rock, Sand, Snow, Mud, Slate, Brick |
| MaterialVariant | Part.MaterialVariant, else MaterialService.<Material>Name, names a MaterialVariant in MaterialService with the same BaseMaterial: its ColorMap covers every face, tiled every StudsPerTile (default 10), tinted by the part colour; NormalMap / RoughnessMap / MetalnessMap not used yet | Roblox docs |
| Use2022Materials | MaterialService.Use2022Materials true picks the 2022 table (its 4K variant, RenderEnablePartBaseMaterial4K's default), false or absent the pre-2022 table | Studio table builder; offline Studio's flat colours match the pre-2022 table |
| Texture packs | pack XML (`<color> <normal> <roughness> <metalness> <height> <tiling>`) → each map a PNG; decoded, resized to 1024² and mipmapped (colour averaged as squares, the rest linearly) into two texture arrays: colour + height, normal X / Y + roughness + metalness; a missing map is flat (the table colour, a flat normal, roughness 1, metalness 0) | MATERIALS.md; e.g. 2022 4K Brick 85077012310177: colour, normal, roughness, height |
| Drawing | untextured parts (no TextureID / SurfaceAppearance / MaterialVariant, not Neon / SmoothPlastic / Glass / ForceField) draw colour map × part colour, squared, and bend the normal by the normal map in the face's tangent frame; box faces repeat every 8 studs from the face corner, MeshParts use their UVs. Roughness, metalness, height and the detail pack aren't used in lighting yet | Studio part shaders (glsl3 pack) |
| Before a pack arrives | the table's average colour, squared, times the part colour | the colour column of the tables |

## Collision (MeshParts)

| Value | Setting | Source |
|---|---|---|
| CollisionFidelity | Box (2): the part's box; Hull (1): one convex hull of the mesh's vertices; Default (0) and PreciseConvexDecomposition (3): a convex decomposition of the mesh | Roblox docs (Enum.CollisionFidelity) |
| Decomposition | V-HACD at concavity 0.01 (Studio's HACD flags: 1% of the mesh size), voxel resolution 64 for Precise, 32 for Default; hulls kept in the mesh's unit box and stretched to each part's Size | Studio HACD fast-ints; resolutions estimated (Precise documented as the finer) |
| While computing | decompositions run on background threads; an anchored part collides with the mesh's exact triangles meanwhile, an unanchored one with its hull; the finished pieces replace them within 0.25 s | roblox-editor |
| Cache | ~/.cache/roblox-editor/collision/{hash}.bin, keyed by mesh id, fidelity and settings version | roblox-editor |
| Rules kept | CanCollide / Anchored / welds / assemblies as for other parts; a character's own parts never block it | as in "Physics" |
| Place A | Nacht's map pieces use PreciseConvexDecomposition, brushes Hull (its Bo3Map CreateMeshPartAsync options); in a match the character walks (4000, 3.1, −34) → (4006.7, 3.1, −45.2) → (4025.7, 4, −34.1) → (4014.7, 3, −11) → (3993.6, 3.1, −22.1) | roblox-editor, Place A match walk |

## Avatar (bodies and layered clothing)

| Value | Setting | Source |
|---|---|---|
| R15 body | Studio's content/avatar/characterR15DynamicHeadV2.rbxm: Roblox's body-part MeshParts (LeftHand 7430070991 … LowerTorso 7430071109), each with a WrapTarget cage (7430071100 …), RigAttachments, Motor6Ds and a Humanoid (HipHeight 2). Its head — Roblox's current dynamic head, mesh 123480233606534 (Draco), cage 76523574292282, face 111092388570647 (transparent around the face, so the head colour shows) — is served only to signed-in accounts: kept when signed in or cached, else Studio's defaultDynamicHead.rbxm head (mesh 11445807850, face 11445807951) takes the Neck | Studio install; asset delivery (session for the head); self-test "catalog-assets" |
| Layered clothing, real item | Roblox's "Hooded Jacket - Gray" (8516620262, an Accessory whose Handle has a WrapLayer: mesh 8917454991, inner cage 8917455036, outer cage 8917455040, Order 1, Puffiness 1): 1 706 of its 1 709 inner-cage points pair with the body cages by UV; it lands on 11 body parts, 90% of its vertices outside the body parts' boxes | self-test "catalog-assets" |
| R6 body | Studio's content/avatar/character.rbxm (Head with a Head SpecialMesh × 1.25 and face decal, Torso, limbs, accessory attachments) with Roblox's six classic joints: RootJoint and Neck C0/C1 rotated (−1,0,0 / 0,0,1 / 0,1,0), shoulders and hips at (±1, 0.5 / −1, 0) with C1 (∓0.5, 0.5 / ±0.5, 1), MaxVelocity 0.1 | Studio install; the classic R6 joint frames R6 animations are authored in |
| Head mesh type | SpecialMesh MeshType Head draws Studio's content/avatar/heads/head.mesh (1.2 studs native), round across the part's smaller horizontal side × Scale | Studio install; diameter rule estimated |
| R15 scales | each part's OriginalSize and each attachment's OriginalPosition × (width, height, depth) (the head × head scale); Motor6Ds re-seated on their RigAttachments; HipHeight × height | values stored in the body file |
| Collisions | Head, UpperTorso, LowerTorso (R6: Torso) and the HumanoidRootPart collide; limbs don't | Studio (CanCollide of the default rigs) |
| Layered clothing | an Accessory whose Handle has an enabled WrapLayer fits onto the character's WrapTarget cages: inner cage (ReferenceMeshContent at ReferenceOrigin) and body cage points paired by template UV; garments go on in Order, each next one onto the previous one's fitted outer cage (CageMeshContent at CageOrigin); each garment vertex follows its 4 nearest inner-cage points (inverse-square weights) and its height above them × Puffiness (clamped to [−1, 1], default 1, as Studio's setter does); accessories put on during Play attach by matching attachment names like spawn-time ones; drawn cut by body part so it follows the joints | Roblox docs (WrapLayer, WrapTarget, cages share one template); Puffiness range and default from Studio (Studio, WrapPuffinessDefaultPercent); binding rule roblox-editor's |

## Physics (rapier3d)

| Value | Number | Source |
|---|---|---|
| Gravity | Workspace.Gravity, default 196.2 studs/s² | Roblox docs |
| Redundant welds | Prefer a Weld over a ManualWeld closing the same loop when the Weld's other endpoint is already reachable. | Estimate from the Racing template. The rear wheels have both joints and the suspension script drives Weld.C0. Exact Studio precedence for arbitrary loops remains unverified. |
| Step | 240 Hz world steps, four per 60 Hz frame; an island is solved every 4, 2 or 1 of them (60 / 120 / 240 Hz) by what it asks for, `PhysicsSteppingMethod` Fixed always every one; whole steps only, the remainder carried over | Roblox docs (Adaptive timestepping); the cutoffs are estimates (`solver/step.rs` `demand`) |
| Assemblies | parts joined by rigid joints (Weld, ManualWeld, WeldConstraint, Snap, Glue, Motor6D, Motor) are one assembly; an assembly with an Anchored part is anchored | Roblox docs (Assemblies) |
| Bodies | anchored assembly → fixed colliders built once; other assembly → one dynamic body with one collider per part (root = biggest part); CanCollide=false → sensor (still reports touches) | Roblox docs (Anchored, CanCollide, CanTouch); root choice estimated |
| Sleeping | per assembly: awake, asleep but kept in its island (sleep-checking) or asleep and out of the solver; velocity, acceleration and neighbour tests over a 15-entry history, stricter by 20 on an actuated joint (`solver/sleep.rs`) | constants read from Studio 0.744; Roblox docs (Sleep system) for the states |
| What wakes a sleeping assembly | besides contacts and velocity or impulse writes: any property change of a constraint attached to it (a rope's Length or WinchEnabled, a spring's Stiffness, …), a new constraint, a `Workspace.Gravity` change, and a change to what it rests on, new `CustomPhysicalProperties` or `Material` on the anchored part included (its contacts take the new friction and elasticity at once), an edit of the MaterialVariant either of them uses, and a NoCollisionConstraint on it that comes, changes or goes. A velocity written in the same frame is kept | documented (create.roblox.com/docs/physics/sleep-system, "Additional wake situations"); the supporting part's friction is an estimate from the same page's rule for the assembly's own parts, and so are the variant's edit and the NoCollisionConstraint, by analogy with material and collision changes |
| A NoCollisionConstraint that only a client has | keeps that player's own character from the part it names, the server's or the client's own, while it is Enabled and in Workspace. It moves nothing else on the server. A character still stands on a floor it has such a pair with: its ground search does not read the pairs. Known gap: while a shared game has a second player, the host's own client is not read for this, nor for its CanCollide: what it had set before stays in force and later changes do nothing. A guest's own client is always read | documented that a player's client simulates its character (create.roblox.com/docs/physics/network-ownership); that its own constraint counts there follows from it; standing on the floor all the same is an estimate, as for a server's pair |
| Updates | only assemblies whose parts, joints or flags changed are rebuilt; a script moving a part moves its whole assembly | Roblox docs; incremental update is roblox-editor's |
| Humanoid models | one body per character, kept upright by the Humanoid's balance torque (`humanoid.rs`), its limbs separate bodies in Ragdoll and Physics, and in any state a limb whose AnimationConstraint has IsKinematic off (`Rig::loose`) | see "State machine, forces" |
| A Humanoid model rigidly joined to a part outside it | when that assembly's root is outside the model (a heavier or higher-RootPriority part, another character carrying it) or Anchored, the character is held there as in a seat, whoever it belongs to, and falls or walks on once the joint goes (`joined_outside`); a limb of its own Anchored holds it where it is | Roblox docs (Assemblies) |
| Things held by an animated limb | the whole assembly follows the limb, wherever its parts and joints lie (in the character, in the thing, in another model, a thing welded to a thing): its rigid joints are followed from the rig, on server and client, for any Humanoid or AnimationController rig, until they lead to what holds the rig itself (`Graph::outside`, `client_joints.rs`). A WeldConstraint or RigidConstraint keeps the offset it had when it became active, not the one a swing leaves | Roblox docs (Assemblies, WeldConstraint); `a_held_assembly_follows_…` |
| Surfaces that touch (studs on inlets, as `Instance.new("Part")` has them) | join nothing when a game starts. A place or model file without the `ExplicitAutoJoints` mark (one from before February 2019, or by a tool that doesn't write it) gets its surface joints once, when it is read (`surface_joints.rs`); every file saved here has the mark. A model gets those among its own parts only (estimated) | Roblox staff: devforum.roblox.com/t/155477 ("MakeJoints will not run when a game is loaded"), /t/722215/16; the unmarked file: Studio 0.750, ServerAuthorityPhysics.rbxlx |
| A limb no joint holds | an unanchored part of the model that isn't in its root's assembly (its Motor6D disabled, removed, or never there) is a body of its own: it falls, takes impulses and collides by its own CanCollide, and returns when the joint holds again (`Rig::loose`) | Roblox docs (Assemblies, JointInstance.Enabled); `limbs_whose_motor6d_is_off_or_gone_fall` |
| Velocity or impulse written to a limb in the step its joint was released | goes to the limb alone, not to the character's body it was part of (`Physics::set_velocity_apart`); in classic Play for writes on the server | Roblox docs (AssemblyLinearVelocity is the part's assembly's); `upgraded_joints_ragdoll_and_return_to_the_animation` |
| Material | density, friction, elasticity and their weights per material (`PhysicalProperties::for_material`); a part's own CustomPhysicalProperties win, then those of the MaterialVariant its material resolves to (the part's MaterialVariant, else MaterialService's override of the base material, which a variant without its own values falls back to). Editing the variant or the override during Play changes the parts using it on the next step (`physics_variants.rs`) | Roblox docs (Materials, MaterialVariant.CustomPhysicalProperties); the next step is an estimate |
| Rope winch | `WinchSpeed` pays out at its value. It reels in by `WinchSpeed`/240 per solve of the island, so at the full value at 240 Hz (`PhysicsSteppingMethod` Fixed) and at about a quarter of it in a calm island solved at 60 Hz (`dual_rows.rs` `winch_step`) | an earlier Studio measurement noted in the code; its capture isn't in the repo and the docs only call WinchSpeed the speed the motor wants, so **check again in Studio** |
| RotateV, RotateP | RotateV spins on a Constant or Sin surface input and holds without one; RotateP turns toward BaseAngle by 0.01 rad per 240 Hz step with next to no reported angular velocity | Studio capture (`tools/parity_probe/joints_constraints/studio_physics_oracle.txt`, P5) |
| SkateboardPlatform.StickyWheels | with no throttle, on the ground, a sticky board loses its forward speed at the rate of a plastic part's friction | Roblox docs ("wheels won't roll without user input"); the rate is an estimate |
| Shapes | Block, Ball (radius = smallest size / 2), Cylinder (along X), Wedge, CornerWedge; MeshParts by CollisionFidelity (see "Collision"); Unions use their box | Roblox docs |
| Movers | BodyForce, BodyThrust, VectorForce, Torque; BodyVelocity, LinearVelocity; BodyPosition, AlignPosition; BodyGyro, AlignOrientation; BodyAngularVelocity, AngularVelocity — recomputed every step, defaults (P, D, MaxForce, Responsiveness…) from the reflection database | Roblox docs for what each property does; control laws estimated: body movers are springs P·error − D·velocity solved implicitly, Align* are critically damped springs with natural frequency = Responsiveness, velocity constraints close the error in one step, BodyVelocity / LinearVelocity / AlignPosition also hold the part's weight; an unlimited LinearVelocity (ForceLimitsEnabled off or MaxForce inf, any mode) is rigid against friction: the velocity the floor's friction took off its axes last step (not what a contact normal held back) is added to the next push, so a box driven at 10 on a Plastic floor holds 10.00 and covers 10 studs a second (it held 9.02) |
| Touched / TouchEnded | contact start/stop between parts (CanTouch respected), and the character's parts touching a part | Roblox docs |
| Touches between collision groups | parts whose groups don't collide pass through each other and still fire Touched / TouchEnded, like CanCollide=false parts; `Workspace.TouchesUseCollisionGroups` (or `TouchEventsUseCollisionGroups` = Enabled) turns that off. Only pairs a script listens to are tested | Roblox docs (Workspace.TouchesUseCollisionGroups, default false; BasePart.CanTouch) |
| Fallen parts | taken out below `FallenPartsDestroyHeight` (default -500, at least -50 000), not at all with `Workspace.FallHeightEnabled` off | Roblox docs |
| Terrain | Workspace.Terrain voxels (SmoothGrid) → fixed triangle meshes in 64-stud cells, friction and elasticity of the voxel's material (`terrain_material_phys`); water has no collider (Humanoids swim in it, parts float by volume × 1.0 density); Touched reports the Terrain | SmoothGrid format from community docs (rbx-dom); cell size, friction and elasticity estimated |
| Explosion | an Explosion entering Workspace: sphere query of `BlastRadius` (default 4, clamped 0..100) skipping parts with `primRadius ≥ 2 × BlastRadius` (`Ball`: `min(Size)/2`, others: `|Size|/2`), requiring `CanCollide || CanQuery` and collision with `"Default"`; fires `Hit(part, centerDistance)` even when `BlastPressure ≤ 0`; breaks joints within `BlastRadius × DestroyJointRadiusPercent` (default 1, clamped 0..1) unless an ancestor `ForceField` protects the part; applies linear impulse `dir × primRadius² × BlastPressure / 4560` and angular impulse `J × 0.5 × primRadius` to unanchored parts; carves a terrain crater preserving water unless `ExplosionType == NoCraters` (within `[-128000, 128004]`); auto-parents to `nil` after `(r ≥ 1 ? 3 - 1/r : 3) / max(TimeScale, 0.01)` s; 5-layer fixed-scale burst visuals (`100` core, `50` fast outer with negative-size cull, `3` shockwave, `60` smoke, `2` implosion; `LocalTransparencyModifier` clamped 0..1; `TimeScale` clamped 0..1 in renderer) | matched against Roblox Studio 0.746 |

## Meshes

| Value | Setting | Source |
|---|---|---|
| Formats | Roblox mesh 1.00–5.00, 6.00 and 7.00 (plain COREMESH), OBJ; Draco-compressed 7.00 meshes are skipped with an Output warning | community-documented mesh format |
| Sources | `rbxasset://` → the content folder you choose (ROBLOX_EDITOR_CONTENT_DIR, else ~/.local/share/roblox-editor/content); `file://`, absolute and relative paths (for a place's own properties in Edit only: while scripts run (Play/Run) place content — images, meshes, sounds — loads only `rbxasset://` inside the content folder, cloud ids and engine-generated `rbxtemp://` ids, checked before every cache, since what renders or plays can be read back; ROBLOX_EDITOR_ALLOW_LOCAL_CONTENT=1 lifts that for local development. A place folder holding a `.roblox-editor-local-content` marker keeps its own files loadable in Play too. A script loading content itself (CreateEditableMeshAsync / CreateEditableImageAsync) never gets local files, except files inside such a marked folder, named as a MeshId would name them); `rbxassetid://`, `?id=` and plain ids download (below) | clean room: no Roblox program files, no private endpoints |
| MeshPart | mesh stretched to the part's Size | Roblox docs |
| SpecialMesh (FileMesh) | mesh at its own size × Scale, placed by the mesh's own origin, shifted by Offset | Roblox docs; origin: Studio 0.747's MeshPart conversion of hair 16627529 moves its attachment by exactly the mesh's bounds centre |

## Asset download

| Value | Setting | Source |
|---|---|---|
| Endpoint | GET assetdelivery.roblox.com/v2/assetId/{id} (or …/version/{n}) → JSON `locations`, then the first location (gzip inflated) | MATERIALS.md; AUTH.md (evidence table) |
| Auth | signed in: the session cookie (assets served only to signed-in accounts included: the current dynamic head, catalog layered clothing, the account's private places); signed out or refused: the same endpoint anonymously for public assets. Background loads (cages, animations, packs) try anonymous first, then the session | AUTH.md; round 10 probes |
| Meshes 7.00 | COREMESH chunk v2 = u32 length + a Draco bitstream (Position, Normal, TexCoord attributes and triangles), decoded with draco-core; e.g. the dynamic head 123480233606534: 5 406 points, 1.196 × 1.203 × 1.198 studs, the Head part's Size in Studio's file | the mesh bytes ("DRACO" magic after the length); characterR15DynamicHeadV2.rbxm |
| InsertService:LoadAsset | the local asset store, the upload ledger, the cache; signed in, a model not on disk is downloaded with the session (waiting for it; a failure is remembered for the run) | Roblox docs (LoadAsset yields) |
| Cache | ~/.cache/roblox-editor/assets/{id}_v{version or latest}.bin (ROBLOX_EDITOR_CACHE_DIR overrides); read before any download, gzip bodies unpacked first | chosen |
| Kept material files | Linux, only with ROBLOX_EDITOR_MATERIAL_CACHE=<folder>: the pack XML and maps of Roblox's own materials ({id}.bin) stay there for later processes, so a session with an empty cache does not download them again. A pack XML is compared with Roblox's in the background and replaced for the next session | chosen; measured: 440 → 38 ms for the first picture of a Plastic part |
| Kept collision pieces | Linux, only with ROBLOX_EDITOR_COLLISION_CACHE=<folder>: a mesh's convex decomposition ({SHA-256 of the settings, fidelity and unit-box mesh}.bin) stays there for later processes. Above 64 MB the ones unused for longest are removed down to 48 MB | chosen |
| Kept packed files | Linux, only with ROBLOX_EDITOR_PACK_CACHE=<folder>: what `--nexa-pack` makes of a source file (block-compressed, zstd level 19) stays there for later packs as {SHA-256 of the encoder version, file, kind, image role and largest side}.bin, with a checksum. Above 512 MB the ones unused for longest are removed down to 384 MB, and nothing is kept once the disk has under 2 GB free. The packed place is the same byte for byte | chosen; measured: 21.5 → 0.35 s for a place with 126 meshes and 96 pictures |
| Studio Play materials | Bakes share 16 MiB of transient EditableImage pixels. New conversions wait for an existing one to finish before exceeding the limit. | Estimated allowance. In a replay with reflected clones, 21 overlapping bakes lost nine pictures. A 16 MiB limit loaded all 226 at the requested resolution. |
| Studio kit, pictures above 1024 | One EditableImage holds 1024×1024 in Play, so the kit cuts larger pictures and the meshes that wear them into pieces with 32 pixels of real neighbours round each, and the loader welds the pieces over the part. The 1024 version shows first and stays when a piece fails. Pieces show in Play only; while editing the part shows its pictures at 1024, because it is not known whether Studio hides a part there by its local transparency. A copy of a part gets pieces of its own. A kit over the size its caller allows leaves out the pieces that sharpen least and says how many. Meshes with bones and mirrored ones stay whole at 1024. The Output line names the size shown and why | EditableImage limits and that opaque conversion frees the budget: create.roblox.com/docs/reference/engine/classes/EditableImage. Measured in our player with one large place: 75 parts in pieces, pictures 682 → 1405 MiB, ready after 15.5 instead of 5.2 s. Not measured in Studio. Five views of it draw 51 to 182 calls instead of 22 to 75. Frame time in Studio is not measured |
| Studio kit on weak devices | The kit is a way to look at a place in Studio on a computer. Its pieces hold every picture at full size at once and do not stream, so they are not for phones. A published place uses uploaded textures instead, needs no pieces and gets smaller sizes from Roblox's texture streaming on each device | streaming: devforum.roblox.com/t/4316229; the memory of a phone is not measured |
| Textures | PNG, JPEG, DDS (BC1/BC2/BC3 and uncompressed) | community-documented formats |
| rbxthumb:// | POST thumbnails.roblox.com/v1/batch with the URI's type as given (Asset, BundleThumbnail, Look, AvatarHeadShot, …) and its `w`×`h`; a size the type isn't rendered at (errorCode 3) is asked again as the smallest standard square at least as large; a Pending answer is asked again `THUMB_PENDING_RETRIES` (5) times, waits doubling from `THUMB_PENDING_WAIT_S` (1 s); cached under thumbs/ | matches Roblox; the counts estimated |
| Web URLs | an http(s) URL on rbxcdn.com or a subdomain (the tr.rbxcdn.com thumbnail URLs Roblox's own GUIs set on ImageLabels) is downloaded as it is; no other web URL is content | matches Roblox |
| Replicated content ids | a prefixed ContentId's tag byte indexes `""` followed by the schema's prefix list (`rbxassetid://`, `rbxgameasset://`, `http://www.roblox.com/`, …) | matches Roblox |
| Applied | MeshId / MeshContent, TextureID, SpecialMesh TextureId, SurfaceAppearance ColorMap (replaces the part colour where opaque), Decal (one image stretched over a face) and Texture (repeats every StudsPerTileU/V, offset by OffsetStudsU/V) | Roblox docs |
| Decal look | multiplied by Color3, Transparency respected. Drawn on the face itself (the quad is the face of the part's unit box, with the part's transform, wound to face outward), in front of it by a depth bias toward the camera: `DECAL_DEPTH_BIAS` units, slope scale bias × `DEPTH_BIAS_SLOPE_PER_UNIT`, clamped to bias × `DEPTH_BIAS_CLAMP_PER_UNIT` (no clamp on OpenGL). Never a shadow caster or an occluder (no sun, local light or light grid caster; its depth is the face's); lit as the face under it (the face's normal; the same shading path, the lowest profiles' opaque light when the face takes it; SmoothPlastic's highlight on a SmoothPlastic part), so it receives the face's shadow and AO: a white decal tinted the part's colour reads as the bare face (160.6 vs 160.8) | Studio 0.748: `MaterialGenerator::createDecalMaterial` gives the decal technique RasterizerState depthBias 16; `DeviceContextMtl::setRenderState` sets `setDepthBias:bias slopeScale:bias × 0.03125 clamp:bias × 2^-19`, `DeviceContextGL` `glPolygonOffset(bias × 0.03125, bias)`; `GeometryGenerator::addBlock(…, Decal const*, …)` places the quad at ±0.5 × size (no offset constant); the decal material binds the shadow-map and SSAO stages (`setupTechniquesWithShaderGroup`) and is built from the part's flags (`InstancedCluster2::computeFlags`); SmoothPlastic's highlight on decals estimated. No shadow from a decal: observed in Studio, not traced in the binary |
| Files a preview's host delivers late | a body part is drawn again when any image it shows arrives, its layered garments' SurfaceAppearance maps included; layered clothing and hidden-face removal are tried again after each delivery while the host still owes one of their files; heads and faces are read again once the avatar pack is in | roblox-editor |
| Hats, limbs and animations a preview's host delivers late | join the character as they come. A player's own character plays meanwhile; any other call that dresses a figure waits. The place's avatar rules follow every group that joins (accessory limits measured on the new body, the collider, the animations). ApplyDescriptionFinished and CharacterAppearanceLoaded fire once everything is on, or 20 s after the last file was asked for | roblox-editor |
| Classic clothing | Shirt / Pants templates 585 × 559 px with the documented torso and limb regions on the body boxes; pants drawn under the shirt; T-shirt (ShirtGraphic) on the torso front. The template's empty gutters take the nearest region's edge (`TEMPLATE_GUTTER_FILL` 4 texels) before filtering, so no body-coloured line shows along an R6 limb's edges. Clothing leaves out the body faces a layered garment hides, as the body does | Roblox docs (classic clothing template); Roblox's own picture of shirt 607785314 has no such lines |
| Failed or unsupported | Output warning, part keeps its plain look; retried after signing in | chosen |

## Shortcuts

| Action | Key | Source |
|---|---|---|
| Select / Move / Scale / Rotate tool | Ctrl+1 / Ctrl+2 / Ctrl+3 / Ctrl+4 | estimated |
| Undo / Redo | Ctrl+Z / Ctrl+Y (also Ctrl+Shift+Z) | request (undo/redo) |
| Copy / Cut / Paste / Paste into | Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+Shift+V | request (copy/paste) |
| Duplicate | Ctrl+D (in place) | request; placement estimated |
| Delete | Delete | estimated |
| Group / Ungroup | Ctrl+G / Ctrl+U | estimated |
| Rename | F2 or double-click in Explorer | request (rename) |
| Focus selection | F | estimated |
| Insert object | Ctrl+I | estimated |
| New / Open / Save / Save as | Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Shift+S | estimated |
| Multi-select | Ctrl or Shift click (viewport), Ctrl toggle / Shift range (Explorer), drag box | request (multi-select) |

## Part size limits

| Write | Size in studs | Behaviour |
|---|---|---|
| BasePart.Size | Each axis independently from 0.001 through 2048, inclusive | Both spellings of Size and MeshPart use the same limits. A non-finite component rejects the entire write. |
| TrussPart.Size | Two axes equal 2, the third at most 512 | A valid cross section allows lengths down to 0.001. Otherwise clamp to 2–512 and keep the longest axis, preferring X then Y then Z on ties. |
| BasePart:Resize | Same setter limits | Move the center by half the requested change before clamping the size. |

The 0.05 floor applies to physics geometry. Studio's Scale tool uses 2–512
for one truss and 0.001–2048 otherwise. Uniform scaling uses the smallest
and largest affected part dimensions to bound a shared factor. A selection
can span more than 2048 studs. A drag may always keep its starting size.

## New objects and the starter place

| Value | Number | Source |
|---|---|---|
| New block part size | 4 × 1.2 × 2 studs | Roblox Studio: Instance.new("Part").Size |
| New sphere / cylinder size | 2 × 2 × 2 studs | estimated |
| New part colour | RGB 163, 162, 165 | rbx_reflection_database default for Part.Color |
| New part material | Plastic (256) | rbx_reflection_database default |
| New parts anchored | yes | estimated |
| Baseplate | 512 × 20 × 512 studs, top at y = 0, RGB 99, 95, 98, locked | estimated |
| SpawnLocation | 12 × 1 × 12 studs at (0, 0.5, 0) | estimated |
| Ground grid | 4-stud lines, every 4th brighter, ±256 studs | estimated |

## Lighting (used when the place's Lighting service has no value)

| Value | Number | Source |
|---|---|---|
| ClockTime | 14 | estimated |
| Brightness | 2 | estimated |
| GeographicLatitude | 41.733° | estimated |
| Ambient | RGB 70, 70, 70 | estimated |
| OutdoorAmbient | RGB 128, 128, 128 | estimated |
| Neon / SmoothPlastic / Glass / ForceField | see the model below | enum numbers from rbx_reflection_database |

## Lighting model (measured against Studio)

Every number here was measured in Roblox Studio
(Technology Future, an 863×675 view from (4, 9, 22) toward (4, 2, 0), FOV 70,
test places in /tmp/rs-light/places), reading screenshot pixels with
/tmp/rs-light/sample.py, or read from Studio's own shader pack (glsl3 / Vulkan
"RBXS" packs in the Studio folder; Globals constant buffer CB0[13..31]:
AmbientColor, SkyAmbient, Lamp0Color/Dir, FogParams, FogColor, Exposure,
LightConfig, SkyGradient/Env scales). "Display" values are 0–255 screen
levels; "linear" is light before the tone curve.

| Value | Number | Source |
|---|---|---|
| Colour to linear | channel² (gamma 2.0) for part colours, light colours, Ambient, skybox texels | Studio shaders (sqrt on output, squaring on input); fits all scenes below |
| Display conversion | For each exposed linear channel x ≥ 0, return x(ax+b) / (x(ax+c)+d) × e directly in display space, then apply colour correction | Studio 0.748 ImageProcessFXCompositionLinearFS and ImageProcessBlurFXCompositionLinearFS, as recorded in `postfx.wgsl` |
| Default tone curve | a 0.3, b 0.4, c 0.38, d 0.12, e 1 | `postfx.wgsl` and `mech::TONE_CURVE_DEFAULT`. The earlier screenshot fit below used different coefficients. |
| Retro tone curve | a 0.88, b 0.16, c 1.34, d 0.028, e 2.18 | `postfx.wgsl`, selected by `lighting::globals` for Retro or Compatibility with a saved Technology |
| ExposureCompensation | light × 2^E | Exposure 1/2/3 screenshots |
| Sun | 0.5 × Brightness × N·L, white at every ClockTime | 5 clock times, Brightness 0.5–4 (calib.json, calib2.json): front face 149 at 6:30, 7:45, 10:00 and 17:00 |
| ColorShift_Top | tints the sun by its hue only (averaged to 1); black/grey/white change nothing | calib2 clock14shift; ColorShift_Bottom has no effect (clock14shiftbot) |
| Sun direction | (cos θ cos φ, sin θ cos φ, sin φ), θ = (ClockTime − 6)·15°, φ = latitude − 23.5°; ClockTime first clamped to [0, 24] and cut to whole seconds | Lighting:GetSunDirection at 5 clock times, error < 0.001; cached at Lighting |
| Ambient / OutdoorAmbient | Ambient² + max(Outdoor² − Ambient², 0) × sky visibility (outdoors: the larger of the two), at night too | calib.json; future_night side face 130 vs 132 |
| Sky visibility (roblox-editor) | 0 under a roof: highest underside of mostly-opaque parts over each 4-stud cell, 128² cells around the camera | roblox-editor approximation of Studio's 4-stud lighting voxels |
| Sun shadows | 2048² shadow map, ±128 studs around the view, 3×3 filter | roblox-editor; Studio's edge is slightly softer (future_day base_shadow 29 vs 30) |
| Cloud textures when Studio files are unavailable | Normalize the generated field and detail to the measured means and standard deviations, 0.573 ± 0.113 and 0.272 ± 0.085. The field is made of rounded cells inside larger ones that keep their place through the layer. Correlation of slice 4 with slices 12, 20 and 28 is 0.69, 0.48 and 0.28 in the original. Normalize flow to RMS length 0.117. The same shader applies Clouds.Cover² to both sources. | Studio cloud field, detail and advection samples. The procedural shapes are estimates. |
| Clouds by graphics level | Drawn at every level: 18 samples along a ray from level 11, 12 from 7 to 10, 8 below. | 18 from Studio at its top levels. The lower counts are ours, chosen by the picture. Roblox announced clouds for desktop and mobile "with good performance scaling" (devforum.roblox.com/t/869476) and names no level below which they stop. An earlier note here said that Studio draws them only above level 10, without a recorded measurement: open until compared with Studio at a low level. |
| Realistic lights at reduced shading detail | Use the same 110 studs² falloff and squared cone response as the clustered shader. Each 2 × 2 × 2 set of grid voxels stores the mean direction toward the contributing lamps, weighted by unfiltered visible light. | Directional approximation to the per-light diffuse and specular response. Soft lighting retains its original radiance. |
| Local lights (LightingStyle Realistic) | Color² × Brightness × 1.06 × window × 110/(110 + x²) × N·L, x = clamp(d, 0.7R, R) − 0.7R, window = 2t³ − 3t² + 1, t = x / 0.3R | 5 PointLight profiles (B 0.5–2, R 20–40, height 4–8), RMS ~3 levels (lightcal.json, fit_light3.py) |
| Local light culling | the frame's lights are listed per 24-stud cell in a 24 × 12 × 24-cell box around the camera (a light in every cell its Range, plus a SurfaceLight's face, overlaps); a surface walks only its cell's lights, past the box every light; over 65 536 listings the grid is off for the frame | estimate: roblox-editor's own (Studio's Future lighting clusters its lights; its layout isn't read). A game lobby with 84 lights at 2560 × 1440: the scene pass 23.4 ms of GPU time with every light walked, 3.3 ms with none |
| SpotLight cone | Angle is the full cone: cos cut = cos(Angle/2), strength × sat((cos − cos cut)/(1 − cos cut))² | Future spot 60° at height 10: 97 under it vs 99 predicted, edge at 5.5 studs vs 5.77 (studio_spot60.png); a Light1-like spot (studio_spot2.png) |
| Lights in Attachments | at the attachment's world CFrame, Face relative to it (Front = LookVector) | studio_spot2 (Attachment spot) matches |
| LightingStyle Soft: point lights | no N·L (a ball reads 224 all round), 0.98 × Brightness on a plateau, fade from 0.6 Range to max(Range, 8) + 1, short lights weaker (0.13 at Range 4, 0.49 at 8, 0.87 at 12, 1 from 20) | softcal2/3.json, ball_soft.json; Place A lobby uses Soft (from round 11: see LightingStyle default) |
| LightingStyle Soft: spot lights | no N·L, edge blurred −2/+4 studs, strength × min(1, cone cross-section / 800 studs²) | softcal2/3.json (spot 30–120°, height 5–20); approximate (lobby red spots read about half as bright as Studio's) |
| LightingStyle default | When the place doesn't save LightingStyle it follows Technology: Legacy / Voxel / Compatibility, or no Technology at all, → Soft; ShadowMap / Future → Realistic. PrioritizeLightingQuality follows (on for ShadowMap and Future). Sun shadow maps then follow the stored LightingStyle and PrioritizeLightingQuality, not the saved Technology: Realistic, or Soft with PrioritizeLightingQuality (the old ShadowMap); Soft without it draws as Voxel (devforum 3401512), whose only difference is the softer sun shadow from the light grid (see "Soft and metal"). Stored into the place on open (`doc::ensure_services`), so scripts read what is drawn; new places save Technology Future (Studio's Baseplate) | tools/fidelity: Place A saves neither and Studio reads Soft, PrioritizeLightingQuality false; the control place (Future) reads Realistic, true; future_day/night (Future) N·L shading. (Round 10 drew Place A Realistic: its chapel read at 25–35 % of Studio's brightness.) |
| EnvironmentDiffuseScale | skybox irradiance (cosine-weighted, texels²) × scale | envd1: within 7 levels with no tuning; Future = ShadowMap (studio_envd1 / studioF_envd1; the pictures and their settings are lost). Checked again 2026-12-23 against two of Roblox's own Studio pictures (creator-docs `modeling/solid-modeling/Union-Before.png`, `SmoothingAngle-45.png`; lighting, sky and floor colour not stated): a pale floor in sun shadow is 68–76, 113–120, 178–181 there and 74, 123, 158 in roblox-editor (Brightness 3, ambients 70, scale 1, 14:30, default sky, floor 192 chosen to fit), in the sun 210–212, 217–218, 229–230 against 209, 218, 225: blue shade outdoors is Studio's own look. Surfaces facing sideways or down are not compared |
| Sky by time of day | full by day; dusk (sun 0.54 below) = day × (0.051, 0.032, 0.049); black at 00:00 | studio_envd_night (sky (10,14,27)), future_night (sky 0) |
| Default skybox | PlatformContent/pc/textures/sky/sky512_{bk,dn,ft,lf,rt,up}.tex (DDS), placed as any Sky's faces (next row) | Studio folder; sky top 137 vs 134, horizon 163 vs 161 |
| Skybox faces | looking +X Lf, −X Rt, +Y Up, −Y Dn, +Z Bk, −Z Ft; side faces read unmirrored from inside, image top up; Up / Dn as `viewport.rs prepare_sky` turns them; texels² with no scale by day | `skydiag` (below): 14 views within 1.4–2.2 levels |
| SkyboxOrientation | turns the whole sky: drawn(d) = sky(R⁻¹·d), R = Rz·Rx·Ry, each Roblox's rotation by that axis's degrees (not CFrame.fromOrientation's Y·X·Z) | `skydiag` orientations: 49–69 → 3.3–3.7 levels |
| Glass | lit colour × (1 − F) + sky(reflected) × F × mix(0.5, 1, colour), F = (1 − cos)^3.5; reflects even with EnvironmentSpecularScale 0 | glass_dark/glass_day cubes (Future and ShadowMap identical), largest error 23 at grazing |
| Neon | colour × 4, unlit (full channel → 255) | future_day neon (0, 255, 0) |
| Material darkening (Future) | per Material, linear: Wood 0.785, WoodPlanks 0.68, Marble 0.6, Basalt 0.36, Slate 0.56, CrackedLava 0.09, Concrete 0.66, Limestone 0.83, Granite 0.2, Pavement 0.31, Brick 0.62, Pebble 0.66, Cobblestone 0.61, Rock 0.36, Sandstone 0.44, CorrodedMetal (0.38, 0.22, 0.14), DiamondPlate 0.43, Foil 0.99, Metal 0.6, Grass 0.4, LeafyGrass 0.21, Sand 0.74, Fabric 0.17, Snow 0.73, Mud 0.26, Ground 0.2, Asphalt 0.23, Salt 0.74, Ice 0.99, Glacier 0.79, Cardboard 0.43, Carpet 0.64, CeramicTiles 0.87, ClayRoofTiles 0.36, RoofShingles 0.48, Leather 0.77, Plaster 0.74, Rubber 0.66 (full table in mech::material_albedo) | white cubes per Material vs SmoothPlastic, top and front agree within 0.01 (matcal.json) |
| MeshPart TextureID / SpecialMesh or FileMesh TextureId | A nonempty mesh texture selects lit FlatOpaque or FlatTransparent even on Neon and Glass. ForceField uses the image as a mask. An active SurfaceAppearance takes precedence. For ordinary meshes, texel RGB covers the part. Below 0.01 effective transparency the renderer ignores image alpha. At or above 0.01 it multiplies image alpha by part opacity. | Studio 0.750.0.7502041. In float32, 1 − (1 − Transparency) × (1 − LocalTransparencyModifier) rounds just below the threshold for a single 0.01 input. Studio quads were opaque at 0.01 and blended at 0.010001. |
| Decal / Texture UVScale, UVOffset, Rotation, ZIndex, LocalTransparencyModifier | image coordinates × UVScale + UVOffset (after a Texture's tiles), then turned Rotation degrees clockwise about the image's middle; a Decal's edge texels stretch over the rest of its face, a Texture repeats; lower ZIndex draws first, equal ones in tree order; opacity (1 − Transparency) × (1 − LocalTransparencyModifier) | Roblox's documentation, not measured against Studio (`checks/render-parity/decals.luau`). Stretched edges: Roblox staff call them by design (devforum 4583944). The middle as the pivot, and turning after the scale, are estimates: the documentation names neither. |
| SurfaceAppearance AlphaMode | Overlay: mix(Color × vertex colour, texel × SA Color, texel alpha), transparent texels show Color, at any Transparency; Transparency: texel × SA Color, blended by texel alpha × (1 − Transparency) at any Transparency, never cut out (alpha 0.5 draws half, 0.31 faintly, on an opaque part); TintMask: mix(texel, texel × SA Color, alpha), opaque; Opaque: texel × SA Color, the alpha taken as 1. All mixed raw, then squared | Studio 0.747 quads (checks/sa-color) and its SurfaceAppearance fragment shader; Opaque from Roblox's documentation only; superseded the 2026-11-13 "cut out below about half" reading |
| SurfaceAppearance.Color | multiplies the raw ColorMap texel before squaring (0.5 on a white map = a 128 texel), clamped to 0..1 per channel on write (Color3.new(2, 1.5, -1) reads back 1, 1, 0), default white; per-instance data (no texture or mesh work when a script changes it); no ColorMap = no effect (TextureID and Color untinted); skinned MeshParts alike | Studio 0.747, checks/sa-color/check.py |
| Mesh vertex colours | `.mesh` RGBA (40-byte vertices, +36) and OBJ `v x y z r g b [a]` multiply Color, or the texture when there is one (checker × colours), lit as usual; vertex alpha counts only when Transparency > 0 (alpha × vertex alpha), like texel alpha. Interpolated in sRGB, squared per pixel: a 0.2 → 0.8 gradient is 0.5 at its midpoint, not 0.58. Union child colours are one colour per triangle, so the order doesn't show there | Studio part VS `VARYING2 = COLOR0 × instance colour`, FS `(texel × VARYING2)²` (glsl3 pack 0.747); 2026-11-13 Studio: vertex-coloured cube white / textured / Color (255,128,128), quads with two alpha-0 corners at Transparency 0 / 0.02 / 0.5; 2026-11-14 Studio EditableMesh gradient quad, midpoint 53.6 vs solid 0.502 54.0 / 0.584 69.7 (checks/mesh-colour-alpha) |
| SurfaceAppearance emission | ColorMap × EmissiveMask × EmissiveTint² × EmissiveStrength, unlit | lobby stained glass (strength 2.2) stays lit with every light off |
| SurfaceAppearance surface controls (Dec 2026) | Roughness (default 0.5) / Metalness (0) where the RoughnessMap / MetalnessMap is absent; RoughnessScale / MetalnessScale (1) multiply the maps, clamped to 1; SpecularWeight (1) scales the sky, sun and local-light highlights, the diffuse keeping their share (dielectrics keep their colour, metals darken). Only when one differs from its default: a SurfaceAppearance at the defaults draws as before (a map-less one keeps Plastic's 0.6 roughness rather than 0.5). Instance data, like Color. Drawn only where the SurfaceAppearance is (ColorMap, maps or emissive mask) | devforum 5027583 (Early Access). Not measured in Studio: the documented rules |
| Local surface reflections (player, opt in) | `Workspace.NexaSurfaceReflections = true` requests a single screen ray on opaque surfaces. 8 steps within the visible screen and stored depth range, 2.5% depth tolerance, fading to the filtered environment by roughness 0.52. Discard the previous view on a scene rebuild, target replacement, capture cut, camera change, 8 studs, 45° or 1.5× zoom. Slow draws and paused views retain compatible history. | Estimates for the player's extension (`REFLECTION_*`). Reuses the previous half-resolution AO inputs, with the same depth range and scene encoding. A cone wider than 1.6% of the picture height fades back to the probe. |
| Rain on opaque parts and terrain | Rain uses `Workspace.Wet` (0.58 fallback), sky visibility and slope. Wet grain mixes at most 0.28 × wetness², with 20% of that response at normal incidence. Coverage reaches full pool at 0.58. Water absorbs up to 48% of the substrate light at full coverage. | Player estimates. The film keeps the material’s normal variation and uses a roughness of 0.21–0.31 before projection. Local lights and the direct sun highlight use the same partly levelled normal and finite GGX roughness on parts and high-detail terrain. Their highlights survive the film blend. Low-detail terrain retains its diffuse sun. Low detail and Soft lighting use the dominant unshadowed lamp. These highlights and the filtered environment persist without screen history. |
| Local lamps on wet grain | A thin film stretches the GGX highlight up to 2.2× along the plane of incidence, reducing its peak by the same factor. The stretch vanishes at normal incidence and in full pools. | The maximum follows the builder’s Mirror client. The angular and depth response are player estimates. |
| SurfaceAppearance coat (Dec 2026) | CoatWeight (0) mixes in a clear layer (F0 0.04, roughness CoatRoughness, default 0.1) over the lit base: its sky reflection, sun highlight and local-light highlights add on top, the base keeps 1 − weight × the coat's Fresnel, tinted by CoatColor² (white); an emissive mask's glow is under the coat and tinted with it. CoatFlattenNormal (1) blends the coat's normal from the normal-mapped one (0) to the smooth one (1). CoatDarkening (0) darkens and saturates the base: a(1 − K)/(1 − aK), K = darkening × weight × `SA_COAT_DARKENING` (estimate). High quality only (Medium has no specular) | devforum 5027583: the properties and their effect described, no formula; the Fresnel-weighted layering is the usual clearcoat model |
| SurfaceAppearance occlusion (Dec 2026) | OcclusionMapContent's red, by OcclusionStrength (0 to 4, default 1): 1 − (1 − map) × strength on indirect light only (ambient, sky, environment diffuse and reflection), Medium quality and up. MicroOcclusionStrength (0 to 4, default 0) needs a normal map: normal z ^ (strength × `SA_MICRO_OCCLUSION_GAIN`, estimate 1.5) on all light (a 30° bump 0.81 at 1), High and up. Both fade with distance as the normal map does; neither touches Lighting.AmbientOcclusionIntensity. The occlusion map rides in the emissive mask texture's green; none under a TexturePack | devforum 5027583. Not measured in Studio: the documented rules, the micro-occlusion curve is ours |
| SurfaceAppearance map size | NormalMap (R, G), RoughnessMap (B) and MetalnessMap (A) share one texture at the largest of the three maps' sizes, at least 2 × 2, halved until it fits 4096 (`SURFACE_MAPS_MAX_SIDE`) and the renderer's texture side (`texture_max_dim`, our own limits: 512 on low-VRAM GPUs and constrained web GPUs, 256 on phones, and once part textures fill half their budget, a sixteenth of what is left of it per texture); the other maps are resampled to it, averaged when they shrink and bilinear when they grow | Roblox supports textures up to 4096 × 4096 ([texture specifications](https://create.roblox.com/docs/art/modeling/texture-specifications)). Before: the ColorMap's size (else at most 512), maps resized by nearest texel, so a 2K normal map on a 512 ColorMap lost three quarters of its detail and a small roughness map came out blocky |
| Normal map tangent frame | Loaded meshes get a tangent per corner at load (`vertex::tangents`, as MikkTSpace bakes): the direction U grows along, projected on the corner's normal, weighted by the corner's angle and averaged over corners that share position, normal, UV and handedness; the handedness is +1 when V grows along normal × U. Four snorm bytes after the colour (68-byte vertices). The part shader turns it with the part (unit box × Size, then the rotation; a negative texture scale mirrors it); SurfaceAppearance normal maps, and MaterialVariant ones on mesh UVs, bend the normal in that frame; GPU skinning turns it with the bones. Box faces, projected meshes, CPU-skinned poses, EditableMesh and builds without full bindings (WebGL2, PowerVR) take the frame from the screen-space derivatives as before | Before: the frame came from the screen-space UV derivatives, flat per triangle, so a normal map on a low-poly curved mesh bent differently on the two triangles of each quad (a 24 × 12 UV sphere with grooves along U showed the steps) |
| Part textures | mipmapped (averaged in linear), trilinear, 8× anisotropic | lobby floor tiles: aliasing sparkle gone, floor 47 vs 43 |
| Post: ColorCorrection lookup texture | `ColorLutContent`, exactly 1024×32 (release notes 748), an asset or an EditableImage (750), mixed in by `ColorLutIntensity` | size and names published; **estimates**: 32 tiles of 32×32, red to the right, green down, blue from tile to tile, linear between them, applied last to the display colour; the last enabled effect with a texture counts |
| Post: ColorCorrection, Bloom | colour correction after the tone curve; bloom over Threshold, Intensity × spread over Size | Future pack post shader order (HDR → tone curve → 3×4 colour matrix; bloom thresholds on max RGB) |
| Fog | FogStart / FogEnd to FogColor²: visible = clamp(2^((FogEnd − d) / (FogEnd − FogStart)) − 1), d the radial distance: 1 at FogStart, 0 at FogEnd, but not linear between them (half-visible at 41 % of the way, not 50 %). An Atmosphere replaces it only when Lighting also has a Sky; with no Sky, FogStart / FogEnd still apply | **measured 2026-11-14** (checks/fog-linear: panels 20–400 studs, FogStart 50, FogEnd 300, FogColor (200,100,50), no Atmosphere / Atmosphere / Atmosphere + Sky: within 1 level; Atmosphere + Sky within 6). Windows 0.744 Studio (k = 1/(FogEnd − FogStart), FogParams = (k·FogEnd, 0, −k, 1)), part FS `clamp(exp2(FogParams.z·d + FogParams.x) − FogParams.w)`; Atmosphere branch Studio |
| DepthOfField intensity | each side (Near / Far) by its own intensity: below 0.22 one full-resolution CheapBokeh pass, disk radius 1.4 × intensity × CoC² (0.014 of the view height per unit), blended by CoC²: 0.004 is invisible, 0.1 ≈ 1.5 px at 844 px; from 0.22 the reduced chain, radius = intensity × CoC², far resolve a 4 px tent blended by (1.5 CoC)²; near chain ¼ resolution (Studio: ½ for 0.22–0.36 or a view ≤ 540 px high, not modelled) | **measured 2026-11-14** (checks/dof-intensity: black/white edges at 6–400 studs, 3 focus settings × intensities 0–1; within 0.6 px below 0.22, ~1 px above). Windows 0.744: far Studio / near Studio read the intensities, below 0.22 call Studio (× 1.4, Studio → CheapBokehFS); level thresholds 0.36 / 0.5 and heights 540 / 1080 at Studio |
| Not modelled yet | local-light shadows of MeshParts and unions (round 26: built-in parts block Shadows lights), SunRays, specular highlights, MaterialVariants, PBR maps | — |

Place A lobby (chapel) side by side: ambient-only matches (walls 8–9 vs 8–21);
with lights the floor matches (47 vs 43) and walls are lit, but Soft spot
lights stay weaker than Studio's (wall 32 vs 77). Nacht match room: lights
now sit where Place A puts them (Attachment.WorldCFrame was missing).

## Undo

| Value | Number | Source |
|---|---|---|
| Undo history | 500 steps | estimated |
| Merge window for repeated edits of the same property | 700 ms | estimated |

## Performance (measured on og.rbxl, 50 828 parts, 1265×900, Radeon RX 9070 XT)

| Value | Number | Source |
|---|---|---|
| Before this round | Play: 4.8 fps average, 1.3 fps 1% low (208 ms / 789 ms per frame); edit: 201 fps average, 121 fps 1% low | measured with `--bench` |
| After this round | Play: about 200 fps average, 72–77 fps 1% low (5.0 ms / 13.5 ms); edit with the whole place in view, camera turning: 1 157 fps average, 394 fps 1% low | measured with `--bench` (three runs each, empty content folder, not signed in) |
| Change journal | every edit, script write, physics move and replication is journalled per DataModel; the scene, physics and script queries read only what changed (1 000 000 entries kept; a reader 200 000 behind rebuilds) | estimated limits |
| Drawing | one instanced draw per (mesh, texture) per 128-stud cell; anchored, opaque parts and decals live in a static GPU buffer written once (changed slots rewritten in place); moving and see-through parts are uploaded per frame; new parts join the static buffer after 0.5 s without more new parts (or at 4 096 waiting) | estimated |
| Culling | per cell: frustum test on the cell's box; parts whose bounding sphere covers less than 1 pixel are skipped (cells keep parts sorted by size, so the cut is one search); a conservative CPU occlusion buffer of this frame's camera (`occlusion.rs`: large opaque boxes drawn inside their parts, tested outside each cell's box) drops cells wholly behind them, so a cell revealed by a camera move is drawn that frame. `ROBLOX_EDITOR_CULL_OFF=occlusion,frustum,lod,distance` (or `all`; `ROBLOX_EDITOR_CULL_OFF_FILE` read each frame) switches stages off for diagnosis | estimated; Studio 0.748 culls each view on its own camera too (`MainView::cullJob`, software occlusion queried in the same frame: `swOccImpl_runQuery`, `recordTimeWaitingOnQuery`) |
| Depth | reverse-Z float depth; each part gets a fixed nudge of 0–15 × 4·10⁻⁷ of its depth so exactly coplanar faces of two parts always resolve the same way (no flicker) | estimated |
| Explorer | rows rebuilt only when the tree, names, expansion or filter change; only visible rows are drawn | estimated |
| Malicious scripts | scripts named like the classic free-model "Virus" don't run: "Script X detected as malicious.  Script will not run." | Roblox Studio (offline Studio) Output on og.rbxl |
| Unpublished DataStores | GetDataStore errors "You must publish this place to the web to access DataStore." while PlaceId is 0 | Roblox Studio (offline Studio) Output on og.rbxl |
| Offline DataStores (website preview, Nexa player) | GetDataStore gives a test copy: budgets of the live stores, a new version for a key only when the UTC hour changes, values kept for the life of the process | creator docs, "Data stores": versioning, limits, error codes. The test copy itself is ours |
| Offline purchase prompts | sell "Test product ID" for 0 Robux, with receipts and finished events | ours, after Studio's test purchases (creator docs, "Developer products", testing) |
| Local asset store | asset ids load from ~/.local/share/roblox-editor/assets/<id>[.ext] (ROBLOX_EDITOR_LOCAL_ASSETS) before downloading, read only | person's request (offline Studio serves its assets from there) |
| Offline model versions | With `ROBLOX_EDITOR_OFFLINE=1` and a local asset folder (`ROBLOX_EDITOR_LOCAL_ASSETS`), `LoadAssetVersion` reads `versioned/<version-id>.rbxm`. For `GetLatestAssetVersionAsync`, put the decimal version id in `versioned/<asset-id>.latest`. Missing entries fail offline; ordinary asset files are never used as versions. | Native, read-only snapshots for offline Play. Use only trusted models; they can contain scripts. |
| ProceduralModel generation | due models run their generator module at the start of a frame, outer models first, for at most 4 ms; `params:Pause()` or the next model then waits a frame. A new model is 12 × 12 × 12 studs. A failed one shows a red, see-through box of its size | [Procedural models](https://create.roblox.com/docs/parts/procedural-models); the 4 ms and the look of the box are estimated |
| Script budget | each side resumes waiting scripts for at most 6 ms per frame; the rest resume next frame; a single resume over 3 s errors with the script and line | estimated |
| Replication | physics movement is copied without Changed events (as in Roblox); property ops are de-duplicated per frame; removals walk only the removed subtree | Roblox docs (Changed doesn't fire for physics); rest estimated |
| Nexa standalone preview | Native and browser players target up to `NEXA_PREVIEW_FPS` 240 frames per second. Vsync, browser animation frames and rendering cost can lower the actual rate. Simulation and recording clocks remain independent. | person's request |
| Self-test perf check | opens og.rbxl (or ROBLOX_EDITOR_PERF_PLACE), Play for 10 s after a 3 s warm-up, records average and 1% low; passes at ≥ 60 fps average | person's request |
| Asset work | texture decodes (all sizes), mesh parses, skinned mesh bases, clothing / SurfaceAppearance composites and animation clip decodes run on worker threads (`asset-work-N`: half the cores, 1 to 4, `ASSET_WORK_THREADS`); the viewport only uploads finished results. A part waiting on its mesh is not drawn; one waiting on a composite is drawn without it; a track whose clip is decoding has Length 0 | Roblox decodes and parses on `TaskScheduler::submitAsyncTask` tasks and uploads on the render thread (Studio's code: `MeshManager2::onMeshContentReceived`, `TextureManager2::processPendingImages`) and loads clips asynchronously; Roblox composites clothing on the GPU, here it stays the CPU composite |
| Visible static draws | Adjacent visible opaque or cutout ranges with matching mesh, texture, shader and LOD can share one draw across cells or hidden slots. The sun shadows separately group only the casters selected per cascade (opaque shadows ignore texture, cutouts retain it). Limit extra uploads for the scene and for all four cascades together to 4,096 instances each per frame (`STATIC_PACK_INSTANCES`) and 4 KiB on average per draw saved (`STATIC_PACK_BYTES_PER_DRAW`). | Estimated limits for upload traffic. Visibility and instance order stay the same. |
| Planar view workspace | Desktop can retain one shared depth and color workspace of up to 65,536 pixels for a gap of up to 100 ms between panes (`PLANAR_IDLE_PIXELS`, `PLANAR_IDLE_MS`). Views and their registered images retire immediately. The next draw releases the workspace on expiry, memory pressure or incompatible dimensions. | A turn through a street in Play dropped the last view for a few frames and recreated 11 workspaces from 1 × 64 through 512 × 128. At 4× MSAA, the largest costs 3.5 MiB. The grace time is an estimate. |
| Surface detail reuse | The world and its ViewportFrames share the largest requested footprint. Reclaim the least recently needed levels first. Normally reclaim at half the texture budget plus up to 64 MiB (`SURFACE_REUSE_BYTES`), leaving at least 64 MiB or half the budget on smaller devices. Aim to free another tenth of the budget. | Estimated space for three 2048 × 2048 RGBA maps with mip chains. |
| Surface working set | When the budget covers 256 MiB (`SURFACE_WORKING_SET_BYTES`) and every visible surface fits, allow at least 240 MiB before trimming. This leaves one frame of uploads in that space. When this moves the threshold up, release one more frame of uploads on each trim. A close-up limited by memory or a reported allocation failure restores normal reclamation. Each upload still observes the hard limit. | In a 60 Hz walk past shop windows under a 256 MiB budget, detail reductions fell from 94 to 40. Requests for the top level of one 2048 × 2048 surface fell from five to three. No upload was forced to a lower resolution. |
| Preview canvas | Keep the existing 16 ms frame queue window (`PREVIEW_QUEUE_MS`). If graphics completions lag, defer the canvas after two consecutive intervals with missed refreshes longer than that window (`PREVIEW_BLOCKED_REFRESHES`). | Estimated. A 43 FPS device gave the same throughput at 16 and 100 ms with 73 and 162 ms response times. Waiting for each delayed queue notification twice turned a 5.8 ms median picture into 34 ms under a 175 Hz test clock with a 12 ms notification delay. |
| Surface requests | In a browser without shared memory, check the existing asset work time slice after every 1 MiB of a surface file (`SURFACE_TRANSFER_BYTES`). | Estimated slice size. A synchronous structured clone of one set took up to 11 ms in a preview with 4096-square maps. |
| WebGL surface uploads | Split RGBA8 transfers of 4 MiB or more (`WEBGL_TEXTURE_SPLIT_BYTES`) into whole rows of up to 256 KiB (`WEBGL_TEXTURE_STRIP_BYTES`). All streamed surface maps share the 8 MiB allowance per update (`WEBGL_TEXTURE_FRAME_BYTES`). The previous mip stays visible until the next is complete. Synchronous loads finish immediately. | Three 1024² maps including their smaller levels can fill 16 MiB together. On an RTX 5090 with WebGL2, two walks went from 15 updates above 8 MiB each to zero. The 95th percentile of updates with uploads fell from 25–31 ms to 12–14 ms. |
| Surface texture staging | Desktop Vulkan reuses up to two 16 MiB mapped buffers per renderer for aligned mip transfers of at least 1 MiB (`SURFACE_STAGING_SLOTS`, `TEXTURE_UPLOAD_BUDGET_BYTES`, `SURFACE_STAGING_MIN_BYTES`). Small transfers, low-memory devices, other backends and busy buffers use queue writes. The existing per-frame byte limit and finest complete mip still apply. | Estimated limits. In an RTX 5090 walking test, individual 4 MiB queue writes took up to 49 ms. The pool bounds retained staging memory to 32 MiB and releases it on place reset. |
| Mesh upload budget | 8 MB of parsed mesh data or 3 ms per frame (`MESH_UPLOAD_BUDGET_BYTES`, `MESH_UPLOAD_BUDGET_MS`); the rest uploads next frame (textures keep 6 ms / 16 MB) | estimated (Roblox's render thread: 128 MiB / 500 ms per call, `DFInt::RenderMeshBulkUpload*`; textures 4 ms, `FInt::RenderTextureProcessingBudgetMilliseconds`) |
| Material layer budget | one material pack a frame goes into the material texture arrays (its 14 MB of maps, and the arrays' growth when full: `MATERIAL_LAYERS_PER_FRAME`); parts waiting on another pack try again next frame | estimated; measured: a streamed area's packs all uploaded in one frame, 13 s growing the arrays and 4.6 s uploading on a busy laptop |
| Audio decode budget | an AudioPlayer whose asset is already downloaded decodes on the game thread, ready in the frame it is parented, while that frame's decodes there total at most 64 KB of compressed audio (`AUDIO_SYNC_DECODE_BYTES`); larger or later ones decode on the audio decode workers and are ready a few frames later (IsReady false, TimeLength 0 meanwhile). `--fixed-dt` keeps decoding files under 2 MB at once | Roblox hands every AudioPlayer load off and returns; the number is an estimate (mp3s decoded here at 5–14 MB/s: a streamed AudioPlayer's 1–2 MB mp3 took 150–200 ms on the game thread) |
| New parts' physics | a batch of parts (a streamed region, a cloned map) is built in time proportional to its own parts: the fixed parts it is welded to keep their colliders, and an assembly that is rebuilt drops its body whole. A MeshPart's or union's convex pieces and an anchored mesh's interim triangles are made once per mesh at unit size; each part size is a stretched copy | Studio inserts each primitive on its own; measured: a 1,900-MeshPart streamed batch spent 230 ms making hulls per part size |
| Frame budgets (Play) | the viewport resolves changed parts' draws for at most 4 ms a frame (a tenth of the frame, at most 50 ms, where frames take longer than 40 ms), nearest the camera first, the rest on later frames, a whole new scene too (`DRAW_SYNC_BUDGET_MS`, `DRAW_SYNC_BUDGET_SHARE`, `DRAW_SYNC_BUDGET_MAX_MS`; the editor resolves a whole new scene at once); of the parts put off, the nearest `DRAW_SYNC_WINDOW` (2048) are considered each frame, the 256 nearest others that are not fully drawn yet and the 256 that wait longest (`DRAW_SYNC_OLDEST`); each group gets a third of the time and begins every third frame, and what begins a frame gets one part however long it takes, so everything gets its turn however much changes near the camera. A new pose of a skinned mesh is no such change: it is drawn the same frame. A part waiting on its mesh or textures is resolved again only when one of them can get further (downloaded, parsed, decoded, failed). Meshes are parsed and laid out for the GPU (corners shared through an index) on the asset workers; the frame only copies them. An Animator step parses new clips until 4 ms are spent, the other tracks load the next step with Length 0 meanwhile (`ANIM_LOAD_BUDGET_MS`) | Roblox updates changed parts within `FIntGfxPartInvalidationBudgetMs` = 4 a frame [verified: matches Roblox]; Roblox loads clips asynchronously (Length 0 until loaded) and uploads textures under a 4 ms budget. The window, the longest waiting, the share of long frames and the clip budget are estimates |
| Static batches | anchored opaque parts are kept per 128-stud cell (`RENDER_CELL`). Each location has separate regions for items with and without shadow casters, allocated on demand. This lets reflections stream in without moving the slots of nearby casters. Each region is sorted by (pass, mesh/texture, size) and drawn in (pass, mesh/texture, cell) order. A shadow caster whose transform changes, even very slightly, draws with moving objects until it settles so the surrounding depth stays cached. A new part is drawn per frame until its cell is rebuilt: `STATIC_SETTLE_S` after the cell's first waiting part (or at `PENDING_MAX` waiting); a cell with `STATIC_COMPACT_MIN` and a quarter of its slots left by removed parts is rebuilt too. Cells are rebuilt nearest the camera first: the frame snapshots and writes them for at most `STATIC_CELL_BUDGET_MS` (2 ms), and the static-cells worker sorts them (at most `STATIC_CELL_BUILDS` at once) | Roblox updates changed parts within `FIntGfxPartInvalidationBudgetMs` = 4 a frame, by cluster [verified: matches Roblox]; measured: the whole-scene rebuild this replaces took 20–80 ms every 3 s while a streamed map arrived. The numbers are estimates |
| Other characters' poses (Play client) | a rig another peer simulates is posed from its joints every n-th frame by Roblox's animation LOD: its proportion is its squared camera distance against 100 and 200 studs (`ANIM_LOD_DISTANCE`: d²/100² inside 100, then 1 + (d² − 100²)/(200² − 100²)); in view the smaller of that and the same ramp over 1/coverage − 1 of its rest-pose bounding sphere against 1000 and 10000 (`ANIM_LOD_INVERSE_VISIBILITY`); out of view (beyond √10 studs, `ANIM_LOD_OUTSIDE_VIEW_DIST2`) it is 2. A proportion p (clamped 0..3) poses it every ⌊(p − 1)/2 · 8⌋ frames (`ANIM_LOD_MAX_FRAMES_TO_SKIP`), every frame below 2: a character in view every frame to ~350 studs on a 16:9 screen, out of view every 4th. The peer's own character, the server's rigs (Roblox's server throttles no Animator) and fixed-step runs are posed every frame. The rigs posed in a frame are solved on the shared worker threads (`pool.rs`) when there are at least 8 (`POSE_PARALLEL_MIN_RIGS`), their writes applied in rig order | the LOD matches Roblox (its AnimationLodDistanceMaxLod0/1, AnimationLodInverseVisibilityMinLod0/1, AnimationLodOutsideFrustumDistanceMaxLod0 and AnimationLodThrottleMaxFramesToSkip fast flags), except its up-to-±3 adjustment of the proportion when animation runs over its time budget, not modelled (0 here); Roblox steps Animators in a parallel-for; the thread numbers are estimates |
| Moves | a part's CFrame change is a transform write; the parts skinned to it or wearing garments fitted over it are posed again in the mesh slots they already use, not re-read. Physics / replication state (NetworkIsSleeping, Velocity, CanCollide, …) re-reads nothing | measured: a count of re-read reasons (every clothed R15 body part was re-read when a sibling moved) |
| Sun shadow casters | culled by each cascade's own volume (its box reaching `SUN_CASCADE_CASTER_DEPTH` toward the sun) and by size in its texels, never by the camera's own culling: a moving part out of view, past the draw distance or too small on screen still casts into the cascades it reaches, when its shadow (its sphere swept `SUN_SHADOW_SWEEP` 2000 studs the way the light travels) reaches the view. Smallest caster radius: `0.5 × max(0.05, 8 + (2 − 8) × level / 21)` texels of Studio's tile for the cascade (`SUN_CASCADE_TILES`; the smaller tiles of our lower levels don't raise it), level 21 when not automatic. Static cells keep their camera-distance trim (`SHADOW_LOD_SCALE`) | Studio 0.748: `ShadowCascadeDispatchView::cullJob` queries the octree with the cascade's light frustum (`Frustum::expandCameraWithBorderAndExtendDepth`) and `shouldVisitNode` tests each node swept 2000 studs along the light against the camera's planes; `FrameRateManager::getCullPixelsOverTargetHeightShadowMap(chart)` = max(0.05, lerp(CullPixelsShadowMapLow 8, High 2, level / 21)) / chart size; the halving into a radius is estimated |
| Near sun shadow reuse | On devices that cache the nearest map, extend its tile by one cell of the existing grid (`1 / SUN_CASCADE_SNAP` of its width, half on each side). A 384 px tile gets 24 extra texels per edge. Cache the first draw of each such tile so a second camera step inside its margin can reuse the depth right away. The receiver sphere follows the camera. The projection stays put while it contains that sphere plus its filter, preserving texel density and caster size limits. Extremely wide views that exceed the available depth range keep the original projection. | Renderer optimization. Checked against a full redraw with moving and skinned casters. |
| Sun shadow maps on the website and phones | the atlas is 2 times (phones in the browser: 4 times) smaller across than on a computer's own player, to save memory; the nearest cascade's tile is only half as much smaller (`Cascade::on_larger_tile`), so that at the computer setting it has Studio's 384 texels | the shade of a hat's brim on a face at 4 studs, against the full atlas: 0.05 % of the picture's pixels more than 10 levels off, 2.17 % without the larger tile; phone setting 2.17 % and 3.23 % |
| Local light shadow casters | each shadowed light draws the static cells and the moving parts (in view or not) within its range, cut to each face's frustum and to casters of at least `0.5 × max(0.05, 8 + (2 − 8) × level / 21)` texels of radius in a `LSHADOW_FACE` face | Studio 0.748 culls a light's casters by the light's frustums (`ShadowFrustumDispatchView::cullJob`) and by projected size (`getCullPixelsOverTargetHeightShadowMap(chart height)` in `ShadowFrustumDispatchView::reset`) |
| Local light shadow updates | a face keeps its static casters in a cache, redrawn only when the light or the static scene it sees changes; its moving casters are drawn over a copy of that cache, and only when the ones in that face change (a skinned mesh counts as changed every frame). At most `LSHADOW_UPDATES_MIN` 2 to `LSHADOW_UPDATES_MAX` 8 lights a frame (linear in level / 21; 8 when not automatic) are brought up to date, by camera distance ÷ (frames waited + 1), a tenth of that for a light with nothing drawn; the rest keep their last faces. For new lights and stationary lights rebuilding their static caches the same allowance counts faces, completing the last cube (estimate based on repeated six-face redraws as the first static batches arrive). Immediate captures draw every due face. A light's shadow fades in over `LSHADOW_FADE_IN_S` 0.5 s once first drawn. A light keeps its atlas slot while it stays shadowed | Studio 0.748: per-face Timestamps of sleeping and moving nodes (`ShadowObjectPointNew::updateLegacyRenderNodes`), the sleeping casters' depth cache (`updateStaticObjectDepthCache`), the priority sort and budget (`allocateShadowViewportsAndBuildFrustums`, `getShadowMapUpdatesPerFrame`, FInt `RenderLocalLightUpdatesMin/Max`), `updateFade` (FInt `RenderLocalLightFadeInMs`); the moments are kept instead of depth (estimate) |
| Local light shadow face size | a light's faces are `LSHADOW_FACE` 64 px, or 128 px when Studio's chart for it is 256 px or more (its sphere's radius on screen ÷ half the view height × 300 px, rounded up to 128, 64–384, with Studio's hysteresis of a third of a step) and the atlas stays at most `LSHADOW_ATLAS_USE` 65 % full, nearest lights first; Studio's 128–384 px are halved here to fit a lobby's ~80 lights in a 2048 atlas. A light whose size changes is redrawn whole in its new place | Studio 0.748 `projectLightAndGetShadowMapSize` (from `ShadowObjectPoint/Spot::estimateShadowmapSize`, `getPointSize` 384), FInt `RenderMaxShadowAtlasUsageBeforeDownscale` 650; the halving is an estimate |
| Sun shadows without depth clamp | WebGL2 has the clamp only as an extension wgpu doesn't look for, so there a cascade's depth map reaches `SUN_CASCADE_UNCLAMPED_DEPTH` 8000 studs further toward the sun and the blur pass flattens each texel onto the cascade's near side: a tall caster keeps its shape and its shadow stays attached to it | measured against the clamp on Vulkan: 45 of 921,600 pixels differ by more than 4 levels (moving each vertex to the near side instead: 17,935, the detached shadows it replaces) |
| Local light shadows on OpenGL / WebGL2 | with 16 texture units there is no unit for a second shadow atlas: the lights' faces take `SUN_SHADOW_LIGHT_ROWS` 1024 rows under the sun's cascades, their slots a uniform block of 64 lights. A browser on WebGPU always has the full set of textures | roblox-editor (Studio's sun and lights share one atlas too) |
| Depth prepass | before the opaque parts are shaded, their depth is drawn alone (no colour), 0.1 % of the distance behind the surface (`SCENE_PREPASS_DEPTH_SCALE`, in the vertex shader; a pipeline's constant depth bias left black bands on large ground parts on some GPUs); the opaque draws keep their own depth test (Greater) and write, so they still pick the nearest surface exactly as without the prepass (coplanar ties included), while hidden layers are rejected before shading. Not with the lowest profiles' opaque pipelines (their own vertex shader) or water parts (may discard). Apple GPUs, other recognized mobile tile renderers and GL skip this extra geometry pass. The normal opaque pass still writes depth. See [Apple’s hidden surface removal guidance](https://developer.apple.com/videos/play/wwdc2020/10632/?time=1303). | Studio 0.747 has a `DepthPrePass` GPU scope and `DefaultDepthFS`; the distance is estimated. Measured: a game lobby with 81 lights at 2560×1440, opaque scene 7.60 → 6.23 ms GPU, same picture |
| Local light lists | three nested cascades. The near grid has `LIGHT_CELL_DIMS` 24×12×24 cells of up to `LIGHT_CELL_STUDS` 24 studs each. For compact groups, halve the edge while the padded light spheres fit and their enclosing cubes need at most one listing per cell on average (an estimate to bound upload cost). The next grid uses 160-stud cells (`LIGHT_CELL_MID_STUDS`, `LIGHT_CELL_MID_DIMS` 24×12×24 = 3840×1920×3840 studs) for lights whose reach extends past the near box. A far `LIGHT_CELL_FAR_DIMS` 16×8×16 grid fits the world AABB of the remaining lights past the middle grid. Surfaces outside all three cascades walk zero lights (exact). Each cell lists only the lights whose sphere of reach meets it, with a cull record (centre, reach, cone axis and cosine) next to each listing so a surface skips lights out of reach, behind it (point and spot lights: N·L < 0) or outside their cone without reading the light | roblox-editor's own culling (Studio clusters its lights in a froxel grid with cone tests: `FroxelGrid::cullLightsCPU`, `SemiCone`); measured: a game lobby with 81 lights, a pixel walks 14 listed lights of which 7 reach it and 2.7 light it; large open map with 117 lights & distant mountains, prevents out-of-box fallback to unculled per-pixel light walk |
| Dense light lists | Above `MAX_LIGHTS`, try smaller near cells and a middle grid with twice their edge, snapped to the same centre. Fit all remaining lights in the far grid. If the three lists exceed `LIGHT_CELL_MAX_ENTRIES`, retry the conservative grid with a 160-stud middle edge. | The sphere to cube volume ratio (π/6) estimates the work worth trying. Exact cell intersections enforce the storage limit and keep live lamp order. |
| Moving light lists | Moving lamps get `LIGHT_CELL_MOTION_STUDS` (0.25 studs) of extra reach in the cell list. While the current sphere fits, the cached sphere rejects distant surfaces and the shader uses the live lamp for range, facing and cone. Rotating spots keep the facing test. If the expanded list overflows, retry with tight bounds. | Estimated margin for small movements, separate from the rounding margin. It only affects culling work. |
| GPU workers at exit | the player's exit refuses new GPU work on worker threads and waits at most 2 s (`GPU_WORKER_EXIT_WAIT_S`) for the ones running (light-grid uploads, pipeline builds, world-GUI mips) | measured: an exit crashed in the GPU driver under the light grid's `create_buffer` while exit tore the device down; the 2 s bound is estimated |
| Throttled frame rate | while a CoreScript has `RunService:setThrottleFramerateEnabled(true)` (a CoreScript page out of focus), the player draws at most `APP_THROTTLE_FPS` 30 frames a second | estimated: the RobloxPlayer 0.747 binary names an `Is30FpsThrottleEnabled` setting |

## Shapes and meshes on parts

| Value | Setting | Source |
|---|---|---|
| BlockMesh / CylinderMesh | Scale stretches and Offset shifts the drawn shape; CylinderMesh is a vertical (Y) cylinder as tall as the part, its cross section a circle on the lower of the X and Z sizes | Roblox docs (DataModelMesh, CylinderMesh: "always remain a circle"); taken after Scale: estimated; vertical orientation estimated |
| SpecialMesh shapes | Head (vertical cylinder), Torso / Brick (block), Wedge, Sphere (an ellipsoid fitted to Size × Scale), Cylinder (along X, round as a Part's), CornerWedge; Prism / Pyramid / ramps draw as blocks: the docs only name them, no size or orientation is published | Roblox docs (MeshType: Cylinder "identical to a Part with Shape of Cylinder"); the rest estimated |
| Camera.FieldOfViewMode | a resized view keeps the angle the mode names (Vertical, Diagonal, MaxAxis); FieldOfView, always the vertical one, follows it before ViewportSize's Changed fires | Roblox docs (Camera.FieldOfViewMode, FieldOfView); the order against Changed is estimated |
| TextDirection | LeftToRight and RightToLeft set the paragraph direction of the Unicode bidirectional algorithm, Auto takes it from the first strong character; TextXAlignment is unaffected | Roblox docs (TextDirection), UAX #9 |
| HandleAdornment.DoubleSided | on: the back faces draw too, so a translucent adornment shows both sides; off: front faces only | Roblox docs (HandleAdornment.DoubleSided) |
| Rotations | CFrames are squared up (orthonormalised) before drawing, so slightly skewed rotations in old places don't stretch parts | estimated |

## Scripting APIs added this round

| API | Behaviour | Source |
|---|---|---|
| Datatypes | Ray, Region3, Region3int16, Vector3int16, Vector2int16, NumberRange, NumberSequence(+Keypoint), ColorSequence(+Keypoint), Rect, PhysicalProperties, TweenInfo, Random (PCG32), DateTime (UTC), Faces, Axes, RaycastParams, OverlapParams, CatalogSearchParams; typeof gives their names; they convert to and from properties | Roblox docs; Random sequence and tostring formats estimated |
| Legacy spellings | findFirstChild, clone, remove, destroy, getChildren / children, isA, isDescendantOf, getPlayers, playerFromCharacter, breakJoints, makeJoints, move, takeDamage, loadAnimation, addItem, connect / wait on signals, lowercase properties (script.parent, game.workspace, className); globals Game, Workspace, ypcall, Spawn, Delay, ElapsedTime, version(), printidentity, settings(); LoadLibrary errors | Roblox docs (deprecated members); lowercase-property fallback is lenient (estimated) |
| Unset object properties | game.Workspace, workspace.Terrain and other unset object properties give the child of that name | estimated |
| Serialised twins | Humanoid.Health reads Health_XML when the file stores it that way | rbx-dom reflection database |
| ClickDetector | MouseClick / RightMouseClick (player), MouseHoverEnter / MouseHoverLeave; the detector can sit in the part or any Model above it; within MaxActivationDistance (default 32) of the character; hand cursor over clickable parts | Roblox docs |
| BindActivate | A key bound with ContextActionService:BindActivate (the default control scripts bind Gamepad1's ButtonR2) that no action took presses the pointer's button: Tools, ClickDetectors (press and release over the same one) and DragDetectors. Without a mouse the pointer is the centre dot (Cursors/Gamepad/Pointer.png, PointerOver.png over something to click), drawn in the middle of the view after a gamepad was used last and the game set no icon. A GUI that sinks input (Active, a GuiButton, a TextBox) over the dot keeps hovers, clicks and new drags from the detectors behind it; a drag that already runs goes on, and Tools still activate, as BindActivate promises without a condition | Roblox docs (BindActivate, "tool activation, ClickDetectors and DragDetectors"); GuiObject.Active ("whether the GuiObject will sink input to 3D space, such as underlying models with a ClickDetector class like DragDetector"); the dot's look, and that the documented sinking holds for the dot as for the mouse: estimated |
| DragDetector cursors | CursorIcon over it, ActivatedCursorIcon while it drags; without one Cursors/DragDetector/HoverCursor.png and ActivatedCursor.png of the content folder, or four arrows of our own where there is no such folder (the website's player) | Roblox docs; which picture is the default: from the files' names, estimated |
| InputActionLabel | Draws ResolvedText as a TextLabel's text, or ResolvedImageContent, of the preferred binding, and follows the last input device and rebinding; without either a blank key; TextSize 1 to 200 | Roblox docs; the blank key's look and the image keeping its proportions estimated. While editing the drawing works it out from the action's bindings (the keyboard's first), without storing it or the pictures of keys |
| Mouse | Player:GetMouse(): Hit, Target, Origin, UnitRay, X, Y, ViewSizeX/Y; Button1/2 Down/Up | Roblox docs |
| Chat | "/" opens a chat box over the viewport; Enter fires Player.Chatted(message) on both sides and shows the line for 30 s; ServerScriptService.ChatServiceRunner with a ChatService stand-in module is added when missing | Roblox docs; the stand-in is roblox-editor's own |
| Chat flood check | the server refuses a player's message after 7 in 15 s: nobody else gets it, and the sender's MessageReceived has Status Floodchecked and the message's MessageId; refused messages do not count | the status: Roblox docs (TextChatMessageStatus); the rate, that refused messages do not count and that Player.Chatted still fires: estimated, Roblox publishes none of them |
| Sound | Play, Stop, Pause, Resume, Playing, Looped, Volume, PlaybackSpeed, TimePosition, TimeLength, IsPlaying; Played / Stopped / Paused / Resumed / Ended / DidLoop; real audio (Ogg, MP3, WAV, FLAC) from the content folder, files or asset ids; sounds saved Playing start with the game; sounds in parts fade as min(1, RollOffMinDistance / distance), silent past RollOffMaxDistance | Roblox docs; Volume above 1 grows as 1 + 0.5·ln(v) (estimated) |
| Humanoid | Health / MaxHealth / Died / TakeDamage; MoveTo and WalkToPoint walk the player or an NPC at WalkSpeed (reached within 1 stud, gives up after 8 s, MoveToFinished); Jump; Sit and PlatformStand stop walking; LoadAnimation returns an AnimationTrack (Play / Stop / Stopped / Ended, no keyframes yet); EquipTool / UnequipTools; ChangeState(Jumping); accessories | Roblox docs; reach distance estimated |
| Tools | StarterPack tools in the Backpack (their Scripts run there); the backpack's bar over the viewport (keys 1–0, click or drag; ten slots, six on small touch screens, the rest and a search in the panel of the ` key); equipping welds the Handle to the right hand (RightGripAttachment × Tool.Grip⁻¹), Equipped / Unequipped; left click fires Activated / Deactivated | Roblox docs |
| Teams | a player joins the first AutoAssignable Team (Team, TeamColor, Neutral=false) and spawns on a Neutral SpawnLocation or one in the team colour; Teams:GetTeams. Player.Team follows TeamColor and Neutral (none while Neutral, else the first Team in Teams of that colour; setting Team sets those two), and is worked out again, with Team.PlayerRemoved / PlayerAdded and Changed("Team"), when TeamColor or Neutral change (a server's replicated ones too: Team isn't replicated), a Team enters or leaves Teams or changes colour; Team:GetPlayers lists the non-Neutral players of its colour; a Player's defaults are TeamColor White and Neutral true | Roblox docs; the linking and defaults match Roblox; team choice simplified (one player) |
| TweenService | Create / Play / Pause / Cancel / Completed; Linear, Sine, Quad, Cubic, Quart, Quint, Exponential, Circular, Back, Elastic, Bounce with In / Out / InOut; RepeatCount, Reverses, DelayTime; numbers, Vector2/3, CFrame, Color3, UDim, UDim2 interpolate, other values switch at the end; advances on Heartbeat | Roblox docs; Back s = 1.70158, Elastic period 0.3 (common easing formulas) |
| CollectionService | AddTag / RemoveTag / HasTag / GetTags / GetTagged / GetAllTags / GetInstanceAddedSignal / GetInstanceRemovedSignal, and Instance:AddTag/HasTag/RemoveTag/GetTags (tags stored in the Tags property) | Roblox docs |
| Debris | AddItem(instance, lifetime = 10) | Roblox docs |
| os.date | A time more than 12 hours before 1970 (below -43,200 s) or after 3000-12-31 23:59:59 UTC (32,535,215,999 s) gives nil | REE expected buffer_vector_time and datetime, Studio 0.747 |
| World queries | Raycast (RaycastParams), FindPartOnRay(+IgnoreList/Whitelist), FindPartsInRegion3(+lists), GetPartBoundsInBox / InRadius, GetPartsInPart (true shapes, see "Spatial queries") | Roblox docs |
| Other services | HttpService JSONEncode / JSONDecode / GenerateGUID / UrlEncode (requests error "Http requests are not enabled", like a place with HTTP off); DataStores kept in memory for the session; PhysicsService collision groups recorded but not yet used by physics; ContextActionService BindAction on keys; RunService BindToRenderStep; Marketplace / Teleport / Badge calls warn and do nothing | Roblox docs; in-memory DataStores and inert purchases are roblox-editor's choices |
| Terrain editing | FillBlock, FillBall, … warn once and leave the terrain as saved | not implemented yet |
| Avatar type | StarterPlayer.GameSettingsAvatar R6 / R15 picks the rig; PlayerChoice uses the avatar or toolbar | Roblox docs |

## Terrain (drawing)

| Value | Setting | Source |
|---|---|---|
| Voxels | Workspace.Terrain.SmoothGrid, 4-stud voxels, occupancy (b + 1) / 256 | rbx-dom community docs |
| Surface | surface nets at occupancy 0.5, one mesh per material | roblox-editor's choice |
| Colours | the place's Terrain.MaterialColors, else roblox-editor's own flat colour per material; water 45% opaque | MaterialColors layout from rbx-dom docs; colours and water opacity estimated |
| Shared grid | a grid that changes a few chunks at a time (a networked session's arriving terrain) is kept once, and Terrain.SmoothGrid holds a 20-byte stand-in naming it and its revision; the physics colliders and the drawn meshes copy only the 32³ chunks changed since they last looked and rebuild those chunks' surfaces; a reader more than 16 384 chunk changes behind copies the whole grid (`TERRAIN_STORE_LOG_MAX`); scripts reading the voxels get a copy, and a saved file the real blob (`roblox_editor_core::terrain_store`) | Roblox changes and meshes terrain by chunk (its voxel jobs and terrain meshing work a chunk at a time); the log length is estimated |

## Side by side with Roblox Studio (offline Studio, offline)

| Place | Studio | roblox-editor | Source |
|---|---|---|---|
| og.rbxl, edit, camera (0, 600, 600) pitch −35° | the same zones, buildings and terrain water; Studio draws the mesh trees, rocks and lava from local assets and lighter, more opaque water | same layout; meshes now load from the same local store | an offline Studio screenshot 1-20261101-020500-066.png vs `roblox-editor --camera 0,600,600,0,-35` |
| og.rbxl, Play, Output | asset-fetch failures (offline), "Virus … detected as malicious. Script will not run." ×3, "You must publish this place to the web to access DataStore.", UserHasBadgeAsync internal error, infinite yields on Torso (R15) and charactersCollected | matches for scripts: viruses refused, DataStore error, the same infinite yields | an offline Studio logs |
| Place A latest, Play (lobby) | lobby room with Place A's menu GUI and scripted camera at the altar; Output: offline asset warnings, GetHumanoidDescriptionFromUserId HTTP 503 | lobby room built and drawn from local assets (≈286 fps); Output: FBX uploads not imported yet (gun kits, perk bottle, grenades, map packs), one missing asset; no GUI drawn; camera follows Place A's Scriptable camera but lands at the player | an offline Studio logs + screenshot 1-20261101-021551-071.png, roblox-editor --bench / --screenshot |
| Place A (2026-11-01 build), lobby menu, 863×675 view | "PRIVATE GAME" title and the START GAME / CHANGE MAP / WEAPON KITS / GOBBLEGUM / DR. MONTY'S FACTORY list on tilted panels (SurfaceGuis on parts in front of the camera, AlwaysOnTop), START GAME highlighted orange, party panel top right, map card bottom left, "P Settings" footer; camera at the altar, FOV 50 | the same panels in the same places and perspective, the same fonts (Studio's Builder Extended / Sarpanch / Oswald files), the orange highlight; camera at the altar, no character. The room is darker (lighting look not matched yet) | an offline Studio screenshot 0-20261101-085209-816.png vs `roblox-editor … --play --window 1148x1104 --screenshot … --shot-after 40` |
| … Weapon Kits (click WEAPON KITS) | dark page, "WEAPON KITS" title, eight category cards in a grid with gun outline images and names | the same page, grid positions and images (the click goes through the SurfaceGui button) | an offline Studio 0-20261101-085218-785.png vs `--click 110,209@38` |
| … in a match (START GAME, Map 1) | loading screen, then the HUD: portrait and 500 points bottom left, crosshair, ammo 8 / 32 "MR6" with the grenade icon bottom right; view on the shelves; the MR6 (its part replica: the FBX packs don't load in Studio offline) held by the yellow right arm from the bottom right. Viewmodel at render time: MR6 0.90–1.50 studs ahead, 0.07–0.45 below the eye; right arm at (0.34, −0.54, −0.32) from the camera | the same loading screen, HUD and view; the MR6 drawn from its imported FBX meshes in the same place, 0.94–1.50 ahead and 0.06–0.42 below; right arm at (0.34, −0.54, −0.32) in the same yellow | an offline Studio 0-20261101-105553-348.png plus a render-step probe vs `--luau client vm.luau@101 --shot-after 104` |

## GUI (ScreenGui, SurfaceGui, BillboardGui)

| Value | Setting | Source |
|---|---|---|
| Which GUIs | while playing: the LocalPlayer's PlayerGui (ScreenGuis, and SurfaceGuis / BillboardGuis with an Adornee) plus SurfaceGuis / BillboardGuis in the Workspace; while editing: StarterGui's ScreenGuis (StarterGui.ShowDevelopmentGui) and the Workspace ones. Enabled = false hides one | Roblox docs; Studio shows StarterGui in the edit view |
| Top bar inset | 58 px: a ScreenGui without IgnoreGuiInset starts 58 px down and is 58 px shorter; GUI coordinates (AbsolutePosition, InputObject.Position) count from below it, so an IgnoreGuiInset ScreenGui sits at (0, −58) | Roblox Studio (offline Studio, 863×675 view): GuiService:GetGuiInset() = (0, 58); ScreenGui AbsoluteSize 863×617 at (0, 0), or 863×675 at (0, −58) with IgnoreGuiInset |
| Draw order | 3D GUIs first (far to near, AlwaysOnTop ones after), then ScreenGuis by DisplayOrder; inside a GUI, ZIndexBehavior Sibling sorts siblings by ZIndex with children over their parent, Global sorts everything by ZIndex | Roblox docs |
| Layout | Size / Position as UDim2 of the parent (inside its UIPadding), AnchorPoint, AutomaticSize (X / Y / XY: grows to the text or the children plus padding), UIListLayout (FillDirection, Padding, Horizontal/VerticalAlignment, SortOrder Name / LayoutOrder), UIGridLayout (CellSize, CellPadding, FillDirectionMaxCells), UIScale (the object and everything inside grows around its anchor), UIAspectRatioConstraint (FitWithinMaxSize / ScaleWithParentSize, DominantAxis), UISizeConstraint, UITextSizeConstraint | Roblox docs |
| Look | BackgroundColor3 / BackgroundTransparency, BorderSizePixel outside the box, UICorner (CornerRadius scale of the shorter side), UIGradient (below) on backgrounds and images, UIStroke (below), Rotation (children turn too; ClipsDescendants is off for turned objects), CanvasGroup (GroupTransparency, GroupColor3), Visible | Roblox docs |
| UIGradient | Color and Transparency sequences read at t over the object's box (a stroke's outer box, a shadow's, a Path2D's or CanvasGroup's): Type Linear along Rotation (degrees clockwise, starting from left to right), its ends where that direction leaves the box; Radial from the centre over (width + height) / 4, Rotation ignored; Elliptical over radii width / 2 and height / 2, its axes turned by Rotation; Conical clockwise around the centre from Rotation over a full turn. The centre is the box's moved by Offset × its size. Scale (at least 0.001) multiplies Linear's span, the radius, the radii and Conical's sweep (at most a full turn); TileMode Clamp holds the end values, Repeat starts the sequence again, Mirror runs it back and forth. Meshes are cut along every keypoint and tile edge and, for the curved types, refined until straight edges follow t within a quarter pixel | create.roblox.com engine reference (UIGradient Rotation / Offset / Scale / TileMode, GradientType, GradientTileMode); Roblox DevForum "[Full Release] Upgraded UI Gradients"; estimates: Linear's Scale about the box's centre, Conical's 0 pointing right and its angle measured in pixels. Colours mix in linear light between keypoints, every Type (the announcement's release notes: "Gradients now interpolate colors in linear space instead of sRGB space"; its Linear 1x picture measures that way, within 12 steps where sRGB mixing is up to 62 off); the sRGB transfer curve used to decode and encode is an estimate |
| UIStroke | Border strokes (every stroke on a non-text object, Border ones on text objects): any number per object, drawn over the object's image and text, under its children, ZIndex ascending; Thickness in pixels × UIScale, or with StrokeSizingMode ScaledSize × the box's shorter side; the band's centre line is the edge moved out th/2 (Outer), 0 (Center) or −th/2 (Inner) plus BorderOffset (scale of the shorter side + pixels × UIScale); a sharp box keeps its inner corner sharp and gives the outer corner the LineJoinMode (Round: an arc as wide as the band reaches past the box, Bevel: a cut, Miter: square); with a UICorner both edges are rounded concentrically (radius + their distance out), except Bevel / Miter outside the box, which grow the rounded inner edge by th with the join (that shape an estimate); its UIGradient spans the stroke's outer box; Enabled false or Transparency 1 draw nothing. Contextual on a TextLabel / TextButton / TextBox (the first one): each glyph's outline stroked Thickness to each side with the LineJoinMode (Miter limited to 2; past that kurbo bevels where FreeType cuts flat, an estimate), under the text, in its own Transparency whatever TextTransparency is (hollow text), replacing TextStroke; ScaledSize there is × the text size (at most 100); its UIGradient spans the object's box | Studio 0.747 `MultiBorderStrokeModifier::renderBorderStroke` / `getScaledThickness` / `getTotalCenterLineShift` / `computeBorderData`, `GuiObject::render2dUIStrokesOnTop` called last by each class's `render2d`, `TextStrokeModifier::buildTextStrokeInfo`, `TextRender::applyCompiledStrokeData`, `GlyphRenderer::getGlyphUVs` (FT_Stroker_Set radius = Thickness, miter limit 2, FT_Glyph_Stroke); Roblox docs (UIStroke, the Improved UIStrokes release notes) |
| Images | ImageLabel / ImageButton: Image (local asset store, upload ledger, cache, content folder; Decal assets point at their image), ImageColor3, ImageTransparency, ImageRectOffset / ImageRectSize, ScaleType Stretch / Slice (SliceCenter, SliceScale) / Tile (TileSize) / Fit / Crop | Roblox docs |
| Fonts | Studio's own font files: Font / FontFace families from the content folder's fonts/families/*.json, the nearest weight on disk when a face isn't (Studio's offline warnings name the same missing faces); Enum.Font mapped as Font.fromEnum does (Gotham → Montserrat) | Roblox docs; Studio content folder |
| Fonts without Studio's content | The browser preview and the offline desktop player draw the open files of `assets/fonts` (`faces.tsv`), asked of the host as missing assets when text first uses a face; the nearest face already here stands in until then. Six families without an open licence are drawn with substitutes of close width | `checks/render-parity/fonts.luau` against the same page drawn with Studio's own files: text widths within 4 px of up to 344 (Zekton's substitute 9 of 158) |
| Text size | a line is TextSize tall: font em = TextSize × 1.04 ÷ the font's line height per em | Roblox Studio (offline Studio): TextService:GetTextSize("START GAME", n, Oswald) = 46 / 58 / 78 / 104 px wide at 14 / 18 / 24 / 32, height = TextSize |
| Text layout | TextXAlignment / TextYAlignment, TextWrapped, TextScaled (largest size ≤ 100 that fits, or MaxTextSize), TextTruncate (…), LineHeight, TextTransparency, TextStrokeColor3 / Transparency (1 px outline), RichText (b, i, u, s, font color / size / transparency / weight, br, uppercase / smallcaps, XML escapes); TextBounds is the drawn text's size, and Changed / GetPropertyChangedSignal("TextBounds") fire when the layout pass measures a different size than scripts last saw (a label that sizes itself from TextBounds follows its Text) | Roblox docs; Roblox Studio (a pill sized TextBounds.X + 28 from the signal follows each Text change) |
| SurfaceGui | on the Adornee's (or parent part's) Face, CanvasSize (FixedSize) or PixelsPerStud, drawn in perspective, only from in front of the face, MaxDistance; the canvas lies upright on the four side faces, and on Top / Bottom with its right along the part's −Z and its top toward −X (Top) / +X (Bottom); a canvas reaching behind the camera is cut at the near plane (`NEAR`), not dropped (the camera inside a booth of SurfaceGui walls). In the world (not AlwaysOnTop) the GPU projects the kept canvas triangles with the frame's placement of the canvas, clipping at `NEAR` and interpolating perspective-correctly, each mesh uploaded once while the GUI keeps it; AlwaysOnTop ones are projected on the CPU, their triangles split until within `GUI_SURFACE_AFFINE_ERR_PX` of perspective-correct | Roblox docs; Place A's lobby menu panels; the faces' canvas axes match Roblox; the near-plane cut as the GPU cuts any surface (estimated) |
| BillboardGui | over a part, attachment or model's centre, StudsOffset (camera space), StudsOffsetWorldSpace, Size scale in studs at that distance plus pixels, MaxDistance | Roblox docs |
| ViewportFrame | its parts (boxes; MeshParts thinned to ~3 000 triangles) drawn flat-shaded with Ambient, LightColor and LightDirection, back to front, from its CurrentCamera, or without one from its own CameraCFrame / CameraFieldOfView (the camera's view, kept on the frame and replicated where the Camera never is; the identity CFrame and 70° when it never had one) | Roblox docs; the camera matches Roblox; shading estimated |
| ScrollingFrame | CanvasSize, CanvasPosition (the wheel scrolls it 100 px per notch: ScrollWheelDeltaAmount, table at the top), scroll bar ScrollBarThickness / ScrollBarImageColor3 / Transparency, always clips | Roblox docs |
| Input | MouseEnter / MouseLeave / MouseMoved, InputBegan / InputEnded (InputObject with UserInputType, UserInputState, Position) on every object under the mouse; the topmost button / TextBox / Active object takes the click: MouseButton1Down / Up / Click, MouseButton2…, Activated(input, 1); a click the GUI takes doesn't reach the world, and UserInputService.InputBegan gets gameProcessedEvent = true | Roblox docs |
| Buttons | AutoButtonColor darkens the background 30% under the mouse and 50% while pressed | estimated |
| TextBox | a click focuses it (Focused; caret blinks), typing edits Text, Backspace deletes, Enter → FocusLost(true), Escape or a click elsewhere → FocusLost(false); while one has the keyboard, keys don't reach the game or the camera | Roblox docs |
| Selection | GuiService.SelectedObject gets a 2 px outline; arrow keys move it to NextSelectionUp/Down/Left/Right or the nearest Selectable button / TextBox that way; Enter activates it | Roblox docs; outline colour estimated |
| Virtual cursor | the controller's own cursor, on by GamepadService:EnableGamepadCursor, or by the View button (ButtonSelect) where StarterGui.VirtualCursorMode is Enabled and AutoSelectGuiEnabled is on. The left stick moves it and no longer walks; it selects the button under its middle (the topmost), else the nearest its ring touches, with Selectable and Active; ButtonA activates that and does not jump, and held on a UIDragDetector drags it along. It slows down over a button and scrolls a ScrollingFrame at its edges with an arrow. MouseEnter, MouseMoved, MouseLeave, GetMouseLocation and Mouse.Hit follow it; no InputChanged comes from it | [GamepadService](https://create.roblox.com/docs/reference/engine/classes/GamepadService), DevForum 1130918, 1290377, 1508628, 1798094, 3269745, 4158962 |
| Virtual cursor, numbers | `PAD_CURSOR_RADIUS` 22 points, `PAD_CURSOR_REST` 0.2, `PAD_CURSOR_SPEED` 900 points/s, `PAD_CURSOR_SLOW` 0.4, `PAD_CURSOR_SCROLL_ZONE` 32 points, `PAD_CURSOR_SCROLL_SPEED` 400 points/s; it starts in the middle of the view; the ring is this program's own drawing, and it hides while the mouse, a finger or the keyboard was used last | estimated. Roblox's own menu buttons are not selected by it here |
| While editing | clicking a GUI object in the view selects it in the Explorer, as Studio does | Roblox Studio |
| AbsolutePosition / AbsoluteSize / AbsoluteRotation | where the object was drawn last frame (before that: from its UDim2s) | Roblox docs |
| Their Changed on undrawn objects | a listened object that isn't drawn (a hidden menu) is worked out again when something above it changes its layout; a rename does only when its parent's layout sorts by Name. One pass works out at most 100 of them (`GUI_UNDRAWN_READS_PER_PASS`), the rest in the next passes, their Changed as many frames late | the walk sorts by Name only under SortOrder Name; the number is estimated (a first read ~50 µs, its TextBounds ~45 µs more: a game's ~2,200 at its start took 75–135 ms in one pass) |
| Clipped-away objects | an unturned object whose box, grown by `GUI_CULL_MARGIN` 64 px, lies wholly outside its clip (a ScrollingFrame's rows out of view) draws nothing of its own; its box, AbsoluteSize, TextBounds, input hits and children are still worked out | estimated: room for text overflow and shadows outside the box |
| Cost | Place A's lobby (17 GUIs, several thousand objects) takes ~2.6 ms a frame | measured (`--bench`, load average ~10) |
| Performance Stats | with UserGameSettings.PerformanceStatsVisible on (Ctrl+Shift+F7 or the in-game menu's Settings row) and no Roblox CoreScripts, a pill in the top bar left of the health bar shows FPS, the mean and the worst time between presented frames over the last `PERF_STATS_WINDOW_S` 1 s, the numbers changing every `PERF_STATS_REFRESH_S` 0.5 s; under the bar at the left when the view is narrower than ~540 px. The menu's Micro Profiler row sets OnScreenProfilerEnabled, which opens the MicroProfiler (Ctrl+F6 sets it back to match) | the Settings rows follow GameSettings.lua (Performance Stats and Micro Profiler On / Off selectors); Roblox's own stats bar comes with its CoreScripts and shows other figures; the window and refresh are estimated |

## Device Simulator

The devices are Studio's own: its built-in device table (EmulatedDevices XML in
Roblox Studio 0.748) gives each preset's size, pixel density, resolution scale,
safe areas and keyboard heights (`crates/roblox-editor-core/src/devices.rs`). The
rest was measured in Studio's Play with the simulator.

| Value | Setting | Source |
|---|---|---|
| Presets | the 43 devices Studio lists (Default and Average Laptop are left out, as Studio hides them) | Studio's device table |
| Screen size scripts see | the device's points at the view's scale, floored to whole pixels and divided back, floored: iPhone 14 844×390 is 843×389 fitted in a 1914×718 panel; a scale with no remainder keeps it (Xbox One 1080 high in a 718 px panel) | measured; all 43 presets checked in a 1914×718 panel: consoles, desktops, headsets and phones match, some fitted tablets and two desktops (Average MacBook, VGA) are 1 px off |
| Safe area | Camera.ViewportSize and DeviceSafeInsets are the screen less the device's safe-area insets; on iOS in landscape the bottom inset is not taken off (iPhone 14 749×389, Galaxy S22 677×338) | measured |
| ScreenInsets None | the whole screen, under the notch: iPhone 14 landscape (−47, −58) 843×389, portrait (0, −105) 389×843; GetInsetArea(None) likewise | measured |
| Viewport points | the camera projects over the whole screen (FieldOfView spans its full height) and viewport points start at the safe area's corner | measured (iPhone 14 portrait) |
| Input flags | phones and tablets Touch; Xbox / PlayStation Gamepad and ten-foot; the TV Touch with a gamepad; headsets Mouse + Gamepad; the generic handhelds all four, preferring Gamepad; desktops keyboard and mouse | measured, every preset |
| Device gamepad | consoles, handhelds, headsets and the TV have Gamepad1 connected while simulated; one for another drops and reconnects it (PreferredInput Changed, GamepadDisconnected, PreferredInput Changed, GamepadConnected); a real pad already in Gamepad1 moves to the next free slot | measured (Xbox One to PS4); the real pad's move is an estimate |
| The player's own controller | GamepadEnabled (with Changed) while one is connected; PreferredInput is Gamepad while it was the last input used, and KeyboardAndMouse after the next key or mouse input; beside touch alone it is Gamepad as long as it is connected. The default control scripts follow it: the stick walks, ButtonA jumps, ButtonR2 is bound with BindActivate | creator docs, UserInputService.PreferredInput |
| Orientation | PlayerGui.CurrentScreenOrientation is Portrait or LandscapeRight on a device (LandscapeLeft with none), and changes one frame after the view | measured |
| ViewportDisplaySize | each preset's own (consoles and the TV Large, headsets Medium, the rest Small under a 10.35 in diagonal, else Medium); for a custom device the diagonal rule | measured; the rule fitted to the presets |
| Switch order | flags' Changed (Mouse, Keyboard, Touch, Gamepad), PreferredInput, GamepadDisconnected / Connected, Camera.ViewportSize, GuiService.TopbarInset, then GUI boxes; LastInputTypeChanged does not fire; nothing restarts | measured mid-Play |
| Fit padding | 17 px round a device's frame (body and side buttons); a frameless device fills the view | measured (iPhone 14 upright and landscape, Xbox One) |
| Frames | each framed device's bezel, corner radii, cut-out, side buttons and bezel features, in device points | measured from Studio's frame captures (the XML's wireframe_screen_x/y place the screen in Studio's image, not the visible bezel) |
| Bar | 27 px tall; pills 22 px, fully rounded; icons 13 px, 20 px apart; the device dropdown 168 px wide, rows 17.5 px | measured (1:1 capture, and 1.5x captures divided by 1.5) |
| Calibrate | an ID card 3.37 × 2.125 in; the slider runs 80 to 250 DPI, linear, default 96 | measured (the top end ±5) |
| Manage devices limits | name ≤ 200 characters; width 1–7680, height 1–4320, pixel density 72–10000, keyboard heights 0–4320; memory at least 0.5 GB (raised silently) | measured (Studio's device service and dialog) |
| Mouse as a finger | a still press of 0.5 s is a long press; LeftAlt + drag rotation begins past 0.1 rad and is reported in radians, not wrapped (Studio's emulator jumps past π); the second finger mirrors the pointer about the whole screen's centre | measured |
| Long press while pinching | a LeftAlt + drag held 0.5 s is a TouchLongPress too, listing only the first (mirrored) touch, with Change on every move | measured |
| What ends a drag | the finger lifted or taken away, the mouse button up, the player's view switched away or the player gone; and, estimated, the detector disabled or its part out of the world, also under a finger that rests | Enabled: creator docs, DragDetector |
| Physical drags of one assembly | it moves whoever owns it, and GetNetworkOwner stays as it is. Here the server simulates it while it is dragged and its owner afterwards; the drags on one assembly share its mass, each with its own MaxForce and MaxTorque | Roblox staff, DevForum 2387249 #138, #170; who simulates and the sharing are ours |
| Several fingers | each finger is one InputObject from down to up, whatever the others do: the thumbstick, the camera, a GuiButton, a tap and a held Tool or DragDetector go on side by side. A finger the system takes away (a browser's touchcancel, a call, a turned phone, a page that loses the screen) ends with InputEnded and TouchEnded where it was, without Activated, TouchTap or TouchSwipe; it counts again when it lands again | creator docs, UserInputService.TouchStarted (the same InputObject through its lifetime); what a cancelled finger fires: estimated |
| DragDetector under a finger | a finger put down on a detector grabs it at once and drags it, and the camera does not turn; a control or GUI object above it keeps the touch; one that lands beside it turns the camera and never grabs. Every finger drags a detector of its own; the ones that drag nothing are the camera's and the controls'. A detector somebody drags takes no second finger (estimated) | Roblox staff, DevForum 2387249 #71, #135, #610, #624–#626. That the finger's touch events have gameProcessedEvent true: derived from the still camera |
| GuiObject.InputSink | None lets a press through to what is beneath (a button with None still clicks, and so do the buttons beneath it); Activate keeps presses, not the hover; All keeps both. GuiButton starts with Activate, the rest with None. Unset, Active decides as before. Neither saved nor replicated | creator docs, GuiObject.InputSink and Enum.InputSink; the API dump. In July 2026 staff called the feature not yet enabled (DevForum 4753268), so a live place may still ignore it |
| Tap and swipe | a press that moves under 8 points is a tap (and pans only past it); a drag let go at 400 points/s or faster is a swipe | estimates |
| Finger discs | about 46 points across while LeftAlt is held | measured |
| Virtual controller keys | Studio's "Generic Gamepad" map: W A S D left stick (F L3), I J K L right stick (H R3), 1 2 3 4 d-pad up / left / down / right, 7 Y, 8 X, 9 A, 0 B, R L1, E L2, O R1, P R2, Q Select, U Start; the Xbox layout uses the same keys | Studio's Controller Emulator panel |
| Virtual controller events | sticks: InputChanged at each axis −1 / 0 / 1 (W + D is (1, 1), not normalised), InputEnded at (0, 0, 0) on release, no InputBegan; buttons: InputBegan at (0, 0, 1), InputEnded at (0, 0, 0); L2 / R2: InputChanged then InputBegan at (0, 0, 1), InputChanged then InputEnded at (0, 0, 0); unmapped keys reach nothing | measured (iPhone 14, Play) |
| Virtual controller flags | on: GamepadEnabled and Gamepad1 at once (a real pad in Gamepad1 moves to the next free slot: estimate); PreferredInput turns Gamepad with the first mapped key (at once on the TV, which has a pad of its own); off: the device's own flags and GamepadDisconnected | measured; with Current device, desktop flags plus the pad (estimate) |
| Virtual controller exceptions | Escape still reaches the game (opens the in-game menu); a focused TextBox keeps every key | estimates |
| Custom devices | a mobile device is a tablet from a 7 in diagonal; resolution scale PPI ÷ 160 rounded (1 on desktops and consoles); new devices' sizes other than a console's 1920 × 1080 at 96 PPI | estimates |

## FBX models (InsertService:LoadAsset)

| Value | Setting | Source |
|---|---|---|
| Where | an asset id whose file in the local asset store (`<id>.fbx`) or the rbxasset upload ledger is an FBX; read only and imported in memory (meshes kept as rbxtemp://roblox-editor/fbx/<id>/<n>); nothing is written to the store or the ledger | person's rule (the offline Studio and rbxasset folders are shared) |
| What comes out | a Model holding one MeshPart per mesh node, named after the node; empty nodes become Models and children nest under them; MeshParts are re-centred on their own bounds (CFrame at the centre, Size = bounds) and anchored; a material's DiffuseColor becomes Color, an embedded texture the TextureID | Roblox's FBX import; Place A' loaders keep the MeshParts by name |
| Units and axes | node transforms (translation, pre/post rotation, XYZ rotation, scaling, pivots) and GlobalSettings UnitScaleFactor applied; 1 metre (100 cm) = 1 stud; then turned 180° about Y | Place A' Shared/GunMeshes records the uploaded meshes' sizes and centres "turned 180 degrees about Y" from gun space; the sample pack imports to exactly those (unit test) |
| Formats | binary FBX 7.x (zlib-compressed arrays included); ASCII FBX gives a clear error | FBX file layout (community docs) |

## Spatial queries

| Value | Setting | Source |
|---|---|---|
| Raycast, GetPartBoundsInBox / InRadius, GetPartsInPart, FindPartsInRegion3 | a 16-stud grid over the Workspace's parts, kept up to date from the document's change journal; rays walk it 64 studs at a time; parts covering more than 512 cells, and boxes over 4 096 cells, fall back to testing every part | estimated; Place A's nav grid (tens of thousands of include-list rays) now builds in 40 s, Studio's own time, instead of minutes |
| Queries on parts no script of the asking VM moved | a part is found where it is at the moment of the query and no longer where it was, whatever moved it (the solver, a character's walk, joints and animation, a tween, a weld to a moving part, replication, another Actor) or put it into the world (`LoadCharacter`, a respawn, the engine's pick-up of a tool): before a query the grid reads the document's change marks and files what moved once, however many queries follow in that step | Roblox docs (WorldRoot: queries see the current state); `play_moved_parts_tests.rs`, `play_guest_character_tests.rs` |

| Spatial query cache | Each world reuses up to 1,024 ordered cell ranges and 32,768 unit references. After cell membership changes, the next lookup discards ranges that overlap the bounds of those changes. Moving a part within its cells preserves the walk. Each query checks current part identities, filters, shapes and terrain. | Estimated capacity. A mixed moving query test on Rainfall Tokyo reduced the median time per 506 queries from 704 to 650 µs. |
| Ray starting inside a part | a ray that starts inside a part's box doesn't hit that part | Roblox docs (raycasting); Place A's gun-near-a-wall check had pulled the gun back because its ray started inside a big collision part |
| MeshParts / unions | queried by Studio's stored collision pieces (PhysicalConfigData, `CSGPHS` v8: convex hulls split by an Edgebreaker CLERS stream, plus explicit triangle pieces; crates/roblox-editor-physics/src/physics_mesh.rs), stretched by Size / InitialSize; the blob also gives CollisionFidelity (type byte 1 Hull, 2 Default, 3 Precise, `BLOCK` Box: the file has no such property). Rays meet the pieces as stored; a ray starting inside any piece (or on a solid piece's face) skips the whole part; flat pieces are hit but never contain the origin. Spherecast / Blockcast / Shapecast meet the pieces scaled towards the part's centre by (half − 0.05) / half per axis, and skip only the pieces they start in. Box fidelity is the box. Without a blob: the mesh's own triangles (CollisionFidelity other than Box) | Studio encoder Studio / decoder Studio / CLERS writer Studio; Studio probes (checks/laser-tag-parity/raycast); Place A's "Terrain" collision meshes for the blob-less case |
| CanQuery | only counts once CanCollide is off: a CanCollide part is queried whatever its CanQuery | Studio: Laser Tag's spawn forcefields and containment walls (CanCollide, CanQuery false) are hit |
| Box contacts | rays: a ray that only touches an edge or corner (no length inside) misses; the normal is the face entered, or the faces entered together summed at an edge / corner ((-1, -1, 1) / √3 into a corner); a ray along a face's plane enters through the face ahead. Sweeps against boxes are exact (sphere: root of the centre-to-box distance; box: moving separating axes) | Studio probes; parry's GJK cast was up to 0.29 studs short on Laser Tag's 381-stud FLOOR |
| CollisionGroup | RaycastParams / OverlapParams.CollisionGroup skips parts whose CollisionGroup was set not to collide with it (PhysicsService:CollisionGroupSetCollidable on that side) | Roblox docs; Place A's "WeaponRay" group |

## Content folder

| Value | Setting | Source |
|---|---|---|
| rbxasset:// | read at run time from ROBLOX_EDITOR_CONTENT_DIR or ~/.local/share/roblox-editor/content (which the person may point at their own Studio install); nothing from it is copied, cached or shipped | person's request |
| Formats | .mesh (text 1.00/1.01 and binary 2.00–7.00), PNG, JPEG, DDS, and Ogg / MP3 / WAV / FLAC sounds | community docs |
| Tests | the self-test writes its own generated mesh, PNG and WAV into a temporary content folder | no Studio files needed |

## Harness

| Value | Number | Source |
|---|---|---|
| Frames before the screenshot | 120 (or `--shot-after S` seconds, which also saves FILE.view.png, just the 3D view) | Craft Anything requirement |
| Timed input | `--click X,Y@S` (3D view pixels), `--key NAME@S`, `--luau server|client FILE@S` (runs Luau on that side of Play, like the offline Studio's run_luau), `--log FILE` (Output), `--window WxH` (1148×1104 gives Studio's 863×675 view); `--play` starts once the view has its size | test harness |
| Test runs | --screenshot, --self-test and --bench run inside a headless gamescope (ROBLOX_EDITOR_VISIBLE_TESTS=1 shows them) | person's request |
| --bench | 3 s warm-up, then N s (default 10) without vsync at 1265×900; edit mode frames the whole place and turns the camera 36°/s | estimated |
| Lighting checks | ROBLOX_EDITOR_NO_GRID=1 hides the editor grid (Studio's test views have none); ROBLOX_EDITOR_SHADE_DEBUG=normals, albedo or uv draws that instead of light; ROBLOX_EDITOR_LIGHT_DEBUG=1 prints the nearest lights sent to the shader | test harness |

## Round 12: engine (Place A playable, sounds, API gaps)

### Sounds

| Rule | Roblox | roblox-editor |
|---|---|---|
| PlaybackRegionsEnabled | the sound plays PlaybackRegion (Min..Max) of its asset; looped, it wraps over LoopRegion (else PlaybackRegion) | `audio::Region`: the source starts at Min (unless TimePosition is inside), stops at Max, wraps over the loop span; TimePosition / Ended / DidLoop follow the same spans. Place A's SoundBank keeps many clips in one sheet: without this every clip played the whole sheet |
| A Sound leaving the DataModel | stops (Destroy, Debris, Parent = nil) | each frame, a track whose Sound no longer descends from the DataModel on either side is stopped |
| `Sound.Playing` | idempotent: setting the value it has does nothing; false pauses (TimePosition kept), true goes on | as Roblox; `Play()` still restarts |
| `IsPaused` | `not Playing` | `not` the playing set |
| Autoplay at Play start | sounds saved with Playing = true start once | the scripts' first-run `Play()` had already queued them: autoplay skips those (each started twice) |
| An unavailable SoundId | a warning; the game goes on | one warning; the id isn't fetched again this session |

### Acoustic simulation

`SoundService.AcousticSimulationEnabled` (off by default), with the switches of
each AudioEmitter, AudioListener and Sound (DevForum 4307121 and 5003368). Roblox
publishes what it does but no numbers: every `ACOUSTIC_*` constant of `mech.rs`
is an estimate, marked there. Code: `acoustics.rs` (the solver, no engine types),
`domains/media_acoustics.rs` (who hears whom), `runtime_ext::sound_wall` (rays).

| What | Documented | Here |
|---|---|---|
| Occlusion | thicker and denser parts muffle more; CanCollide and CanQuery don't matter, AudioCanCollide does | loss = dB(band) × log10(1 + 8 × studs × Density), bands below 400 Hz, to 4 kHz, above |
| The part a sound is in | | does not muffle it |
| Diffraction | a way around, searched on boxes whose size grows with distance | shortest way over free boxes, tightened; its length sets the distance loss, its turns the muffling, its last corner the side it is heard from |
| Reverberation | rays scattered from listener and emitters; AcousticAbsorption takes it away | decay by Eyring's formula from the rays' free path, absorption and escapes; one room for each listener |
| Characters | the default model does not block sound | its parts have AudioCanCollide = false |
| Budget | | `ACOUSTIC_RAYS` rays a step for all sounds of a listener; the rest waits for the next |
| GetAudibilityFor | leaves the simulation out | same; AudioAnalyzer hears it |
| PlayLocalSound, PlayOnRemove | | not simulated |

Without the simulation nothing muffles a Sound: distance and direction only.

### The default AudioListener

`SoundService.DefaultListenerLocation` makes the instances its Enum documents
(listener, wire, AudioDeviceOutput; for Character an Attachment turned with the
camera). `VolumetricAudio = Enabled`: a Sound or AudioEmitter in a part is heard
from the part's nearest point (estimated; Roblox says "from the surface").
ListenerType, ListenerCFrame and ListenerObject are what SetListener writes.

`ROBLOX_EDITOR_AUDIO_RENDER=out.wav` with `--headless --audio --fixed-dt 60hz`
writes what Play mixes, a tick of sound for each frame, for measurements on a
busy machine.

### From Studio (Studio, round 12)

| Member | Studio's code | Rule | roblox-editor |
|---|---|---|---|
| Sound.IsPaused | getter: `return Sound == 0` | the same byte Playing and IsPlaying read: **IsPaused = not Playing**, so a sound that never played or has ended reads IsPaused true | restored (round 12 had briefly made it "only after Pause"; AUDIO-BUG.md's "Defect 1" was Studio's real behaviour) |
| Sound.Playing (set) | ; `cmp al,; je return` | setting the value it already has does nothing; otherwise stores it and calls the sound's play-state hook | idempotent, as implemented |
| Sound.PlaybackRegion / LoopRegion (set) |; setters | no clamping: if Min or Max changed the NumberRange is stored and the region hook runs; PlaybackRegionsEnabled's setter is | regions stored as given; the player clamps an empty or reversed range to "no region" |
| WorldRoot:Spherecast | (position, radius, direction, params) → → checks | position, radius and direction must be finite ("Invalid position/Radius/direction. Must contain finite values."); radius ≥ 0 ("Invalid Radius. Must be greater than or equal to 0, got %f."); `radius + radius ≤ ShapecastMaxSize` else "Attempt to spherecast with radius %f. The maximum radius is %f."; `|direction| ≤ ShapecastMaxDistance` else "Attempt to shapecast with distance %f. The maximum distance is %d." | as Studio (`SHAPECAST_MAX_SIZE`, `SHAPECAST_MAX_DISTANCE`) |
| WorldRoot:Blockcast | (cframe, size, direction, params) →; check | side length ≤ ShapecastMaxSize else "Attempt to blockcast with side length %f. The maximum side length is %f." | as Studio |
| WorldRoot:Shapecast | | not Terrain ("Shapecasted part cannot be Terrain."); side ≤ ShapecastMaxSize; distance ≤ ShapecastMaxDistance | as Studio |
| Pathfinding walkable slope | 45° nominal (`NAV_MAX_SLOPE_DEG`) | Estimated from a one-stud climb across one stud of horizontal travel. Roblox editor checks face normals, so the cutoff can differ at voxel boundaries. | `CreatePath` has no slope parameter. |
| FInt ShapecastMaxSize / ShapecastMaxDistance |; values = 512, = 1024 | | `mech::SHAPECAST_MAX_SIZE`, `SHAPECAST_MAX_DISTANCE` |
| GetMaxCollisionGroups |: `return 0x20` | 32 | 32 |

### Spatial queries (the Place A match: enemies never spawned)

| Query | Roblox | roblox-editor |
|---|---|---|
| Raycast normal on a MeshPart | the hit triangle's surface normal | `assets::ray_triangles_normal`, to world by the inverse-transpose of the mesh scale (it was the bounding box face's: Normal.Y = 0 on Map 1's baked terrain, so Place A's nav grid found no floor outside and no spawn reached a window) |
| Raycast on a Ball / Cylinder / Wedge / CornerWedge | the true shape: a ray down at x = 1 onto a 4-stud ball at y 110 hits (1, 111.732, 0) n (0.5, 0.866, 0) d 8.268; a WedgePart's slope (normal (0, 0.707, -0.707), rising toward +Z) at its centre height | `query_shapes::ray_part`: sphere / X-axis cylinder (radius = min of the Y, Z half sizes) / convex faces in unit-cube space, normal by the inverse-transpose of the size (it was the box's top face: wedge ramps read as 4-stud steps) |
| GetPartsInPart | exact geometry | `query_shapes`: box vs box by separating axes (15), box vs mesh triangles (13 axes each) or wholly inside (ray parity); a ball / cylinder / wedge / corner wedge on either side by parry's intersection test on its true shape (a part in a ball's box corner, 0.2 studs off the sphere, is no longer listed) |
| GetPartBoundsInBox / InRadius | bounding boxes | unchanged (bounds, as documented) |
| Spherecast / Blockcast / Shapecast | the shape swept along the direction; parts it starts inside are ignored | parts narrowed by their box grown by the shape's half extents, then the true probe shape (sphere, turned block, the Shapecast part's shape) swept against each part's true shape (`query_shapes::sweep_part`, parry shape cast); Position = where the shape touches, Normal the part's surface normal there |

### Events now fired

PlayerRemoving (on Stop, both sides, with one dispatch so handlers run),
CharacterRemoving (before respawn / LoadCharacter removes the old one),
ScriptContext.Error (message, stack, script), UserInputService
TextBoxFocused / TextBoxFocusReleased / WindowFocused / WindowFocusReleased /
LastInputTypeChanged, Humanoid.PlatformStanding.

### Render and determinism

| What | Rule | Evidence |
|---|---|---|
| Default glow | without a BloomEffect, the bloom pass runs with BloomEffect's defaults (`DEFAULT_GLOW_*`: Intensity 1, Size 24 px, Threshold 2) | Studio's control shot glows ~12 px around a 1-stud Neon bar in a place with no post effects; roblox-editor's halo now within ~8 levels |
| Highlights | at most 255 are drawn, a disabled one counted too; they share masks (`highlight.rs`, `MAX`): an AlwaysOnTop silhouette takes any free place in one, an Occluded one stays at its own place on the screen, two overlapping ones to a mask; overlapping ones are drawn in their order | limit: Roblox docs (Highlight); sharing: ours, same picture |
| os.clock | seconds since the process started (Studio: 2633 s into a long session), not the machine's uptime (Luau's built-in on Linux); `ROBLOX_EDITOR_CLOCK_BASE` (harness only) = Studio's reading at Play + time() | Place A's menu camera, which sways on os.clock, now matches Studio's to 0.15 studs, 0° |
| Coplanar faces | the per-part depth nudge comes from the part's size and position, not its Ref (random per run) | the self-test's night scene read either of two coplanar floors from run to run (8 levels apart) |
| Lighting self-test | material packs off for the lighting steps (`matpack::set_enabled`) | their Studio references were captured offline in an offline Studio, which can't download packs; roblox-editor passed only while its packs hadn't arrived |

### Gap telemetry and coverage

`ROBLOX_EDITOR_GAPS=FILE` (crates/roblox-editor-core/src/telemetry.rs) records, against app/api-dump.json,
every touch of a real member roblox-editor lacks (missing, call-unimplemented,
default-only run-time properties, write-ignored, event-unwired), with the
scripts. build.rs scans the engine's sources for the properties it reads or
writes (`prop(…, "X")`, `ustr("X")`) and the event names it mentions outside
the `event_exists` declaration lists. `--api-coverage` measures the coverage
table (README; ENGINE-GAPS.md has the method and the ranked list).

### Place A gate (self-test `fidelity-place_a`)

Place A in its own process from the self-test's first frame (alongside every
other step: the self-test has 90 s in all): the lobby at 10 s against
Studio's shot (max_mae 34), then START GAME (110, 143) at 12 s, W held at
54 s (3 s) and 62 s (2 s), a click at the view's centre every second from
44 s, Output kept to 74 s. tools/fidelity/play/place-a-server.luau waits for
round 1 and watches `WATCH` seconds (18 here: enemies alive at peak, round,
downed); place-a-client.luau records the walk and the HUD's clip count. Fails on
any Output error, an empty view, the pixel gate, or a match that doesn't
start, spawn a enemy, let the player walk `PLACE_A_GATE_MIN_MOVE` (2 studs) and
fire. The full 60 s of play: `tools/fidelity/play/place_a_match.py` (round 12:
round 1 active 37 s after the probe began, 6 enemies, walked 8.4 studs,
fired 11 shots, downed, 0 error lines).

## Round 13: humanoid states, collision groups, Place A as a game

### Collision groups (crates/roblox-editor-core/src/collision_groups.rs)

PhysicsService groups were a Luau table in each script VM, so the client
never saw the groups Place A's server registers: its weapon rays
(`CollisionGroup = "WeaponRay"`) stopped on the window PlayerClip brushes
and no shot ever hit a enemy. Now one table per Play session is shared by
the server and client runtimes and the physics: ray / overlap queries skip
uncollidable groups on both sides, every collider gets rapier interaction
groups from its part's CollisionGroup (Roblox's 32 groups = rapier's 32
bits: membership = its bit, filter = the groups it collides with), and the
character controller collides as its HumanoidRootPart's group.

### Scripting fixes

- `Instance:SetAttribute` with the value it already has stores nothing and
  fires nothing (Place A's Rounds set ZombiesLeft every 0.05 s: 2236 AttributeChanged
  in a minute before, as many as real changes now).
- A key pressed and released within one frame reaches UserInputService
  (InputBegan then InputEnded): harness taps and very quick key presses were lost.
- Lighting.ClockTime / TimeOfDay / SetMinutesAfterMidnight are one value
  (whole seconds in [0, 24]); ClockTime reads the saved TimeOfDay (was nil).

### Place A played as a game (`tools/fidelity/play/place_a_match.py`)

The client probe aims at the nearest enemy a WeaponRay can reach, bound
right after Place A's camera step (Camera + 1) and before its weapons step
(Camera + 2), so the harness's clicks fire at enemies. Round 13: round 1
active after 35 s, 6 kills, 1010 points, ZombiesLeft 6 → 1 and the round
ending in intermission within the 60 s watched, player not downed, 0
error lines. The gate now also needs ≥ 1 kill and points above the 500
start. Doors and wall buys (tag ZmBuy, hold F → `Buy` remote) and reload
(R, or automatic on an empty clip) work; the HUD shows points, weapon,
clip / reserve and the buy hints.

### Night lighting calibration (tools/fidelity/corpus/night.rbxlx)

Place A's chapel at run time (Shared/NightLighting: ClockTime 07:45, Brightness
0.35, Ambient (8, 9, 14), OutdoorAmbient (12, 15, 24), ColorShift_Top
(140, 175, 230), EnvironmentDiffuseScale 0.08, fog 40–400, GlobalShadows
off, Technology Voxel → Soft) in a roofed room with Place A's spot / point light
values, no spawn ForceField. Studio vs roblox-editor at 10 s: MAE 20.4. The sun
through the walls (GlobalShadows off) matches; the gap is Soft spot lights:
Studio spreads a downward SpotLight (Brightness 2, Range 32, Angle 60) over
the back wall 10 studs off its axis, roblox-editor keeps it inside the cone. The
captures are in `../checks/compare/night/` (a calibration, not in score.json).

Studio also draws the spawn ForceField bubble at 10 s in demo and control
(SpawnLocation.Duration 10); roblox-editor draws no ForceField yet.

### From Studio (Studio, round 13)

**Collision groups** (PhysicsService / WorldRoot):

| Rule | Function | roblox-editor |
|---|---|---|
| Name: empty → "Collision group requires a valid name."; "Default" → "Can not use/change the Default collision group."; over 100 bytes (0x64) → "Collision group name length cannot exceed 100 chars" | | `collision_groups::check_name` (Register, Unregister, Rename) |
| RegisterCollisionGroup: the name check, then ≥ 32 groups (Default counts) → "Cannot register more than 32 collision groups.", then a taken name → "Could not register collision group, the name already exists." | | `CollisionGroups::register` (was: silently ignored) |
| CollisionGroupSetCollidable: on a client while running → "This API can only be used on the server!"; either group unregistered → "Both collision groups must be registered." | | `__rs_cg("set")` |
| GetCollisionGroupId(name): unknown → "Collision group not found." | | `__rs_cg("id")` (was −1) |
| GetCollisionGroupName(id): id > 31 → "The Collision group Id must be between 0 and 32" | | `__rs_cg("name")` |

Proved in Play on the control place (server and client probes): each
message above comes back from the matching call.

**Seat weld** (, the function that names the weld from the
immediate "SeatWeld"; Part0 = seat, Part1 = the root, parent = seat):

- C0 = CFrame(0, Seat.Size.Y × 0.5, 0) and C1 = CFrame(0, y, 0), both with
  the basis built from (0, −1, 0) and (0, 0, −1), i.e.
  Angles(−π/2, 0, 0). 0.5 is.
- R6: y = −(max(root.Size.Y, 0.05) × 0.5 + 0.5) : −1.5 for the 2-stud root.
Measured:   −1.487 on roblox-editor's default R15 rig, root 1.99 over the seat's centre.
- roblox-editor builds the weld this way (library.luau `__rs_seat`) and places
  the seated root at seat · C0 · C1⁻¹ from the weld itself (play.rs), so a
  script editing the SeatWeld moves the sitter as in Roblox. (The old fixed
  1.5-stud offset was only the R6 case.)
- A jump gets a seated humanoid up only when it can jump: its Jumping
  state enabled and a jump height (JumpHeight, or JumpPower with
  UseJumpPower) above 0. Measured in Studio 0.749 with Humanoid.Jump and
  the PlayerModule's jump action: Jumping disabled keeps it seated, so does
  JumpHeight 0 with Jumping enabled; JumpHeight 7.2 with Jumping enabled
  gets it up. Games use this to make Space a car's handbrake.

**Ragdoll**:

- Constru: timer = FInt RagdollDefaultTimerTenthSecond /
  10 = 50 / 10 = 5.0 s (flag, its name stored
  after it; divisor 10.0).
Proved: StateChanged   Ragdoll → GettingUp → Running after ChangeState(Ragdoll).

**FallingDown / GettingUp** (state base starts
every state's timer at 0):

- RBX::HUMAN::FallingDown,: timer = 3.0
  (0x40400000), then GettingUp. roblox-editor: `FALLING_DOWN_S` 3.0 (was a 1 s
  estimate). Proved: StateChanged FallingDown@0.0 → GettingUp@3.0.
The controller's character never tips,   so roblox-editor leaves GettingUp on the next step (`GETTING_UP_S` 0).

**Climbing**:

- Target velocity (). With a ladder (FUN_Studio) and a move
  vector d: if d̂ · flat look ≥ −0.2 (Studio), or there is no floor
  (FUN_Studio = the floor sensor's part, flag CacheAndReduceCallsToFloor
  Studio only caches it), the target is (0, ±|d| × 0.7, 0)
  (Studio; 0.01 under |d| 0.1, Studio; −1 when
  moving away, Studio). Moving away *with* a floor keeps the move
  vector itself: the climber walks off the foot of the ladder. With a floor,
  the target is then bent along the floor normal (FUN_Studio = sensor
  ): Studio if normal.y ≥ cos(MaxSlopeAngle) (Studio), else
  Studio removes the into-floor part. Both leave a vertical target
  vertical. The physics is the Running/Climbing controller Studio
  (Studio + Studio), not reconstructed; its response was measured.
- Controller response, own hidden Studio pid 6184, R6, WalkSpeed 16, per
  1/240 s step: vertical closes 0.625 of the gap (re-grab from −0.8175:
  6.6934, then 10.5663, 11.1109 after two more steps each); horizontal the
  same but at most 3.0902 per step (walk-off 0 → 3.0902 → 9.2705 →
  14.6352). roblox-editor: `physics::climb_step`, `mech::climb_controller`,
  `CLIMB_GAIN_PER_STEP`, `CLIMB_HORIZONTAL_STEP_MAX`, `humanoid_steps`.
- FindLadder (classic, Studio; Studio is the
  ControllerManager sensor). Look = the root CFrame's look vector. Broad
  query: a world box centred reach × 0.75 (Studio) ahead, ± that in
  X and Z, from root.y − (height − 0.3) up to root.y + 1 (Studio).
  Its parts are the *include list* of every later ray (FUN_Studio).
  A down ray of height − 0.3 (only candidates) sets the drop; samples start
  at root.y − drop + step (index 1) every height/3 × 1/7 (Studio), up to index floor((height − 0.3)/step) + 10 (Studio),
  each a ray of reach × 1.5 (Studio) along the look. A TrussPart hit
  (virtual 0x2a8 == 3) succeeds at once; otherwise the rung pattern below
  2.45 × height/3 (Studio, /5 Studio). Reach R6 0.7 / R15 1.2
  (Studio) × head scale; height = half root Y + HipHeight (+ max leg Y
  for R6, Studio). Result stored at sensor  (part, point, hit
  normal) and kept between runs.
- Measured, pid 6184 (gravity 0, root Y 10): a 2-stud truss whose bottom is
  0.9 above the root climbs, 1.1 does not (box top, although samples reach
  +1.157). With a slab (top 9) under the root reaching into the box
  (Z −1..3), a truss spanning Y 6.9–8.9 is not found (the floor hit lifts
  the samples); the same slab ending at Z 0.1 is not a candidate and the
  truss climbs (root 10.378). Earlier: rung gaps 0.2–2 climb, 3–4 do not;
  truss face 1.0 from the root climbs, 1.1 does not.
- ClimbSensorUseLookAsNormal (registered Studio, value Studio;
  `game:GetFastFlag` → true) is read only in Studio (Studio): the ControllerManager sensor replaces its
  normal with the look. The classic Humanoid keeps the ray's hit normal.
- ControllerPartSensor in a ladder mode (Roblox's class reference,
  2026-12-22): the same scan along the part's forward vector, over
  [-LadderSearchOffset, LadderSearchHeight - LadderSearchOffset] from the
  part (6 and 5 unless set, never negative), SearchDistance ahead. The
  offset takes the Humanoid's hip + half root as the scan's height, which
  scales the rung spacing. The defaults end 1 stud up, where the Humanoid's
  query box ends (`CLIMB_QUERY_TOP`). Estimates: the samples' number for
  another top (as many more as reach it), and that the docs' bottom keeps
  the Humanoid's `CLIMB_BOTTOM_MARGIN`. Not measured in Studio.
- When FindLadder runs (Studio): only if the state's row of the
  transition table Studio (0x4c per state, 18 = none) has a ladder
  entry and Climbing is enabled — Running (found → Climbing), Freefall
  (→ Climbing), Climbing (lost → Running); Jumping and Landed have none —
  and then every vtable  updates: Climbing and Freefall 0
  (Studio), Running/Landed/Jumping 2 (Studio). roblox-editor:
  `play::ladder_interval`, `Character::ladder` / `ladder_wait`.
- Tilt. Own hidden Studio pid 6184, R6, 80-stud truss centred (0,40,0)
  rotated about X so it leans over the climber; 1 s averages: 0°
  (0,11.2000,0), 10° (0,10.7205,1.8894), 20° (0,10.4890,3.8164);
  instantaneous 5° (0,10.8239,0.9450), 15° (0,10.6114,2.8328); 30° did
  not climb. Root distance from the truss axis 1.603 / 1.778 / 2.088. Leaning
  away (−5, −10, −20°) the climber bounces off and on (Climbing ↔ Running),
  following the face on average (dz/dy −0.07, −0.14, −0.37). The path
  follows the face exactly (angle within 0.05°) while the speed settles 0.04
  to 0.33 under 11.2. roblox-editor: the target is the vertical climb speed turned
  into the plane of the sensor's hit normal, speed kept
  (`mech::climb_velocity`, a fit, not Studio code); roblox-editor 10°
  (0,11.0288,1.9508), 20° (0,10.5245,3.8306).
- Jumping (constructor Studio, previous state 12): impulse along
  normalize(up − flat look); update Studio tops the velocity along it
  up to 1.06 × jump velocity. Truss and Part ladder: (0,42.0197,32.4547).
- Re-grab trace, pid 6184 (root forced back to the rung on Freefall):
  Climbing → Jumping at a frame start, root velocity (0,11.2,0); the
  impulse holds (0,42.0197,32.4547) for two 1/240 s steps (a third step is
  gravity only: 41.2022); Jumping → Freefall at the next frame start;
  Freefall → Climbing after one step (vy −0.8175); then the 0.625 response.
  StateChanged fires at frame starts, so states change per frame while
  forces act per step. roblox-editor: Jumping cannot enter Climbing (its row has
  no ladder entry), so Climbing → Jumping → Freefall → Climbing takes three
  frames, as in Studio.
- Held Jump (2026-11-11). Table Studio, row = state + 1 (the reader
  Studio indexes `(state + 1) * 0x4c`), 19 columns: 0 ladder found,
  1 ladder lost, 3 no floor, 4 floor, 7 water, 12 Jump. Freefall
  [12,18,18,18,7,18,18,4,…, col 12 = 18]: ladder → Climbing, nothing on
  Jump. Climbing [18,8,12,12,12,18,18,4,18,·,15,15,3,…]: Jump → Jumping,
  ladder lost → Running. Running: ladder → Climbing and Jump → Jumping.
  Climbing's update Studio never reads Jump. So holding Jump does not
  stop a grab. Own hidden Studio (climb-r6/r15.rbxlx, Jump forced true
  every RenderStepped from 2.5 s while walking in): R6 truss Climbing →
  Jumping → Freefall → Climbing at 3.034, 3.500, 4.090, 4.590, 5.062,
  5.652 s; rungs and R15 the same. Running on a floor with Jump held jumps
  even next to a ladder (R15 rungs, 1.17 from the face: Running → Jumping).
  roblox-editor had climbed only with Jump up, so after one jump off it never
  grabbed again. Now `physics::climbs(climbing, on_floor, ladder, jump)` =
  ladder && !(jump && (climbing || on_floor)), used by play.rs.
- Distance from the ladder (2026-11-11). Nothing pulls the climber in:
  Climbing's target has no horizontal part, and the controller only brakes
  the walk-in (≈0.15 studs from 16). The root rests where that runs out
  after the sensor fires, or where the body box meets the ladder. Since
  Running runs FindLadder only every third update, the grab distance
  depends on timing, anywhere between the torso flush and the ray reach
  (reach × 1.5) minus the brake. Own hidden Studio, walking in at 16,
  root to face while climbing (constant over the whole climb): R6 truss
  0.770 (grabbed at 0.863), rungs 0.519 (torso flush, depth 1); R15 truss
  1.435, rungs 1.035. The 4-stud parts with 1-stud gaps ("Tall" lane) are
  only found at a gap (walked into, Running against a wall at 0.48); grabbed
  from a jump, 0.49–0.68. roblox-editor had moved the climber with the old
  radius-1 capsule (`move_character_floating`): root ≥ 1.0 off the face,
  and the round bottom rode out over each rung's lower edge (0.52 → 0.75
  within 4 studs on the Tall lane, more on long climbs). `climb_step` now
  moves the Humanoid body box (`hum_body_shape`, the one Running uses)
  each 1/240 s step with `hum_controller`. roblox-editor 60 fps walk-in: R6 0.809,
  R15 1.609 (Studio's range: 0.5–0.9 R6, 0.58–1.65 R15).
- Top lip, pid 6184, 20-stud truss (top Y 20): Climbing at root.Y 22.4788,
  released at 22.5721 (lowest sample root − 2.557 clears the top; roblox-editor
  threshold 22.557). Climbing → Running with (0,11.2,0); Running's one step
  (0,10.3825,−0.5958): gravity plus 0.5958/step = 143 studs/s² air steering
  (`HUMANOID_AIR_ACCEL`); Running → Freefall next frame; Freefall → Landed at
  22.8555 (0,−1.88,−9.533), then Landed (0,2.19,−14.73). No extra lip push.
- Descent, same truss, moving away: −11.2 until the floor sensor finds the
  floor between root.Y 4.148 and 4.055; then the walk target (vertical
  −4.2000, −0.5906, −0.0831; horizontal 3.0902, 9.2705, 14.6352);
  Climbing → Running at 4.0269 with (0,−0.0831,14.6352) once the ladder
  leaves the sensor (root 0.19 further out); then Running falls to rest.
  roblox-editor (R6 floor reach root − 4.2): walk-off from 4.157, released at
  4.145 with (0,−0.22,12.36); its capsule (radius 1) loses the 1.05 sample
  rays sooner than Studio's body.
- Tests: `ladder_floor_adjusts_scan_origin`,
  `ladder_query_box_ends_above_root`, `climbing_tilted_truss_matches_studio`,
  `climbing_regrab_steps_match_studio`, `climbing_top_release_matches_studio`,
  `climbing_descent_walks_off_like_studio`, `humanoid_ladder_jump_impulse`,
  `humanoid_part_ladder_sensor`, `ladder_scan_uses_rig_height`,
  `ladder_top_releases_when_lowest_sample_clears`,
  `climbing_tilt_velocity_uses_contact_plane`,
  `climbing_held_jump_regrabs_like_studio`, `climbing_hugs_ladder_like_studio`,
  `climbing_tall_part_ladder_stays_close`.
- Ledges (2026-11-11). Studio has no ledge climb for a wall that reaches
  the floor. Studio, rung pattern: a sample counts as a
  hit only if the hit point is within reach (R6 0.7, R15 1.2) of the
  ray's start; the ray itself is reach × 1.5 long, and that length only
  matters for a TrussPart, which succeeds on any hit. `first` is the
  first hit's height up the scan and `run` how far the hits go before the
  first miss. `second` is set by a hit after that miss. The scan fails if
  first ≥ 2.45 × h/3, run ≤ 0, run ≥ 2.45 × h/3, or (no second and
  first ≤ 2.45 × h/3 / 5; 0.49 for h = 3). A block on the floor is hit
  from the first sample, h/21 up, with nothing after it, so it fails. A
  part that is a ladder needs room under it, or a gap and another part
  above. The sample reach only matters for rungs set in front of a wall.
  Own hidden Studio, ledge-r6/r15.rbxlx (scratch places: 8 × h × 6 blocks
  with their faces 6 ahead, walking at 16 with Humanoid:Move from a
  LocalScript), ~110 fps with 3D off:
  - Blocks of 2.5, 3, 3.5, 4, 4.5, 5, 6 and 8 studs, R6 and R15: Running
    throughout, root at rest height (R6 3.000, R15 3.192) with the torso
    against the face (z −5.53 / −5.48 for a face at −6). A 2-stud block is
    stepped onto, then the character runs off its far side.
  - 1-stud table top at 2–3, and a single 0.4 bar at 2.6–3.0: Climbing for
    ~0.12 s (table) or ~0.18 s (bar), then Running onto the top (root
    6.000 / 6.192), across it and off the far side.
  - 2-stud shelves at 1–3, 1.5–3.5 and 0.8–2.8 (nothing under them): the
    character is found, climbs 0.2–0.8, then loses the pattern because the
    run now starts under 0.49. It flickers Climbing ↔ Running against the
    face and never gets on: R6 shelf 1–3 made 40+ switches in 2.6 s and
    peaked at root 3.58 (R15 3.67); shelf 1.5–3.5 peaked at R6 4.42,
    R15 4.14. On the loaded machine at ~15 fps, Studio's longer frames
    climb further per frame (the sensor runs once a frame while the
    controller steps at 240 Hz), so it did get on (R6 1.5–3.5: one climb
    3.0 → 4.465 over two frames). That outcome depends on frame rate in
    Studio too. A 3-stud shelf (1–4) is not a ladder (run ≥ 2.45).
  - Tops, 12-stud truss or rungs (2 × 0.4 × 1 every stud, top 12), on
    their own or against a 10 × 12 × 10 platform. Climbing lasts R6 truss
    1.042 / 1.050 s, rungs 0.954 / 0.963 s; R15 1.050 / 1.041 and
    0.970 / 0.971. The first Running frame is at root 14.62–14.92 (truss)
    or 13.94–14.04 (rungs). Most runs then show Freefall → Landed within
    0.1 s (R6 truss with platform stayed Running), standing on top at R6
    15.000 / R15 15.192 (top 12 + rest height) 0.1–0.2 s after letting go.
    From there it runs on across the top, off the column's far side or
    along the platform. It never slides back down the face or hangs at
    the lip. Nothing pushes it over: the vertical climb speed it keeps,
    plus walking on, carries it (Climbing's update Studio has no
    exit impulse).
  roblox-editor: the same lanes in the real app (hidden `--play` runs of the
  same places, the LocalScript using `time()` because roblox-editor's
  DistributedGameTime stays 0), and in the test harness at 30–240 fps,
  give the same states and end positions: no block climbs; the table and
  the bar get climbed; the shelves flicker; truss and rung tops end on top
  (R6 climbs 1.038 / 1.050 s for truss and 0.98 s for rungs, R15 1.05 /
  0.98). The only difference is at the R6 lip, where roblox-editor's floor rays
  find the top on the first Running frame, so it goes straight to Running
  with no Freefall → Landed. Tests: `walking_into_a_block_never_climbs_like_studio`,
  `overhang_ledges_climb_like_studio`, `ladder_tops_carry_over_like_studio`,
  `rung_ladder_top_release_matches_studio` (rungs are kept up to root
  13.871; Studio's first Running frame was 13.942 / 13.992). They pass on
  the reworked climbing code without changes. Mutations show they catch
  regressions: dropping the 0.49 single-run rule makes the 2.5-stud block
  climb; zeroing the climb velocity on letting go means the character never
  gets onto the bar.
- Open: the controller Studio itself (why tilted speed settles lower),
  R15 response constants (only R6 measured), the floor sensor's exact reach
  and caching while climbing.

**Swimming**:

- Desired velocity = the move vector v; when its horizontal length is over
  2 × |v.y| it swims flat with v's full length.
So   the velocity closes on the move vector at 35 /s and Jump settles at   500 / 35 ≈ 14.3 studs/s up. roblox-editor: `SWIM_GAIN`, `SWIM_RISE_SPEED`   (was 8, estimated). The idle float is the water's buoyancy, not this   state: `SWIM_FLOAT_SPEED` stays an estimate.

**Attributes**:

- Empty → "Attribute name cannot be empty"; over 100 bytes (0x64) →
  "Attribute name exceeds 100 character limit"; any byte that isn't
  alphanumeric (isalnum), '_' or '-' '.' '/' (c − 0x2d ≤ 2) → "Attribute
  name contains illegal character '%c'". roblox-editor: `check_attribute_name`
  (runtime.rs), `ATTRIBUTE_NAME_MAX`. Proved with "", "a b", 101 × "x"
  and "ok_-./9".

Seated was located; the re-sit cooldown wasn't found
in it, so `SEAT_COOLDOWN_S` stays an estimate.

## Round 14: API surface (from Studio)

**Member access messages** (Luau instance bridge, Studio; strings at
…). The stubs (crates/roblox-editor-engine/src/stubs.rs) and the runtime
use Studio's own wording:

- `%s is not a valid member of %s "%s"` (, raised from
 and five other sites) — a name the dump doesn't have.
- `Unable to assign property %s. Property is read only` (,
) — a read-only stub or property.
- `%s is a callback member of %s; you can only set the callback value, get
  is not available` (, raised by the __index path at
): **reading any callback errors, set or not.**
  roblox-editor did answer callback reads (the stored function, or nil); now
  `index` refuses for every member the dump marks Callback, and the engine's
  own Invoke code reads them through `__rs_get_callback`. The coverage probe
  counts that error as "exists"; only OnInvoke / OnServerInvoke /
  OnClientInvoke (which roblox-editor calls) count as "real".
- Also in the bridge, not yet used by roblox-editor's messages: `Unable to assign
  property %s. It is not scriptable`, `… %s
  expected, got %s`, `… EnumItem of type %s expected, got an
  EnumItem of type %s`.

**Model.WorldPivot** (registration, category "Pivot"):

The box takes each   part's half size through the absolute   rotation matrix: the parts' real extents, not   their centres. roblox-editor's `model_pivot` fallback did the centres only;   now the extents (two parts 10 and 2 studs long at x 0 and 10: pivot x 3,   was 5). (With a PrimaryPart roblox-editor keeps the documented   PrimaryPart.CFrame · PivotOffset.)
- Setter: records an undo step when the value changes , applies it through the model's virtual setter, then   raises the property-changed signal for WorldPivot (descriptor ). roblox-editor now fires Changed("WorldPivot") /   GetPropertyChangedSignal("WorldPivot") after storing it (PrimaryPart's   PivotOffset, else WorldPivotData).

**BasePart pivot**: a part's pivot is CFrame · PivotOffset, as in Roblox.
`BasePart:GetPivot()` returns it, `BasePart:PivotTo(target)` sets
CFrame = target · PivotOffset⁻¹, and a DragDetector on a part drags that
pivot. roblox-editor used the part's CFrame for all three, so a mesh with a
PivotOffset 17 studs up (pivot at its top) landed 17 studs too high.
Source: Roblox docs (PVInstance:PivotTo, BasePart.PivotOffset); test
`part_pivot_to_and_get_pivot_use_the_pivot_offset`.

**UserInputService:GetGamepadConnected** (registration, implementation): the UserInputType is looked up (FNV-1a over its 4 bytes: basis 0xcbf29ce484222325, prime 0x100000001b3) in the service's gamepad table; found → that entry's connected byte, not found → false. No error for non-gamepad values. roblox-editor: Gamepad1…8 against the pads its device scan saw, else false.

**Tween.PlaybackState** (registration, category "Behavior"):
a plain field read; its values come from the tween's
run (library.luau `run_tween`: Begin, Delayed while DelayTime runs,
Playing, Paused, Completed, Cancelled).

## Round 16: Studio's window, measured in an offline Studio

| What | Studio | roblox-editor | How it was measured |
|---|---|---|---|
| Q / E fly direction | along the camera's own up: E held 600 ms with the camera pitched down moved it along CFrame.UpVector (0, 0.914, −0.406) exactly | `camera.rs` `fly` uses `Camera::up()` | a Studio MCP bridge `key e` on the viewport, positions read with `run_luau` |
| Fly keys | WASD / Q / E work with the mouse anywhere | anywhere but a focused text field / script editor / game TextBox / Play input | Studio behaviour; self-test `camera-keys-anywhere` |
| Explorer sibling order | ReflectionMetadata ExplorerOrder, then name A–Z (Camera, Camera, Terrain, SpawnLocation, Ball, Baseplate, Blue…) | `explorer.rs` `sorted_children` with `studio_panels::explorer_order` | Workspace expanded in Studio vs `workspace:GetChildren()` order |
| Explorer start state | every service collapsed | the same | screenshot |
| Menus | items, order and shortcuts as in checks/ui/studio/menu-*.png; File menu 233 px; shortcuts left-aligned after the longest label | `studio_ui.rs` (contents), `studio_actions.rs` `menu_metrics` | menu popups screenshotted by window id; `list_actions` for texts and shortcuts |
| Test drop-down | Test, Test Here, Run, Server & Clients | the same (Server & Clients disabled) | popup screenshot |
| Account menu | Add Account, Log Out | the same | popup screenshot |
| Ctrl+V / Ctrl+Shift+V | paste / paste into | egui-winit turns both into a Paste event, and only when the system clipboard holds text: copy now writes a line there, and Shift held at the Paste means Paste Into | egui-winit 0.36.2 `is_paste_command` |

### Round 16, read from Studio

| What | Studio's code | roblox-editor |
|---|---|---|
| Fly direction | : the key vector at [rsi] is multiplied by the camera's 3×3 rotation loaded from,,; the look column is negated with the sign mask. The y (Q/E) term uses the rotation's up column, so Q/E move along the camera's own up axis. The step is × Camera Speed, and × Camera Shift Speed while Shift is held unless and a setting at == 1 both hold — that exception is not identified yet | `camera.rs` `fly`: normalise the key vector, then right·x + up·y + forward·z (the same orthonormal basis); measured in an offline Studio: E moved along CFrame.UpVector exactly |
| StarterPlayer.GameSettingsAvatar |  | Avatar Settings (`studio_panels.rs` `set_avatar_type`): an unchanged value makes no edit and no undo step |
| ReflectionMetadataClass.ExplorerOrder | (int, category "Reflection") | `explorer.rs` `sorted_children` reads it from Studio's ReflectionMetadata.xml; then name A–Z, as measured |
| Test Here | the action SimulationPlayFromCameraAction is declared (name, title key Studio.TestingControls.Title.TestHere, tooltip key, mode string "PlayHere", whose only code reference registers a "RunTools" flag). | `start_run(TestHere)` |
| Paste Into / at Original Location | the action names are (action tables); register the PasteDataModelActions flags (owners "Common", "BuilderTools"), not the paste itself | keys from Studio's own action list (`list_actions`) |

## Round 17: drag, box select, Output and Properties, measured in an offline Studio

Measured over a Studio MCP bridge in the hidden Studio (1280×891, the control place);
pictures in `checks/ui/studio/`.

| What | Studio (measured) | roblox-editor |
|---|---|---|
| Part drag, snap off | a 4-stud cube at (−12, 2, −16), pressed and dragged with the Select tool, slid over the baseplate to (−9.33, 2, −1.98): it stays resting on the surface under the cursor (Y = 2 = half its height), keeps the grab offset along the surface | `part_drag.rs`: centre = surface hit − grab offset (in the surface plane) + normal × half-extent along the normal |
| Part drag, 1-stud snap | the same drag ends at (−7, 2, −2): the axes along the surface snap to the Move increment, the axis along the normal doesn't | axes with \|n\| < 0.9 snap to `move_inc` when snapping is on |
| Drag onto a part | lands on top of it (the surface under the cursor is the other part's) | `drag_surface`: the nearest part under the ray, the dragged parts skipped; else the ground plane Y = 0 |
| Undo | one Undo returns the part | one "Drag" step (`record_props`) for the whole selection |
| Box selection | parts highlight while the box is dragged | the selection is recomputed every frame from the box (`marquee_pick`) |
| Output colours | print (183, 184, 194), warn (245, 118, 48) bold, error (231, 87, 80) bold, info / stack (139, 175, 248); server bar (0, 204, 103), client bar (52, 154, 213); 15 px line pitch | `output_panel.rs` constants |
| Output line | "message - Script:line" (the source's last name); error then "Stack Begin", "Script 'Full.Name', Line N - Script:N", "Stack End"; timestamp "HH:MM:SS.mmm  " (local), off by default; Show Context off, Show Source on | `output_panel.rs` `parse` / `line_job`; `runtime.rs` `report` adds the stack lines |
| Properties metrics | rows 21 px + 1 px line, category band 25 px, name indent 25 px, divider at 195 / 407 px (48 %), text (188, 190, 200), read-only (73, 77, 90), bands (32, 34, 39), background (25, 26, 31), unticked box (40, 41, 49) | `properties.rs` constants |
| Properties order | category order Appearance, Data, Transform, Pivot, Behavior, Collision, Part, Assembly, Surface Inputs, Surface, others A–Z, Permissions; within a category ReflectionMetadata PropertyOrder then name A–Z ignoring case | `props_layout.rs` (unit test against all five captures) |
| Part mass rows | Mass 6.72 for 4 × 1.2 × 2 Plastic (density 0.7); AssemblyMass "inf" when anchored; AssemblyRootPart the part; AssemblyCenterOfMass its position | `properties.rs` `prop_row` |

### Round 17, from Studio

Read from `~/.local/share/roblox-editor/studio/Studio` (sha256 81be5bc2…, an offline Studio) and from the DraggerFramework inside `BuiltInPlugins/Optimized_Embedded_Signature/SelectDragger.rbxm`. Theme colours were confirmed by asking the hidden offline Studio (`settings().Studio.Theme:GetColor`).

| What | Studio's code | roblox-editor |
|---|---|---|
| Output colour per message type | builds a list of theme colours indexed by message type: 0 Log → StudioStyleGuideColor 37 MainText (188, 190, 200), 1 Information → 45 InfoText (143, 180, 255), 2 Warning → 43 WarningText (245, 118, 48), 3 Error → 44 ErrorText (231, 87, 80), 4 System → 46 SensitiveText (223, 106, 247); sets it as the foreground (QTextFormat property 0x821) and FontWeight (0x2003) 63 (DemiBold) for types above Information, else 50 | `output_panel.rs` PRINT / INFO / WARN / ERROR; warnings and errors in Builder Mono Bold (no semi-bold face ships) |
| Output type names |: 0 "Log", 1 "Information", 2 "Warning", 3 "Error", 4 "System" (Studio.App.RobloxOutputRibbonDropdown.*) | kinds Print / Info / Warn / Error |
| Context bar |: context 1 (client) → `<span style="background:#349AD5">&nbsp;</span>`, 2 (server) → `#00CC67`, else `&nbsp;`; then one more `&nbsp;` | the bar is one monospace space wide, then one space |
| Timestamp |: `QTime::toString("hh:mm:ss.zzz")` of the message's time (local) | `app.rs` `timestamp` in local time (libc `localtime_r`) |
| Stack after an error |: "Stack Begin"; per frame (0xa0 bytes each; frames with line < 0 skipped) "Script '{}', Line {} - function {}" when the frame has a function name, else "Script '{}', Line {}"; "Stack End"; posted as MessageInfo (blue) | `runtime.rs` `report_frames`, with the frames from Luau's own `debug.traceback(thread)` (C frames and roblox-editor's own chunks left out); unit test `error_stack_lines` |
| Box select | DraggerSchemaCore.beginBoxSelect (line 9): candidates are Workspace's unlocked BaseParts as their selectable (top Model or the part); centre = Model:GetBoundingBox().Position, else the part's ExtentsCFrame.Position (in a Tool: the part's Position); visible Attachments by WorldPosition. DragSelector.updateDrag (line 110): on every mouse move once `(mouse − start).Magnitude >= 3`; getSelectionFrustum (line 48) makes 4 planes from the camera rays through the box's corners; in when `(Center − origin):Dot(normal) >= 0` for all four; Shift / Ctrl extend from the selection at the press | `viewport.rs` `marquee_pick` (one centre per selectable, a Model by its parts' box, plus each `Visible` Attachment by its `WorldPosition`; the old "parts over 200 studs" filter is gone: only Locked parts are skipped); `mech::DRAG_SELECT_MIN_PX` = 3 |
| Attachment selection | a selected Attachment draws its widget: a green sphere at the attachment with a yellow `Axis` arrow and an orange `SecondaryAxis` arrow, over the scene; an Attachment with `Visible` on draws the green sphere alone (also unselected, as Studio does); Move / Rotate drag it too (Local space uses the attachment's own axes; Scale has no handles, it has no size); Attachment Properties show `CFrame` and the computed `WorldCFrame` as Position / Orientation frames, and `Axis` / `SecondaryAxis` / the `WorldAxis` pair read out of the CFrame | Studio capture supplied by the reporter; sizes in sphere radii (sphere 0.1875 studs, shaft back 2 R / cone base 3.2 R / tip 4.2 R, shaft 0.15 R, cone 0.3 R × 1 R; alpha 0.8, slightly see-through); `adorn.rs` `attachment_gizmo_draws` / `attachment_sphere_draw`, `viewport.rs` `collect_attachment_gizmos` / `gizmo_attachment_updates`, `properties.rs` `attachment_axis_change`, `props_layout.rs` |
| Drag: grab point | dispatchWorldClick.buildFreeformDragInfo (line 44): with grid snap on, the clicked point is rounded in the clicked face's TargetMatrix on X and Z: `math.floor(x / grid + 0.5) * grid` | `part_drag.rs` `start_part_drag` |
| Drag: surface frame | DragHelper.getSurfaceSnapForPartTreatedAsBox (line 578), buildSurfaceMatrix (line 175): the face is the box axis most aligned with the hit normal; the frame's origin is the face corner nearest the hit, Y = the face normal, X = −(normal × edge) with edge the face axis whose edge is nearer | `part_drag.rs` `Face::of_box` |
| Drag: snapping | DragHelper.computeDragSnapping (line 951): the hit, in the target frame, moves by `floor(x / grid + 0.5) * grid − x` on X and Z (never along the normal); soft snaps to the target's edges within `0.02 · sin(rad(FOV)) · camera distance · margin` | `Face::snap` on the target face (was: the part's centre on world axes); soft snaps not built |
| Drag: placement | DragHelper.getDragTargetNew (line 1187): the grab point goes to the snapped hit and the selection's bounding box rests on the surface, lifted `0.5 · size.Y − offset.Y` along the normal | `update_part_drag`: centre = hit − in-plane grab offset + normal × the selection box's half-extent (several parts: their world-aligned box) |
| Properties: collapsed categories | uses a category's remembered open state; with none, the set built {"Surface", "Surface Inputs"} starts collapsed and the rest open | `props_layout.rs` (Surface Inputs added) |
| Properties: category order | not found as data: the category strings are used only by property registrations and the translation table built | kept as captured |
| Properties colours | theme: MainText (188, 190, 200), disabled (73, 77, 90); CategoryItem / Border (32, 34, 39); MainBackground (25, 26, 31); CheckedFieldBackground (40, 41, 49) | the same constants (measured, now confirmed by the theme) |

## Round 18: Properties editors, measured in an offline Studio

| What | Studio (measured / read) | roblox-editor |
|---|---|---|
| BrickColor popup | `ColorPickerPopup` 368 × 400 on (25, 26, 31); pointy-top hexagon cells 26 × 29, centres 27.75 px apart, rows 24 px apart from y 22.9, row r holding 7 + min(r, 12 − r) cells starting at x 100.5 − 13.875 · min(r, 12 − r); `BrickColor.palette(0 … 126)` fills the rows in order; grey row at y 339.5 from x 30.8; More Colors bar (53, 55, 65) at y 365; current colour ringed 2 px red outside 2 px yellow | `color_editors::popup_cells`, unit test `studio_layouts` |
| Select Color | Qt QColorDialog 522 × 399: field 220 × 200 at (248, 21), hue = 360 − x · 360 / 219, saturation = 255 − y · 255 / 199, drawn at value 200; cross = 20 × 2 and 2 × 20 black bars; value strip 13 × 200 at (486, 21), value = 255 − y · 255 / 199, arrow at its right; basic colours R ∈ {0, 170} (rows 0–2) or {85, 255} (rows 3–5) by column parity, G = 0 / 85 / 170 / 255 by column pair, B = 0 / 127 / 255 by row; HSV as QColor (grey 163, 162, 165 → 260, 5, 165) | `color_editors::color_dialog_ui` |
| Colour edits | live on the part while the dialog is open; OK = one undo step; Cancel restores | `properties.rs` `color_editors_ui` |
| Sliders | ReflectionMetadata UIMinimum / UIMaximum / UINumTicks / SliderScaling; step = range / UINumTicks, 20 without (Transparency 0.05, ParticleEmitter.Drag 0.25, ShadowSoftness 0.01, measured by dragging) | `prop_slider.rs`, unit test `studio_steps` |
| Slider editor | 65-px spin box then slider; handle 9 × 14 (53, 55, 65) edged (32, 34, 39); groove 2 px; editor background (40, 41, 49); row selection (19, 35, 93) | the same constants |

## Round 19: engine fixes from the person's own games, measured in an offline Studio

Calibration scenes (`tools/fidelity/corpus/*.rbxlx`, `"calibration": true`
in corpus.json, run only when named: `fidelity.py run --places bloom`):

| What | Studio (measured) | roblox-editor before → now | Where |
|---|---|---|---|
| Neon bloom (`bloom`: orange Neon balls of 1, 2, 4 studs at 15–60 studs, a white ball, a bar, over black) | a smooth halo in the part's hue, the same width in pixels at every distance: two Gaussians of σ 3.28 and 8.72 px (863×675 view), 0.533 of the wide one, 2.98 × the colour value next to a Neon part (Neon is 4× its colour); the halo's hue is the colour value's (green / red 0.651 for Color (255, 170, 0)), not linear light's (0.444). Fit RMS 1.06 levels over 32 px, R and G | 4 rings × 8 taps of the full image at Size/4 steps, threshold subtracted per channel: concentric rings and petals, a red halo on orange, blue on cyan → bright pass at half resolution (per pixel: hue √(c / max) × (max − Threshold) × 1.49), separable two-Gaussian blur with every texel weighted, bilinear composite before the tone curve. Ball4 +2 / +6 / +12 px: Studio 219 / 163 / 71, roblox-editor 212 / 155 / 67 | `shader.wgsl` fs_bloom_*, `mech::BLOOM_*`; self-test `bloom-smooth` (phases 114–115) fails on a rise > 1 level, a kink > 6, petals > 2.5 px, a profile > 14 levels off Studio's or the wrong hue (the old bloom: kink 16.3, profile 20.9 off, green / red 0) |
| Local lights, LightingStyle Soft (`lightcap-soft`: PointLights Range 12 at 4 studs over a (40, 40, 40) floor, Brightness 0.5–32, four overlapping, one Range 45) | 38 / 67 / 112 / 164 / 211 under Brightness 2 / 4 / 8 / 16 / 32; the four overlapping 210 | 34 / 63 / 106 / 158 / 205; 206: no cap needed | unchanged |
| Local lights, Realistic (`lightcap-real`) | 96 / 170 / 220 / 235 under Brightness 1 / 2 / 4 / 8; 4 studs off, 75 at Brightness 4 | 43 / 42 / 74 / 121; 56 | **open**: near a light Studio's Future falloff is far brighter (an inverse-square-like core the fitted model lacks) |
| CFrame.lookAt near vertical | right = look × up however short (1e-5 off straight down keeps right +X); exactly parallel: right = look × X (down: right +Z, up +X; up: right −Z); the two-Vector3 CFrame.new(pos, at) already falls back 1e-5 off vertical | fell back below 1e-8 with look × Z: a top-down camera turned 180° | `ltypes::look_at` / `look_at_legacy`, unit test `look_at_vertical_like_studio` |
| Script camera roll | Camera.CFrame's whole rotation is the view | the view kept yaw / pitch only (no roll; pitch −π/2 has cos < 0 in f32 and flipped it) → `Camera::basis` from the script's CFrame, dropped once anything turns the camera by yaw / pitch | `camera.rs` |
| Lowercase datatype members | CFrame `lerp`, `toAxisAngle`, `toEulerAngles`, `toEulerAnglesXYZ`, `toEulerAnglesYXZ`, `toOrientation`; Color3 `lerp` (everything else probed matched) | missing → aliases. Place B's Poppercam calls `toAxisAngle` every frame | `ltypes.rs` |
| UserSettings():IsUserFeatureEnabled | UserNewPoppercam4 true (the Popper camera), UserPoppercamLooseOpacityThreshold true, … 16 names the corpus games ask; UserAllowDisableCustomAnims2 and UserPortraitPopperFix error | unknown names errored, so Place B's PlayerModule fell back to Poppercam_Classic and the camera never pulled in | `library.luau` user_features |
| Technology → LightingStyle on load | ShadowMap (Place B's og.rbxl saves only Technology 3) reads Soft with PrioritizeLightingQuality true | Realistic, false | `mech::TECHNOLOGY_SOFT`, `TECHNOLOGY_QUALITY` |
| See-through parts | back faces aren't drawn; from inside a translucent part nothing of it shows (Place B's camera sits inside a Transparency 0.55 Neon union); a translucent file-mesh sheet (MeshPart, SpecialMesh) shows its front from inside its box too, its back only when DoubleSided (Studio 0.747, checks/translucent-inside) | both faces drawn: a pale wash over the whole view → built-in shapes and file meshes cull back faces (per part: a DoubleSided part sharing a mesh gets its own slot); only two-sided unions are skipped while the camera is inside their box | `render.rs` transparent_culled, `mesh_cull_slot`, `camera_inside` |
| See-through blend (parts, Decals / Textures, SurfaceAppearances) | each layer mixes into what's behind it by its alpha in Studio's scene encoding (≈ the square root of linear light; fitted e = (L × 0.25 × exposure)^0.525), not in linear light: white at Transparency 0.5 over black 135, black at 0.6 opacity over white 162, two white 0.5 layers 193. A Decal / Texture draws on a host at any Transparency (1 included) at (1 − its Transparency) × texel alpha, never scaled by the host's. SurfaceAppearance AlphaMode Transparency on a part at Transparency 0 is alpha-to-coverage (a 4-sample checkerboard dither between quarter steps; the mean ≈ the blend), blended above 0 (Studio 0.747, checks/alpha-hosts) | blended in linear light: 182 / 195 / 208, so dark see-through layers (a black blob shadow, a black decal) nearly vanished over dark floors → decals and see-through parts draw into a copy of the MSAA scene in that encoding (per sample), decoded back where they covered; ROBLOX_EDITOR_LINEAR_BLEND=1 for the old blend. Not done: Studio's alpha-to-coverage dither (drawn as a blend), and Studio resolves MSAA edges in the encoding too (roblox-editor in linear light) | `render.rs` SeeThrough, `see_out` / `fs_see_encode` / `fs_see_decode` in shader.wgsl |
| A character held by movers (Place C's ship: PlatformStand, a Vector-mode LinearVelocity with MaxForce 1e7, AlignOrientation Responsiveness 40) | stays on the plane Y = 400 and turns toward the align | fell and played `fall` → a Vector-mode LinearVelocity (the default mode, World) with MaxForce ≥ `MOVER_HOLDS_CHARACTER_FORCE` sets the whole velocity; a non-rigid AlignOrientation eases the yaw at its Responsiveness | `play.rs` client_root_movers |
| Parts welded to a character (Place C's ship, welded to the HumanoidRootPart) | move with it as one assembly | simulated loose: fell and were destroyed → carried at their weld offset (`Rig::refresh_attached`), left out of the simulation | `rig.rs`, `play.rs` |
| Parts that only the client has, joined to its own character by its rigid joints | parts joined by rigid joints are one assembly, whichever instance they lie in; an Anchored part holds the assembly (Roblox docs, Assemblies). **Estimated**, not measured in Studio: the depth and the steps of the contacts, and that of two characters joined to each other one carries the other as a passenger (scripts read one assembly, as the docs say; the carrier does not feel the other's weight as part of its own body) | only those inside the character's model were its body; others followed it but pushed nothing, and a freed one was thrown down at 199 studs/s → collected by the joints from the root on; a freed part goes on as fast as it moved; a mover in such a part acts on the body. One that is the assembly's root (a car the client made, heavier than the character) carries the speed scripts read and write there. A joint that only the client has never gives it a part of the server's | `play_humanoid.rs` client_extra_parts, `physics_client.rs` hum_owned, `physics_humanoid.rs` set_client_movers |
| The speed of a part in the moment its assembly changes (weld made, off or destroyed, before physics steps again) | **estimated**: the whole's motion where the part's own assembly now has its centre of mass, and the next step goes on with it; a script's write or push in that moment counts on top. In Edit and before the first step what was written stays with the root (REE assembly_reads "read linear Z ... 0 0 0") | 0, or the speed of the whole's centre without the turn's share → from the speed physics last published; a piece of a turning assembly flies off along the turn (v + w x r at its own centre: mechanics, **not measured** in Roblox). A speed or spin written in the same step before the split is the whole body's first and is divided the same way, also for a body that was anchored and is let go in pieces; if letting go changes the root, the new root's own motion counts (REE assembly_reads "reroot anchor none X root=Z velocity=0 0 0"). Not covered: welded, written and unwelded all within one step (a push then is the pushed piece's alone). Bodies that become one take speed, spin and centre from the root's, or where that was at rest from the first that moved (order **estimated**) | `world_part.rs` live_motion, settle; `physics.rs` add_assembly |
| When a push counts (ApplyImpulse, ApplyImpulseAtPosition, ApplyAngularImpulse) | in the first physics step after the call, every call of a frame (Roblox staff, [DevForum 897999](https://devforum.roblox.com/t/activated-new-part-physics-api/897999?page=3), 8 January 2021); at the assembly's centre of mass, or at the position given (Roblox docs, BasePart). So the speed read right after the call is still the old one | a push counted for the mass at the call, and of pushes through different parts of one body only the last counted → every push of the frame adds up, and where parts were joined on or let go since the call, the same impulse at the same place meets the mass, centre and inertia the part's assembly has at the step. **Estimated**: a body that was whole at the call and is taken apart before the step takes the push whole, and its pieces fly on together; by the staff's sentence the pushed piece alone might take all of it (Studio list, number 05). A push on an anchored part that is let go in the same step does nothing: its mass counts as infinite (Roblox docs, Assemblies), but no source speaks of this moment | `world_part.rs` write_before_split, push_as_joined; `play_limb_tests.rs` |
| AssemblyRootPart of two parts that weigh in the same | the docs' order is Anchored, not Massless, RootPriority, size (a factor for seats, HumanoidRootPart, Torso); for a tie they say nothing. **Estimated**: the part made later (adapted from roblox-engine-emulator src/world/joints.rs), so of two equal characters joined to each other the later one has the root | unchanged | `world_part.rs` pick_root |
| Humanoid.PlatformStanding on the client | fires on the client when the server sets PlatformStand (the client's state enters PlatformStanding) | only in the VM that set it → also fired on the client from the state | `play.rs` fire_humanoid |
| Place C's leftover idle track | at 1 s Studio's character has no Animate yet (offline appearance loading), so its Animate misses PlatformStanding and keeps an idle track that never loaded (WeightCurrent 0, Length 0) | roblox-editor's Animate is in the character before CharacterAdded, as online, and stops its tracks as Animate does on the event: Place C's `animation` area reads 0 from this offline artifact | `tools/fidelity/probe_states.luau` (corpus `place-c-probe`) |
| Terrain editing | Terrain:FillBlock / FillBall / FillCylinder / FillWedge / FillRegion / Clear / ReplaceMaterial, SetMaterialColor / GetMaterialColor (Place C builds every planet surface with FillBlock, Place B its water) | warned and did nothing → voxels edited (share inside = 0.5 − signed distance / 4 studs; a material takes a voxel at the larger occupancy, Air carves), written back to SmoothGrid once a step (SmoothGrid encoder, unit test `fill_encode_round_trip`) and replicated: drawn and collided (a character dropped on a filled slab rests at its top + 3.19) | `terrain.rs` encode / fill, `runtime_ext::terrain_call` |
| Rays and terrain | WorldRoot:Raycast and FindPartOnRay… hit terrain, with its material and the surface normal | never saw terrain → where the voxels' occupancy, blended between centres, crosses 0.5 (the mesher's surface): half-stud steps refined by bisection; water isn't hit yet | `runtime_ext::terrain_hit` |
| Humanoid.FloorMaterial on terrain | the voxel's material | Plastic → the first solid voxel under the root | `physics::terrain_material_under` |

## Round 20: performance, from Studio (Studio)

| What | Studio does | Where |
|---|---|---|
| Humanoid.RootPart and Torso | both registered under "Data"; **one getter for both**. RootPart has no setter (ReadOnly), Torso has one. The slots are 16-byte part references in the order of the rig's name tables: R6, R15. So RootPart / Torso = HumanoidRootPart, else UpperTorso (R15) / Torso (R6). roblox-editor returned nil without a HumanoidRootPart and had no Torso at all before this round; both now follow this (`ROOT_PART_FALLBACK_R15` / `_R6`, crates/roblox-editor-engine/src/runtime_ext.rs) | registration; getter (this − 0xc0) →; Torso (begins with permission checks; its body wasn't read, so a written Torso is stored as an ordinary value in roblox-editor) |
| FindFirstChild | a straight scan of the child list comparing the name's length, then its bytes; the **first** match in child order is the result, and it then passes an access check or the call returns nil (it does not go on to a later child of the same name). No index. roblox-editor's journal-kept name index (round 20) returns the same child: first in child order among same-named children; roblox-editor has no locked instances, so the check never applies | registration ("findFirstChild", arguments "name", "recursive") →; non-recursive → scan; recursive |
| SelectionSurfaceGuiCullAngle | FInt **20**, by its name a limit on selecting (gamepad / GuiService selection) SurfaceGui objects seen at an angle; no reader references it directly, so what the 20 measures wasn't confirmed and roblox-editor doesn't use it. roblox-editor's own SurfaceGui cull is the face's side: drawn only when the camera is in front of the face (unchanged) | name set, value (FInt values sit 8 bytes before their name slot), |

Not from Studio (roblox-editor's own, round 20): the SurfaceGui split bound
(0.5 px of perspective error, `GUI_SURFACE_AFFINE_ERR_PX`; since the
frame-time round of 2026-12, AlwaysOnTop SurfaceGuis only: world ones are
projected by the GPU), drawing only
GUI items that can cover a pixel centre, skipping the walk of unseen
clipped SurfaceGuis, the interrupt's clock check one call in 256, and the
journal readers (GUI roots, lights, client joints, child names). None
changes a value a script reads except that an unseen SurfaceGui's layout
is the one from its last walk.

## Round 21: terrain, measured in an offline Studio and read from its shaders

The last column says where roblox-editor builds it.

**Superseded (2026-11-10, "Terrain against textured Studio" below): the
offline Studio now draws textured terrain.** Earlier: Studio asks for terrain
TexturePacks as KTX2 representations (`7rdo`, `doNotFallbackToBaseline`);
with FStringTextureTranscodeRollout off it asks for the baseline pack but
never fetches the maps inside it (SSL "certificate unknown" in
the local backend.err). So an offline Studio shows each material's `avgAlbedo`
(FStringTerrainColorTable) recoloured by MaterialColors. The terrain corpus
runs roblox-editor with `ROBLOX_EDITOR_MATPACKS=0` so both draw the same fallback;
with packs roblox-editor draws the real textures (same shader, layer ≥ 0).

### Voxels

| What | Studio | Source / roblox-editor |
|---|---|---|
| Occupancy byte | round(share × 255); read back as (byte + 1) / 256; a share that rounds to 0 leaves Air | ReadVoxels after FillBlock / FillBall (terrain-probe: docc 0.0 on all five fills); `occupancy_to_byte`, `mech::TERRAIN_OCCUPANCY_SCALE` |
| FillBlock share | 0.5 − d / 4 with d = max over axes of (\|p\| − half size) (a box distance, not Euclidean at corners) | probe Fill tests; `runtime_ext::box_distance` |
| Surface crossing | from an occupied voxel to air at t = its occupancy (samples 0.5 + 0.5 × occupancy, so any occupied voxel is inside); surface-nets vertex = mean of the cell's crossings. Lone voxel tops 3.33 / 2.67 / 2.33 / 2.14 studs for occupancy 1 / .5 / .25 / .1; a full slab's top half a voxel above its voxels | probe rays: dh 0.0 (lone voxels, Brick wall), ~0.02 (slabs); `Grid::fill`, `cell_vertex` |
| Water | meshed the same way as solid: any water voxel is inside, its occupancy moves the surface; no face where water meets solid | Place B's lake: ~1 100 part-filled water voxels drew faces inside the lake before; `Grid::fill` |
| Shape per material | `cubify` (Brick, WoodPlanks…): vertices on voxel boundaries; `quantize` snaps; `shift` jitters by a fixed random amount per cell | FStringTerrainMaterialTable2022 / Pre2022 (copied to assets/terrain-materials.json); Brick wall dh 0.0 |
| Quad split | along the longer diagonal | stairs dh 0.278 with a fixed split, 0.086 with this |
| Cell material | majority by occupancy, ties to the lower slot | two_materials probe (a lone Snow voxel no longer spreads over a Basalt slab) |
| Rays | hit the physics mesh, which is the drawn mesh | probe: zero hit disagreements; `runtime_ext::terrain_hit` tests the chunk triangles (Möller–Trumbore), material from the corner with the largest weight |

### Shading (SmoothCluster)

| What | Studio | roblox-editor |
|---|---|---|
| Corners | every triangle carries its three corners' materials; each corner picks one of 18 projection axes (6 faces, 12 edges; cube-mapped materials only the 6) and a random rotation and offset (`fract(k·0.618034, floor(k·2.6651442)·0.381966)`) to break tiling | `TerrainVertex`, `AXES`, `terrain_uv` |
| Blend | height blend: w = clamp((h − max(others) + s/2) / s), h = remapped height × barycentric, s = Σ bary × blend scale; faded back to plain barycentrics as the texture gets small (UV derivative × 7) | `fs_terrain` |
| Recolour | albedo to YCoCg; luma × scale, chroma turned and scaled by (cos, sin) (CB4); out R = Y − Cg + Co, G = Y + Cg, B = Y − Cg − Co. roblox-editor solves scale / cos / sin so the default MaterialColor shows the texture as it is, and another colour moves luma and chroma from the default's to it | `terrain_mat::recolor` (solving from avgAlbedo blew chroma up ×15) |
| Light | GGX sun term with F0 0.04, roughness 0.089 + 0.911 × map; ambient + OutdoorAmbient × sky + sun × N·L × shadow; the light grid is sampled at pos + 6 × normal (VS VARYING4) | GGX and ambient as parts; light grid since round 25 (`lightgrid.rs`) |
| Output | `sqrt(clamp(c × Exposure))`: no tone curve in this shader | see "Tone curve by Technology" |
| Faces | a corner shows its top texture from normal Y ≥ 0.5, bottom from ≤ −0.5, else side | `mech::TERRAIN_TOP_NORMAL_Y` (estimated) |

### Tone curve by Technology

The offline Studio comparison of 2026-11-08 recorded identical Default
output for saved Legacy, Voxel, ShadowMap and Future (`mech::TECHNOLOGY_NO_TONE_CURVE`).
Roblox describes [Compatibility's migration to Voxel with Retro](https://devforum.roblox.com/t/compatibility-lighting-becomes-retro-tone-mapping-sunset-migration/3128560).
[Soft and Realistic](https://create.roblox.com/docs/reference/engine/enums/LightingStyle)
control lighting and shadows independently of the grading preset.
For a place without saved Technology, the editor currently selects
`RawSqrt` before checking the preset. This is a local fallback based on
the Place A lobby capture (mean absolute error 14.5 versus 21.2).

The earlier Default fit used the square root of the rational function
with coefficients 6.0402, 0.0064675, 2.41386, 0.656391, 1.157207
(`mech::TONE_CURVE`, 16 Ambient/Brightness/Exposure screenshots,
RMS 0.38 display levels, `/tmp/rs-light/fit_tone.py`). The early Retro
approximation was sqrt(clamp(x)), RMS 2.6 levels (`fit_retro.py`).
These errors describe the historical fits only.

Mapping RGB channels independently changes hue. For example, under unit
white lighting the Default formula maps (235, 171, 32) to about (215, 174, 13).
The historical fit predicts (216, 176, 13). Both use x = (channel / 255)².
No matched Studio measurement of that specific card is available here.

As a cross-check, take Roblox's [Default and Retro café images](https://create.roblox.com/docs/environment/post-processing-effects#color-grading)
at 1600×900. Invert Retro per channel, then apply Default. Select pixels
by Retro alone, with highest channel below 245, range above 60 and both
gaps between sorted channels above 12. Over 837,165 pixels the middle
channel's mean absolute error is 2.43 levels. Interpolating that channel
between the same output extremes to preserve the pre-curve display hue
raises the error to 12.28. The scene is predominantly blue. JPEG encoding
and differences in the lit regions limit this comparison.

An older editor comparison on Studio shots, before the texel decode correction,
favoured skipping the curve in some scenes. Historical scores follow.

| Place (Technology) | curve | none |
|---|---|---|
| place-c-terrain (Voxel) terrain | 60.4 | **77.5** |
| place_a (none saved) render | 70.6 | **81.7** |
| place_c (Voxel) render | 95.6 | 95.3 |
| terrain (ShadowMap) terrain | **83.3** | 72.0 |
| demo (Future) render | **78.0** | 76.2 |
| place-b-terrain (ShadowMap) terrain | **62.5** | 58.7 |

`mech::TECHNOLOGY_NO_TONE_CURVE`, `lighting::globals`. The curve's toe
(y ≈ 0.011 x for small x) had turned Place C's night planets black.

### Water

| What | Studio | roblox-editor |
|---|---|---|
| Surface (LQ) | WaterColor lit by ambient + shadowed sun (no N·L), mixed with the sky's reflection by (clamp(0.78 − 2.5 \|N·V\|) + 0.3) × WaterReflectance; WaterTransparency | `fs_part` kind 5; `mech::WATER_*_DEFAULT` (12, 84, 92), 0.3, 1 |
| From below | the surface is drawn (terrain place Place A) | alpha 0.9, lit colour |
| Under water | the view fogs toward the lit WaterColor: visibility = clamp(2^(1.066 − 0.00137 d) − 1, 0, 1) (Studio's exp2 fog form): clear to 48 studs, gone by 778 | fitted to Place B's lake (F4: hit distances 63–698 studs, linear blue channel, < 0.02 off); `mech::UNDERWATER_FOG`, `fog_amount` / `fog_rgb`; the sky is the fog colour |
| Waves | WaterWaveSize / Speed move the surface (SmoothWater VS) | **not built** |

### Grass (Terrain.Decoration)

Prebuilt blades on Grass tops whose tips sink into the ground with distance
(Grass VS). roblox-editor: 4 blades / stud², height 2.5 × GrassLength (default
0.7), half-width 0.1, sinking from 150 to 250 studs, within 260 studs of the
camera, one chunk per frame (`terrain::grass_blades`, `GRASS_*`; the counts
and sizes are estimated from the grass hill shot).

### Random (from Studio)

| What | Studio | Where |
|---|---|---|
| Generator | PCG32, multiplier 0x5851f42d4c957f2d, **increment 105**, output XSH-RR; seeded like `pcg32_srandom` (state 0, step, add the seed, step) | NextNumber (the step is inlined) |
| NextNumber | (second draw << 32 \| first draw) × 2⁻⁶⁴ (ldexp, rounded to a double) |; method table → wrapper |
| NextNumber(a, b) | ends put in order (no error when a > b); min × (1 − t) + max × t, clamped into [min, max] | |
| NextInteger(a, b) | one 32-bit draw: min + (u32 × span) >> 32 | matched to Studio's sequences (seeds 0, 1, 1001, 1005, 123456789); wrapper not read |
| math.noise | already identical (Luau's own) | FIDRNG line in place_c_terrain.luau |

roblox-editor's Random (`ltypes::LRandom`, `mech::RANDOM_PCG_INC`) was a guessed
PCG with another increment and word order, so seeded generation (Place C's
surface patches) came out different. The unit test
`ltypes_random_matches_studio` pins Studio's numbers.

### Other

- Lighting.Brightness in a file that doesn't set it reads **1** in Studio
  (the reflection database says 1.981): `doc::studio_default`.
- Harness: Studio's 38 px device bar overlays the top of its 863 × 675 view;
  both images now lose those rows before comparing (render method 2: demo
  22.5 → 13.5 MAE, place_a 32.4 → 18.7, with no engine change). An "empty view"
  only fails the gate when Studio's shot isn't near-empty too.
- Not from Studio (roblox-editor's own): the Terrain Editor's brush maths (share
  0.5 − d / 4 like Fill*, Sculpt 0.35 × strength × falloff, Smooth over the
  six neighbours, one application per 1/30 s), and Generate's noise
  (value-noise fBm, not Studio's generator).

## Round 22: the Humanoid character controller, measured and from Studio

Measured with tools/fidelity's movement set: `movement-r15` / `movement-r6` (movement_course.luau builds 47 lanes, movement_probe.luau drives `Humanoid:Move` / `Jump` with one fixed program per lane and records every frame after physics, at most 60 a second), `movement-place_b` (the same probe injected into Place B as a LocalScript, 8 segments from its spawn) and `movement-place_c` (calibration: Place C's ship). movement_compare.py lines the traces up per lane from the lane's start (1/30 s grid).

### What collides

| Rig | Studio | Source / roblox-editor |
|---|---|---|
| R15 | HumanoidRootPart (2 × 2 × 1), UpperTorso, LowerTorso, Head have CanCollide true; arms, legs, hands, feet false. The body spans the root's bottom (HipHeight above the floor) to the head's top | movement_probe FIDMOVEDONE parts; roblox-editor set every character part false before (scripts read it): `studio_collides` at spawn |
| R6 | Torso and Head collide; HumanoidRootPart and the limbs don't | same |
| Body | the colliding parts are boxes: roblox-editor moves one box (their union in the root's frame, from the root's bottom up), turned with the root's yaw | `play::hum_shape`, `physics::move_humanoid` (rapier's controller with no autostep and no snapping: the floor rays do both) |

### Finding the floor

- Rays straight down from the root's local (0, −0.4·size.y, k·0.4·size.z), k = 0, 1, −1, 2, −2; if none hits, from the corners (±0.4·size.x, ±0.4·size.z). Sizes count at least 0.05, × 0.4.
- Length = 0.3 × (HipHeight + root size.y) + HipHeight × 1.5 while it has a floor, × 1.1 without, plus |v| / (HipHeight / 2) / 100 when that exceeds 100 (fast falls only).
- The hits are averaged: one floor height, normal and point. A ray that starts inside a part doesn't hit it (Roblox raycasts).
- Consequences, all seen in Studio's traces: steps lower than the root's bottom are walked up (2.0 studs yes, 2.5 no, both rigs); a 2-stud drop stays Running (the 1.5 × reach still finds the floor) and falls by gravity; walking off an 8-stud ledge goes to Freefall after ~2.1 studs of fall (Studio 0.42 s); a 75° or 85° ramp stops the body at its foot (the front rays start inside the ramp), 60° is walked.

### States

| What | Studio | roblox-editor before |
|---|---|---|
| Jumping | one physics step, then Freefall (0.01–0.02 s) | until the apex (0.27 s) |
| Landed → Running | 0.05 s | 0.12 s |
| Running → Freefall | when the floor rays stop finding a floor (no timer) | 0.1 s after leaving the ground |
| FloorMaterial | Air while Seated, PlatformStanding, FallingDown | the floor's |
| Seats | sit when a touch begins (standing on a seat after jumping off it doesn't sit again) | any touch after a 1 s cooldown |
| Swimming | speed 35 / (35 + 13.4 × parts / mass) × WalkSpeed (R15 11.1, R6 13.3 studs/s), rising 1.63 (R15); the root lies flat (looks down); Jump gives the full jump speed (Jumping, then Swimming again; held, it leaves the water) | 16 studs/s upright, 14.3 up |

### Open

- (Round 23: done) A part a LocalScript moves on the client (a tweened
  platform) wasn't seen by roblox-editor's physics; see "Client-moved parts".
- (2026-11-11: done) Truss climbing kept the body further from the truss
  than Studio; climbing now moves the body box (see Climbing). R6 on
  Friction 0 falls over in Studio (not modelled).
- Wall friction and the ceiling bounce are fits from one lane each; the
  body's turn against walls is a rule (face the wall), not the contact
  torque Studio integrates.
- Network: the client still owns and writes its character to both
  DataModels each frame (no interpolation lag on the server copy).

## Round 23: assets, world GUI depth, walls, client platforms, swimming

Measured with tools/fidelity: the asset audit (`asset_audit.py`, every
place), `gui-depth` (make_gui_depth_place.py), `movement-wall-r15` / `-r6`
(the wall lanes alone), and the `movement-r15` / `-r6` lanes
`tween_platform` and `water` on the round 22 Studio captures.

### Assets (bug 1)

| What | Studio / Roblox | roblox-editor |
|---|---|---|
| Download | Roblox's asset delivery answers "Authentication required" for most assets without a signed-in session (Place B: 478 ids); an offline Studio gets none of them | the AssetStore says once in Output that signing in shows them; `ROBLOX_EDITOR_ASSET_REPORT` lists every id with loaded / failed (why) / downloading / not requested |
| Content ids | trimmed (`…?id=125882923   ` loads) | `scene::content_string` trims |
| A mesh that hasn't loaded | drawn as nothing | was a striped placeholder box; now hidden until it arrives (failed: hidden for good) |
| SpecialMesh under a MeshPart | the MeshPart keeps its own mesh | an empty SpecialMesh used to replace it |
| CharacterMesh | swaps the BodyPart's limb (1–5) for MeshId, unscaled | `scene.rs` CharacterMesh block |
| Not drawn by roblox-editor yet | ParticleEmitter, Beam and Trail textures (30 / 8 / 1 in Place B) | listed as "not requested" in the report |

### Walls in the air (bug 2)

Studio: a character jumping into a wall while holding toward it slides down
and lands (movement-wall wall_jump: the root is back at 3.09 by 1.2 s).
roblox-editor hung on it: rapier's character controller had
`min_slope_slide_angle` 90°, so the wall counted as a slope too steep to
slide down and the vertical move was cancelled. Now 1°
(`physics::hum_controller`). wall_jump 33.8 → 83.6 (R15). The 45° lane
(`wall_jump_diag`) still slides slower along the wall than Studio, the same
fit as round 22's wall_slide.

### Client-moved parts

Studio's client simulates its character against the client's own copy: a
platform a LocalScript tweens away slides out from under the character,
which drops to the ground (tween_platform ends at 3.19, the ground).
roblox-editor's physics is the server's copy; `Physics::follow_client` now moves
the collider of every anchored part whose CFrame the client DataModel
changed (marks read with `Reader::ClientPhysics`), so the character meets
the client's world. tween_platform 57 → 94 (R15 and R6). Parts with an
assembly (simulated) stay the server's.

### Gates

- `terrain`'s cave shot (24 s) is dark in both engines (MAE 4.8, the lowest
  of the set); the empty-view check flagged it because roblox-editor's is one
  colour where Studio shows its light-grid creases. A near-empty view now
  fails only if its MAE is ≥ 8 (`EMPTY_MAE_MIN`); the crease shading is
  still missing (no light grid) and the shot is marked `flat_close`.
- `place_a_match` and `place_b` have `"pixel_gate": false` (reasons in
  corpus.json): Place A spawns enemies at random windows and the view follows
  the nearest (render spread 21 over three runs); the reference Studio
  can't download Place B's assets while roblox-editor draws the ones in its
  cache. Both keep the error, empty-view, asset and score-drop gates.
- `place_c` has `volatile_parts` for `Workspace.Scenery.Part` (position,
  transparency): World.luau sets those ring parts from os.clock every
  frame, so the two captures read them at different moments; materials
  100 → 96 in round 21 came from the rings first matching.

## Round 24: sign-in, legacy GUI, UICorner images, water, swimming

Fixed directly after the person's Place B play (not a rebuild round).

### Sign-in and downloads

| What | Was | Now |
|---|---|---|
| A new cookie in `~/.config/roblox-editor/roblox-cookie` | ignored while the login keyring held the old (expired) one: 401 | a file that differs from the keyring wins and replaces it (`session::load_cookie`) |
| Downloads made before the session check ends | background loads (`public_cached`) failed anonymously for good; the mesh / texture caches never asked again | they wait for the check (30 s at most); `AssetStore::fetch` defers while it runs and uses the session as soon as the worker sets it; failures from before a sign-in are handed back for retry |
| Parallel downloads | every session download held the account's lock: one at a time | each takes a copy of the session (`Session::downloader`) and runs side by side |

Place B from an empty cache: images 83 → 354 loaded, meshes 187 → 386; 7 + 7 left
(private assets and old built-in `fonts/*.mesh` files).

### Legacy GUI properties and UICorner

| What | Studio | roblox-editor |
|---|---|---|
| `TextLabel/Button/Box.FontSize` ("Size28", Enum.FontSize.Size28) | sets TextSize (they are one property) | `runtime::newindex` sets TextSize |
| `Frame.Style` RobloxSquare (2) / RobloxRound (3) | blackBkg_square/_round.png: black at 179/255, an 8 px corner on Round; the frame's own colour and border are not drawn | `gui_walk` |
| UICorner on an ImageLabel / ImageButton | the image is rounded too | `rounded_quad_mesh` for Stretch, Fit and Crop (Slice and Tile stay square) |

### Water (HQ shader)

As Studio's water shaders (SmoothWaterFS with GBufferColor /
GBufferDepth; SmoothWaterVS). `water.rs`, `fs_water`.

| What | Studio | roblox-editor |
|---|---|---|
| Ripples | NormalMap1 / NormalMap2 (PlatformContent textures/water/normal_01..25.dds, DXT5, X in .w, Y in .y) blended by CB3[0].w, projected on the cell's axes × 0.05 (20 studs a tile) | 25 mipmapped layers, three projected corner samples, 24 transitions per 20 studs of wave travel (Studio 0.750) |
| Reflection normal | mix(geometric, mapped, 0.25) | same |
| Refraction | the opaque scene (GBufferColor) at the pixel offset by mapped N.xz × 0.05 of the view, the unbent one where the bent sample is in front of the water | a copy of the opaque scene's colour after the opaque pass; the water tests the multisampled depth itself |
| Depth blend | mix(refracted, lit WaterColor, clamp((scene depth − water depth) × CB3[2].x + CB3[2].y) + clamp(view depth × 0.004 − 1)); GBufferDepth holds to 500 studs | the same form; CB3[2].x fitted (`WATER_DEPTH_SCALE`): Studio shows the bottom through 50+ studs at WaterTransparency 0.3 |
| Fresnel | (clamp(0.78 − 2.5 \|N·V\|) + 0.3) × occupancy × CB3[2].z, toward the env map × sky light | the same with WaterReflectance; the sky colour (no SSR) |
| Sun glint | GGX, F0 0.02, roughness 0.089 + 0.911 × map .x, × N·L × shadow, fading by CB0[28].y | same; fade estimated |
| Waves (VS) | y += (sin((z − x)k − φ) + sin((z + x)k + φ)) × amplitude × occupancy × fade | wave number and phase from Studio 0.750 (below). Shoreline occupancy and fade remain approximate |
| Ripples without Studio's content | (Studio always has its normal_01..25.dds) | our own 25 frames (`procedural.rs`), made when water is first in the scene, the two on screen at once and the others on workers: a wind-driven ocean spectrum, `WATER_PROC_K_MIN`..`K_MAX` cycles per tile, at most `WATER_PROC_MAX_CYCLES` cycles per loop so blended frames don't ghost, RMS slope `WATER_PROC_SLOPE_RMS`; it tiles and loops (frame 25 = frame 1); mips carry the lost slope variance into .x roughness. Studio's frames replace ours as soon as they load. Estimates, picked by eye |

place-b-water (new place, `place_b_water.luau`): render 55.7 with round 23's LQ
water (murky teal where Studio is clear and bright) → 60.2; terrain 56.1 → 60.8.
Its tree spots (S1, S2) can't be compared: the reference Studio can't download
the tree meshes.

### Sky visibility (OutdoorAmbient) under turned parts

Each part used to roof every cell of its bounding rectangle, so a diagonal
tree branch darkened the whole square around it (stepped dark blocks on the
grass under trees). Now a turned part roofs a cell only where the cell's
vertical line meets its box (`lighting::line_box_entry`), and the shader
blends the four nearest cells (Studio's light grid is smooth).

### Checks after this round

The `place_b` render score fell 36.9 → 22.7: roblox-editor now downloads the place's
meshes and textures (pumpkins, trees), which the reference Studio still can't,
so the two differ more. Place B Play measured 56.6 fps with the machine under
load 16–30 (OCR and OBS running), with the water pass on or off alike; it needs
measuring again on a quiet machine.

## Round 25: wall slide and corners

Measured on the saved Studio captures of `movement-r15` / `-r6` (lanes
`wall_slide`, `corner`) and `movement-wall-r15` / `-r6` (`wall_jump`,
`wall_jump_diag`), frame by frame.

| What | Studio (measured) | roblox-editor |
|---|---|---|
| Sliding along a wall on a floor | `wall_slide` (45° into it): the body bounces off the wall about 12 times a second; vz swings 7.1–9.8 and averages **8.62** studs/s in both rigs (round 22's 9.93 was a peak). Held exactly flush it slides at Plastic's Coulomb 0.3: `corner` a steady 7.92 = 11.31 × 0.7, R6 `wall_jump_diag` after landing 2.87 = 7.16 − 0.3 × 14.31. R15's slides at ~5 there | `HUMANOID_WALL_FRICTION` 0.24: the slide loses 0.24 × the speed pushed into the wall (fitted to the mean; 0.3 scored R15's `wall_jump_diag` 58 and `wall_slide` 78, 0.22 dropped R6's `wall_jump_diag` to 52) |
| Sliding along a wall in the air | `wall_jump_diag` (jump at 0.35 s, walking 26.6° off the wall's normal): along the wall the body speeds up from ~3.3 to **11.44** (R15) / **10.83** (R6) studs/s within ~0.2 s, faster than the walk's 7.16 along it. The push into the wall (14.31) turns into slide: 0.30 / 0.26 of it | `HUMANOID_WALL_AIR_PUSH` 0.28, reached at `HUMANOID_WALL_AIR_ACCEL` 50 studs/s² (fitted). It was 5.41 (the floor's friction) before |
| Landing from that slide | the slide wears off over ~0.1 s (R15 11.5 → 8.2 → 5.9 → 3.8 at 0.05 s steps) | the floor's slower slide is reached at the same 50 studs/s² (it dropped at once) |
| Facing in the air | AutoRotate keeps turning toward the walk (yaw −0.07 → −0.46, the walk's own) while pressed against the wall; on a floor the body turns flush | `play.rs`: the flush turn only while `grounded` |
| Inside corner | the body stays flush to the wall it slid along (yaw −1.57) and stops in the corner | of the walls the box presses into, the one it already faces most (`move_humanoid`). Before, the last contact rapier reported won; it changed from run to run, and when it was the end wall the body turned 90° to face it (`corner` read 79 or 93 at random in both rigs, so the "R6 drop" after round 23's 1° `min_slope_slide_angle` was this coin toss, not the angle) |

The wall-float fix stays: `min_slope_slide_angle` is still 1° and
`humanoid_falls_down_walls` passes. `humanoid_slides_along_walls` now
expects 8.62.

Scores (roblox-editor-only runs on the saved captures, two runs after, one
before):

| Place | before | after |
|---|---|---|
| movement-r15 | 92.1 | 93.2 / 93.1 |
| movement-r6 | 92.9 | 93.3 / 93.3 |
| movement-wall-r15 | 73.8 | 86.6 / 86.8 |
| movement-wall-r6 | 64.0 | 73.0 / 72.9 |

| Lane | before | after |
|---|---|---|
| wall_slide (r15, r6, wall-r15, wall-r6) | 73.5, 72.9, 75.7, 75.9 | 89.6–89.9, 91.6–91.9, 88.7–88.9, 89.1–89.5 |
| corner (same order) | 79.2, 92.8, 91.3, 79.9 | 95.2–95.3, 95.3, 95.0–95.2, 93.9–94.2 |
| wall_jump_diag (wall-r15, wall-r6) | 44.3, 48.4 | 78.4–79.1, 56.7–57.9 |

Lanes these changes can't reach (no walk into a wall: jump_power, jump_low,
ceiling_jump, sprint, ramp_85) moved 2–6 points between runs either way;
the round 23 checks had them at 90.8 / 96.7 / 89.9 / 91.0 / 89.1.

Open:
- R6's `wall_jump_diag` (57): its ground slide is the 0.3 one (2.87), slower
  than the 0.24 fit, so it reaches the wall's end ~0.25 s late. R15's runs
  faster (~5). The difference is Studio's contact dynamics (how flush the
  box stays, how often it bounces off), which a single friction can't fit.
- R6's `wall_jump` (51): jumping straight into the wall, Studio's R6 drifts
  3.6 studs sideways (symmetry broken by its solver); R15 drifts 0.3.
- Leaving a wall's end Studio pivots the body round the edge (yaw +0.2) and
  gets free ~0.3 studs earlier.
- Jumping into a wall at an angle Studio's apex is higher than a free jump
  (R15 11.9 vs 10.4); straight in, lower (9.7). Not modelled.

### What Studio's plugin does

| What | Studio | roblox-editor |
|---|---|---|
| Tools | Region tools Select, Transform (move / resize / rotate handles), Fill; Copy, Cut, Paste, Duplicate, Delete are Select's actions (Ctrl+C / X / V / D, Delete) | Region row: Select, Move, Resize, Rotate, Fill (the old Region tab's split of Transform); the five actions as buttons, and the same keys while a Region tool is picked (`app::run_action`) |
| Grid snap | getVoxelAlignedRegion: each side floor((pos ± size / 2) / 4) × 4; ConvertTransformToRegion: cells floor(min / 4) to ceil(max / 4) | `RegionBox` (first voxel + size in voxels); `RegionBox::from_studs`; handle drags move in whole voxels |
| Copy / Cut / Delete | CopyRegion of the box into a buffer with its transform; Cut and Delete fill the box with Air (fillAir) | `terrain_region_action`: `Region::copy`, `terrain_region::set_box(…, Air)` |
| Paste | sets TransformMode Paste, opens Transform at the copied box's place (TerrainRegionBufferTransform) | pastes at the copied box, then picks Move |
| Duplicate | copies the box, opens Transform in Duplicate mode (the source stays) | a lift with no source, then Move |
| Transform step | restore the last preview's backup; Move clears the source to Air; Merge Empty clears the target to Air; the copy is turned (Rotation) and stretched (Size) by TerrainRegion:ApplyTransform; PasteRegion with pasteEmptyCells false | `place`: from the grid as it was when the box was lifted, source cleared (Move), `Region::rotated` then `resized`, pasted with empty cells only under Merge Empty (the same result as clearing first) |
| Rotation | CFrame from Euler degrees; handles snap | quarter turns only: an integer matrix composed per turn (`terrain_region::quarter_turns`, `mul`), whole cells, nothing lost; the box turns about its centre |
| Fill | Fill: SetMaterialInTransformSubregion (the whole box takes the material); Replace: source → target | `set_box` (full occupancy) / `replace_box` (occupancy kept; Air as the source fills the empty voxels) |
| Undo | one ChangeHistory waypoint per operation (TransformAction, FillAction) | one undo step per change: each handle drag, field edit, quarter turn, Paste, Cut, Delete, Fill |

A Move / Resize / Rotate keeps what the box held when it was lifted and
the grid from before, so dragging again re-places the same terrain
(no merge build-up, no repeated resampling). Anything else changing the
document (undo included, `Document::revision`) ends it; the next drag lifts
what the box holds then. Resize stretches by the nearest cell. The box is
drawn without depth, like Studio's selection box.

### Engine (runtime_ext.rs)

| Member | Behaviour |
|---|---|
| Terrain:CopyRegion(Region3int16) | a TerrainRegion: ExtentsMin / ExtentsMax (cells, Max exclusive), SmoothGrid holding the cells from voxel (0, 0, 0); only the part with terrain is stored, so CopyRegion(MaxExtents) is cheap |
| Terrain:PasteRegion(region, corner, pasteEmptyCells) | the cells from `corner`; empty cells clear the box only with pasteEmptyCells; stored bytes copied as they are (no occupancy rounding) |
| TerrainRegion.SizeInCells / IsSmooth | ExtentsMax − ExtentsMin / true |
| Terrain.MaxExtents | Region3int16 −32000 … 32000 on each axis |
| ReadVoxelChannels / WriteVoxelChannels | SolidMaterial, SolidOccupancy, LiquidOccupancy (a Water voxel reads as Air with liquid; a part-full solid keeps shoreline water), resolution 4, with Size |
| CellCenterToWorld / CellCornerToWorld / WorldToCell(PreferSolid / PreferEmpty) | (cell + 0.5) × 4 / cell × 4 / floor(pos / 4) |

`terrain_region.rs` holds the region type and its operations;
`Voxels::get_raw` / `set_raw_many` (terrain.rs) move stored bytes. Tests:
`terrain_region::tests` (round trip, paste empty cells, rotate, resize,
fill / replace), `terrain_editor::tests::region_*` (Move with and without
Merge Empty, Duplicate, box turns), `runtime::ext::tests::terrain_regions_and_channels`,
and the self-test step `terrain-region` (a Select drag on the ground, Copy,
Delete, a Move drag on the +X arrow, a quarter turn, Fill, Paste, each one
undo step that undoes to the same grid byte for byte).

Not measured: whether Studio's Region3int16 Max is inclusive (roblox-editor:
exclusive, as the plugin's ceil suggests), and whether a saved
TerrainRegion's SmoothGrid holds region or world cells (roblox-editor writes
region cells and reads either). Not built: Studio's Live Edit preview
while dragging (the terrain follows on release), Import, the plugin-only
TerrainRegion methods (ApplyTransform, SetMaterialInTransform…), and
free-angle rotation.

## Round 25: terrain light grid, LOD

As Studio's terrain shaders (SmoothCluster VS / FS
HQ, SmoothWater FS HQ) and compared with the saved an offline Studio
captures (`terrain`, `place-b-terrain`, `place-c-terrain`; no new Studio runs).

### Water seen from under water

Place B's lake holds air pockets (for example x −8396, z 1230–1276, y 64–116,
next to the F4 camera). Their walls drew as dark-green and teal sheets.
Studio draws none of them in F4, but does draw the surface over the camera
(terrain Place A).

- **Rule.** With the camera under water (fog.z 2), a water face is drawn only
  when it's the surface over the camera: outward normal y ≥ 0.5
  (`WATER_INSIDE_MIN_UP`), seen from below. This is in both `fs_water` (HQ)
  and `fs_part` kind 5 (LQ).
- **F4.** MAE 26.7 → 19.4, the same as drawing no water at all (19.5).
- **Place A.** Unchanged.
- **Not checked.** Whether Studio really keeps these voxels as air: ReadVoxels
  wasn't run in Studio because the user's own Studio was running.

### Far terrain LOD

- **Studio.** Its SmoothCluster VS has a LOD seam step. Vertices outside the
  chunk box CB10[0..1] are moved along a per-vertex direction (CB12, chosen
  by POSITION.w >> 8) by CB10[0].w, toward the camera's side, with a depth
  nudge of × 0.99998. Far terrain is drawn from coarser chunks whose borders
  are pulled onto the finer ones.
- **roblox_editor.** It draws every 32³ chunk at full detail with a frustum test
  per chunk. Place B has 465 236 triangles (2.78 M voxels).
- **Measured.** The Place B Play bench's `viewport` section is 5.1–6.6 ms per
  frame with or without this round. The machine was at load 12–25, so the GPU
  side isn't separable. At F5 (overview) and T9 (far view) the differences
  from Studio aren't the terrain's detail:
  - F5: downloaded meshes Studio lacks.
  - T9: the skybox's Dn face. It draws as a lighter quad across the bottom of
    the view, where Studio's sky continues the side faces.
- **Not built.** A LOD would cost seams and popping for no measured gain on
  this GPU. Revisit if a big place shows the terrain pass in a GPU profile.

## Round 25: particles, beams, trails

ParticleEmitter, Beam and Trail were not drawn at all before this round.
`crates/roblox-editor-render/src/effects.rs` simulates them on the CPU each frame (Edit and Play, the
document the viewport shows) and hands their triangles to the round 23
world GUI pass (`world_gui.rs`). That pass tests them against the scene's
depth, lights them, and applies the tone curve and fog. Measured in the new
`effects` place (make_effects_place.py, Studio captured once) and on
Place B from fixed cameras (`place-b-fx`, place_b_fx.luau).

### Studio's shaders

The pack's index (see Round 23) names them: ParticleCustomVS (sources 2593 /
2594), ParticleCustomFS (74), ParticleLightingVS / FS (76 / 77), TrailVS /
FS, TrailVSQuad / FSQuad and their `Light` variants (18–25), all read by
name, not by sampler.

| What | Studio's shader | roblox-editor |
|---|---|---|
| Particle colour | t = texture.rgb × texture.a (two flipbook frames mixed by the blend fraction), × vertex colour; lin = t² | egui's premultiplied texture × vertex colour, unpremultiplied, squared |
| Particle light | mix(lin × Brightness, lin × LightingAtlas × 120, LightInfluence). The atlas is ParticleLightingFS: min(LightMap + Ambient + SkyAmbient × sky, cap) + Lamp0 × sky, × 1/120, sampled 6 studs toward the camera. There is no N·L and no shadow | `Look::light`: Brightness × (1 − LI) + LI × `gui::scene_light(d, None)` (Ambient + OutdoorAmbient + the whole sun). Pixels: LI 1 grey reads 111 (Studio 109), Brightness 3 reads 209 (208) |
| Trail / Beam light | TrailFSLight: the same mix with Params.z = LightInfluence and Params.w = Brightness. The light is LightMap + ambient + sky, plus Lamp0 × shadow × sky, also without N·L | the same per pixel, with the sun's shadow maps in every LightingStyle |
| Fog | alpha × clamp(exp2(FogParams.z × d + FogParams.x) − FogParams.w). Effects fade out; they are not tinted toward the fog colour | `fs` in world_gui.rs: alpha × (1 − fog amount) for effect vertices |
| Out | rgb = sqrt(clamp(lin × exposure)) × alpha; a = alpha × CB1 (1 − LightEmission) | premultiplied, alpha × (1 − LightEmission) (`GuiVertex::alpha_mul`); LightEmission 1 = additive |
| Tone | Studio blends before its tone curve | the tone curve of the premultiplied colour, tonemap(lin × a²). This is exact over black and when opaque. Red at Transparency 0.5 with LightEmission 1 reads 146 against Studio's 166; tone(c) × a read 126 |
| Corners (VS) | c ∈ [−1, 1]²; squash factors A, B = (1 − s, 1/(1 − s)) for s ≤ 0, (1/(1 + s), 1 + s) above; offset = X × (c.x cos θ A − c.y sin θ B) × size + Y × (c.x sin θ A + c.y cos θ B) × size | same (`particles_draw`) |
| Size | TEXCOORD5 is the half-extent | Size is the quad's half-width: a Size 4 SquareParticle is 71 px wide in Studio and in roblox-editor (35 px with Size as the full width). `FX_PARTICLE_HALF_SIZE` |
| Orientation | FacingCamera: ViewRight / ViewUp. FacingCameraWorldUp: ViewRight / world Y. VelocityParallel: (v̂, normalize(v̂ × ViewDir)). VelocityPerpendicular: from the emitter's rotation (CB1[4] quaternion): B = normalize(Rx × v̂), or Ry with its v̂ part removed when that is short; A = v̂ × B | same |
| UV / flipbook | uv = (c01.x, 1 − c01.y) / layout + (frame mod cols, floor(frame / cols)) / layout, row-major from the top left | same; Grid2x2 / 4x4 / 8x8, Custom = FlipbookSizeX × Y. Modes: Loop, OneShot (over the lifetime), PingPong, Random (a new frame each tick) |
| Detail / Warp / AlphaErosion | not published (a Studio beta, t/5016333) | a warp of full red or green at strength 1 moves the image 0.1 UV, 0.5 none (documented). Scroll = the area under the speed over the lifetime. Estimates: erosion a′ = (a − e) / (1 − e); the detail's colour over the image's by the detail's alpha; Size in particles; scroll along the particle's axes. `FX_WARP_UV` |
| ZOffset | particles: only the depth moves (clip z of the point ZOffset studs toward the camera, × its own w). Beams: the whole position moves (POSITION + view dir × ZOffset) | same |

### Simulation (no shader: Roblox's documented behaviour, partly estimated)

- **Spawning.** Rate × TimeScale per second, plus `:Emit(n)` (default 16;
  it emits even while the emitter is disabled). `:Clear()` drops the live
  particles. Both go through `__rs_particles` to a queue keyed by
  document id. Lifetime, Speed, Rotation, RotSpeed and FlipbookFramerate
  are each drawn uniformly from their NumberRange. Each particle also draws
  one envelope offset (−1..1) per sequence (Size, Transparency, Squash).
- **Shape** (in the host part's frame; an Attachment host is a point):
  - Box: anywhere in the part (Volume), or on its faces weighted by area
    (Surface). Particles move along EmissionDirection.
  - Sphere: in or on the ellipsoid, moving out along the radius.
    ShapePartial keeps a cap of that share of the sphere around
    EmissionDirection.
  - Cylinder: the axis is EmissionDirection and particles move out from
    it. ShapePartial is the top radius's share.
  - Disc: lies across EmissionDirection and particles move along it.
    ShapePartial is the inner radius's share.
  - Inward flips the direction; InAndOut flips it at random.
  - SpreadAngle X and Y turn the direction about the two axes across it.
  - The Cylinder and Disc conventions are estimates.
- **Motion.** Acceleration is in world space, or turned into the part's
  frame when LockedToPart. Drag halves the speed every 1 / Drag seconds.
  VelocityInheritance × the host's velocity comes from its position
  change. LockedToPart particles live in the host's frame.
- **Texture.** A ParticleEmitter with no Texture draws nothing (effects
  place: Studio shows no squares). Beams and Trails without one draw flat
  colour.
- **Beam.** A cubic bezier: P1 = A0 + A0.Axis (X) × CurveSize0,
  P2 = A1 − A1.Axis × CurveSize1. It has Segments pieces (1..1000).
  - Colour, Transparency, Width0 → Width1 and the texture run by arc
    length, not the curve parameter. On a straight beam the bezier bunches
    up at the ends; the effects place's arrow was 23 % too long until this
    changed.
  - Width lies across the camera when FaceCamera is set. Otherwise it lies
    along the attachments' SecondaryAxis (Y), blended between the two
    attachments and squared to the curve. Place B's flat conveyor and
    waterfall beams lie flat that way.
  - The image's Y runs along the beam from Attachment0 and its X runs
    across, X 0 on the +side. The arrow cursor lies on its side in Studio.
  - TextureMode:
    - Stretch: TextureLength copies over the beam.
    - Wrap: one copy every TextureLength studs from Attachment0.
    - Static: the same, from Attachment1 (estimated).
  - TextureSpeed scrolls the texture toward Attachment1.
- **Trail.** A point pair (the two attachments) is laid each frame once
  the midpoint has moved MinLength. Points expire after Lifetime, and
  MaxLength trims the oldest. The live attachments form the head.
  - Colour, Transparency and WidthScale run over the age (0 at the head).
    WidthScale scales about the midpoint.
  - FaceCamera turns the width across the camera.
  - TextureMode:
    - Stretch: over the lifetime.
    - Wrap: every TextureLength studs back from the head.
    - Static: fixed where the trail was laid.
  - Disabling a Trail stops new points; the old ones fade out.

### Costs and caps (mech.rs `FX_*`)

- Effects farther than 1024 studs are not simulated (their particles are
  dropped).
- Each emitter holds at most 2000 particles (estimated; round 26: 10 000,
  and at most 500 made a second, measured). Studio has a particle
  budget (FRMParticleBudget* flags, values not found). Place B's Snowfall is
  Rate 5000 × 3–5 s, and Studio shows none of its flakes near F7's camera.
- At most 20 000 particles are drawn a frame, nearest emitters first.
- A particle under 0.35 px is skipped.
- Particles are sorted far to near within an emitter, and effects far to
  near among themselves, after the world GUIs.
- The properties are cached per instance and read again from the
  journal's marks (`Reader::Effects`); transforms are read live.
- `ROBLOX_EDITOR_NO_FX=1` leaves effects out, to measure their cost.

### Numbers

`fidelity.py run --skip-studio --skip-perf` on the same Studio captures:
before is the build without effects, after is this round's.

| Place | Render before | Render after | Notes |
|---|---|---|---|
| effects | 75.6 | 86.6 | worst MAE 15.6 → 8.6 |
| place-b-fx | 56.9 | 56.4 | MAE per shot: waterfall 27.2 → 24.5, stage lights 20.3 → 20.1; conveyor 18.5 → 22.8 (roblox-editor lights the beam with the open sky, where Studio's light grid darkens it); clouds 39.5 → 40.4 (Studio shows no clouds there) |
| gui-depth | 87.0 | 87.0 | the world GUI pass changes leave GUIs alone |
| place_b | 43.0 | 42.7 | within its spread (3.2) |

Place B Play bench, one binary, `ROBLOX_EDITOR_NO_FX=1` against effects on,
interleaved, at load 12–19: `fx` costs 0.34–0.41 ms a frame and
`gui_world_pass` 0.1 ms more.

### Open

- Flipbook frame blending (FlipbookBlendFrames). Studio mixes two frames;
  roblox-editor shows one.
- Soft particles (the `_Soft` vertex shaders).
- Local lights, the light grid and shadows on effects.
- Server-side `:Emit` doesn't reach the client's view (the queue is per
  DataModel).
- Trail colour: Studio's white → green trail turns green sooner than
  roblox-editor's.
- Particles behind glass are drawn over it, not tinted by it: the pass
  runs after the transparent parts.
- Beam:SetTextureOffset.
- Place B's Static conveyor beam (TextureLength 5) shows about 1.5× as many
  chevrons as Studio. Static / Wrap spacing isn't measured.
- The asset report still lists effect textures as "not requested": they
  load through `Gui::texture`, which it doesn't track (fixed in round 26).

## Round 26: particles

Round 25's leftovers. New corpus place `effects-lanes`
(make_effects_place.py, captured in offline Studio, D3D11): two screens of
still particles at Rate 1000 and 100, the Cylinder and Disc shapes, four
flat arrow beams (Stretch, Wrap, Static at Width 2 and 4; TextureLength 4
over 15 studs), and three trails on parts moving at a steady 6 studs/s
(colour only, transparency only, both), so distance from the head is age.
Its Studio Output lost the FIDCAP lines in the first three captures (the
log stops before them; capture.luau's run_luau answered "Done", so the
lines were lost on the way, not by an error: fidelity.py now keeps each
script's answer in studio/luau-results.txt); the fourth kept them and the
harness scores it. The shots below were read with small scripts.

### Studio's shaders (GLSL3, D3D11 and Vulkan)

The pack's 64-byte source records hold the blob of the *next* record's
name: the source listed as ParticleLightingFS is a generic VS, and
ParticleLightingVS's is the lighting FS. Read by contents.

| What | Studio's shader | roblox-editor |
|---|---|---|
| Flipbook blend | ParticleCustomFS: mix(t0.rgb × t0.a, t1.rgb × t1.a, f) and mix(t0.a, t1.a, f); ParticleCustomVS: TEXCOORD7 = (frame, next frame, f), both frames' UVs from the same corner | `GuiVertex::uv2` / `blend`: both frames sampled, egui's premultiplied texels mixed. FlipbookBlendFrames on: Loop / PingPong blend toward the next frame, OneShot toward the next until the last; Random doesn't |
| Soft particles | Only in Studio's D3D11 and Vulkan shaders (the offline Studio's Studio runs D3D11: FFlagDebugGraphicsPreferD3D11). ParticleCustomVS_Soft: VARYING3 = (screen uv, min(w − ZOffset, 500 − fade), 1 / fade), fade = TEXCOORD5.x, the particle's half size. ParticleCustomFS_Soft: only when Orientation is 0 (FacingCamera), alpha × clamp(|depth × 500 − z| / fade); the depth texture holds view depth / 500 | `GuiVertex::soft` (1 / half size, ZOffset) for FacingCamera particles; world_gui.rs reads the scene's depth as view depth (near / reverse-Z depth), capped at 500 |
| Particle light | ParticleLightingFS: min(LightMap × 120 a + Ambient + SkyAmbient × skylight.x, cap) + Lamp0 × skylight.y, at the centre + 6 studs toward the camera (ParticleLightingVS) | `SceneLight::at` per particle, on the CPU, at the same point |
| Trail light | TrailFSLight samples the grid per pixel | Beams and Trails use the per-pixel path below. |

For lit Beams, Studio 0.750's `TrailFSLightUnified.8` samples local
radiance and skylight at the original world position. It applies the
same ambient terms and indirect cap as lit world GUIs, then adds the
sun with the shadow cascade to voxel handoff. Roblox editor now follows
this path. Realistic parts still use tiled lights. When a frame
submits a lit beam, the next grid update includes the local lights
using the existing incremental update path. Unlit beams need no
volume and lit beams skip the per-vertex loop over lights. See the
[matched Studio controls](../checks/parity/sky-reflections.md#live-studio-check-on-the-same-revision).

### What changed

| Item | Measured / read | roblox-editor now |
|---|---|---|
| Flipbook blend | the shader (above) | blended |
| Soft particles | the shader (above) | faded where they meet the scene |
| Light | the shaders (above) | `effects::SceneLight`, kept by the viewport from the frame's lighting (`LightingState::fx`): Ambient, OutdoorAmbient and the sun × the roof map × the terrain light grid, the skybox's diffuse light × the light grid (as parts take it), and the frame's local lights without N·L (shader.wgsl's point / spot / surface and Soft falloffs, ported). No shadow map on the CPU: the roof map stands in for Studio's voxel sun visibility. Only lights within reach of an effect's bounds are tried |
| Behind glass | Studio sorts blended parts and effects together, far to near, by object | The scene pass interleaves effects with transparent instances. Water and glass refract the opaque snapshot. The nearest refractive surface clips effects and overlapping transparent parts. See the Studio 0.750 depth checks below. |
| Glass refraction | A desktop Play capture showed two copies of a light across a 0.055-stud pane. The old projection assumed three studs of glass. | Use the part's normal scale to estimate the distance through glass. For a box this gives the face separation. A mesh with an unknown exit surface uses its scaled unit slab as an estimate. Each of the two Studio bias probes interpolates transmission over its pixel footprint. The far-depth encoding stays at 500 studs. A thick object can still displace through an occluder because the snapshot contains only the nearest opaque layer. |
| Server `:Emit` | Roblox replicates it | `FrameIn::server`: on the client in Play, the server's requests are mapped to the client's copies (`RepMap::s2c`) |
| Trail colour | colour lane: Studio's white → green ramp reads to ±2 levels as Color at (age + 0.12 s) / Lifetime; the trail is 0.7 studs short (5.3 of 6). Fade lane: Transparency fits ±2 levels over the first two thirds at (age + 0.06 s) | `FX_TRAIL_AGE_LEAD` 0.12 (Color, WidthScale, Stretch, and points expire that much early), `FX_TRAIL_FADE_LEAD` 0.06 (Transparency). Colour lane now matches to ±2 levels head to tail (was 10–15 bright mid-trail) |
| Beam Static | Static draws exactly as Wrap: one copy every TextureLength studs from Attachment0, the cut copy at Attachment1, the same at Width 2 and 4 | Static = Wrap (was anchored at Attachment1) |
| Conveyor chevrons | Place B F6, from the rows of the chevrons and the camera's height above the beam: one every 5.0–5.4 studs in Studio, 5.0 in roblox-editor (TextureLength 5). The "1.5×" doesn't reproduce: the chevrons scroll (TextureSpeed 3) and their phase differs | spacing unchanged |
| Asset report | effect textures load through `Gui::texture` | `Gui::image_state` is consulted: place-b-fx's 20 effect textures read "loaded" (230 → 206 "not requested" lines) |
| Particle limit | Rate 1000 screen: coverage 40.7 % at 6 s, 66.9 % at 12 s; Rate 100: 10.5 % / 21.8 %. Calibrated on the Rate 100 screen (coverage = 1 − exp(−N k)), Rate 1000 holds ~2700 particles at 6 s and ~5700 at 12 s: ~470 / s, still rising, no live cap. The light over each screen (mean above the wall) now matches: 46.6 / 83.7 against Studio's 44.7 / 80.3, and 10.1 / 19.8 against 10.5 / 21.6 | `FX_MAX_RATE` 500 a second; `FX_PARTICLES_PER_EMITTER` raised 2000 → 10 000 (a guard). Place B's Snowfall (Rate 5000, 3–5 s) holds ~2000 either way; why Studio shows none of it near F7's camera is still open |
| Cylinder | Top and Front both draw an upright 6 × 4 block from a 6 × 4 × 2 part; Surface fills the caps too; the moving Surface lane spreads ±4 studs in Y (off the caps) and out from the axis | axis = the part's Y whatever EmissionDirection, radii X / Z; Surface picks side or caps by area and moves along their normal; Volume moves out from the axis (estimated) |
| Disc | Front draws a filled 6 × 4 ellipse; Right draws the same ellipse drifting +X (mean +1.1–1.5 studs at Speed 2, 1.2 s); ShapePartial 0.5 leaves a hole of half the radius, 1 none | the part's XY plane, radii X / Y, moving along EmissionDirection; filled from the rim in over ShapePartial of the radius |

Not changed: Studio's particles look larger and softer than roblox-editor's at
2–4 px (its textures are mipmapped, egui's aren't): the same light spread
over ~2× the area.

### Costs

Place B Play bench, one machine under other agents' Studio captures (fps
not comparable between runs; load 11–23): two runs each, round 25's
build against this one, `fx` 0.43 / 0.67 → 1.02 / 1.16 ms a frame, plus
`fx_glass` (collecting the see-through parts) 0.27 / 0.32 ms and
`gui_world_pass` (the soft particles' depth) +0.04–0.11 ms; with
`ROBLOX_EDITOR_NO_FX=1` all three are gone. Frame time moved with the load, not
the build (19.5 → 18.5 ms on the quieter pair). The glass is
capped (`FX_GLASS_MAX_DIST` 256 studs, the nearest `FX_GLASS_MAX` 512) and
binned into 16 × 16 screen tiles per effect when more than 8 lie in front
of it (Place B's Snowfall box spans hundreds); before that it cost 1.4 ms.

### Numbers

`fidelity.py run --skip-studio --skip-perf` on the same Studio captures,
the round 25 build (before) against this round's, one after the other:

| Place | Render before | Render after | Notes |
|---|---|---|---|
| effects | 86.6 | 86.8 | MAE 8.4 / 8.5 → 8.3 / 8.5 |
| place-b-fx | 56.4 | 56.9 | MAE per shot: waterfall 24.5 → 24.9, fire 17.4 → 17.3, clouds 40.4 → 40.2, conveyor 22.8 → 20.4; the rest within 0.1 |
| place_b | 43.1 | 43.1 | unchanged |
| gui-depth | 87.0 | 87.0 | unchanged |
| effects-lanes | 77.8 | 79.0 | new place; worst MAE 14.2 → 13.4 |
| place_d | 47.4 | 50.7 | its run-to-run spread is ~3 (round 25 scored 49.6) |

Place B's Snowfall, read in Play: `Resize Me`, an anchored invisible box
386 × 103 × 358 studs around F7's camera, Box Volume, Rate 5000, Lifetime
3–5 s, Size 0 → 0.94 → 0, Transparency 1 → 0 by 5 % of the life,
LightEmission 1, LightInfluence 0. ~2000 flakes over 14 M studs³ is one per
~7000 studs³: roblox-editor shows a handful of 1–3 px flakes at F7, Studio
none.

### Open

- Why Studio shows no Snowfall flakes near F7's camera (the rate cap
  leaves ~2000 alive in both).
- Place B F6's covered conveyor: Studio lights its chevrons at ~0.2 of the
  open sky (green 117); the roof map puts it under a part 140 studs up, so
  roblox-editor lights it with the skybox's diffuse light alone (green 185).
  Studio's skylight voxels see past distant roofs; the roof map doesn't.
- Mipmapped effect textures.
- Beam:SetTextureOffset; the Cylinder's Volume motion and the Disc's
  Surface style are estimates.

## Round 25: misc

### Old built-in content (Place B's swords, rocket launcher, Merlin's limbs)

Studio no longer ships `content/fonts/*.mesh` and most old `content/textures/*.png`; none of the 337 files in its table are in content/ or PlatformContent/pc. The offline Studio prints `ContentId: rbxasset://fonts/sword.mesh failed due to: Request asset was not found`, its mock's answer for an asset id it doesn't have.

| Path | Asset id |
|---|---|
| fonts/sword.mesh | 12221720 |
| fonts/torso.mesh, leftarm.mesh, rightarm.mesh | 12221758, 12221505, 12221614 |
| fonts/rocketlauncher.mesh, clonewand.mesh | 12221651, 12221344 |
| textures/SwordTexture.png, rocketlaunchertex.png | 12224218, 12224070 |

roblox-editor: the table is `assets/legacy-content.tsv`; `assets::asset_ref`
turns a table path that isn't on disk into its asset id (matched without
case, as on Windows), and `assets::resolve` hands such a path back to the
cloud path, so meshes, textures and sounds all download it. Place B Newer:
all 8 of the place's legacy files load (they failed before), and
`Textures/Sword128.png` matches too. `fill_asset_store.py` copied the
downloads into the offline Studio's store, so the reference Studio has them now.

### Require by string, and modules that return nil (Place D's second admin script)

another admin script failed with `Shared.Util.Suggest:4: Attempted to call require with invalid argument(s)`: Suggest does `require("./String")`. Studio's Luau requires by path.

| Path | Resolves to |
|---|---|
| `./X` | a sibling: script.Parent.X |
| `../X` | script.Parent.Parent.X |
| `@self/X` | a child: script.X |
| `@game/S/X` | game.S.X (estimated: the string `@game/` is in the binary, but beside Studio's OpenScript paths) |
| `..` inside | the parent |

A child is found, not waited for. roblox-editor: `require_path` in the runtime's
prelude, with the requiring script read from the calling function's
environment (`getfenv(2).script`).

The next error was `Flux.State:5: Module code did not return exactly one
value`. Flux.Type is types only and ends `return nil`. Roblox's rule is a
value count, as the message says: one value, nil or not, passes; no
`return` (or two values) fails. roblox-editor rejected any nil. It counts now,
and caches a nil result like any other.

another admin script then ran into three engine gaps:

| Call | Studio (API dump / docs) | roblox-editor before | now |
|---|---|---|---|
| `InsertService:CreateMeshPartAsync(id, CollisionFidelity, RenderFidelity)` | the two enums as arguments (AssetService's takes an options table) | a stub returning nil: `attempt to index nil with 'AddTag'` (AlphaWings, Crown, Fun's sphere) | the AssetService version, either argument form |
| `GroupService:GetRolesInGroupAsync(userId, groupId)` | a Variant; another admin script reads `info.Roles[1].Rank` | nil: `attempt to index nil with 'Roles'` | `{ Roles = {} }`, not in the group (as `GetRankInGroup` gives 0) |
| `part.TopSurface = 0` | an enum property takes its number | `EnumItem expected, got integer` (mlua hands whole numbers over as integers) | integers accepted (and for string properties) |

Place D's Output now matches Studio's: `[another admin script] Initializing DataStore
_KData...` in both, no errors; the ADMIN button shows. Test:
`require_by_string_and_nil_modules`.

### World GUI LightInfluence 0 (round 23's open item)

The "199 in roblox-editor, 151 in Studio" probe was pixel (500, 355) of
gui-depth's 6 s shot, on the anti-aliased right edge of the "I" in HIDDEN,
where Studio's glyph sits about 1 px from roblox-editor's. The label's fill reads
(31, 199, 31) in Studio and (31, 200, 31) in roblox-editor on every row and in
every shot, which is what Studio's `UILitFogFSRRectClip` gives at
LightInfluence 0 (lin × Brightness, then the tone curve). There was no light
model error; `world_gui_light` is unchanged. Still different there: the label's 1 px
border. Studio's top row is a blend (G 124), roblox-editor's a full dark
border (G 22).

### Fidelity corpus: place_d, place-b-newer

- Both are place files in `projects/roblox-editor/places`, read where they lie;
  Studio gets a /tmp copy.
- Fixed cameras: `place_d_cams.luau` and `place_b_newer_cams.luau`.
- Material packs are off (`ROBLOX_EDITOR_MATPACKS=0`), as in the terrain set.
- Place D's vote ends about 23 s in and its next map is random, with a cutscene
  camera, so its shots fall at 6–19 s.
- `fidelity.py` run from a worktree (`app/.worktrees/NAME`) now
  reads and writes the main checkout's `checks/`. It used to write to
  `app/.worktrees/checks`.
- Script timing on a big place: the harness sends Place B Newer's camera
  script to Studio 2 s after Play. Studio ran it 8–14 s late, and Studio's
  `time()` starts late as well (its spots trailed roblox-editor's by 8 s on
  os.clock and by 4–16 s on time()). `place_b_newer_cams.luau` therefore
  holds each spot for 16 s from the script's own start, and the shots fall
  15 s into each window (17, 33, 49, 65, 81 s), so any lag up to 15 s sees
  the right spot. Place D's light place lined up with 1 s holds.

Place B Newer also showed two small gaps:

| What | Studio | roblox-editor before | now |
|---|---|---|---|
| `http://www.roblox.com/asset/?ID=94746105` (upper-case query) | loads (sword model's texture) | "not a local or cloud asset id": the only asset regression | `asset_ref` matches the query without case |
| `IntValue.Value = "042917"` (FrenchBinary's code) | takes the numeric string | `number expected, got string` | number properties take numeric strings, as `tonumber` |

Scores (`fidelity.py run`, Studio captured once each, round 0, not
recorded in score.json):

| Place | render | lighting | materials | scripting_api | camera_controls | gate |
|---|---|---|---|---|---|---|
| place_d | 45.0 | 100 | 100 | 99.9 | 75 | PASS (pixel gate off: the vote board's map cards are random; worst MAE 55.0 at the lobby) |
| place-b-newer | 57.3 | 100 | — | 99.9 | 50 | PASS at max_mae 48 (worst 45.5, N5) |

## Studio 0.750 scene depth checks

These checks use Studio 0.750.0.7502041 Play.

- The cloud compositor selects the regular, single-tap,
  late-cull or combined shader. All eight Vulkan variants store **1e-7**
  to `FragDepth`. Roblox editor sets `CLOUD_COMPOSITE_DEPTH` on the fullscreen
  triangle and tests it against the existing reversed-Z buffer without
  overwriting scene depth. With a 0.1-stud near plane, the cutoff is
  1,000,000 studs along the view axis. The atmospheric shell controls the
  cloud appearance and does not set that cutoff.
- Transparent objects sort by descending depth along the camera's
  view direction. Emitters, beams and trails
  use the emitter origin, endpoint midpoint and latest trail sample respectively.
  All add `FX_SORT_BIAS` of −0.1 studs. Emitters and beams also subtract ZOffset.
- Studio submits water and glass before the
  transparent queue. Studio **0.750.0.7502041 Play** confirms that glass
  and water refract the opaque floor, hide the effects behind them and
  clip a crossing beam at the surface. Plastic instead tints the effects and
  sorts the whole beam. Roblox editor publishes water depth and extends it with
  glass for the effect pass. Overlapping layers test against the nearest
  refractor while sharing one opaque colour snapshot.
- In Studio Play at quality 21, with clouds disabled, thin plates at 99,970
  and 100,030 studs straddle the 100,000-stud distance limit. Increasing
  their thickness from 5 to 200 studs moved the cutoff by about 100 studs.
  Manual quality now uses the maximum profile's limit. At the boundary both
  static and moving geometry use distance to the nearest point on the box.
- Studio retains FogStart=1,500,000 and FogEnd=2,000,000 in the properties.
  Its renderer clamps the end at `FOG_END_MAX` (100,000) and reserves
  `FOG_MIN_SPAN` (0.1) between start and end. FogParams
  uses the reciprocal span. A cloud tint and density sweep
  confirmed the effect on the sky. Plastic and SmoothPlastic undersides
  with CastShadow=false also receive back lighting with GlobalShadows on,
  confirmed by varying Brightness from 2 to 0 and by DefaultUnifiedPlasticFS.3.
- Studio accumulates wave travel as speed times frame
  duration. Wavelength is `WATER_WAVELENGTH_SCALE` (85) × √WaterWaveSize,
  floored at `WATER_MIN_WAVELENGTH` (0.001 studs). Phase is
  travel times 2π divided by wavelength, modulo 2π. In Studio
  the normal animation blends 24 intervals over `WATER_NORMAL_PERIOD`
  (20 studs). SmoothWaterVSUnified.8 projects the three cell offsets
  separately, using the same axis tables as terrain. SmoothWaterFSUnified.8
  interpolates the three samples with the triangle weights. Its final
  screen-space reflection test uses the clamped G-buffer coordinate with
  the half-texel correction. This lets the bottom row reflect the floor
  where the raw ray would leave the frame.
- With wave speed zero before Play, a large flat lake reproduced the
  central highlight positions of the 48 × 12 × 24 pool, isolating the
  remaining shading changes to the banks. Roblox editor now smooths water with
  area-weighted face normals where a complete fan of triangles is present.
  Open fans retain the field normal shared across streamed chunk seams.
  This is an inference from the captures. The two images still differ
  slightly near seams and in the sharpness of specular highlights.

Run `python3 checks/scene-depth/check.py target/release/roblox-editor /tmp/scene-depth`
to check both sides of a translucent panel, still and moving water, glass,
the sky with clouds enabled and disabled, and the 100,000-stud draw limit. The GPU test
`clouds_depth_test_matches_studio_composite` bypasses distance culling to
probe the shader cutoff directly. The normal Play camera cannot see that far.

### Studio 0.750 contact shadows and overlapping surfaces

Studio Play used Soft lighting, quality 21 and a 1736 × 852 viewport.

- **Ambient occlusion.** Studio can dispatch SSAO or HBAO. The latter
  selects a normal-bias variant. With a perspective camera, Studio
  scales the inverse vertical projection by four over the
  AO height. The hemisphere origin therefore moves two AO texels along
  the normal in view space. The depth used by the blur stays unchanged.
  Six measured contact bands in `ao.luau` are within two luma levels of
  Studio. Roblox editor still reconstructs normals from depth, and does not
  reproduce Studio's full temporal history or upsampling.
- **Lighting.AmbientOcclusionIntensity** (0 to 1, default 1) scales
  how much the screen-space occlusion darkens: visibility
  1 − (1 − ao) × intensity before the existing 0.5 floor. At 0 the AO
  passes are skipped. It does not touch SurfaceAppearance occlusion
  maps. Not measured in Studio: the documented rule (release 750).
- **Transparency.** The queues handle water, glass tint, glass and
  ordinary transparency. The crossing plates in `layers.luau` demonstrate
  per-sample visibility, including reversed creation order. When another
  transparent surface may overlap a refractor, seed a separate depth
  attachment from opaque depth. Keep opaque depth intact for AO and
  world GUI. GL with active effects also needs an independent attachment
  to avoid sampling its framebuffer. Refraction of the opaque background
  still uses a single colour copy.
- **Glass and water.** Glass probes use the sum of inverse target
  dimensions for their UV radius and
  cap the background depth at 500 studs. The tilted panels in
  `glass-angle.luau` exercise this over stripes. Water preserves the
  authored DDS mip chain and includes local light in its reflected colour.
  The stationary pool still shows small highlight and shoreline differences.
- **Materials.** Studio hashes the allocation address of each instance.
  Roblox editor substitutes
  stable DOM identity, so individual grain positions differ. Union UVs
  receive offsets after scaling. For `materials.luau` in
  Studio Play, run the part and union creation on the server and the
  camera and lighting setup on the client.
- **Lighting and effects.** The positive-side grid sweep starts one
  cell later inside a light's source chunk. `lighting.luau` pairs unobstructed spotlights with
  blocked ones at midnight. Soft beam and trail vertices sample the
  filtered light grid where available. Studio Play defaults for particle
  flipbooks include blending enabled and a 1–1 fps range.
  The centre red values in `vfx-light.luau` differ by one level on each
  strip. Green and blue are still slightly low.

`python3 checks/render-parity/run.py target/release/roblox-editor /tmp/render-parity` captures the
places for documented rendering properties; each prints what its picture must show.

From the app root, run `python3 checks/scene-depth/check_ao.py target/release/roblox-editor /tmp/ao`
and `python3 checks/scene-depth/check_layers.py target/release/roblox-editor /tmp/layers`.
The VFX check accepts an existing 1736 × 852 capture of `vfx-light.luau`
as `python3 checks/scene-depth/check_vfx_light.py IMAGE.png`.

## Round 26: sky and lighting

Place D (night, Atmosphere) and Place B Newer (noon, ShadowMap,
EnvironmentSpecularScale 1) against Studio. Calibration places (not in the
default pass): `atmos` (make_atmos_place.py, atmos_cams.luau), `sa-mesh` and
`sa-far` (make_sa_place.py), `place-b-dome` (place_b_dome.luau) and
`place_d-lobby` (place_d_lobby.luau).

### Atmosphere (`lighting::atmosphere`, mech `ATMOS_*`)

Place D's night sky was black with stars and its ground black; Studio's is a
blue band over the horizon and the ground reads blue. Fitted on `atmos`
(white walls at 25–1600 studs, Place D's night lighting and 14:00):

- The haze band at the horizon is Atmosphere.Color² × (0.208, 0.527, 0.760)
  before the tone curve, by day and by night alike (the sun doesn't light
  it). Its strength is 1.05 × (Haze / 1.2)^3.6 at the horizon, ÷ (1 +
  (elevation / 3.09°)^1.61) above it, capped at 1, over a 2.75 % floor
  everywhere (even Haze 0). Stars fade under it, and each star now has its
  own brightness, most of them faint (Studio's median star reads 28).
- With an Atmosphere, FogStart / FogEnd don't apply: objects fade into the
  sky behind them (the sky colour along the view ray, as Studio's FS samples
  its cube when FogParams.w is 0), visibility e^(−k·d), k = 0.149 ×
  Density^4.2 per stud. Offset, Haze and Decay changed nothing there; Glare
  needs the sun in view and isn't modelled.
- Atmosphere.StartDistance (December 2026, `ATMOS_START_DISTANCE_MAX`):
  the fog builds only past it, e^(−k·max(d − StartDistance, 0)), the same
  curve from there as from the camera at 0. Negative reads as 0 and above
  100,000 behaves as 100,000 (Roblox docs); clouds and the sky haze don't
  use it. Not measured in Studio: the documented rule.
- At night the moon (−sun direction, as GetMoonDirection) lights the scene
  at 0.03 × Brightness × N·L, tinted like the sun, fading in as the sun sinks
  0.1 below the horizon; it casts the shadows then.

### Place D's lobby (10 s)

Not a lighting difference: Studio's 10 s shot came 1 s after the camera
jumped there from the Mall, before Studio's lights caught up (held at the
lobby from the start, `place_d-lobby`, Studio's lobby is lit at every shot from
6 s, as roblox-editor's). `place_d_cams.luau` now holds each spot from 3 s before
its shot, and the shots moved to 6, 9, 12, 15, 18, 21 s (the vote still
ends ~23 s in).

### Place B Newer's sky per area

Lighting holds one Sky (Studio's default faces, 3000 stars); no client
script changes the Sky or Atmosphere at the camera spots (a game's lighting
changers fire on touch, PyramidGemClient swaps the Sky only during its
event). What differs per area are sky domes: 2048-stud sphere MeshParts
(mesh 1527559) with a cloud SurfaceAppearance (rbxassetid://18252487167),
HallowsVille.HallowsvilleSky (Color (213, 115, 61), N5) and
HallowsVille.WitchSky (Color (185, 196, 177), N4), plus JohnDoeSky and two
more. Studio draws them in their plain Color (N5 orange, N4 pale), even with
the SurfaceAppearance's Color white or the SurfaceAppearance removed;
roblox-editor drew the clouds. The same mesh and SurfaceAppearance do show their
clouds in Studio on small copies (`sa-mesh`) and at 100–1200 studs and from
inside a 300-stud copy (`sa-far`). With two Skys in Lighting, Studio draws
the first (`sa-mesh`: SkyA empty, then SkyB clouds: the default sky shows),
as roblox-editor does.

**Cause: the TexturePack.** These SurfaceAppearances were saved with a
TexturePack (newer Studio packs the maps into one asset), and Studio's log
reads "Failed to fetch TexturePack in Workspace.HallowsVille.HallowsvilleSky.
SurfaceAppearance" (likewise WitchSky, JohnDoeSky and 300 more): the
offline Studio reads the pack instead of ColorMap, can't fetch it, and draws
the part as if it had no SurfaceAppearance. Size has nothing to do with it
(`place-b-dome`: shrunk to 300 studs and 500 studs ahead, then 1200 and 2048,
the dome stays plain orange at every step), and the copies in `sa-mesh` /
`sa-far` show clouds because they carry no TexturePack. roblox-editor now does
the same while material packs are off (`ROBLOX_EDITOR_MATPACKS=0`, as every
corpus run against the offline Studio): a SurfaceAppearance with a
TexturePack draws nothing (`scene::sa_unloaded`). With packs on it keeps the
ColorMap, the look online.

### Soft and metal

Reflections, the sun's highlight and the relief of materials are the same in
Soft with and without PrioritizeLightingQuality. Roblox editor used to leave
them out without it, so metal looked like paint and rough dark surfaces went
black. The sources:

- Roblox on the reflections (devforum 429543): "To get the most of the new
  environment lighting and PBR, we recommend: using Voxel or Shadowmap mode".
- Roblox on the unified styles (devforum 3401512, post 80): Soft without
  prioritised quality "should give you results equivalent to what Voxel used
  to provide".
- The same post 83: one Studio view in every style. Between Soft with and
  without quality 77 % of the pixels differ by 4 levels or less, the median by
  1.7, the mean brightness by 0.4; what differs is the sun's shadow. Realistic
  against Soft: 17 %, median 18.
- Our own panels at quality 21 had shown the highlight on SmoothPlastic with
  the voxel shadow before.

Outdoors a surface mirrors the skybox alone, its lower half included, not the
ground or the parts around it ("we only use the skybox as a source of
environment lighting (when outdoors)", "Choosing a skybox with a ground (or
dark color) should lessen the light coming from below", devforum 429543).

Not measured: at which quality level each style gives up these shaders, and
the grass, which keeps its simpler sun light in Soft without quality.

### Sun highlight and sky reflection (all styles)

Studio's part FS adds to every
opaque part, with roughness r = 0.089 + 0.911 × a per-material value:

- the sun's GGX highlight, F · (a + a²) / (d² (3 L·H + 0.5)(0.75 N·H +
  0.25)) · N·L · shadow · sun, a = r⁴, d = (N·H · a − N·H) N·H + 1, F
  Schlick with F0 0.04; not scaled by EnvironmentSpecularScale;
- the sky's reflection, the prefiltered cube at mip r × 5 along the
  reflected ray (the indoor cube where the skylight is 0), times (0.04 A +
  B) / (A + B) from PrecomputedBRDFTexture(r, N·V), times
  EnvironmentSpecularScale; the diffuse sun and sky light lose that Fresnel
  share times the scale.

Roblox editor samples the material roughness map where available and uses
the BRDF lookup table on the full binding path. The part shaders fade
specular light by view depth (clip W). Studio 0.750's
`DefaultUnifiedTiledVS.3` passes clip W in VARYING4.w and
`DefaultUnifiedTiledFS.3` applies the fade before the reflection blend.

The reflection base in Roblox editor's shared sky texture is the first of the
last eight levels, or level zero for a shorter chain. A 900 px face starts
at level two (225 px). The ordinary sky uses squared texels and preserves
the source levels through the base. The first two filtered levels use
`FastConvolutionPS` weights and levels three through five sample the
previous filtered level as in `SpecularConvFS`. The Atmosphere path
stores four times the range in the same eight-bit texture. See the
[filter measurements](../checks/sky-exposure/RESULTS.md#shader-and-binary-evidence).

The ambient cube integrates the whole face using up to 64 equal intervals
per side and weights each cell by its solid angle. The six faces share
these weights. A partial final interval used to count beyond the edge on
sizes such as 900 px. The uniform white test checks every axis within 0.001.

### Sky visibility under meshes, CastShadow

- Parts read the sky-visibility map 6 studs out along their normal
  (`mech::SKYVIS_NORMAL_OFFSET`), as Studio's part VSs place their
  light-grid lookup at pos + normal × 6. A building's walls were roofed by
  its own roof (only the cell's vertical line was checked), so they lost
  OutdoorAmbient: Place D's lobby walls and Place B Newer's conservatory.
- Roofs more than 64 studs over the camera roof nothing
  (`mech::SKYVIS_ROOF_ABOVE`): Studio's light grid is 128 studs tall around
  the camera (round 25's estimate), and Studio lights the conservatory
  under WitchSky, whose top is 620 studs over the camera. The map rebuilds
  when the camera moves 16 studs up or down.
- A MeshPart or union now roofs a sky-visibility cell only where the
  cell's vertical line meets its shape (16³ voxels per loaded mesh,
  `assets::MeshVox`), not its whole box: Place B Newer's spawn wheel, a ring
  of 58-stud vertical unions, roofed the road beside it. Meshes that haven't
  loaded (drawn as nothing) roof nothing; the map rebuilds as meshes load.
- BasePart.CastShadow false keeps a part out of the sun's shadow map.

### Scores

Saved Studio captures, `--skip-studio`; "before" is the round 25 binary on
the same captures (place_d recaptured once at its new times; its vote board
cards are random, so its render moves ±2 between runs):

| Place | before render (worst MAE) | after |
|---|---|---|
| place_d | 62.8 (30.8) | 66.7–68.8 over 3 runs (worst 22.7–24.3) |
| place-b-newer | 55.8 (45.5, N5) | 79.4 (17.5); N4 31.0 → 5.5, N5 45.5 → 11.9, N1 29.3 → 17.5 |
| place_b | 43.1 | 66.3 |
| control | 79.9 | 83.0 |
| demo | 77.7 | 78.4 |
| place_a | 81.7 | 81.7 |
| place_c | 84.2–96.5 (a planet lands at random) | 83.1–96.6 |
| terrain | 83.0 / 83.4 | 83.0 / 83.4 |

Lighting and materials stay 100 everywhere. bloom, lightcap-soft and
lightcap-real have no valid Studio capture (studio_valid false before this
round too), so they score nothing. Place D's animation score reads 0 against
the new capture: that Studio session had no character yet at the capture
(parts_studio 0), not a rendering change.

### Open

- Materials' roughness: every material uses r 0.5 for the highlight and
  the reflection; Studio reads a per-material value (VARYING4.w) from a
  table not found yet.
- The reflection's outdoor cube is tinted in Studio by mix(CB0[31],
  CB0[30], reflected y × 1.588); what those hold isn't known, so it's left
  out.
- Place B Newer N1: the "Realistic Tree" by the left road draws dark blue
  where Studio's is lit yellow-green (a materials question).
- N4's conservatory front still has roblox-editor's glowing spots (point lights
  behind glass) that Studio blurs to almost nothing.
- Atmosphere Offset, Decay and Glare aren't modelled.

## Round 26: translucency, local lights, bloom

The four differences the person pointed at in round 25's side-by-sides
(Place B Newer N3 / N4, Place D D5 / D6), measured in an offline Studio with
new calibration scenes (`tools/fidelity/make_lightwall_place.py`:
`lightwall-soft` / `-real`, `lightfocus-soft` / `-real`, `lightreach-soft`
/ `-real`, all `"calibration": true`) and probes (`place-b-newer-probe`:
probe_dome.luau; `place_d-probe`: probe_focus.luau, probe_hide_gui.luau).
The lightwall scenes: at night, Ambient 100, over a (128, 128, 128) floor
from a fixed camera above: two closed 16 × 10 × 16 rooms (1-stud walls and
roof) with a PointLight inside, Shadows on (RoomS) and off (RoomN); four
16 × 8 walls with a PointLight 3 studs behind, 1 / 0.2 / 4 studs thick with
Shadows on and 1 stud with it off; a SpotLight at a wall; a room lit by a
SurfaceLight; cyan (60, 220, 255) Neon panels at Transparency 0, 0.5, 0.86
and three stacked at 0.86.

| What | Studio (measured) | roblox-editor before → now | Where |
|---|---|---|---|
| N3: the Dome (two shells, 1.7 studs apart) | outer: 352 Bright red SmoothPlastic panes, Transparency 0, **Reflectance 0.2**, on Bright red Marble frames; inner: Lily white SmoothPlastic panes T 0.3, R 0.2 on grey Marble frames (the same in Studio's client and roblox-editor's, probe_dome.luau). Studio's part shaders: light × mix(albedo, the sky map in the mirror direction (blurred by roughness, tinted by the sky gradient), Reflectance) (Studio's part shaders, e.g. the studs variant: `mix(albedo, PrefilteredEnvTexture(reflect) × mix(CB0[31], CB0[30], …), VARYING7.w)`): the sky in the red reads pink | Reflectance was ignored: opaque red → the same mix, the tint taken as 1 (N3 MAE 14.45 → 10.2). The map is the skybox indoors as well (a first try that went white under a roof lit Place A's chapel: render 81.7 → 77.3) | `fs_part` (Reflectance in the instance's extra.z, + 2 when hovered); `scene.rs` |
| N4: lights through walls | **Shadows on**: Realistic blocks hard (lightwall-real: every wall leaves the floor behind it at the ambient 31, RoomS 31 around, a 0.2-stud wall 30); Soft blocks through its 4-stud voxels: a closed room keeps the light in (floor 3 studs out 49 vs RoomN's 175, its wall 59 vs 186) but light gets round an open wall (floor in front of the 1 / 0.2 / 4-stud walls 180 / 184 / 135 vs 183 with Shadows off). Shadows off goes through everything in both | lights went through everything → a grid of how much of each voxel the built-in parts fill (`lightocc.rs`: 128 × 48 × 128 voxels, 4 studs Soft / 2 Realistic, centred 0.6 half-widths ahead of the camera, snapped to 8 voxels, filled on a worker, rebuilt at most every 0.5 s while parts change); the part and terrain shaders march each Shadows light from a voxel out along the normal to half a voxel short of the light (≤ 24 nearest samples, exp(−20 × studs of solid)); Soft also takes the way 8 studs over the light and the surface. lightwall-soft MAE 10.65 → 9.21, lightwall-real 5.22 → 2.99; N4's blobs are gone (Studio keeps faint ones, +6 levels on its 52). Left out: parts more than half see-through, the lights' own parts, and MeshParts / unions (their box is no guide to their shape: as boxes Place A's chapel went dark, 81.7 → 77.3). Place B Play: `lightocc` 0.01 ms/frame | `lightocc.rs`, `light_occlusion` / `local_lights` in shader.wgsl, `sync_lightocc` in viewport.rs, `mech::LIGHTOCC_*` |
| Soft lights and Camera.Focus | lightfocus-soft: with the Focus 400 studs away the lights still shine, 1500 away every local light is out; a Scriptable camera whose CFrame is set without a Focus gets Focus = CFrame × 20 studs ahead (place_d-probe and lightfocus' last phase print it each second) | not modelled: roblox-editor lights all lights in range wherever the Focus is, and keeps an untouched Focus where it was (Place D's spawn). The harness views always have the Focus near the camera in Studio, so nothing in the corpus depends on it yet | probe_focus.luau |
| See-through Neon | adds a glow over what's behind without hiding it: red stays the floor's 31, green = blue 231 / 114 / 175 at T 0.5 / 0.86 / three stacked 0.86 (Soft and Realistic alike) | alpha-blended (hid the floor, added red) → glow max(4 × colour² − 1, 0), at most 1.2 per channel, × (1 − Transparency), premultiplied blending with cover 0: 200 / 121 / 164; with fog the glow fades instead of turning fog-coloured (Studio's DefaultUnifiedNeonFS covers by 1 − visibility × alpha) | `fs_part`, `mech::NEON_SEE_THROUGH_*`; the see-through pipelines blend premultiplied |
| D5: the Hospital's glow blobs | not Bloom or Neon: the blobs are the Hospital's own local lights (77 in view: `Lights.Tube*` PointLights, Shadows off, Brightness 0.1–0.55, Range 20–24) on its roof; with the board hidden Studio shows them too (place_d-probe 16 s: pinker, fainter blobs in the same places). In roblox-editor disabling the game's bloom (0.7, 26, 1.6) changes nothing, disabling the lights removes them | unchanged (Shadows off: nothing to block). What still differs is the night around them: Studio's Atmosphere (Density 0.3, Haze 1.2, Color (92, 102, 138)) hazes the roof and turns the sky (19, 57, 130); roblox-editor has no Atmosphere yet (black sky) | the sky / lighting work |
| D6: the Lodge's cyan band | the same band is in Studio (Lodge.Skyline.Aurora1–5: Neon, 170 × 26 × 0.5, ~200 studs out, Transparency 0.74–0.94 breathing on os.clock in LodgeFX.luau, random phases): (48, 128, 190) and (88, 198, 224) in the round 25 capture, unhidden by the board, roblox-editor (0, 89, 110) / (86, 188, 202). It reads as an extra band in roblox-editor because the sky behind it is black instead of Studio's Atmosphere blue (20, 59, 131) | see-through Neon as above; the sky is the Atmosphere's | — |
| Opaque Neon (open) | cyan (60, 220, 255) reads (62, 255, 255) in both styles, its halo adds ~5 levels of red | (211, 255, 255): colour² × 4 = 0.22 red plus the glow's red share √(0.055) of its strong channels; the halo's green / blue match (54 / 83 / 135 / 187 / 220 vs 59 / 89 / 133 / 179 / 214 at 25…5 px). Round 19's orange balls fit the hue rule (green / red 0.651), cyan's weak channel doesn't: needs a scene with a few colours to refit | `fs_bloom_bright`, `NEON_GLOW` |

Scores after this round (`fidelity.py run --skip-studio`, against the
round 25 Studio captures; before = the round 25 code run the same way,
the same day):

| Place | render before → now | worst shot MAE before → now |
|---|---|---|
| place-b-newer | 55.7 → 57.4 | N3 14.45 → 10.23, N4 30.96 → 31.17 (Studio's walls are lit 52, roblox-editor's 20: sky / ambient) |
| place_d | 46.3 → 48.3 (the board's random maps move it ±3) | D5 31.95 → 35.26, D6 31.49 → 26.92 |
| control / demo / place_a / place_c / place_b / gui-depth | 79.9 / 77.7 / 81.7 / 96.3 / 43.0 / 87.0 → 79.9 / 77.7 / 81.7 / 96.5 / 43.0 / 87.0 | — |
| lightreach-soft / lightfocus-soft | 83.3 / 77.1 → 86.3 / 81.3 | lightfocus at 19 s (the Focus 1500 away) 24.2 → 19.2 |

## Round 26: scripts

Studio's and roblox-editor's Output for place_d, place-b-newer, place_b and place_a
(`checks/compare/<place>/{studio,roblox-editor}/output.log`), line by line.

### The Place B Newer errors are the game's

All four are in Studio's Output too, word for word; roblox-editor matches:

| Error | Cause (same in Studio) |
|---|---|
| `Players.Player.Backpack.Script:1: Incomplete statement: expected assignment or a function call` | StarterPack.Script's Source is a list of names ("Spytoon", "Poop", …), not Luau |
| `EquipHuman:49: equippedHuman is not a valid member of Player` | nothing creates `player.equippedHuman` |
| `Workspace.OG Human.collectionDyn:85: attempt to index nil with 'WaitForChild'` | the script's `player` is nil there |
| `TP1 is not a valid member of Workspace` (TP20.Script:2) | the place has no Workspace.TP1 |

### The client's children were reversed (Fast Travel list)

`replicate::copy_subtree` copied the server tree with a stack and pushed
children first-to-last, so every parent on the client got its children in
reverse. The Fast Travel buttons all have LayoutOrder 0 under a
UIListLayout (SortOrder LayoutOrder), so ties keep child order: Studio
reads Desert, Forest, Snow, Water Cave, City, Spawn, Jungle, Mushroom (the
file's order), roblox-editor read it bottom up. Children are pushed last-first
now, so each parent's list is the server's, and the copy is pre-order like
GetDescendants. Test: `client_keeps_child_order`.

Place D's preview builder then hit a second gap: it loops over
`copy:GetDescendants()` destroying lights, parts and scripts, so a child of
something already destroyed is destroyed again. Roblox ignores that;
roblox-editor raised `The Parent property of PointLight is locked`. Destroy on a
destroyed instance is a no-op now.

### "Now playing" (Place B Newer's music GUI)

Two gaps:

- **A script enabled at run time never started.** MusicSystemInitializer
  parents ModernMusicGui into PlayerGui, then sets its Handler's
  `Enabled = true`; the place saves the Handler as `Disabled = true`.
  roblox-editor kept `Script.Enabled` in a stub, apart from Disabled, and only
  started scripts when they were parented, so the Handler never ran and
  the GUI kept its saved "Artist: / Title:" layout. Enabled is now
  Disabled turned round (read and write), and enabling a Script or
  LocalScript that hasn't run, where it runs, starts it (next dispatch).
  Test: `enabling_a_script_starts_it`.
- **MarketplaceService:GetProductInfo returned `{}`**, so the song's name
  was nil and the title assignment failed. It now yields until Roblox's
  catalog answers and returns its record: economy's asset details
  (`economy.roblox.com/v2/assets/ID/details`, the same fields:
  Name, Creator, AssetTypeId, IsForSale, …; anonymous), or a game pass's
  product info. A refusal raises `HTTP 404 (Not Found)` and the like.
  Other InfoTypes (developer products, bundles) need the experience's
  universe and still give `{}`. Test: `product_info_and_engine_error_text`
  (the web call stubbed).

Studio's capture shows `Now Playing: [getting song name]`: the offline
offline Studio's lookup fails, so the script keeps its placeholder.
roblox-editor, online, now shows the same legacy layout with the song's real
title ("Fun on the Holidays (instrumental)"), which is what a networked
Studio shows.

### Engine errors carry no position

Studio's Output for a pcall'd DataStore call: `[PortalState] DataStore
unavailable, progress won't be saved: You must publish this place to the
web to access DataStore.` roblox-editor's had `ServerStorage.PortalState:53:` in
front. Errors Roblox's C++ raises (reflection, services) are the message
alone; the script and line are the Stack Begin / Script 'X', Line N /
Stack End lines after an uncaught one. VM errors (`attempt to index nil`)
and Luau `error("x")` keep theirs. an admin script depends on it word for word: its
anti-kick check expects `Kick is not a valid member of Workspace
"Workspace"` from `workspace:Kick()`.

- The prelude's `check` rethrows engine errors at level 0, and
  `describe_error` no longer puts a Rust callback's first Lua frame in front;
  `report_frames` uses that frame for the stack when the thread's own
  frames are missing, and ScriptContext.Error finds the script from the
  innermost frame.
- The unpublished-DataStore error (library.luau) is level 0 too.
- A method called with an instance of a class that doesn't have it
  (`Player.Kick(workspace, …)`) fails `Expected ':' not '.' calling member
  function Kick`, as in Roblox; roblox-editor ran Kick on the Workspace.

### Smaller Output gaps

| What | Studio | roblox-editor before | now |
|---|---|---|---|
| `Player:Move` with no character (Place A's menu) | warns `Player:Move called, but player currently has no character.` | silent | warns, once per player |
| `debug.profileend()` after a yield (Place B's RbxCharacterSounds AtomicBinding) | `debug.profileEnd() - No active profile annotation. At: Stack Begin` … | no-ops | the markers count per thread for one resumption (resume clears them), and an end with nothing open warns |
| `WaitForChild` infinite-yield name | the instance's full name at the call (`'Player:WaitForChild("Torso")'`, the character before it's parented) | the name 5 s later | at the call |
| A script whose name has a NUL (the one under Place B's `Adonis_Loader.Loader`) | runs | `invalid name: nul byte found in provided data` | runs (the NUL is left out of the chunk name) |
| `Enum.X:GetEnumItems()` | the same EnumItem objects as `Enum.X.Y` | new objects, so they failed as table keys (an admin script's mock DataStore: `unable to cast 'Enum.DataStoreRequestType.SetIncrementAsync'`) | the same objects |
| `LocalizationService:GetTranslatorForPlayerAsync` | a Translator (LocaleId en-us) | nil (an admin script: `attempt to index nil with 'GetPropertyChangedSignal'`) | a Translator; Translate gives the text back |

Tests: `profile_markers_and_move_warnings`, `ltypes_enum_items_are_unique`.

With that script running, Place B and Place B Newer now load an admin script (roblox-editor
downloads MainModule 7510592873; the offline Studio can't: `Downloading
asset failed for asset id 7510592873`). an admin script's client checks find what
is still different.

### Scripts that started running show more gaps

Starting a script when it's enabled at run time also started Place D's second admin script
Admin client (its loader enables it), and an admin script now gets further. That
brought up these gaps:

| What | Studio / Roblox | roblox-editor before | now |
|---|---|---|---|
| A signal's type | a userdata: `type` "userdata", `typeof` "RBXScriptSignal" | a Luau table (`__type` only counts on userdata): another admin script Flux picks events by `typeof(inst[k]) == "RBXScriptSignal"` and assigned instead (`FocusLost is not a valid member of TextBox`). an admin script's Wrap copied the table's fields and lost Connect (`attempt to call missing method 'Connect' of table`) | a userdata (ltypes `LSignal`) over the prelude's signal table, with its methods from the prelude's Signal; library.luau's LuaSignal too |
| `FloatCurveKey.new(t, v, mode)` (another admin script haptics) | a datatype | missing (`attempt to index nil with 'new'`) | Time, Value, Interpolation (Cubic by default) read-only; LeftTangent / RightTangent nil until set |
| A bool property given another value (another admin script Flux binds a number to Visible) | Luau truthiness (`Visible = 0` shows) | `Unable to assign property Visible. bool expected, got number` | truthiness; Script.Enabled too |
| `TextService:FilterStringAsync` (an admin script filters every UI string) | a TextFilterResult; Studio doesn't filter | nil | a TextFilterResult whose Get…Async methods give the text back |
| `StarterGui:GetCoreGuiEnabled("Chat")` (an admin script's console) | the item, its name or its value | only an EnumItem | all three (`ltypes::enum_arg`) |
| `settings()` from a game script | fails: an admin script kicks a client whose `pcall(settings)` succeeds (rt0001), and it runs in every Studio Play | worked | `The current thread cannot call 'settings' (lacking capability Plugin)`, measured; decided by the calling thread's identity (see Thread identity and capabilities below) |
| `Players:CreateHumanoidModelFromUserId` (another admin script avatar preview) | the Humanoid has its Animator | no Animator (`Infinite yield possible on '….Humanoid:WaitForChild("Animator")'`) | has one |
| A legacy Script in the player's PlayerGui (Place B Newer's StarterGui `version.Script`) | runs: Studio's label reads `server version: 0` | didn't run (only Backpack scripts did), so the label kept `server version` | runs, like Backpack scripts, at join and when parented or enabled there |

Tests: `signal_typeof`, `script_library_gaps`, `player_gui_scripts_run`,
`ltypes_float_curve_key`.

### Still only in roblox-editor's Output

| Line | Why |
|---|---|
| `:: an admin script :: Using MockDataStoreService instead of DataStoreService` | an admin script runs at all |
| `Sound rbxassetid://… isn't available: …User is not authorized…` | roblox-editor's own asset report; Studio prints `Failed to load sound …: Request asset was not found` as an error |
| `Infinite yield possible on 'Workspace.Player:WaitForChild("Torso")'` (Place B) | Studio fires CharacterAdded before the character is parented to the Workspace (Roblox docs), so the name there is `Player`; roblox-editor parents first. Reordering spawn_character (physics, replication) is left for a movement round |
| `[Place A] gun skin primitives failed to load: Asset … isn't available: …` (Place A) | the same failure; roblox-editor words why differently |

Gaps scripts reach now that an admin script and another admin script run (gaps.json;
scripting_api counts calls, so these hold Place B at 99.9 and Place D and Place B
Newer at 99.9): an admin script calls `LogService:GetLogHistory` / `MessageOut`,
`GroupService:GetGroupsAsync`, `RemoteFunction:InvokeClient`,
`TeleportService.TeleportInitFailed`, the MarketplaceService purchase-finished
events and TextChatService's `SendingMessage`. another admin script calls
`HapticEffect:SetWaveformKeys`, UIPageLayout (`JumpTo`, `CurrentPage`,
`PageEnter` / `PageLeave`), TextChannel, `TextService:GetTextBoundsAsync`,
`AvatarEditorService:SearchCatalogAsync`, `MessagingService:SubscribeAsync`
and the touch gestures.

### Scores

`fidelity.py run --skip-studio --skip-perf` (the same Studio captures),
against round 25 in score.json:

| Place | render | scripting_api | physics | camera_controls | gate |
|---|---|---|---|---|---|
| place-b-newer | 55.8 → 56.1 | 99.9 → 99.9 | — | 50 | PASS |
| place_d | 49.6 → 50.7 | 99.9 → 99.9 | — | 75 | PASS (another admin script client errors: none) |
| place_b | 43.0 → 43.1 | 100.0 → 99.9 | 100 | 100 | PASS |
| place_a | 81.7 → 81.8 | 100 | — | 100 | PASS |
| place_a_match | 44.7 → 55.2 | 100 | — | 75 → 100 | PASS |
| place_c | 96.5 → 96.2 | 100 | 88.9 | 100 | PASS |
| control | 79.7 → 79.9 | 100 | 100 | 100 | PASS |
| demo | 77.7 → 77.7 | 100 | 100 | 100 | PASS |

The flagged drop, Place B's scripting_api 100 → 99.9, is an admin script's calls
above: an admin script runs at all now. Place C's render drop is within its spread (its
sector is random). Place D's vote board shows three random maps (renders of
49.1 to 50.9 over this work's runs).

## Round 26: terrain

Measured in an offline Studio with new calibration places in
`tools/fidelity` (captures in `checks/compare/<place>/studio`):
`lightgrid`, `lightgrid2` (light grid probes, `make_lightgrid_place.py`),
`lightgrid-sun` (the same under a low sun, Voxel), `skydown` (the default
skybox from 0° to 90° down, `make_skydown_place.py`) and `terraincolor`
(flat slabs per material, `make_terraincolor_place.py`). Edit-mode probes
ran with `studio_edit.py` (a hidden Studio, no Play): `region_probe.luau`
and `place_b_voxels.luau`, logs in `checks/compare/round26-terrain/`.

### Light grid (skylight), refitted

The probes light terrain with OutdoorAmbient alone (Ambient 0, Brightness 0,
no environment light), so each surface shows its skylight. What Studio
shows:

- A 16-stud shaft's floor darkens steadily with depth: lit at 10 studs
  down, 0.13 at 58.
- The foot of a 96-stud wall darkens only a little (0.74), within ~10 studs.
- The ground under a 64-stud roof 16 studs up is black. Under one 32 up
  its middle is black and its edges dim. Under one 64 up its middle is
  ~0.15 and it fades out toward the edges. Seen from the side at ground
  level (lightgrid R1–R3), the last one hides all that: read the ground
  from above.
- The wall's foot stays darkened with the camera 96 to 640 studs over it
  (H96 … H640), so Studio's grid reaches at least 640 studs below the
  camera, or isn't centred on it.

The model (`lightgrid.rs`, constants in `mech.rs`) is an open voxel's
straight-up column (what `LIGHTGRID_RANGE` = 12 voxels over it let through)
× one upward cone (tan 0.7, as far): exp(−6 × Σ occupancy³ × step /
footprint width), the occupancy averaged over the cone's square footprint
(a summed-area table). Cubing the footprint's occupancy is what darkens a
shaft (footprints walled all round) while one wall barely darkens its foot.
The grid is now 64 × 160 × 64 voxels (640 studs tall): H96 … H320 then
match. H448 and H640 still don't (roblox-editor's grid ends above the ground).

| Place | round 25 (17 rays, range 8, 32 tall) | round 26 |
|---|---|---|
| lightgrid (render) | 79.1 | 88.2 |
| lightgrid2 (render) | 64.8 | 90.6 |

Misfits left: the 64-stud roof (lightgrid2 78 s, MAE 22.9, roblox-editor leaves
the ground lit: its column and cone end at 48 studs) and the tunnel mouth
(83 s, 24.0). A second, narrow cone (tan 0.2–0.35, 80–96 studs, density
8–20, power 1–6; 6 variants) fixed the roof (to 10.6) only by darkening
the tunnel, the tall wall's foot and the wall-height series as much
again, so it isn't used. D448 … D900 differ in shape, not light: Studio
draws the far wall from coarser terrain (its LOD).

Cost: Place B's massif reads 1.3 M voxels on the main thread (~5 ms, once
per 32 studs the camera moves) and traces in ~12 ms on a worker
(`lightgrid::tests::lightgrid_place_timing`, ignored). Place B Play bench
(load 8–10, base round 25 build against this one, alternated): 64–94 fps
against 56–81 fps, sections the same within noise.

### Voxel sun shadow: not built

Under Technology Voxel Studio's sun shadows are soft, coarse and leaky
(`lightgrid-sun`: the ground beside 24 / 48-stud walls is half lit where
roblox-editor's shadow map draws black; render 75.9). None of the user's places
that use Voxel (place-c-terrain, Place A by default) shows it: Place C is lit from
above with no relief to shade, Place A is indoors. Revisit when a Voxel place
with sunlit relief scores low.

### Place B's lake air pockets

`place_b_voxels.luau` read cells x −2105…−2093, y 14…30, z 304…322 (the
F4 neighbourhood) with ReadVoxelChannels: 1758 of 4199 are air (no solid,
no liquid), the rest water. roblox-editor's decode of og.rbxl holds the same
1758 air cells, and the same liquid byte in every water cell. So the
pockets are real, and round 25's rule (under water, draw only the surface
over the camera) stays.

### T9: the skybox's bottom face

Studio's sky cube is roblox-editor's mirrored left to right. Looking down, its
SkyboxDn shows flipped; SkyboxFt does too; at 45° between faces it matches
with Lf and Rt swapped as well. `viewport.rs` now flips each face
horizontally and puts Rt at −X, Lf at +X (the only sky change; nothing
else in the sky code moved). Unflipped, the Dn face's brighter edge met the
side faces as a lighter band (terrain T9).

| skydown pitch | 0° | 30° | 45° | 55° | 65° | 75° | 90° | 55°, turned 45° |
|---|---|---|---|---|---|---|---|---|
| MAE before | 6.04 | 6.33 | 15.52 | 8.89 | 9.53 | 10.09 | 11.07 | 9.11 |
| MAE after | 1.22 | 3.54 | 13.24 | 5.51 | 6.07 | 7.26 | 8.07 | 5.66 |

Terrain T9 11.73 → 9.38.

### Skybox orientation and the skydiag sky (2026-11-08)

Map 2's sky through the hut roof read nearly white in roblox-editor (linear
0.84, 0.93, 0.95) where Studio shows dark storm clouds (0.13, 0.20, 0.22).
The face mapping was not at fault. Its Sky saves **SkyboxOrientation
(0, 90, 0)**, and roblox-editor ignored the property, so the view through the
hole fell on the bright band of the wrong side face.

Test sky (`~/.cache/roblox-editor/skydiag/`, `make_faces.py`): six 512² faces,
each its own colour, with its name in large letters, a black corner at the
image's top left and a white one at the top right, a black→white ramp
along the bottom, a ▶ on the left, and grey 64 / 128 / 192 patches. Local
offline Studio ids `skydiag:<sha>:<face>` (8000000000064779…84). The place has
ShadowMap, ClockTime 12, no Atmosphere, no post effects,
CelestialBodiesShown off and 0 stars. Captures: an offline Studio edit mode
(`studio_cap.py` / `studio_cap2.py`) and roblox-editor `--window 1146x1072`
(`rs_cap.py`); both give an 862×675 view at FOV 70. Views: the 6 axes,
straight up and down at two yaws, five diagonals, and the hut's sky
direction. `cmp.py` gives the per-view mean absolute error. MASK=24 skips
Studio's "Current device" toolbar, which some sessions draw.

- Orientation 0: every view is within 1.3–2.2 levels (mean 1.8). That is
  only the gizmo and selection chip, so face assignment, per-face turns and
  mirroring, and brightness (texel², no factor by day) already matched.
  Map 2's own faces in an empty place match too.
- SkyboxOrientation: (0,90,0), looking −Z, shows Lf. (90,0,0), looking −Z,
  shows Dn. (0,0,90), looking +X, shows Dn. So each axis turns the sky by
  Roblox's own rotation about it (Ry(90) takes +X to −Z), and drawn(d) =
  sky(R⁻¹·d). Composite (30,60,20), tested against all six orders (4 views):
  Z·X·Y gives 3.6, and the others give 36–56 (Y·X·Z, CFrame.fromOrientation's
  order, gives 50).
- `viewport.rs orient_sky` turns the cube once on the sky worker, bilinear
  within a face; quarter turns are an exact reshuffle. The drawn sky, its
  reflections (same cube) and its irradiance (`sky_irradiance` runs on the
  turned cube) therefore all turn together. The sky key includes the
  orientation, so a change rebuilds it.

| orientation | (0,90,0) | (90,0,0) | (0,0,90) | (30,60,20) | (0,45,0) |
|---|---|---|---|---|---|
| mean MAE before (14 views) | 48.8 | 69.4 | 60.5 | 59.9 | 53.5 |
| after | 3.47 | 3.28 | 3.31 | 3.63 | 3.71 |

Map 2 hut sky (`sumpf_ref`, nopost + noatmos, same camera, 862×675): sky_hole linear (0.84, 0.93, 0.95) → (0.153, 0.213, 0.248). Studio reads (0.127, 0.203, 0.218), and the MAE fell from 121.1 to 10.1. thatch_sky is unchanged (17.3 / 17.7). Not done: the sky gradient c0/c1 uses the turned height in Studio. It is white by day, so these tests can't see it, and roblox-editor doesn't apply c0/c1 to custom skies.

### Terrain colours without packs

`terraincolor` lights flat slabs with Ambient 128 alone, OutdoorAmbient
alone, the sun alone, then all three. Studio's grey materials come out
greener and less blue than their avgAlbedo, while Snow and Sand nearly
match it. Rock's avgAlbedo is (80, 84, 90). Studio's linear colour over
roblox-editor's gives (72, 91, 79), the same at Ambient and OutdoorAmbient. No
recolour formula tried reproduces the shift: avgAlbedo solved to the
MaterialColor in sRGB or linear, or the 2022 table's average. So
`mech::TERRAIN_FALLBACK_ALBEDO` holds the measured colour of the 10
materials probed (Rock, Concrete, Slate, Basalt, Mud, Sand, Snow, Asphalt,
Pavement, Ground). It is used only at the default MaterialColors: with
the table also applied under place-c-terrain's custom colours, Place C's blue
terrain turned teal (render 85.6 → 85.4). The other materials keep
avgAlbedo. This only matters for the packless fallback, which is what the
offline Studio draws. With packs, roblox-editor draws the textures.

### Region tools vs Studio

`region_probe.luau`, in a hidden Studio's edit DataModel:

| What | Studio | roblox-editor now |
|---|---|---|
| Region3int16 Max in CopyRegion | inclusive: (10, 1, 20) … (13, 2, 23) holds 4 × 2 × 4 cells; (10, 1, 20) … (10, 1, 20) one cell | the same (`runtime_ext` CopyRegion: size = Max − Min + 1; SizeInCells = ExtentsMax − ExtentsMin + 1) |
| PasteRegion | the cells from the corner cell: pasting r1 at (100, 1, 100) puts Snow at (100, 1, 100), Grass at (103, 2, 103); with pasteEmptyCells only the region's own box changes | the same |
| Saved TerrainRegion | ExtentsMin (10, 1, 20), ExtentsMax (13, 2, 23) (inclusive), SmoothGrid holding the cells at their **world** cells (SerializationService, the LZ4 chunks decoded: the blob is byte for byte what roblox-editor now writes) | `Region::to_smooth_grid(min)` writes world cells; `from_smooth_grid` reads them, and still reads round 25's region-cell blobs |
| ExtentsMin / ExtentsMax from a script | "ExtentsMin is not a valid member of TerrainRegion" | the same error |
| WriteVoxels occupancy | truncated to a byte: 0.1 / 0.25 / 0.3 / 0.5 / 0.7 / 0.9 read back as 26 / 64 / 77 / 128 / 179 / 230 ÷ 256 (FillBlock rounds) | floor(share × 255) |
| LiquidOccupancy | (byte + 1) / 255 where ReadVoxels reads (byte + 1) / 256 (0.101961 against 0.101562) | the same |

Test: `terrain_region::tests::studio_saved_region_holds_world_cells` holds
Studio's blob.

### Live preview while dragging

Move, Resize and Rotate now show the terrain in the box while a handle is
dragged, as Studio's Live Edit (TransformOperation restores the last
preview's backup, then places again). `Editor::preview_lift` touches only
the drawn grid: it restores, from the grid as it was at the lift, the cells
the source and the last preview covered, places the content, and re-meshes
just those chunks as a brush stroke does. The document doesn't change
until release, which commits one undo step as before. A release that
commits nothing (a ring drag back to 0°) resyncs the drawn grid from the
document, and the next preview restores the box where the drag began. The
self-test's `terrain-region` step checks it mid-drag: the moved box
already shows the content, while the document and its undo stack are
untouched.

### Scores (saved Studio captures, `--skip-studio`)

| Place | round 25 build (render / terrain) | round 26 |
|---|---|---|
| terrain | 83.0 / 83.4 | 89.1 / 89.3 |
| place-b-terrain | 71.8 / 72.2 | 74.4 / 74.8 |
| place-c-terrain | 85.6 / 86.0 | 85.6 / 85.9 |
| terraincolor | 82.2 | 84.0 |

terrain gains on every view, most at T2–T4, T8b and T9 (the sky cube).
place-b-terrain gains most at F3 (12.1 → 6.0) and F5 (23.1 → 21.7).

## Round 27: places from Roblox

File > Open from Roblox (Ctrl+Shift+O) opens places stored on Roblox the
way Studio does, and the open document knows which server-side place it is
(`Document::cloud`, a `CloudOrigin`: universe, place, version, place and
experience names, creator id / type / name, Team Create, local copy).
Code: `crates/roblox-editor-account/src/cloud.rs` (calls, cache, link parsing),
`src/cloud_ui.rs` (picker, open / save flow, Experience Settings),
`src/selftest/cloud.rs` (step "cloud-place"). Endpoints and their verified
status codes are in AUTH.md, "Places on Roblox".

### Finding places

The picker has Studio's Start Page tabs: Recent, My Experiences, Group
Experiences, Shared with Me, plus "Open by place ID or URL" (a bare id,
`roblox.com/games/<id>/…` with any locale prefix, `games/start?placeId=`,
`create.roblox.com/…/experiences/<u>/places/<id>/…`). Read out of Studio's
StartPage plugin (BuiltInStandalonePlugins StartPage.rbxm, `Src.Network.Urls`,
`Src.Foundation.Components.ExperiencesPage`, `Src.Util.getQueryString`):

- Owned: `creatorType=User&creatorTargetId=<me>`; roblox-editor keeps develop
  `v1/user/universes` (same rows).
- Shared: the same search with `creatorType=Team&creatorTargetId=<me>`
  (`apis.roblox.com/universes/v1/search`, `surface=StudioStartPage`). The
  rows carry `isTeamCreateEnabled`, shown as "Team Create".
- Group: Studio's group menu is `creator-home-api/v1/groups` (every group
  the account is in, with the role name). Whether the role may edit is
  `groups.roblox.com/v1/groups/{id}/membership` →
  `permissions.groupEconomyPermissions.manageGroupGames`. A role without
  it is listed with "can't edit" and a line saying so; develop
  `v1/groups/{id}/universes` answers it 403 "You are not authorized for
  access." (Place B, role Member).
- Recent: `~/.cache/roblox-editor/places/recent.json`, the last 20 places opened.
- Places: develop `v1/universes/{id}/places`; icons: thumbnails
  `v1/games/icons` (150x150 PNG, shrunk to 64 px textures).

### Opening

As Studio: first the universe's Team Create status (develop `v1/universes/multiget/teamcreate`, Studio's own call in Studio and in StartPage `DiscoverTeamCreateStatus`).

- Team Create off or unknown: the latest saved version downloads (asset
  delivery v2 with the session). Its number is the reply header
  `roblox-assetversionnumber` (a live Place A session: 757, the newest Saved version in
  the history, not the published one).
- Team Create on: Studio joins the live session instead (gamejoin team
  create, then the RCC server). roblox-editor asks: "Join Team Create session"
  (`Editor::open_team_create`, a hook: it says joining isn't supported yet;
  the live client is another agent's work), "Open a local copy (download
  the last saved version)", or Cancel. A copy is titled "… (local copy)",
  Ctrl+S writes a file, and Save to Roblox / Publish ask first.
- An older version: asset delivery `v2/assetId/{id}/version/{n}` serves
  any version to anyone who can read the place (Baseplate v1: 36 KB). The
  list comes from Studio's PlaceVersionHistory plugin call
  `place-version-history-api/v1/{placeId}/history` (version numbers are
  strings, `saveType` a number), else develop `v1/assets/{id}/saved-versions`
  (Studio's C++). Both are 403 for people who can't edit; the picker then
  says so and still opens a version by number.
- Cache: `~/.cache/roblox-editor/places/<placeId>/v<N>.rbxl` (`.rbxlx` for XML)
  and `origin.json`, five versions kept. When Roblox can't be asked (or
  signed out) the newest cached copy opens with a warning; a cached Team
  Create place opens as a copy. A refusal (no access, no such place) is
  reported, never covered by the cache.
- A place the account can't read: asset delivery answers 200 with
  `errors[0].code` 409 "User is not authorized to access Asset."; shown as
  "Roblox won't give this account place 100000005 (…): only the owner, the
  group's editors and collaborators can open a place that isn't
  uncopylocked". Anonymous asset delivery refuses every place (401
  "Authentication required").
- Shown: the tab and window title are the place's name (window
  "<name> - roblox-editor"), the menu bar adds "@ experience (creator) vN · Team
  Create on", and File > Experience Settings lists place, experience,
  creator, ids, start place, version, how it was opened, the cache folder
  and Team Create (`GetCanCollaborate`, develop `universes/{id}/permissions`
  canManage / canCloudEdit).

### Play

Before: `game.PlaceId`, `GameId`, `CreatorId`, `PlaceVersion` were 0 and
`CreatorType` User for every place. Now the play copy's DataModel holds the
origin, as Studio's for a cloud place: a live Place A session prints `100000000000004
10000000003 100000002 Enum.CreatorType.User 758`. A file place still reads
0. Not done: Studio refuses DataStores unless the experience allows Studio
API access (games `v1/games` `studioAccessToApisAllowed`); roblox-editor's
in-memory DataStores now just see a non-zero PlaceId.

### Saving

Ctrl+S and File > Save to Roblox save a Saved version, File > Publish a
Published one; "Save to File" / "Save to File As" write a file and keep the
origin. Before sending, the server's newest version (the asset delivery
header) is compared with the one opened; if someone saved since, nothing is
sent and roblox-editor asks: Overwrite, Download version N, or Cancel. Saving
uses Open Cloud Place Publishing with the publishing key; without one it
says what key to make and sends nothing (the session upload is refused by
Roblox, AUTH.md). Tested only against a local mock of Roblox
(`roblox_editor_account::mock`, `Endpoints::mock`): the unit test
`save_checks_the_server_version_first` and the self-test's Ctrl+S /
Overwrite / no-key checks. No save was made to Roblox.

## Round 27: particles against Studio, property by property

The person's verdict on effects: "not even relatively close". Each
ParticleEmitter property was isolated in a calibration place (scratch
`.rbxlx` files, written by small scripts; textures: Studio's built-ins,
Place B's mist / ribbon / spark textures from the offline Studio store, and two test
images added there as ids 999000000000001 (a 4 × 4 flipbook whose frames
light 4 quarters as bits) and 999000000000002 (four coloured quarters, for
orientation)). Both engines run the same LocalScript in Play: 2 s in it
`:Clear()`s every emitter, `:Emit`s / enables them, waits T and sets
`TimeScale` 0, so both show particles of the same age; shots are compared
by blob position, colour layout and inverse-tone-curve light. an offline Studio
Studio, D3D11, 863 × 675 view, camera FOV 70.

### Matched already (no change)

Speed (3.07 vs 3.02 studs after 1 s), Acceleration, Drag (halving:
Drag 1 2.23 vs 2.32, Drag 3 1.24 vs 1.25), Lifetime, Rate phase (Rate 3:
1.31 / 0.74 / 0.03 vs 1.36 / 0.78 / 0.03), TimeScale 0.5 on motion,
Size / Transparency / Squash sequences with envelopes, Color sequences,
Rotation, ZOffset in both directions, Sphere and Box Volume, Transparency
over black (223 / 191 / 133 / 51 / 16 at 0 / .25 / .5 / .75 / .88 against
223 / 191 / 132 / 47 / 12), Brightness 0.05–2. Emitters simulate in Edit
in both.

### Fixed

| Item | Studio (measured) | roblox-editor before | now |
|---|---|---|---|
| SpreadAngle axes | X turns the direction about the part's X (Z when the direction lies along X), Y about the third: Top spreads X into Z and Y into X, Front X into Y, Right X into Y and Y into Z (calibration d) | swapped for Top and Front | `spread_axes` |
| RotSpeed sign | +10°/s turns clockwise on screen (−10.5 / −30.5 / −50.6° at 2 / 4 / 6 s) while Rotation +30 is counter-clockwise (calibration f) | counter-clockwise | `p.rot -= spin × dt` |
| Box Surface | only the face EmissionDirection names | all six faces | that face |
| Cylinder | a Roblox cylinder along the part's X (Z for Right / Left), radii the other extents; Surface = the side only; ShapePartial = the radius at the +axis end (a cone); moves out from the axis (calibration h, three views of a 6 × 4 × 2 part) | axis Y with caps | as measured |
| Disc | across EmissionDirection, radii the other two extents; Surface = a filled disc on the emitting face, Volume = through the part; moves along the direction | XY plane, Surface a rim | as measured |
| VelocityParallel | image X along v, Y = forward × v (moving right shows it upside down; calibration j, coloured quarters) | Y = v × forward | flipped |
| VelocityPerpendicular | Y = world up made square to v, X = v × Y: moving away as is, toward the camera mirrored left-right whatever the part's turn; straight up / down Y = v × the part's X (calibration j / k) | from the part's X axis | as measured; 15 / 15 colour layouts match |
| Flipbook OneShot | frame = t × (frames − 1), blended to the next (half way: frames 7 and 8 half and half; 0.625: 9 → 10 at 0.375); FlipbookBlendFrames defaults to true | t × frames | t × (frames − 1) |
| LightInfluence | the scene's light weighs √LightInfluence: 0.30 / 0.46 / 0.71 / 0.87 / 0.95 at 0.1 / .25 / .5 / .75 / .9, Brightness the rest (calibration o, night, Brightness 0 / 1 / 3) | linear | √; the night sweep is within 3 levels everywhere (was up to 70 off) |
| Night | the moon lights a LightInfluence 1 particle at 0.115 × Brightness (white reads 148 = 0.308 light at Brightness 2, 70 at Brightness 0) | the parts' 0.03 × Brightness (95) | `FX_MOON_PER_BRIGHTNESS`, set in viewport.rs' SceneLight fill (151) |
| Local lights | from the voxel light grid: a straight line, ~0.055 per stud × Brightness, to 0 at Range + 4 (Range 8: 0.42 at 4 studs … 0.071 at 10.7; Range 16: 0.99 … 0.023 at 19.5); ambient + local held to luminance 1, an orange light's red still 1.58 (calibration q, p) | a plateau of 1.06 to 0.7 Range, cut at Range | `FX_LOCAL_SLOPE` / `FX_LOCAL_REACH` / `FX_LIGHT_CAP`: Range 16 reads 0.87 … 0.021, Range 8 0.435 … 0.06 |
| Texture sampling | mipmapped (calibration r: small particles keep their texture's average light) | one level, sparse texels (Place B's mist speckled) | effect textures get a mipmapped copy (`WorldGuiPass::mipped`), trilinear |
| Blending | before the tone curve, in the square root of linear light (ParticleCustomFS); overlapping LightEmission 1 particles add up there (calibration t: Place B's path ribbons, Rate 30, Transparency 0.88, Brightness 0.1, light 570 k over the ground) | each particle tone-mapped alone and added on the shown view: the curve's toe crushed faint ones (Brightness 0.1 invisible; 0.3–0.45 × Studio's light) | effects drawn into the scene's HDR image in that space (`WorldGuiPass::effects`: copy √, draw, square back) and the bloom and final image run again (`Renderer::finish_again`): 682 k / 1141 k / 1683 k against Studio's 570 k / 869 k / 1509 k at Brightness 0.1 / 1 / 4 |
| Bloom | effects glow with the scene; their light is clamped first: white squares glow the same at Brightness 4, 10, 100 (halo 1.8–3.5 studs out 8.8 / 10.0 / 12.4 levels) | no glow (0 / 0 / 0) | through the scene's bloom; `FX_LIGHT_CLAMP` 4.5: 9.1 / 10.6 / 11.2 |
| LockedToPart Acceleration | in the part's frame (+X on a part turned 90° about Z moves up) | world | the part's frame |
| VelocityInheritance | the host's physics velocity: an anchored part slid 4 studs/s by CFrame passes on none (a 4-stud line at 1 and 0.5 alike) | the host's motion | an anchored host's AssemblyLinearVelocity, else its motion |
| WindAffectsDrag | Drag pulls toward Workspace.GlobalWind (10 studs/s wind blows a Drag 1 stream out ~2–3 studs in 1 s) | ignored | v = wind + (v − wind) × 2^(−Drag dt) |
| Overlapping particles at low quality | fewer particles at low quality (Roblox publishes no number) | 20 screens of overlapping quads at level 1 | `FX_OVERDRAW_LOW`: 4 screens at levels 1 to 3, by an equal factor per level to 38 at 10, from there as before to 120 at 21 (phones 31 and 80). Small particles of large clouds go first; at least four of every emitter and all small emitters stay; a changed limit takes 0.2 s, at a cut none (estimated from pictures) |

Over a bright panel (calibration b, row 5: Transparency 0.5, the same with
LightEmission 1, grey, LightEmission 1 Brightness 0.1, Transparency 0.88,
the same with LightEmission 1) blending in that space also fixed
translucent particles: Studio 219 / 245 / 129 / 239 / 216 / 226, roblox-editor
before 244 / 255 / 133 / 255 / 209 / 236, now 223 / 253 / 132 / 244 / 224
/ 233.

### Still different

- Low alpha reads a few levels dark (Transparency 0.75 / 0.88: 47 / 12
  against 51 / 16).
- TimeScale and RotSpeed: Studio's spin angle is RotSpeed × (TimeScale ×
  age) plus an offset of RotSpeed × (1 − TimeScale) × the particle's birth
  time since Play, and setting TimeScale to 0 drops the spin term; roblox-editor
  integrates the spin.
- Local light comes from Studio's voxel grid: parts in the voxels darken
  it, the Range 30 tail falls faster than the line, and the same light read
  0.52 or 0.95 at 6 studs in two layouts. roblox-editor has no occlusion here.
- Place B's paths: Studio's SpawnWater part (Granite, light blue) draws bright
  where roblox-editor's is dark (materials / lighting, not effects), so the
  same mist reads as a large change over roblox-editor's river and a small one
  over Studio's.
- Studio's Size 0.08 sparkles read brighter than roblox-editor's (r: 0.11 of
  the light).
- Not measured: FlipbookStartRandom / Random / PingPong rates beyond one
  frame, sorting between emitters, SpotLight / SurfaceLight cones on
  effects, Trail / Beam light under the new local-light model.

### Costs

Effects in the HDR image cost one more copy, the square-back and the
bloom + final pass again on frames with effects (`gui_world_pass`).

## an admin script anti-tamper (2026-11-08)

Every Play of Place B / Place B Newer kicked the player: `Tampering with
Client [read rt0001]`, then `Adonis_0x273A`, with `Anti_Cheat:723: attempt
to call a nil value`, `Invalid Remote Data (r10004)` and the detector
warnings around them. Studio shows none of it.

| Check (an admin script 285 client) | Roblox | roblox-editor before | now |
|---|---|---|---|
| ReadOnly table `__index` (Shared.Service): `pcall(settings)` must fail | fails (Plugin capability) | succeeded: settings() only refused yieldable threads, and a metamethod never is. So every read of `client.X` ran the rt0001 handler, which kicks and returns nil (`Anti.AddDetector` nil → Anti_Cheat:723; client.Core etc. nil → 0x273A; the remote key nil → r10004) | refused unless the nearest non-C, non-roblox-editor caller is the harness |
| indexInstance / newindexInstance / namecallInstance / indexEnum / namecallEnum: the raiser of `game.____________` (`debug.info(2, "f")` in the xpcall handler) | a C function: `[C]`, line -1, name "", arity 0; calling it with bad arguments fails with the same string each time | the prelude's `error` (name "error"), and for Enum an mlua callback whose error is a new userdata each call | unnamed C closures over the real implementation (crates/roblox-editor-engine/src/cmeta.rs), which raise every failure as a string |
| `RemoteFunction.InvokeServer(workspace)` | `Expected ':' not '.' calling member function InvokeServer` | sent an invoke for the Workspace | Lua-written methods (Invoke, InvokeServer, InvokeClient) check their self's class first (`__rs_member_check`) |

The C closure costs one more nested C call per metamethod level, so the
vendored Luau is built with LUAI_MAXCCALLS 300 (was 200): Immediate signal
re-entrancy to depth 80 needs ~240. Index and Enum reads cost the same as
before (~280 / ~480 ns in the demo). After the fix Place B Newer plays 60 s
with no an admin script line beyond its loading messages. Test:
`adonis_tamper_checks`.

## Global library parity (2026-11-08)

- **Environment.** A script's environment holds exactly `_G`, `shared`,
  `script`; its metatable is locked (`getmetatable(getfenv())` is "The
  metatable is locked") and reads through to the public globals: the host
  globals minus roblox-editor's own (`__rs_*`, `__ac_*`, `__ws_*`, `__geo_*`,
  `LoadLibrary`, `integer`, the Dialog CoreScript's functions, which now
  run in their own environment). The engine Lua (prelude, library.luau,
  domains) keeps using the real globals. `_G` is its own per-VM table, not
  the environment. `require` is one shared function; a path's requiring
  script comes from the caller's function environment read in C
  (`__rs_caller_script`), so the caller keeps safeenv. The test harness
  (`=harness`) shares `_G`/`shared` with scripts and still sees internals.
- **Engine Lua reads as C.** Vendored Luau: a closure from a `=roblox_editor.*`
  chunk is `[C]`, line -1, arity 0 vararg to `debug.info`, is skipped by
  `debug.traceback`, gets no position in `error`/runtime-error messages, and
  getfenv/setfenv treat it as a C function. Only the script-facing entry
  points do this (`lua_getinfoscript`); the host's `lua_getinfo` still sees
  the truth (security.rs's caller check relies on it). So print, warn, wait,
  task.wait, require, version, settings, stats, … all report Studio's
  native metadata. mlua C functions get their key as debug name
  (`lua_setcfunctionname`); `Spawn`/`Delay`/`ElapsedTime` are their own
  named functions.
- **getfenv never returns the host globals.** Threads keep them (mlua's
  `Lua::globals` reads the running thread's), so where getfenv would answer
  them (level 0, C functions, engine frames) it answers the nearest script
  frame's environment instead (registry `rs_public_env` when none): so
  `getfenv(0) == getfenv(print) == getfenv(2) == getfenv()` in a script and
  in its callbacks, as in Studio.
- **Addresses.** `lua_setpointerencodekey` with a random key per VM: tostring
  of tables/functions/threads/userdata/buffers prints Luau's own encoded
  address (Feistel over SipHash, the mechanism Roblox uses): 16 lowercase hex
  digits, stable per live object, differing between server and client and
  between runs. The exact Roblox key is not reproduced (not recoverable).
- **GC / compilation.** `collectgarbage` accepts only "count" (a whole KiB
  number equal to `gcinfo()`), with Studio's missing/invalid-argument and
  "collectgarbage must be called with 'count'; use gcinfo() instead"
  errors; `loadstring` raises "loadstring() is not available" (no
  position) on both sides.
- **require.** Failures carry no position: "Attempted to call require with
  invalid argument(s).", 'error requiring "bad": require path must start
  with a valid prefix: ./, ../, or @', "Module code did not return exactly
  one value"; a module that raised gives "Requested module experienced an
  error while loading" (its own error goes to Output) and keeps failing on
  later requires; `false` is asset id 0; on the client a number is
  "require(assetId) cannot be called from a client.  assetId = N".
- **Misc.** `task.cancel` of the running thread: "cannot cancel thread";
  `Version()`/`version()` = "0.744.0.7441077"; `_VERSION` = "Luau"; the
  string metatable is locked; `elapsedTime` is process time, `tick()` local
  time; Studio's extra `debug.*` (dumpheap, dumprefs, dumpcodesize,
  tracerefs, loadmodule: no-ops; set/get/resetmemorycategory) and
  `utf8.graphemes`/`nfcnormalize`/`nfdnormalize` exist (behaviour beyond
  presence/metadata unmeasured: normalization passes text through,
  graphemes approximates UAX #29).

Probe diff (`tools/parity_probe/globals/compare.py`, 1232 server/client
probe keys against studio-complete.log, addresses/player names/timings
normalized; raw host pointers still count as mismatches): **before** 581
mismatches, 28 missing, 117 internal names visible (captured logs; a
same-day build without these changes: 551 / 26 / 116); **after** 7 / 2 / 0
(`roblox-editor-parity-{server,client}.log`, `run_probes.sh OUTDIR`). Left:
DebuggerManager (absent), stats()/UserSettings() as tables rather than
Instances (security agent's area), and `misc.time` (Studio sampled at Play
start, the harness at 3 s).

**Follow-up (settings globals).** `stats()` is the Stats service;
`UserSettings()` a UserSettings Instance named "GlobalBasicSettings" (made on
first use: the library loads before the runtime has a document) whose child
is the UserGameSettings Instance: `GetService`/`FindService`
("UserGameSettings"), `.GameSettings`, `IsUserFeatureEnabled` with the
measured flags and "Flag X does not exist" otherwise (library.luau Lua
methods registered for UserSettings only). UserGameSettings' properties read
and write library.luau's `ugs_values` (registry `rs_user_game_settings`,
domains/services.rs hooks; the engine still reads it for RotationType and the
game menu), then take the normal write path, so Changed and
GetPropertyChangedSignal fire as for any Instance. `DebuggerManager()` is a
C function wanting Plugin like `settings()` (identity 1 gets the
DebuggerManager if one exists). Globals probe: **7 → 1** mismatch
(`misc.time` only); tests `bridge_settings_globals_are_instances`.

Gates (same-time baseline build without these changes vs with): Place B
Newer 60 s, no ANTI-EXPLOIT/kick/tamper lines, identical 7 Output errors;
Place A `--bench --seconds 20` ×2 each, 0 Output errors both, script/UI cost
ratio unchanged (p6b_lua/dock_panels 0.49–0.51 both; absolute frame times
tracked load average 12–17); a safeenv microbenchmark (fastcall builtins,
pairs, imports) equal within noise. Engine-internal errors in Output lose
their `roblox_editor.*:line` prefixes (Studio's native functions have none
either). Tests: `globals_parity::tests` (5).

## Bridge parity (2026-11-08)

Probe rows matching Studio: **394 / 1250 before, 1230 / 1250 now.** The 20 left: Destroy (6 rows × 2 sides, only in Studio's earlier pass, not in the final corpus), and not bridge behaviour: `UserInputService.IsWindowFocused` exists here, `Player.Move` lacks Studio's WritePlayer capability refusal, RealtimeMedia is missing from the reflection database (GetService errors instead of nil), and GetEnums counts 656 enums (Studio 652: our database is a slightly different version).

**Follow-up (reflection version).** `app/api-dump.json` is now Studio 0.744.0.7441077's own dump: the offline Studio copy (`Studio`, SHA256 81be5bc2…, the build every probe ran on) writes it with `OFFLINE_STUDIO_HIDDEN=1 offline-studio -API 'Z:\…\api.json'` and exits. Against the old dump: 942 classes (−FeatureMatchingService, FeatureMatchingSession, IntegrityService; +BulkImportService), 652 enums (−PlayerDeviceTrustDecision, PlayerDeviceTrustLevel; PartType loses Capsule), 11 members added, 50 gone, 10 changed. `tools/gen_stubs.py` regenerated crates/roblox-editor-core/src/api_stubs.rs (4646 → 4618 members). What scripts see now follows the dump:

- `Enum:GetEnums()` and `Enum.X` are the dump's enums (api.rs keeps enums
  with no items, AudioCaptureMode / IntentReplicability); the rbx-dom
  reflection database (`rbx_reflection_database` 3, another version) still
  backs file I/O, defaults and engine-side enum lookups, which is why it
  isn't swapped.
- GetService: a name the dump lacks is "not a valid Service name" whatever
  the database says; any other non-service class answers nil
  (RealtimeMedia, like Terrain or AnimationTrack), after creating-time
  capability checks for creatable ones, so `GetService('Player')` from a
  game script is `The current thread cannot create 'Player' (lacking
  capability WritePlayer)` (Studio's library.Player.Move row).
- `UserInputService.IsWindowFocused` is gone from scripts (not in 0.744;
  WindowFocused/WindowFocusReleased still fire).

The corpus now runs as Studio's did, as a Script and a LocalScript named
BridgeProbe (`tools/parity_probe/bridge/run.sh OUT; compare.py OUT`; the
earlier runs went through the harness at identity 1, where Instance.new
('Player') is allowed). **Real mismatches 8 → 0** (1238 of 1250 rows
measured and matching; the 12 Destroy rows are only in Studio's first pass).
Security corpus against `studio-delayed.txt` still 0 real mismatches with
the new dump. Not matched, and why: the database-backed paths (property
defaults, serialization) remain rbx-dom's version; no 0.744 rbx-dom
database was built here.

| Check | Roblox | roblox-editor before | now |
|---|---|---|---|
| `getmetatable` of Instance, signal, connection, Enum, Enums, EnumItem | "The metatable is locked" | the metatable / false | locked (set raw: mlua refuses a `__metatable` field) |
| Metamethod called with bad arguments (`f()`, `f(o)`, `f(o, {})`, `f(o, nil)`) | Luau's `missing argument #1 (Instance expected)` / `invalid argument #2 (string expected, got table)` with the caller's position; order per type (Instance, connection, EnumItem, Enum reads: self first; signals, Enums and every write: key first) | mlua's `bad argument #2: error converting Lua nil to string` | as Studio (crates/roblox-editor-engine/src/cmeta.rs `Spec`, `luaL_typeerror`) |
| `o[1]` | `1 is not a valid member of Part "Part"` | — | number keys convert |
| `game.XYZ` | `… of DataModel "Game"` | `"…"` empty | the DataModel by its name |
| `inst:Method()` | a C `__namecall`, unnamed, different from `__index` | none: `__index` then a Lua closure | C `__namecall` reading `lua_namecallatom` on entry; one Rust call per namecall |
| `workspace:Name()`, `p:Changed()`, `folder:Child()` | `X is not a valid member of …` | `attempt to call a string value` | as Studio |
| `debug.info(game.GetService, "slna")` | `[C] -1 GetService 0 true` | `roblox_editor.prelude 15` | named vararg C function |
| Method identity | one per descriptor (`Part.IsA == game.IsA`); Enum / signal / connection methods new each read | per name; signal methods shared | as Studio |
| Bad self (`game.GetService({})`, `f.WaitForChild(nil)`) | `Expected ':' not '.' calling member function X` | WaitForChild: `roblox_editor.prelude:173: attempt to index nil` | checked before anything, Lua-written methods included |
| `sig.Connect()`, `Enum.Material.FromName({})` | `missing argument #1 to 'Connect' (RBXScriptSignal expected)` at the caller | mlua conversion errors | as Studio |
| `GetService({})`, `(true)`, `(3)`, `()` | `'{}' / 'true' / '3' is not a valid Service name`; `Argument 1 missing or nil` | `Argument 1 missing or nil (expected string, got table)` | as Studio; a non-creatable class (WorldRoot, AnimationTrack) answers nil |
| `p.Parent = 3` | `…:30: invalid argument #3 (Instance expected, got number)` | `Unable to assign property Parent. Instance expected, got integer` | as Studio (all Instance-typed properties) |
| tostring(Enum), GetEnums, FromName/FromValue, `Enum.Material == Enum.Material` | `Enums`, 652, item or nil, true | `Enum`, missing, missing, false | as Studio |
| EnumItem writes (even Name) / unknown reads | `Name is not a valid member of EnumItem` / `XYZ is not a valid member of "Enum.Material.Plastic"` | VM `attempt to index`, nil | as Studio |
| Connection: tostring, unknown read, writes | `Connection`, `X is not a valid member of RBXScriptConnection` | `RBXScriptConnection: 0x…`, nil | as Studio |

Estimated (no Studio row): writes to Enum / Enums say `X is not a valid
member of "Enum.Material"` / `"Enum"`; a non-empty table converts to a
string argument as `Unable to cast table to string`.

Lua-written methods (WaitForChild, Invoke, InvokeServer, InvokeClient,
library.luau's) are named C functions (`cmeta::method`) that check self and
then call the Lua body with `lua_pcallyieldable` and a continuation, so they
still yield from scripts, coroutines and pcall. A nested `lua_call` there
(Luau's `lua_callyieldable`) crashed the resume when a script `pcall` inside
the body caught an error (fast-pcall handler frame with a stale `errfunc`);
the continuation re-raises failures instead. `__rs_lua_methods` is read from
the registry: inside a callback `lua.globals()` can be a script environment
now (globals_parity).

Performance (alternating before/after runs, minimum of 5, ns per op,
demo client; the machine was shared with other builds): index Name 265 →
320 (includes the security agent's index hook, landed between the two
binaries), index Anchored 866 → 860, newindex 808 → 790, namecall IsA 1057
→ 844, FindFirstChild 1207 → 998, GetAttribute 1087 → 888, Enum index 491 →
455. Place A `--bench --play --seconds 20`, three alternating pairs under load
average 10–17: work 3.78–4.01 ms before, 3.19–4.20 after (client Lua
1.18–1.23 → 1.00–1.29); no regression beyond noise. Place B Newer plays 60 s
with an admin script loaded and no exploit / kick / tamper line, the same Output
errors as before. Tests: `runtime::bridge_tests` (8, crates/roblox-editor-engine/src/selftest/bridge.rs).

## Datatype parity (2026-11-08)

- **SIGILL (crash.txt).** Luau was built with `LUAU_ASSERT` on in release:
  `vendor/luau0-src` used the build script's own `cfg!(debug_assertions)`,
  and `Luau/Common.h` enables asserts whenever `NDEBUG` is unset (cc never
  sets it). A script that captured mlua's internal `error` (the raiser of an
  unknown datatype field, via `debug.info(2, "f")`) and called it with no
  arguments tripped `api_checknelems` → `LUAU_DEBUGBREAK` → `ud2`. Asserts
  now follow the target profile and release defines `NDEBUG`. Regression
  test: `ltypes::direct_call_tests`.
- **Metatables (crates/roblox-editor-engine/src/dtmeta.rs).** Each datatype's mlua metatable is rebuilt
  in place from mlua's own getter/setter/method tables (the generated
  closures' upvalues): `__index`/`__newindex`/`__namecall` are unnamed C
  closures shared by every value of the type, `__metatable` is locked.
  Two families: plain (`X is not a valid member of T`, separate namecall)
  and quoted (`'X' is not a valid member of T`, namecall goes through
  `__index`), per the `index.namecall.same` rows. Known read-only members
  say `X member of T is read-only and cannot be assigned to`; Vector3 says
  `X cannot be assigned to`. Direct calls check the key (#2) before self.
  Methods are new C closures named after the method on every read, with
  Luau (`missing argument #1 to 'Dot' (Vector3 expected)`) or reflection
  (`Argument 1 missing or nil`, `Unable to cast Array to Vector2`) self
  errors per type. Operators Studio lacks are removed so the VM reports
  them; the rest are C closures. Signal/Connection metatables are the
  bridge's (cmeta), so Signal:Wait can still yield.
- **Messages.** mlua conversion failures become Luau's argument errors with
  the caller's position; constructor tables are frozen, their functions
  named (PhysicalProperties.new is `newPhysicalPropertiesWithClampedMsgClosure`)
  and lenient where Studio's are (`Vector2.new('a')` is 0, 0). Connect/Once
  with a non-function return a dead Connection and report
  `Attempt to connect failed: Passed value is not a function` to Output;
  ConnectParallel outside an Actor fails first.
- **tostring.** C `%.9g` (Vector2, CFrame, UDim, UDim2) or `%g` (Color3,
  NumberRange, sequence keypoints, TweenInfo, PhysicalProperties) of the
  float32; params/Content print Studio's `Key=value` text.
- **Vector3 is Luau's native vector**: `type` "vector", `typeof` "Vector3",
  rawequal when equal, one table key, float32, `-0`, Luau's own text and
  arithmetic. `LVector3` converts to/from `Value::Vector`; generic
  `ud::<T>` helpers see vectors through `ltypes::vec_any`.

Corpus (`run.sh OUT; compare.py OUT`, rows normalized for script paths and
pointers; 5952 Studio rows):

| Build | Measured | Mismatches | Direct-call mismatches |
|---|---|---|---|
| before (SIGILL fixed, nothing else) | 5693 | 1723 | 754 |
| + metatables (item 2) | 5823 | 508 | 66 |
| + messages (item 3) | 5823 | 184 | 52 |
| + tostring (item 4) | 5823 | 135 | 52 |
| + native Vector3 (item 5) | 5823 | 107 | 40 |

The 107 left (client + server rows): RaycastResult (56) and SharedTable (47) are still Lua tables, PhysicalProperties.new('a') prints "default" in Studio (2), and two fetches of one Signal are rawequal here (2).

**Item 6 and the rest (follow-up).**

- **RaycastResult** (`ltypes::LRaycastResult`): read-only userdata, the
  quoted dtmeta family (`'X' is not a valid member`, `Distance member of
  RaycastResult is read-only…`, namecall through `__index`), tostring
  `RaycastResult{Part @ x, y, z; normal = …; material = Plastic}` (`%.9g`,
  the hit's name when cast), `==` by content (Studio: two casts are equal,
  not rawequal). Its metatable is rebuilt from a sample in `install_all`.
- **SharedTable** (crates/roblox-editor-engine/src/sharedtable.rs): userdata whose elements live in a
  Rust-only Lua table; unnamed C `__index`/`__newindex` (cmeta `wrap`),
  `__iter` over a snapshot, no `__namecall` (`st:f()` is the VM's "attempt to
  call missing method 'f' of SharedTable"), no `__tostring` (Luau's default
  prints `SharedTable: 0x…` from `__type`), no operators, identity equality,
  locked metatable. The `SharedTable` global is frozen and its functions
  (new, clone, cloneAndFreeze, isFrozen, size, clear, increment, update)
  are dtmeta-wrapped constructors (named, `invalid argument #1 to 'new'
  (table expected, got string)`). Frozen = the inner table is read-only.
  A side's Luau VM and its Actors' share a SharedTable by reference (its
  contents live outside any VM, behind a lock), and
  SharedTableRegistry:GetSharedTable hands out one object per name.
  From its reference page: keys are strings or whole numbers from 0 up to
  2^32 - 1, others are refused; `increment` needs an element that is a number
  and returns the old value; `SharedTable.new` turns nested tables into
  SharedTables. Estimated (no Studio row): the wording of those errors,
  functions and threads refused as values, a plain table assigned to an
  element becoming a SharedTable, and "attempt to modify a readonly table"
  for a write to a frozen one.
- **Signals**: every read of an event is a new RBXScriptSignal userdata over
  one state table per (instance, event) (weak-valued cache keyed
  "slot:event"; the state keeps the cache entry alive while any object
  does). `==` compares the state; connections, Wait and gates read the
  state, so they are unchanged.
- **PhysicalProperties.new('a')**: a lone non-number is cast to a Material;
  a known Material name gives its properties, anything else the "default"
  value (tostring `default`; assigned to a part it means no custom
  properties).

| Build | Measured | Mismatches | Direct-call mismatches |
|---|---|---|---|
| + item 6, signals, PhysicalProperties | 5873 | **0** | 0 |

(Measured rows rose because RaycastResult/SharedTable rows that used to stop
early now run; the 79 unmeasured are rows Studio printed and the corpus
doesn't reach here, as before minus those.) Tests: `sharedtable::tests` (2),
`dtmeta::tests::{physical_properties_default, raycast_result_metatable}`,
`bridge_signal_reads_are_fresh`, `bridge_raycast_result_userdata`.

Gates for the three follow-ups together (same-time baseline = HEAD a92978c
plus the other agents' uncommitted files, built separately): Place B Newer
60 s, no anti-exploit/kick/tamper line, the same 7 Output errors as the
baseline; Place A `--bench --play --seconds 20`, 0 Output errors in all 18 runs.
Avg frame / client Lua (ms), pinned to cores 0–7, alternating: baseline
3.07 / 0.819, 3.06 / 0.815, 3.11 / 0.833; now 3.10 / 0.819, 3.25 / 0.849,
3.41 / 0.899 (best runs within 1 %, medians ~5 % apart; a fresh signal
userdata per event read is the likely cost, Studio allocates one too).
Unpinned under another agent's load, 3 of 6 runs of this build were ~1.6×
slower in every section (rendering and GUI included), the baseline's never;
not reproduced pinned. `--self-test` 62/64 (perf, fidelity-place_a as before).
`cargo test --release`: 384 passed, only product_info_and_engine_error_text
and script_library_gaps fail (pre-existing).

Gates after items 2, 3 and 5: Place B Newer 60 s with no anti-exploit/kick/
tamper lines and the same Output errors as before; Place A 20 s with no Output
errors; `--self-test` 62/64 as before (perf, fidelity-place_a failed before
too). Place A bench (headless, 20 s, frame / Lua client / Lua client 2 /
server, ms): before 9.68 / 2.43 / 2.23 / 0.30, item 2 4.15 / 1.10 / 1.02 /
0.11, item 3 3.81 / 1.03 / 0.96 / 0.10, item 5 3.29 / 0.85 / 0.79 / 0.09.
The first drop is not isolated (other agents' commits and concurrent
builds landed between those runs); native vectors cut Lua time again
(0.96 → 0.79 on otherwise unchanged code).

### Editor model pivot probe (2026-11-10)

Owned hidden Studio PID 1880 (slot 4), `/tmp/roblox-editor-drag-reference.rbxlx`:
`Model.WorldPivot = CFrame.new(23,5,1)` with a descendant Part at (20,2,0).
`PivotTo(GetPivot() + Vector3.new(2,0,0))` yielded pivot (25,5,1),
part (22,2,0), identity rotation. Setting PrimaryPart and its PivotOffset to
(1,2,3) yielded GetPivot (23,4,3), identity. These are the numerical
fixtures in `part_drag::model_pivot_tests::studio_world_pivot_translation_and_undo`.
Editor model handle frames now use PrimaryPart.CFrame * PivotOffset,
otherwise WorldPivotData, otherwise descendant world bounds. Translation and
rotation previews transform stored model pivots by the same rigid transform
as the parts, recording the original optional property for undo.

Additional Studio mouse observations (862x675 viewport, camera at (0,20,20)
looking at (0,2,0), 4x4x4 Probe initially (0,2,0)):
viewport drag (430,380) -> (580,420), grid enabled: (12,2,0), identity;
onto a 12x4x12 target at (9,2,0), endpoint (580,330): (9,6,-4), identity.
These two mouse observations have not yet been reproduced in roblox-editor and
must not be counted as parity tests. Studio screenshot before dragging:
(a Studio screenshot, not kept).

Private-copy verification of the editor pivot probe: `cargo test --release
model_pivot_tests` passed (1 passed, 0 failed, 465 filtered). Log:
`/tmp/drag-private-tests.log`. The copy restored only the incompatible
Terrain Editor and dependent selftest/ui_shots files to HEAD and removed
its terrain_ui module declaration; the real checkout was not restored.


### Terrain palette uploads and overrides (2026-11-10)

`terrain_mat::palette_generation` fingerprints the current MaterialColors bytes,
material table selection and resolved terrain variants on each upload check.
A runtime palette write therefore invalidates GPU parameters independently of
mesh reconstruction. `terrain_overrides` resolves MaterialService.<Material>Name
only against MaterialVariants with that BaseMaterial; a TerrainDetail in the
variant replaces its textures and StudsPerTile on one Face (documented; that a
detail without a ColorMap changes nothing is an estimate). Authored ColorMap,
NormalMap, RoughnessMap and MetalnessMap use the asynchronous material-pack
loader; StudsPerTile controls projection density. MaterialPattern Organic gives
a face the random offset of the built-in 2022 Sand (1 / 3.793, an estimate),
Regular none. EmissiveMask x EmissiveTint x EmissiveStrength is added to the light
before the albedo multiplies it (documented for TerrainDetail). These paths still require Studio image parity
verification; the 25 original flat-reference MAEs are invalid as texture scores.

## Freeform drag parity (2026-11-10)

Reference: own hidden Studio, Select tool, 862x675 view,
`Camera.CFrame = CFrame.lookAt((0,20,20), (0,2,0))`, FieldOfView 70, a
512x4x512 locked baseplate at (0,−2,0); snapping through
`DraggerService.LinearSnapEnabled / LinearSnapIncrement` (scriptable). Mouse
drags were sent with a scripted mouse `drag`; R / T were pressed by a second, concurrent
`key` call while the drag (6 s, 60 steps) was held. Studio's own SelectDragger plugin scripts
(DraggerFramework.Utility.DragHelper, getGeometry, JointPairs, PartMover, Math;
DraggerSchemaCore.FreeformDragger, SelectionInfo, dispatchWorldClick,
TransformHandlesImplementation, ExtrudeHandlesImplementation;
DraggerContext_PluginImpl). `Camera:ViewportPointToRay(431, 337.5)` returned the
LookVector exactly: the mouse ray uses no half-pixel offset (as `camera.rs`).

| Plugin function | What it does | roblox-editor |
|---|---|---|
| DraggerContext_PluginImpl.getGridSize / shouldGridSnap | `DraggerService.LinearSnapIncrement`; snapping is off while Shift is held (getGridSnapEnabled, used for the grab point, ignores Shift) | `drag_grid`, `PartDrag::shift` |
| areCollisionsEnabled / shouldJoinSurfaces | `plugin.CollisionEnabled`; `plugin:GetJoinMode() ~= None` (both off in a fresh Studio; the ribbon actions toggleCollisionCheckAction / toggleJointCreationAction flip them) | `Editor::collisions` / `join_surfaces`, menu on the Geometric button; `mech::*_ON_BY_DEFAULT` = false |
| SelectionInfo.computeInfo | box basis = `BasisObject:GetPivot()`; BasisObject is the last object collected, measured to be the grabbed one when several are selected (UseLocalSpace made no difference); parts' boxes in that frame; with more than one object the basis moves to the box centre | `DragBox::new`, `start_part_drag` |
| dispatchWorldClick.buildFreeformDragInfo | grab point rounded on X / Z of the clicked surface's TargetMatrix, `floor(x/grid + 0.5)*grid` | `FreeDrag::begin` |
| getGeometry | vertex / edge / face tables (Brick for blocks, balls, cylinders; Wedge; faces carry point, normal, `direction`, CCW vertices) | `Solid::geometry` (same order, 0-based) |
| getSurfaceMatrixForPrimitiveMesh (+ getClosestFace, buildSurfaceMatrix) | closest face = min \|(hit−point)·n\|; of the edges not above that face's plane (`(v−point)·n < 0.001`), the one whose line passes nearest the hit; origin = its nearer end; `CFrame.fromMatrix(origin, n × edge, n)` | `surface_matrix` |
| getSurfaceMatrixForSurfaceExtension | nothing under the mouse: the last target's plane, extended; no last target: no move | `FreeDrag::surface` |
| getDragTargetNew + computeDragSnapping | R7 = (M⁻¹·basis).Rotation; size in surface = AABB of the box rotated by R7·tilt; hit rounded on M's X / Z; lift `0.5·size.Y − (R7·tilt·(offset − draggedPoint)).Y`; `mainCFrame = M·(x,0,z)·(0,lift,0)·R7·tilt·(−draggedPoint)`; soft snaps only with Snap to Parts (off) | `FreeDrag::target` |
| updateTiltRotateNew (DraggingParts.processKeyDown) | R: axis = target UpVector under the mouse; T: `cameraCFrame:VectorToWorldSpace(1,0,0)`; the basis axis (±X, ±Y, ±Z of the original box) most aligned with it; `tilt = roundRotation(fromAxisAngle(a, π/2)) · tilt` | `FreeDrag::turn`, `rotate_part_drag` (re-runs the drag) |
| JointPairs.new / tryToCreateJointPair / createJoints | candidates within `|Δpos| ≤ |size₀|/2 + |size₁|/2 + 0.05`; faces with normals dot < −0.999 and planes within 0.05 that overlap (isVertexInFace with 0.01 margin, either way, or edgeIntersectsEdge); cylinders only on end faces; no joints in a Humanoid model; one `Weld` per pair parented to the moved part, C0/C1 = part⁻¹ · fromMatrix(face centre, direction, normal × direction) | `joint_between`, `surface_joints`, one undo step (`Document::record_drag`) |
| TransformHandlesImplementation._safelyTransformParts | Collisions: wanted transform overlaps (`ArePartsTouchingOthers`, 0.001 ignored) → bisect from the last good one, 32 steps, stop within 0.0005; within 0.001 of the last good → keep it; a target past the obstacle that doesn't overlap is accepted | `safe_amount`, `solids_overlap` (SAT), `Editor::overlaps_others`; Move / Rotate / Scale handles |
| ExtrudeHandles._binarySearchForGoodPartSize | the same search on the size fraction (32 halvings) | Scale handles use `safe_amount` on the amount |

Measured final CFrames (position; rotation shown when not identity). All are
unit-tested in `part_drag::studio_parity_tests::studio_freeform_drags` (Studio
values as expected, ≤ 0.001 studs, rotation to Studio's 5 printed decimals) and
replayed through the editor in `selftest/drag_parity.rs` (tests/drag_parity.rs).

| Case (press → release px, snap) | Studio | roblox-editor |
|---|---|---|
| 2x4x6 on baseplate, (441,319)→(538,298), snap 1 | (6, 2, −7) | (6, 2, −7) |
| same, snap 0.5 | (7, 2, −7.5) | (7, 2, −7.5) |
| same, snap off | (6.78342, 2, −7.04042) | (6.78342, 2, −7.04041) |
| snap 1, R | (6, 2, −5), rot Y +90° | same |
| snap 1, T | (6, 3, −8), rot X +90° | same |
| snap off, R then T | (6.51291, 1, −8.25159), rows (0,0,1)(1,0,0)(0,1,0) | same |
| onto 30° wedge slope, →(552,300), snap 1 | (6, 4.73205, −2.26795) | same |
| same, snap off | (6.95338, 4.45120, −1.78150) | same |
| same, snap off, R | (6.68287, 3.01916, −1.30114), rot Y +90° | same |
| onto a 12x4x12 part's top, →(583,221), snap 1 / off | (9, 6, −11) / (9.79344, 6, −10.38101) | same |
| onto a wall's +Z side, →(584,232), snap 1 / off | (8, 3, −3) / (8.75779, 3.20530, −3) | same |
| part turned 30° about Y, R / T, snap off | (7.00563, 2, −5.93604) / (6.19330, 3, −7.92103) | same |
| group (cube + 30° cube), snap 1 / off | Probe (6,2,−7), Probe2 (2,1,−4) / +(0.78342, 0, −0.04042) | same |
| group with a 30°/20° tilted cube, grabbing the cube / the tilted one | Probe y 2.11 / 5.87141 (box in the grabbed part's frame) | same |
| same, R then T | Probe (6.51291, 5.28171, −8.25159) | same |
| Model, no PrimaryPart, no WorldPivot | pivot (1,2,0) → (7,2,−7) | same |
| Model, WorldPivot (5,7,1) turned 30° Y; snap off | pivot (11,7,−6) / (11.78342, 7, −6.04042) | same |
| Model, WorldPivot turned (30°, 0, 15°), snap off | parts lifted to y 4.62708 (box in the pivot's frame) | same |
| Model, PrimaryPart turned 30° Y / 25° X | pivot (9,1,−7) / (9.78342, 2.53209, −7.04042) | same |
| Model with tilted WorldPivot, T | pivot (11.81823, 5.49907, −3.70759) | same |
| Join Surfaces, probe dropped at (6,2,−7) | `Weld` in Probe, Part1 Baseplate, C0 (0,−2,0) rows (1,0,0)(0,0,−1)(0,1,0), C1 (6,2,−7) | same (`studio_join_surfaces`) |
| Join, against the wall's +Z face | C0 (0,0,−3) rows (1,0,0)(0,−1,0)(0,0,−1), C1 (0,−1,2) | same |
| Collisions, Move arrow +X into a 2x8x8 wall at (8,4,0) | x = 5.00074 (off: 7.98286) | 5.0007 ± 0.001 over the same 16 mouse steps (`studio_move_handle_collision`) |

Visual parity (screenshot pairs, Studio left, roblox-editor right, both 862x675
with the same camera; roblox-editor headless under gamescope): selection is drawn
as Studio's Outlines mode, a ~2.5 px band of Select Color (0.1, 0.6, 1) around
the silhouette (convex hull of the projected shape) instead of a box
wireframe; hover is a 4 px band of Hover Over Color (0.7, 0.9, 1)
(DraggerService.HoverThickness = 4) and is not drawn while dragging; Move /
Scale / Rotate / Transform show a white pivot dot ringed in Select Color; a
free drag hides the handles and shows the hotkey list (T, R, Alt, Shift,
Shift+X/C, H; H hides it); a Move arrow drag draws only that arrow, a white
guide along its axis and the distance in a label, and the 4-row hotkey list.
Not built: the dragged-point marker and snap relation lines
(_renderSnapRelation / TargetGridView), Studio's arrow size and thickness
(its arrows are about 1.7x longer here), Align Dragged Objects, Snap to Parts
soft snaps, Physical (constraint-solving) mode, terrain targets, corner wedge
and mesh surface frames (treated as their boxes), and the tilt animation.

## Ctrl+R / Ctrl+T: RotateSelectionAction / TiltSelectionAction (2026-11-11)

Both are native C++ actions (RTTI `.?AVRotateSelectionAction@Studio@RBX@@`
TD Studio, vtable Studio, ctor Studio;
`.?AVTiltSelectionAction@Studio@RBX@@` TD Studio, vtable Studio,
ctor Studio). Their trigger (vtable) builds a 3x3 matrix and calls
the shared Studio, which runs the legacy part mover (Studio …
Studio) and sets the waypoint named by vtable +8 of the
sub-object at.

| Piece | Studio | roblox-editor |
|---|---|---|
| Rotate matrix | constant at Studio, rows (0,0,1)(0,1,0)(−1,0,0): 90° about **world +Y** (`CFrame.Angles(0, π/2, 0)`), regardless of camera or part orientation | `ROTATE_MATRIX` |
| Tilt matrix | camera CFrame (): θ = atan2(R02, R22) = heading of the camera's back vector; `q = floor((θ + 2.25π)·4/2π) & 3`; q 0 → Rx(+90°), 1 → Rz(−90°), 2 → Rx(−90°), 3 → Rz(+90°) (q 1 and 3 are the constants at Studio, q 0 and 2 are written inline). That is a forward quarter turn about the world horizontal axis nearest the camera's right; pitch is ignored; quarter 0 is θ ∈ [−45°, 45°), so exactly 45° already counts as quarter 1 | `tilt_matrix` |
| Parts | every selected PVInstance (Models, parts; Folders etc. are searched for PVInstances), expanded to their parts; **Locked parts turn too**; deduplicated through a `std::set` keyed by the parts' shared_ptr control block, so the list ends up in **heap-address order** | `selected_parts()` (selection order) |
| Centre | the frame of the *last* part of that list (a "largest part" loop whose running maximum is never updated: `comiss xmm1, xmm6` with xmm6 = 0, so any part with area wins); the box around every part's corners in that frame; its centre back in world space | `quarter_turn_centre` with the last selected part |
| Transform | each part: `T · M · T⁻¹ · cf`, T = translation to the centre; Model WorldPivots (no PrimaryPart) get the same rigid transform | `quarter_turn_selection` (+ `apply_model_pivots`) |
| Rounding | every CFrame component to the nearest 1e-6 (`ceil(v·1e6 − 0.5)/1e6`, mirrored for negatives; \|v\| < 1e-5 → 0), then Gram-Schmidt orthonormalisation of the columns. **No grid snap**, no push out of overlaps (Studio afterwards only updates contacts) | `round_turned` |
| Undo | waypoint `"SelectionRotate"` / `"SelectionTilt"`; `ChangeHistoryService:GetCanUndo()` returned `true, "SelectionTilt"`. Nothing to turn → no waypoint | `record_props("SelectionRotate" / "SelectionTilt")` |
| Enabled | whenever something is selected (disabled with an empty selection; enabled for an empty Folder, which then does nothing); the trigger has no tool or drag check, and it worked with the Move tool active | always bound; no tool check |
| Bare R / T | only bound to disabled plugin actions (LayeredClothingEditor LockControl, PathEditor AddTangentMode); outside a part drag they do nothing in the 3D view. During a drag they are DraggingParts.processKeyDown (updateTiltRotateNew, see "Freeform drag parity"), unchanged and still covered by the flat_rot_r / flat_tilt_t / rotated_r / rotated_t cases | `rotate_part_drag` only while `part_drag` is set |

Live check: own hidden Studio, anchored parts
A (1.3,2.7,−0.4)·Angles(0.3,0.5,0.1) 2x4x6, B (6,1,3)·Angles(0,0.4,0) 1x2x3,
C (−3,5,2)·Angles(0.2,0,0.7) 3x1x1, a Model holding A and B with WorldPivot
(5,7,1)·Angles(0,0.5,0.2), the actions run through `invoke_action`. Each
measured centre matched the corner box in exactly one part's frame (to 1e-5),
always the last of Studio's list: {A,B,C} → C, {C,B,A} → A, Model{A,B} → B,
{A,B} → B, {B,A} → B, but {A,B} with B locked and Folder{A,B} → A, i.e. the
order is not the selection order (heap order, effectively arbitrary). With
parts that share an orientation the frame makes no difference. A single
rotated part turned in place; a Model's pivot moved with its parts
((5,7,1) → (3.06465,7,−1.68193)); a PrimaryPart model's pivot followed its
PrimaryPart; a 1x3x8 part at (0.5,1.5,0.25) on a baseplate tilted into the
baseplate and stayed at (0.5,1.5,0.25). Tilt from cameras at (0,20,20),
(20,10,5), (−6,10,−20), (−20,5,3) looking at (0,2,0) gave Rx(+90), Rz(−90),
Rx(−90), Rz(+90). Ctrl+R pressed in the middle of a mouse drag was not
measured (the hidden window can't hold a drag and a chord at once); from the
code it turns the parts and the drag's next mouse move puts them back on its
own transform, which is what roblox-editor does too.

All of these cases are `part_drag::quarter_turn_cases::CASES`, run through
`quarter_turn_selection` (CFrames, Model pivot, then undo) in
`part_drag::quarter_turn_tests::studio_quarter_turns`, with Studio's order
given as the part order; `tilt_quarters_follow_the_camera_heading` covers the
quarter seams and `turned_cframes_are_rounded_like_studio` the rounding.

## Terrain against textured Studio (2026-11-10)

**Reference.** Studio fetches terrain TexturePacks as alternate content
representations (`assetType` TexturePack, priority list `ktx2` / `7rdo`,
fidelities `AkA=` / `IkA=` / `QkA=`, `doNotFallbackToBaselineRepresentation`)
and draws flat avgAlbedo from the baseline XML. Studio now serves Roblox's own
KTX2 files, mirrored anonymously into `~/.local/share/Studio/assets/acr/<id>/
ktx2-7rdo-<fidelity hex>.bin` (+ `.json`, the batch reply's metadata) by
`assets.py`; `routes.py` reloads `assets.py`. Wine does socket and file I/O
in the shared wineserver, so every Studio's HTTP reaches the first launch's
the local backend: per-launch env or bind mounts don't apply. Studio's log then shows
`Terrain TextureArray 512x512, arraySize: 37, mip: 10`.

**Rig.** `tools/fidelity/terrain_closeup.py` (`--reuse-studio DIR`, `--only`):
Studio's 3D view runs under its 38 px device bar (the vertical FOV spans all
675 px), so roblox-editor renders the full viewport and both lose the bar's rows;
the old 637 px roblox-editor view was 5.7 % zoomed and shifted 19 px (per-patch
shift fields, `shiftmap`). The overlay chip and gizmo are masked.
25 close-ups: mean MAE 20.6 → 5.5, 20 under 8
(`~/.cache/roblox-editor/terrain-cmp/report.md`).

| What | Studio (Studio 0.744) | roblox-editor |
|---|---|---|
| Terrain textures | the KTX2 representations: BC1 / BC3, zstd, 512² pre-2022 / 1024² 2022, full mips. AkA= albedo (pre-2022 YCoCg: R = Co + ½, G = Y, B = Cg + ½; 2022 RGB + tint mask in A), IkA= normal (X in A, Y in G), QkA= specular (G roughness, B emissive mask, A height). Pre-2022 albedo is ~7 levels darker than the pack's colour PNG | `matpack::build_acr` (fetched like Studio, cached `<id>_acr_ktx2-7rdo-<fid>.ktx2`; `ROBLOX_EDITOR_TERRAIN_ACR=0` or offline falls back to the pack maps) |
| Array size | 512²: a 1024² layer's level 1 | shader: LOD never below 1 |
| Tiling | CB2.x = table tiling × 0.25 (per 4-stud voxel); Brick 0.8 → a tile every 5 studs | `terrain_mat::VOXEL_STUDS` |
| Detiling | CB2.y = 1 / table detiling; offset (r, ⌊2.6651442 r⌋) × CB2.y | `Tex::detiling` |
| Axes | 18 U / V vectors (.rdata Studio; diagonals 0.7): 0 +X … 3 −Z, 4–7 XZ diagonals, 8 up, 9–12 tilted up, 13 down, 14–17 tilted down. Chooser Studio: y > 0.9 up, > 0.4 tilted, ≥ −0.6 side (diagonal when the other component ≥ half), ≥ −0.8 tilted down; cube materials the dominant axis | `terrain::AXIS_U / AXIS_V / studio_axis` |
| Axis normal | soft: vertex normal; hard: face; hardsoft: vertex while dot(face, vertex) > 0.75, else face | `chunk_triangles` |
| Face | axis 0–7 side, 8–12 top, 13–17 bottom; a missing bottom is the top | `face_of_axis`, `terrain_mat::parse` |
| Corner random | boost hash_combine of the cell's global voxel index, then Wang's hash; byte 0 = texture random, corner k = its own cell | `studio_cell_hash` |
| Quad diagonal | q1–q3 when q1, q3 share a material q0 or q2 has (every flat one-material quad), else q0–q2 | `chunk_triangles`, `build_meshes` |
| Deform | one mode per material (last of shift, cubify, quantize): shift ± amount × (2 b / 255 − 1), b = hash bytes 0 / 1 / 2; then clamp to the cell | `cell_vertex` |
| Vertex normals | area-weighted sum of touching triangles after deform | `chunk_triangles` (rim cells keep the field gradient) |
| FS HQ | YCoCg texels blended then decoded unclamped; normal texels blended, bump × 1/|w|, frame (N.z,0,−N.x)/(0,1,0) for axes 0–7, (−N.y,N.x,0)/(0,−N.z,N.y) for 8–17; F0 0.04 env BRDF reflection × EnvironmentSpecularScale; emissive = Σ bary CB5 × mask | `fs_terrain` |
| Emissive | static defaults: CrackedLava strength 2.0, tint white; others 0 | `terrain_mat::CRACKED_LAVA_EMISSIVE` |
| MaterialColors | no rebake: a CB4 shader variant. Built-in (pre-2022) layers: HSV of default and current colour from sRGB / 255, x = clamp(V/V₀, 0, 2), s = clamp(S/S₀, 0, 2), θ = H − H₀, CB4 = (x, cos θ·s·x, sin θ·s·x); Y × x, chroma turned. Other layers (2022, MaterialVariant): CB4 = colour / 255, albedo × mix(1, colour, mask), always | `terrain_mat::recolor`, `set_override_tint` |
| Water cover | CB3[2] = (T / (1990 T + 10), 1 − T, WaterReflectance): cover = clamp(depth × .x + .y); WaterColor squared | `water.rs` (Water 41.5 → 12.6) |

Measured on the rig: live Concrete 127,102,63 → 220,40,70 comes out pale
pink in both (roblox-editor Play vs Studio command bar, MAE 1.98); the
MaterialVariant override (Brick maps, 8 studs per tile) MAE 5.54.

Open: 2022 materials are unverified (this Studio draws the pre-2022 table even
with `Use2022MaterialsXml` true in the file); Studio lowers water vertices by
half a voxel (not applied); the TerrainVirtualTexture path; Rock / Cobblestone
bumps a little stronger than Studio's (sun vs ambient balance).

## Round 27: the Humanoid as a dynamic assembly (the only character path)

The kinematic capsule of rounds 22 to 26 is gone (its code, `ROBLOX_EDITOR_HUMANOID`, `mech::CAPSULE_*`, the climb /
turn / ragdoll timers fitted for it). A character is one rapier body driven by a port of Studio's `HUMAN::` state
machine. The specification with every address is `checks/humanoid-physics/SPEC.md`; what is measured against
Studio is `checks/humanoid-physics/RESULTS.md` (probes T1 to T19 from in a hidden Studio) and
`checks/humanoid-physics/ticks/` (Studio stepped one 240 Hz tick at a time).

| What | How | Source |
|---|---|---|
| World step | Web and native Play run at 240 Hz. Normal frames can catch up by 12 ticks, enough for real time down to 20 FPS. Heavy environmental throttling lowers the cap to 4 ticks. Fixed simulation runs its exact tick count. | Studio cyclic executive, `throttle.rs` and `physics.rs` |
| State machine, forces | `crates/roblox-editor-physics/src/humanoid.rs`: Running (hip-height spring on the floor rays, horizontal PD with the friction limit, yaw servo, balance torque P 5000 / D 100), Jumping, Freefall, Landed, Climbing, Swimming, Seated, PlatformStanding, FallingDown, GettingUp, Ragdoll, Dead | Studio and the state classes' force functions (SPEC §2) |
| Timestep level | a Running character at WalkSpeed 8 to 16 is solved on every 2nd tick over 2h and is out of the solver in between; a drop of level is immediate, a rise waits 60 ticks | Studio; probes T1, T3, T10 |
| Drawn pose between solves | after a frame's world steps, a body solved over L ticks (level 2 or 4) is drawn, and its CFrame published, k/L of the way from where its last solve began to where it ended (k = world ticks since; linear position, slerped rotation); the world steps on from the solve's end; a body moved since (teleport, CFrame write) is shown where it is | Studio adaptive linear interpolation (`(timestepId mod L) / L`). Without it a body moves only on its solve ticks: on a 144 Hz display (1.67 ticks a frame) a level-2 body skips frames and a level-4 one is drawn up to a solve ahead (test `adaptive_body_is_drawn_between_its_solves`) |
| Jump | the take-off speed 1.06 × JumpPower in one step; the push repeats while the root part's own velocity is short of it (a spinning assembly: until the floor rays lose the floor) and never starts under a ceiling (rays 1.5 × root height + Head height up from the root) | Studio; probes T4, T19; tools/fidelity movement-Place B jump_run |
| Mass | parts weigh their physics geometry (the Head its mesh hull); the assembly's centre and inertia are those of the joints' own pose, whatever the animation does | Studio; measured (AssemblyCenterOfMass constant under animation) |
| AssemblyLinearVelocity | the centre of mass's velocity | measured (53.0114 against the root part's 52.9998) |
| Contacts | touching points only (no speculative gap); up to 0.05 studs of penetration stays, 0.7 of the excess leaves per solve; friction and elasticity are the two parts' weighted means; a contact bounces at e × its closing speed when that was 1 stud/s or more and it carried no impulse before | Studio; probes T8, T10, T19. Known differences below |
| Seats | a touch seats 3 frames later (the server's SeatWeld on its way back); only the seat just left is refused | probes T12, T13 |
| Scripts | a script disabled while it runs ends (connections, waiting threads) | probes T8 on (Animate off) |
| Frame order | PostSimulation and Heartbeat with what they resume, then RenderStepped | checks/humanoid-physics/feel |

Gates (tools/fidelity, `tools/fidelity/movement_gates.md`): movement-r15 95.3, movement-r6 95.5, movement-Place B
91.6, movement-nova 100; the wall places against Studio's three reference runs: R15 85.6 (Studio's own runs 86.6),
R6 77.4 (80.9).

Known differences (open, `checks/humanoid-physics/PROGRESS.md`): a pressed character's bouncing against a wall
(roblox-editor's rule for a bounce is not Studio's rows: those bounce on every closing contact, and a port of them
follows Studio tick for tick in the joints' own pose but bounces far more than Studio once the animation moves
the head, `ticks/own-contact-solve.patch`); pushing a server-owned character (T11); Studio's contact rules for
bodies that are not characters and their 60 Hz stepping (T14); a pushed block lagging its pusher by a tick of
friction (T10).

## Fire and Smoke

| What | Value / Rule | Source |
|---|---|---|
| `Fire` defaults & clamps | `Color = RGB(236, 139, 70)`, `SecondaryColor = RGB(139, 80, 55)`, `Size = 5` clamped `[2, 30]` (`FIRE_SIZE_MIN`/`MAX`), `Heat = 9` clamped `[-25, 25]` (`FIRE_HEAT_MIN`/`MAX`), `TimeScale = 1`, `Enabled = true`, `LocalTransparencyModifier = 0` clamped `[0, 1]` | Studio `Fire::Fire`, setters / |
| `Fire` dual emitters | Let `s = Size / 3.5`: Flames (`fire_main.dds`, `ParticleCurveCrazyFS`, `ONE, ONE_MINUS_SRC_ALPHA`, `ModulateColor = Color * 4.0`, `Params.y = 0.4` → `LightEmission = 0.6`, rate `65`, life `1.0–2.0 s`, spawn box `s/8`, size `1.1 s` with `-0.8 s/s` growth, local accel `(0, (0.25 s² + 0.7 heat) * 0.5, 0)`, drag `0.4`, wind drag) + Sparks (`fire_sparks_main.dds`, `ParticleCurveAddFS`, `ONE, ONE`, `ModulateColor = SecondaryColor`, rate `65`, life `1.5–3.0 s`, spawn box `s/4`, size `0.3 s` with `-0.1 s/s` growth, same local accel & drag). Soft depth fade on desktop (`ParticleCurve*FS_Soft`) | Studio lines 938–1235, `shaders_glsl3.pack` |
| `Smoke` defaults & clamps | `Color = RGB(255, 255, 255)`, `Size = 1` clamped `[0.1, 100]` (`SMOKE_SIZE_MIN`/`MAX`), `Opacity = 0.5` clamped `[0, 1]`, `RiseVelocity = 1` clamped `[-25, 25]` (`SMOKE_RISE_MIN`/`MAX`), `TimeScale = 1`, `Enabled = true`, `LocalTransparencyModifier = 0` clamped `[0, 1]` | Studio `Smoke::Smoke`, setters // |
| `Smoke` emitter | Single lit soft emitter (`smoke_main.dds`, `ParticleCurveModulateFS`, `SRC_ALPHA, ONE_MINUS_SRC_ALPHA`, `LightInfluence = 1.0`, `ModulateColor = (Color, Opacity)`, rate `7`, life `5 s`, speed `(0.9·rise, rise)`, spread `30°`, world accel `(0, 0, 0.4)`, wind drag `0.1`, spawn box `1³`, size `size` with `+2.0/s` growth, rot `±90°`, rot speed `±20°/s`) | Studio lines 1237–1410, `shaders_glsl3.pack` |
| `:FastForward(n)` | Available on `ParticleEmitter`, `Fire`, `Smoke`, `Sparkles`; steps `n` frames at fixed `0.01667 s` (`FX_FAST_FORWARD_DT`, capped at `FX_FAST_FORWARD_MAX_FRAMES = 10 000`), ignoring `TimeScale` | Studio ( = 0.01667f`) |

## Avatar Spawn Effects

| What | Value / Rule | Source |
|---|---|---|
| Asset type & description | `Enum.AssetType.SpawnEffect = 97`, `Enum.AvatarAssetType.SpawnEffect = 97` (web API name `AvatarSpawnEffect`); `AvatarEffectDescription` (`AssetId: int64 = 0`, `EffectType: Enum.AvatarEffectType = None`, `Spawn = 1`) | Studio 0.750 |
| Validation & attachment | Top-level `ParticleEmitter` (0 children) or `Attachment` (≥1 child, all leaf `ParticleEmitter`s), or unwrapped 1 level from a non-emitter/non-attachment container (`Folder`/`Model`). Attached to `HumanoidRootPart` with attribute `RBX_spawnEffect = true` and `Enabled = false` during `ApplyDescription` | Studio 0.750 |
| Emission & cleanup timing | On spawn (non-`StarterCharacter`, `AvatarAccessoryRules.EnableSpawnEffects == true`, and no `ForceField` / `SpawnLocation.Duration <= 0`): sets `Enabled = true`, disables after `SPAWN_EFFECT_LIFETIME_S = 0.25 s` (live `FIntSpawnEffectLifetimeMs = 250`), and destroys via Debris after `0.25 + 5.0 = 5.25 s` (`FIntSpawnEffectDestroyDelayMs = 5000`); latches `Player:HasSpawnEffectPlayed() = true`. If suppressed by `ForceField` or `EnableSpawnEffects == false`, clears `RBX_spawnEffect` children | Studio 0.750 |



### UIBlur

Studio 0.750 backdrop presets (BETA-FEATURES-RE §3.3) use 10 effects and 1.5 screens per frame. High uses 17 Gaussian samples per axis (σ 5/10/20 px). Medium and low use Dual Kawase with down offset 0.25 and up offsets 0.20 and 0.15/0.10/0.10 respectively. Roblox editor maps viewport detail to these tiers and refreshes each frame.


## R6 Clip Editor IK

The [Blender R6 controls](../checks/parity/r6-ik.md) are a Roblox editor extension.
For a two-stud leg the hidden segments measure 0.707054 and 1.198487 studs.
The hip sits 0.002006 studs below the top and the target sits 0.092733 studs
above the sole. The optional R6 hand target sits 0.9473 studs below the arm
centre with two 0.8-stud segments. The leg pole offset is (0, -0.029121, -1.518288). The torso
control is 0.822560 studs below center. Dimensions scale with part height.
