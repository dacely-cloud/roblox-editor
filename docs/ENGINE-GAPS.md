# Engine gaps (measured)

What real games touch that roblox-editor doesn't implement, counted by the gap
telemetry (`ROBLOX_EDITOR_GAPS=FILE`, crates/roblox-editor-core/src/telemetry.rs) while playing the
fidelity corpus: **Place A** (lobby, START GAME, 60 s of a Map 1 match with
walking and firing), the **demo** scene and the **control** place (Play,
walking, jumping, clicking). Every member is checked against Roblox's API
dump (app/api-dump.json), so only real Roblox members are counted.

Gap kinds:

| Kind | Meaning |
|---|---|
| `missing` | a real member the runtime doesn't know (indexing it errors) |
| `call-unimplemented` | a known method with no implementation behind it |
| `default-only` | a property Roblox works out at run time (not saved in places) that roblox-editor only answered with its default |
| `write-ignored` | such a property written with nothing in roblox-editor acting on it |
| `event-unwired` | an event scripts connect to that nothing in roblox-editor fires (not named by any fire path in the engine's sources, and not fired during the run) |

## EditableMesh / EditableImage / Content (Place A's skinned guns)

Were silent stubs (AddVertex returned 0, Size (0, 0), ReadPixelsBuffer nil,
`Content.fromObject` missing): Place A's WeaponModels / CamoFx / CamoLayers fell
back inside their pcalls and every camo'd gun drew plain grey. Now
(crates/roblox-editor-engine/src/editable.rs, a runtime submodule):

- **Content** is a datatype (typeof "Content"; `SourceType`, `Uri`,
  `Object`): `Content.none`, `fromUri`, `fromAssetId`, `fromObject(EditableImage | EditableMesh)`.
  Every `*Content` property reads as one and takes one (or a string).
- **EditableMesh**: vertices, normals, UVs, colours and triangles under typed
  ids; Add*/Get*/Set*, Get/SetFace{Vertices,Normals,UVs,Colors},
  RemoveFace / RemoveUnused / Clear, GetVertexFaces, GetAdjacentVertices,
  GetCenter / GetSize, RaycastLocal, FindClosestVertex,
  FindVerticesWithinSphere, and the batch calls: BatchAdd, BatchRemove,
  BatchGetValues / BatchSetValues, BatchGet/SetFaceAttributes,
  BatchGet/SetVertexFaceAttributes, BatchGetVertexAttributes.
  AssetService:CreateEditableMesh(Async) (an asset URI or another
  EditableMesh; FixedSize kept). CreateMeshPartAsync(Content.fromObject(em))
  snapshots it as a generated 2.00 mesh (`rbxtemp://roblox-editor/editable/mesh/…`),
  so the MeshPart is drawn, ray-tested and collided as any MeshPart; Size /
  MeshSize = the mesh bounds.
- **EditableImage**: RGBA8 pixels at its Size; Read/WritePixelsBuffer,
  DrawRectangle / DrawCircle / DrawLine / DrawTriangle / DrawImage /
  DrawImageTransformed (BlendSourceOver, Overwrite, Add, Multiply,
  Subtract). Shown wherever a Content points at it (ImageLabel/ImageButton
  ImageContent, Decal/Texture TextureContent, SurfaceAppearance maps via
  AssetService:CreateSurfaceAppearanceAsync, clones included); each write
  re-uploads into the same GPU / egui texture slot (no growth per frame).
- **Any stub function**, on its first call, now prints
  `roblox-editor: Class.Member is a stub (it does nothing here)` to Output (once
  per member), so a test can't pass on one silently.

The generated mesh follows live edits. The mesh implementation also
handles bones, FACS, MergeVertices, Triangulate and attribute queries.
Projected image sampling and drawing are in `editable_project.rs`.

[Editable asset creation and lifetime](../checks/parity/editable-budget.md)
covers client-side memory limits, FixedSize topology checks, image dimensions,
and release on destruction or collection. Limits in Team Create, independent
Wrap API allocations and non-Linux memory detection still need verification.

## Folder.IconTint

[Explorer folder colors](../checks/parity/folder-icon-tint.md) now follow
the theme's hue mapping. Fresh folders have a black property and use the
ordinary icon. The separate Studio ExplorerIconContent override remains open.

## VideoFrame

[Standalone playback](../checks/parity/video-frame-audio.md) mixes decoded
Opus audio with live volume, seek, pause and loop handling. Spatial gains
are estimates. Windows and browser video decoding remain open.

## InputBinding.UIButton (buttons bound to input actions)

InputBinding.UIButton and UIModifier were read and written but nothing
acted on them (`write-ignored`): a game whose GuiButtons drive InputActions
through a binding's UIButton got no Pressed / Released, so its buttons did
nothing when clicked. Now Play sends each GuiButton's MouseButton1Down / Up
to the input action system (crates/roblox-editor-engine/src/domains/gui_input.luau):
a Bool action is held from the button's MouseButton1Down to its
MouseButton1Up, as the Roblox docs describe ("a GuiButton press/release
through the binding's UIButton property"). Estimates (the docs don't say):
UIModifier is a second button held with UIButton, context Priority and Sink
apply as for keys, and a press that never gets its MouseButton1Up ends when
the left mouse button comes up or the button leaves the game.

## Device Simulator (the device's input and screen)

Scripts always saw a desktop: UserInputService's TouchEnabled / GamepadEnabled
were false, PreferredInput KeyboardAndMouse, IsTenFootInterface false,
CurrentScreenOrientation LandscapeLeft, ViewportDisplaySize Medium, and the
ScreenInsets only knew the top bar. With Test > Device Simulator (or
`--device ID`) they now answer for the simulated device, with the numbers
measured in Studio's Play for each of its 43 presets (docs/MECHANICS.md,
Device Simulator):

| Member | Status |
|---|---|
| UserInputService TouchEnabled, KeyboardEnabled, MouseEnabled, GamepadEnabled, PreferredInput | **done**: the device's own flags; Changed fires on a switch mid-Play, in Studio's order |
| GuiService:IsTenFootInterface() | **done**: true on Xbox / PlayStation |
| PlayerGui.CurrentScreenOrientation | **done**: Portrait / LandscapeRight on a device, a frame after the view turns |
| GuiService.ViewportDisplaySize | **done**: the device's own |
| ScreenInsets None / DeviceSafeInsets, GuiService:GetInsetArea, Camera.ViewportSize | **done**: the safe area, and the whole screen under the notch for None |
| Camera:ViewportPointToRay / WorldToViewportPoint on a device | **done**: projected over the whole screen, from the safe area's corner |
| UserInputService.GamepadConnected / GamepadDisconnected for the device's own pad | **done**: consoles, headsets, the handhelds and the TV hold Gamepad1 |
| Edit-mode ScreenGui insets and view size on a device | estimate: the edit view's GUIs keep covering the safe area; flags are the device's (measured) |
| UserInputService TouchStarted / TouchMoved / TouchEnded, TouchTap, TouchTapInWorld, TouchLongPress, TouchPan, TouchSwipe, TouchPinch, TouchRotate; InputBegan / Changed / Ended with UserInputType Touch (UserInputService, bound actions and GuiObjects) | **done** (mouse-as-touch on a simulated phone or tablet): one InputObject per finger; Roblox's PlayerModule thumbstick and jump button work from it |
| Input action system KeyCode TouchPosition (with a UIModifier), TouchDelta, TouchPinch | **done**: Roblox's Input Action System player scripts (Workspace.PlayerScriptsUseInputActionSystem) get their DynamicThumbstick, touch camera and pinch zoom from fingers; which fingers count and the pinch's units are estimates |
| Virtual controller (Controller Emulator): gamepad InputBegan / Changed / Ended from keys, GamepadConnected / Disconnected, GamepadEnabled, PreferredInput Gamepad | **done**: Studio's key map and events; Roblox's PlayerModule walks and jumps from it |
| GuiObject.TouchTap, TouchLongPress, TouchPan, TouchPinch, TouchRotate, TouchSwipe | **done**: UserInputService's gestures, on the button or Active object the finger landed on (as in the docs' samples), from real fingers and the simulator's; that an object neither Active nor a button hears none, that a two-finger gesture is the first finger's object's, and that a scroll or drag ends them are estimates |

## Animation and editable assets

Animation graphs play every node of
`Enum.AnimationNodeType`, parameters, expressions and state machines, and
follow parameters or the server's state on other clients. Numbers that Roblox
leaves open are marked as estimates in MECHANICS.md. Open until Studio is
compared: how a saved Trigger parameter is stored, where a state machine's
transitions sit in an asset of the graph editor, InertialBlend and DeadBlend,
the canvas positions of nodes, and root motion, which we blend like the pose.
[Retargeting](../checks/retargeting/robust.md)
handles described joints and merges selected source rotations. The
separate limb IK pass and precise per-channel weights are still open.
The [legacy blending option](../checks/parity/animation-blending.md) has
independent priority and tie tests.

IKControl follows its reference and Roblox staff's answers (devforum
1999010, 2227050, 3965300, 3987013): all types, targets, poles, offsets,
smoothing, priority, joint limits from BallSocket, Hinge and
UniversalConstraints, the natural bend of arms and legs, solved after
Stepped's handlers and before PreSimulation. Open, only Studio can tell:

- **Estimates**: how near a constraint's attachments must be to C0 / C1,
  how far a limb with unreachable limits stops short, and the side a plain
  straight chain without a natural bend leaves its line to.
- **Workspace.IKControlConstraintSupport Disabled** turns joint limits off,
  as its reference says; a forum post of May 2025 says the opt-out is gone.
- **Workspace.ClientAnimatorThrottling**: the distances and strides are
  estimates (docs/MECHANICS.md), and so is a throttled rig's IK resting with
  its Animator. Default throttles only in the browser player.

Upgraded avatar joints: a limb whose AnimationConstraint has IsKinematic off
simulates in every Humanoid state, held by its BallSocketConstraint and pulled
towards the animation by the constraint's MaxTorque (devforum 4656414). Back
on, it is at its animated pose at once (estimate). The limbs' CanCollide is
the Humanoid's: a ragdoll script has to turn it on, as in Studio.

AnimatedImage (Studio beta of December 2026): an AnimationPlayer plays GIF
and Aseprite content on its ImageLabel, and AnimationClipProvider reads and
makes clips. Open: Roblox's own asset format isn't public, so an uploaded
AnimatedImage's rbxassetid doesn't play (Output says so once). Estimates:
frame names ("1", "2" and so on), the order of clips, the picked clip saving
in `Track`, and scripts not being able to create an AnimationPlayer.

High-Fidelity Motion (Studio beta, devforum 5023799) isn't there: it is
Roblox's own motion-matching clip set, which has no public format.
FollowRotationBoneBehavior and FollowTwistBoneBehavior can't be created
without an internal capability and have no reference page.

[Editable asset checks](../checks/parity/editable-budget.md) cover
Linux memory budgets, signed threshold boundaries, fixed topology and
WrapDeformer output lifetime. Windows and Android memory detection
has compile checks only.
[WrapTextureTransfer](../checks/parity/wrap-transfer.md) shares prepared
geometry across projected draw and sampling. [WrapTarget](../checks/parity/wrap-cage.md)
projects textures in both directions. Boundary coverage, seams and
non-Linux quota selection need further comparison.

## Networking and streaming

| Feature | Verified scope and limits |
|---|---|
| [Networked Play](../checks/parity/network-play.md) | Native Roblox editor hosts and guests support separate-process joins, ReplicatedFirst startup, DataModel.Loaded, avatar readiness through respawn, remotes, live replication, input, scripted teleports, streaming and physics. A guest steps its own character (Humanoid states, seats, movers, the parts it drives) and the host follows it, as Roblox's network ownership does; what the host steps gives way to that character. Under Server Authority the host steps it. The private QUIC protocol does not connect to Roblox game servers. |
| [Streaming](../checks/parity/streaming-focus.md) | Additional foci, [queued requests, timeouts and low-memory cancellation](../checks/parity/streaming-requests.md), delivered-region pauses, effective radius limits, connected focus bounds, terrain updates, [held references through eviction and return](../checks/parity/streaming-parked.md), and wasm32 streaming. Velocity and latency buffers, adaptive quotas and Safari pressure remain unverified. |
| Frustum streaming, predictive streaming | **done**: Player.FrustumStreaming (all four modes) and Workspace.PredictiveStreamingMode, for local, several and networked players. Open: Roblox's numbers for Automatic and for a prediction's size and life are not published (docs/MECHANICS.md). |
| [Physics replay](../checks/parity/rollback-physics.md) | Replay steps predicted physics, Humanoids and supported animation clocks with historical inputs, including speed and fade edits during fixed callbacks. Reconciliation includes implicit defaults on predicted keys. Conveyor and turntable motion survives replay. Nonpredicted colliders use current poses and solver caches are not rewound. |
| Avatar rules | **done**: body, clothing, accessory, collision and animation rules, from the place, a table, an AvatarRules tree or a description. Open: AnimationPacksMode StandardR6 plays the standard R15 clips, because its clip ids are not published; a character spawned under StandardR15 has the standard clips as its own when a script changes it to PlayerChoice; an accessory limit sees the Handle's box, not its mesh; a held Tool keeps its own touch and query settings under a hitbox. |
| NavigationMeshConfiguration | Stored; no public page says how paths take it. Output says so once. |
| InputBinding.PointerIndex | It is stored (no public page says what it selects). InputActionLabel is drawn in Play, not while editing. |
| ProximityPrompt | Server checks the sending player and activation distance. Enabled and hold timing follow rollout flags. Line of sight stays client-side as in the inspected Studio build. |

## Server Authority

Workspace.AuthorityMode was loaded and saved and nothing read it: a Server
Authority place played as a classic one. Measured against Studio 0.749 with
small test places (details in docs/MECHANICS.md, Server
Authority):

| Member | Status |
|---|---|
| AuthorityMode and its five settings (NextGenerationReplication, PlayerScriptsUseInputActionSystem, SignalBehavior, UseFixedSimulation, StreamingEnabled) | **done**: setting Server in Properties sets the five in the same undo step; Play runs a Server place with them whatever the file says (estimate); the PlayerModule's ServerAuthority scripts run (measured) |
| UseFixedSimulation | **done**: 60 Hz simulation frames, four world ticks each, at most 4 a rendered frame (measured); the Humanoid controller and the Animators step per simulation frame |
| RunService:BindToSimulation / BindToAnimation at a fixed StepFrequency, priority | **done** under fixed simulation (Studio 0.749's order, deltaTime and tie rule, measured); without it they keep running once a rendered frame, as Studio does (measured in Studio 0.749) |
| `time()` fixed-step under fixed simulation | **done**: frame / 60 in single precision on both sides (measured in Studio 0.749) |
| Simulation access errors in BindToSimulation / BindToAnimation callbacks | **done**: Studio 0.749's rule and messages (measured) |
| InputAction state replication (actions under the Player) | **done**: client → server each simulation frame; the server copy's events fire on a change (estimate) |
| ControlState replication (Owner = the player) | **done**: the owner's fields become the server's state each simulation frame, no extra frame of delay |
| Player:GetCameraState | **done** (matching error strings and defaults) |
| RunService:GetPredictionStatus / SetPredictionMode / IsResimulating / Misprediction / Rollback | **done** (warnings, assembly propagation, snapshot history, physics tolerances, `Misprediction` & `Rollback` events, `IsResimulating`, and forward resimulation with speculative stitch recycling) |
| Automatic NetworkOwnership in classic Play | Nearby players can acquire loose assemblies and connected free mechanisms. Network guests simulate eligible primitives, fully mapped welded groups, standalone MeshParts with verified box collision and matching mass properties, and eligible articulated mechanisms. Loaded-client radius changes are unverified. |
| The default character under Server Authority | **done**: the server's Humanoid moves it (Roblox's PlayerModule through the ControlState); the server-authority Animate (`MoodsEnabled` parity); client physics/joint/request leaks blocked; `SetNetworkOwner`/`SetNetworkOwnershipAuto`/`CanSetNetworkOwnership` Studio SA errors |
| Instance stitching (Instance.new / Clone / fromExisting in simulation callbacks) | **done**: deterministic GUID hash, same-frame chained stitching, default-reset + `Attributes`/`Tags` reconciliation, rollback preservation, resimulation recycling, and confirmed-frame expiry |
| Attribute limits under NextGenerationReplication | **done** on the server (UTF-8 byte limits, type sizes incl. `CFrame = 49`, sequences, Edit/internal/`TestService` exemptions) |
| Workspace.AuthorityMode read by game scripts | **done**: readable on both sides (measured; the API dump still says RobloxScriptSecurity), not writable |

## Round 19: the whole corpus, and what was wrong rather than missing

Ranked by `ROBLOX_EDITOR_GAPS` calls summed over the six fidelity places (Place A's
lobby, Place A mid-match, Place C, Place B, demo, control; each place's
`checks/compare/<place>/roblox-editor/gaps.json`). Only two stubbed members are
still called anywhere in the corpus; the rest of the round's engine work is
members that existed but behaved wrongly, found by the diff against Studio:

| # | Calls | Member | Kind | Places | Status |
|---|---|---|---|---|---|
| 1 | 15 | Terrain:SetMaterialColor (and GetMaterialColor) | stub-call | Place C (Main: every biome's colours) | **done**: writes / reads Terrain.MaterialColors (23 RGB slots), replicated; the drawn terrain follows |
| 2 | 1 (+ every landing) | Terrain:FillBlock, with FillBall / FillCylinder / FillWedge / FillRegion / Clear / ReplaceMaterial | call-unimplemented | Place B (water blocks); Place C builds every planet surface with ~700 FillBlocks on landing (not reached in the 40 s run) | **done**: voxels edited and written back to SmoothGrid once a step (drawn, collided, replicated). WriteVoxels / ReadVoxels / SetCell still open (no corpus caller) |
| – | every terrain ray | WorldRoot:Raycast, FindPartOnRay… | wrong: never hit terrain | any place with terrain | **done**: hits the voxels' surface with its material and normal (water not yet) |
| – | every frame | CFrame `toAxisAngle` (and `lerp`, `toEulerAngles*`, `toOrientation`, Color3 `lerp`) | missing lowercase aliases | Place B's Poppercam | **done** (Studio's list, probed) |
| – | once per PlayerModule | UserSettings():IsUserFeatureEnabled | wrong: errored on 16 names Studio answers | Place B, Place C, Place A | **done**: Studio's values; Place B's camera now pulls in like Studio's |
| – | every top-down frame | CFrame.lookAt / CFrame.new(pos, at) near vertical | wrong: turned 180° | the calibration scenes; any top-down camera | **done** |
| – | every frame | LinearVelocity (Vector) / AlignOrientation (soft) on a HumanoidRootPart | wrong: ignored | Place C's ship | **done**: the ship holds the player in space (camera matches Studio's exactly) |
| – | once | Humanoid.PlatformStanding on the client | event not fired on the client | Place C | **done** |
| – | every frame | parts welded to a character | wrong: simulated loose | Place C's ship | **done**: carried with the character |
| – | every landing | Humanoid.FloorMaterial on terrain | wrong: Plastic | any terrain place | **done**: the voxel's material |

Render fixes from the same places: Neon bloom (rings → Studio's smooth
two-Gaussian halo, self-test `bloom-smooth`), see-through parts drawn from
inside (Place B's white wash), Technology ShadowMap → Soft, a script
camera's roll. Measurements and sources: MECHANICS.md, round 19.

Open, by how much they block the corpus: Realistic local lights close to
the light (`lightcap-real`: Studio 2–4× brighter within a few studs);
water in terrain rays; WriteVoxels / ReadVoxels; Place C's `animation`
area reads 0 from an offline-Studio artifact (MECHANICS.md, round 19), and
Place B's walk / jump facts differ because offline Studio's meshes around its
spawn never load and collide as boxes.

## Round 12: ranked by real call count

Counts are touches across the three places (each place started once, the
pre-fix build). "Scripts" are the top callers. Behaviour is Roblox's
documented one (create.roblox.com/docs/reference/engine/classes/…).

| # | Count | Class.member | Kind | Studio-documented behaviour | Scripts | Status |
|---|---|---|---|---|---|---|
| 1 | 17 | Players.PlayerRemoving | event-unwired | Fires on the server and clients just before a Player leaves the game (also when a Studio test stops), with the Player | PlayerModule.CameraModule, ZoomController.Popper, RbxCharacterSounds, Place A LowGrav / OtherPlayers | **done**: fired on both sides when Play stops, with a dispatch so handlers run |
| 2 | 12 | Player.CharacterRemoving | event-unwired | Fires just before a player's Character is removed (respawn, LoadCharacter, leaving), with the old character | PlayerModule.CameraModule, Popper, ControlModule | **done**: fired on both sides before respawn / LoadCharacter removes it |
| 3 | 6 | UserInputService.TextBoxFocusReleased | event-unwired | Fires when a TextBox loses focus, with that TextBox | CameraInput, ControlModule.Keyboard | **done**: fired with each TextBox.FocusLost |
| 4 | 6 | UserInputService.WindowFocused | event-unwired | Fires when the Roblox window gains focus | CameraInput, ControlModule.Keyboard | **done**: from the OS window's focus each frame; UIS:IsWindowFocused() too |
| 5 | 5 | Humanoid.Seated | event-unwired | Fires when the humanoid sits in or leaves a Seat / VehicleSeat: (active, seatPart) | ControlModule, Animate | **done** (round 13): touching an enabled empty Seat / VehicleSeat or Seat:Sit sits the humanoid (SeatWeld built as Studio's does: C0 (0, Size.Y × 0.5, 0)·Angles(−π/2,0,0), C1 per rig type from the rig attachments; Seat.Occupant, Humanoid.SeatPart / Sit, state Seated); jumping, Sit = false, a removed weld or a disabled / gone seat gets it up. Proved in Play on the control place: Seated(true, TestSeat), root 2.00 over the seat's centre, jump → Seated(false, nil) + Jumping, touch re-sits after the 1 s cooldown |
| 6 | 3 | GuiService.MenuOpened | event-unwired | Fires when the player opens the Roblox Esc menu | CameraInput | **done** (round 13): Esc in Play opens a game menu (Resume / Reset Character / Leave); MenuOpened / MenuClosed fire on the client and GuiService.MenuIsOpen follows. Proved on the control place: MenuOpened(true) MenuClosed(false) ×2; Reset killed the character (Died on server and client). `SetCore("ResetButtonCallback")` works as measured in Studio 0.751. `false` greys the button and turns R off, and a BindableEvent fires while the character lives |
| 7 | 3 | UserInputService.TextBoxFocused | event-unwired | Fires when a TextBox gains focus, with that TextBox | ControlModule.Keyboard | **done**: fired with each TextBox.Focused |
| 8 | 3 | UserInputService.WindowFocusReleased | event-unwired | Fires when the Roblox window loses focus | CameraInput | **done** (as WindowFocused) |
| 9 | 2 | DataModel.PlaceId | default-only | The place's id; 0 for an unpublished place opened from a file in Studio | Place A PlayerSettings, Progression | **done**. GameId, CreatorId and PlaceVersion are 0. JobId is the zero UUID on the Play client and empty on the server. PrivateServerId is empty. The RunService property resolves to the same service as GetService("RunService"). |
| 10 | 2 | Humanoid.Climbing | event-unwired | Fires while climbing (a TrussPart or ladder) with the climb speed | Animate | **done** (round 13): walking into a TrussPart climbs at the move speed × 0.7, down when moving away from it, standing still holds on, jumping leaves away from it. Proved: Humanoid:MoveTo into a 24-stud truss rose 21.1 studs, Climbing(11.2) |
| 11 | 2 | Humanoid.FallingDown | event-unwired | Fires on entering / leaving the FallingDown state (active) | Animate | **done** (round 13): Humanoid:ChangeState(FallingDown) holds the humanoid 3 s, then GettingUp until upright, then Running; FallingDown(true/false) fire. Proved: StateChanged FallingDown@0.0 → GettingUp@3.0 → Running |
| 12 | 2 | Humanoid.GettingUp | event-unwired | Fires on entering / leaving the GettingUp state (active) | Animate | **done** (round 13): as FallingDown (GettingUp(true) on entering, (false) on leaving) |
| 13 | 2 | Humanoid.PlatformStanding | event-unwired | Fires when PlatformStand changes (active) | Animate | **done**: fired when PlatformStand changes |
| 14 | 2 | Humanoid.Swimming | event-unwired | Fires while swimming in terrain water, with the speed | Animate | **done** (round 13): the root in terrain water (occupancy > 0.5) swims: no gravity, Jump rises, a submerged idle humanoid floats up; Swimming(speed) on change. Proved by unit test `physics::water_and_floating` (no corpus place has water; Terrain editing from scripts is still unimplemented) |
| 15 | 2 | Instance.Archivable | default-only | Whether the instance is saved and cloned: Clone() returns nil for a non-archivable instance and leaves out non-archivable descendants | Place A Match | **done**: Clone() leaves non-archivable descendants out (the root case already returned nil) |
| 16 | 2 | ScriptContext.Error | event-unwired | Fires when a script errors: (message, stackTrace, script) | Place A DevErrors, Main | **done**: fired for every script error on that side, with the script when its name resolves |
| 17 | 2 | StudioTestService.GetTestArgs | missing | The arguments a test run was started with (ExecuteRunModeAsync / ExecutePlayModeAsync); nil for a plain Play | Place A DevTest, Progression | **done**: nil |
| 18 | 1 | UserInputService.GamepadDisconnected | event-unwired | Fires when a gamepad is unplugged, with its UserInputType | Place A GameInput | open: no gamepad input yet |
| 19 | 1 | UserInputService.LastInputTypeChanged | event-unwired | Fires when the kind of input the player last used changes (keyboard, mouse movement, a button…), with the new UserInputType | Place A GameInput | **done**: from the input stream; GetLastInputType() follows it |

After the fixes the same runs touch: Place A 3 open gaps (GuiService.MenuOpened,
Humanoid.Seated, UserInputService.GamepadDisconnected), demo and control 6
each (Humanoid.Seated / Climbing / FallingDown / GettingUp / Swimming,
GuiService.MenuOpened). Output stays free of errors in all three.

Telemetry fixes found on the way: the first Place A run counted 115,176
`write-ignored` writes to Motor6D.Transform (the engine does read it, through
`properties.get`), and `default-only` reads of Workspace.Terrain /
DataModel.Workspace (they resolve to children); the build-time scan of the
engine's sources (build.rs) now covers both.

## Round 14: every script-reachable member exists

**Stubs.** `tools/gen_stubs.py` writes `crates/roblox-editor-core/src/api_stubs.rs` from the dump:
4646 members a game script may reach (Security None; properties by read
security), each with a typed default (`false`, `0`, `""`, `{}`, the enum's
item 0, `Vector3.new()`…, a signal). `crates/roblox-editor-engine/src/stubs.rs` answers from it only
after the runtime's own lookups fail: reads give the default (or what a
script wrote; read-only ones refuse with Studio's message), writes are kept
per instance and fire Changed, calls return the typed empty value, events
are connectable signals nothing fires, callbacks can be assigned. Each use
is logged in the gap telemetry (`stub`, `stub-call`, `stub-write`). Left
out: NotScriptable members and the plugin / Studio-only classes (debugger,
dragger, Selection, ChangeHistoryService…). Lowercase deprecated spellings
(`sound:play`) still reach the real capitalised member first; a
reflection-known property without a reflection default (TextFits,
InterpolationThrottling) now reads its typed default instead of nil.
build.rs skips the generated file when scanning for the events the engine
fires (otherwise every event would look wired).

**Ranked by real calls.** Place A's match, the newer Place A build
(`place-a/build/place-a.rbxl`), Place B (og.rbxl), Place B'
laser tag, Godelz RPG, demo and control, each played (walk, jump, clicks,
E / F), with `ROBLOX_EDITOR_GAPS` (`../checks/coverage/gaps-*-r14.json`):

| # | Count | Member | Kind | Places | Status |
|---|---|---|---|---|---|
| 1 | (every read) | string attributes (BinaryString) | wrong value | laser tag (`viewModel`, `fireMode`) | **fixed**: rbx-dom reads string attributes from binary places as BinaryString and the runtime turned them into nil; the laser-tag blasters errored on every equip. Now strings; 0 Output errors there |
| 2 | 18 | TweenBase.PlaybackState | default-only | Place B | **done**: Begin / Delayed / Playing / Paused / Completed / Cancelled from the tween's run |
| 3 | 7 | Model.WorldPivot (write) | write-ignored | newer Place A build (Bo3Map) | **done**: with a PrimaryPart, sets its PivotOffset = PrimaryPart.CFrame⁻¹ · pivot; else the model's WorldPivotData; GetPivot / WorldPivot read it back |
| 4 | 2 | UIGridStyleLayout.AbsoluteContentSize | default-only | Godelz RPG | **done**: the extent of the visible GuiObjects it lays out, as drawn last frame (UDim2 rects before) |
| 5 | 2 | UserInputService.GamepadDisconnected | event-unwired | Place A, newer Place A | **done**: Play scans the joystick devices (/dev/input/by-id/*-event-joystick; Linux only, none on macOS or Windows yet) about once a second and fires GamepadConnected / GamepadDisconnected with Gamepad1…8; GetConnectedGamepads / GetNavigationGamepads / GetGamepadConnected answer from it. Since then host pads are read through gilrs on every platform, buttons and sticks included (crates/roblox-editor-player/src/gamepad.rs) |
| 6 | 2 | Mouse.Icon | stub default | PlayerModule (shift-lock) | **done**: UserInputService.MouseIcon, else the PlayerMouse's Icon, is drawn centred on the pointer over the game view in place of the system arrow |

After these, a stub-hit count from the noise of unset object properties
(Player.Character, Humanoid.Torso read nil, which is Roblox's value, not a
stub) was removed from the telemetry. The remaining Output errors in those
places are Studio's too for an unpublished place: DataStore access, a free
model's `require(assetId)`, and the leaderstats those scripts then never
make.

Coverage (round 14, `../checks/coverage/round-14.json`), game scripts:
functions exist 1569 / real 342 of 1626; properties 2801 / 2279 of 2802;
events 398 / 172 of 410; callbacks 13 / 3 of 13 (OnInvoke,
OnServerInvoke, OnClientInvoke are real).

## Round 13

Every open row above is done except GamepadDisconnected (no gamepad input:
needs a gamepad library, 1 call). The same three runs on the round-13 build
touch one open gap in all: Place A `UserInputService.GamepadDisconnected`
(demo and control: none). Output free of errors in all three.

Also implemented while working the list: Humanoid:SetStateEnabled /
GetStateEnabled (a disabled state is only entered by ChangeState), ChangeState beyond
Jumping (Seated, Dead, FallingDown, GettingUp, Ragdoll, Physics, the
walking states), Seat:Sit / VehicleSeat:Sit, client-side HealthChanged /
Died from a replicated Health, Lighting.ClockTime / TimeOfDay /
SetMinutesAfterMidnight as one value.

**NPC seating follow-up:** Server NPCs can sit via `Seat:Sit`,
`VehicleSeat:Sit` or a `SeatWeld` to the root. The `npc_seat_*` Play tests
cover `Seated` on both sides, seat reuse after removal, and replacing a weld
without ejecting the new occupant. Touch-to-sit remains player-only.

### Place A as a game: why Round read nil and no one scored

Diagnosed with probes on both sides (round 13):

1. **Collision groups lived in each script VM.** Place A's server registers
   WeaponRay / PlayerClip / ZombieClip and sets them uncollidable; the
   client never saw that, so its weapon rays (`CollisionGroup = "WeaponRay"`)
   stopped on the window PlayerClip brushes and no hit was ever reported
   (0 `ZHit` remotes). With no kills the player was downed at ~88 s, the
   session ended and its folder (with Round / RoundState) was deleted:
   that is the nil the probes read. **Fixed**: one shared table per Play
   session (crates/roblox-editor-core/src/collision_groups.rs) used by both runtimes' queries and by
   the physics (rapier interaction groups; the character collides as its
   root part's group).
2. **SetAttribute fired on an unchanged value** (2236 AttributeChanged for
   ZombiesLeft in a minute). **Fixed**: no change, no event.
3. **Key taps within one frame were lost** (R to reload, F to buy).
   **Fixed**: they reach InputBegan / InputEnded.
4. The harness fired at a wall: the client probe now aims at the nearest
   enemy a WeaponRay reaches, as a player would.

Result (`place_a_match.py`, gate now requires ≥ 1 kill and points over 500):
round 1 active after 36 s, 6 kills, 1040 points, ZombiesLeft 6 → 1 and the
round ending into intermission within the 60 s watched, not downed, 0
error lines. Wall buys and doors (hold F), auto and R reload and the HUD
(points, weapon, clip / reserve, buy hints) work. Noted, not an engine
issue: `place-a.rbxl` is older than the Place A source (built 2026-10-26).

### Actors in the hundreds

Each Actor used to own a Luau VM and a thread, and past 64 the rest ran in
the side's own VM, where `task.desynchronize` changed nothing. A frame also
visited every Actor, idle or not. Actors now share at most one VM per core
(actor_scheduler.rs, actor_vm.rs), keep their own `_G`, `shared` and modules
there, and have no limit; a VM with nothing due is not visited, and a
parallel phase starts the next VM as soon as a thread is free
(actor_crew.rs). Found on the way and closed: `BindableEvent:Fire` in a
parallel phase was lost; `workspace.DistributedGameTime` read 0 there, and
terrain edited in the same frame read as before the edit; `require` ran and
events could be read in parallel; `Instance.new` could not be used there.

`BindableFunction:Invoke` waited forever when the callback had been set in
another VM; it now runs there and answers (actor_invoke.rs).

In a browser, Actors run in parallel where the player's document is isolated
and take turns elsewhere (NEXA-PREVIEW.md, Actors in parallel).

`cargo run --release -p roblox-editor-engine --example actor_bench -- heavy
256 300` measures a place; `checks/actors/run.mjs` prints the table.

### Match Actors and RemoteEvent delivery

An Actor-only OnServerEvent connection was invisible to the reliable
invocation queue. In a local match the client finished loading and sent
MapReady, but the server kept waiting. A remote with a listener on the
main server too delivered to that listener and failed on the Actor when
a table or buffer was present. The internal copy-on-delivery wrapper
could not cross VMs.

The queue now checks listeners across the side and keeps early invocations
as mapped wire values until a listener connects. Tables and buffers are
copied into the destination VM and remain independent per callback.
See the [Actor regression tests](../crates/roblox-editor-engine/src/actor_tests.rs).

In a local copy of Place A, the server started the match in about eight
seconds without the 20-second preload timeout. Holding F at a wall buy
spent 500 points. In a separate run the server recorded two kills, 730
points and four enemies remaining out of six. The client probe runs after
the game's camera update because equal render priorities sort by name.

## What else came out of making Place A playable

Not API gaps but engine bugs the Place A match exposed (enemies never spawned):

- **Mesh raycasts reported the box face's normal** instead of the hit
  triangle's. Map 1's outdoor ground is terrain baked into MeshParts, so
  every downward hit there read Normal.Y = 0; Place A's nav-grid builder needs
  Normal.Y > 0.7, found no floor outside, and no spawn spot connected to a
  window. Now the triangle's normal (inverse-transpose of the mesh scale).
- **WorldRoot:GetPartsInPart compared bounding boxes**; Roblox tests the real
  shapes (Place A's headroom probes rely on it: a turned brush's or a terrain
  chunk's box covers far more than the part). Now exact: box vs box by
  separating axes, box vs mesh triangles (crates/roblox-editor-physics/src/query_shapes.rs).

## Coverage of Studio's API

Measured by `roblox-editor --api-coverage OUT [GAPS…]` (src/coverage.rs): one
instance of every class in the dump (services at the root, the rest in a
folder, so even classes a script can't create are covered; abstract classes
on a concrete subclass; AnimationTrack / Tween / InputObject / Mouse made the
way scripts get them), every property read and every function and event
indexed in pcall through the real runtime. A member is implemented when that
worked and the telemetry recorded no gap (`missing`, `default-only`), minus
`call-unimplemented` seen in the real runs. Functions are indexed, not
called.

| | Round 12 start | Round 12 end | Of which game scripts may use (Security None) |
|---|---|---|---|
| Functions | 314 / 3402 | 344 / 3402 | 340 / 1626 |
| Properties | 2833 / 3806 | 2873 / 3806 | 2274 / 2802 |
| Events | 172 / 849 | 172 / 849 | 172 / 410 |

Round 13 end: functions **346 / 3402** (game scripts 342 / 1626),
properties **2875 / 3806** (2276 / 2802), events 172 / 849 (172 / 410)
(`../checks/coverage/round-13.json`, gap files `gaps-*-r13.json`).

Implemented this round from the list and the next most-used families:
WorldRoot:Spherecast / Blockcast / Shapecast; the collision-group functions on
WorldRoot (and PhysicsService:GetMaxCollisionGroups / GetCollisionGroupName /
CollisionGroupContainsPart); GuiObject:TweenPosition / TweenSize /
TweenSizeAndPosition; Humanoid:GetLimb / GetBodyPartR15 / GetMoveVelocity;
Instance:GetActor; BasePart:GetClosestPointOnSurface / GetJoints /
GetNoCollisionConstraints / GetRenderCFrame / ApplyImpulseAtPosition and
ExtentsCFrame / ExtentsSize / CenterOfMass / AssemblyCenterOfMass;
Lighting:GetSunDirection / GetMoonDirection / GetMoonPhase; Model.WorldPivot
(PrimaryPart's pivot, else WorldPivotData, else the bounds' centre);
Mouse.hit / target / TargetSurface; Tween.Instance / TweenInfo; Player
run-time properties (DisplayName, MembershipType, AccountAge, LocaleId,
CanLoadCharacterAppearance, …); Players.NumPlayers / localPlayer /
players(); DataModel JobId / PrivateServerId / CreatorType / Genre /
MatchmakingType; Attachment.Rotation / WorldRotation.

The measurements are kept in `../checks/coverage/` (`round-12-start.json`,
`round-12.json`, and the before / after gap files of each place).

## Render divergence (after Place A plays cleanly)

Round 12 fidelity scores (render, settled shots): Place A 49.5, demo 69.3
(was 64.2), control 68.5 (was 67.8); overall 62.4.

- **Bloom**: done. Studio glows over-bright pixels (Neon) with no
  BloomEffect in the place; roblox-editor's bloom pass now runs with BloomEffect's
  defaults (Intensity 1, Size 24, Threshold 2) when there isn't one. The
  control shot's halo around the Neon bar matches within ~8 levels.
- **Shadows**: the sun shadow map's darkness was already within 2 levels of
  Studio (self-test `lighting-day`); in the aligned control frames Studio's
  character shadow is softer and lighter at its edge. Not changed this round.
- **Glass**: open. A Transparency-0.5 Glass pane is almost invisible in
  Studio and a visible light-blue pane in roblox-editor (demo and control); needs
  a Studio calibration scene (transparency steps over light and dark).
- **Place A chapel brightness** (Soft spot lights) and the **skybox / stud scale**
  remain open.

Round 13 fidelity (`fidelity.py run --round 13`): render Place A 49.5, demo
69.3, control 68.5 (unchanged), all gates pass (MAE 32.4 / 21.7 / 23.1).
Place A camera_controls read 75: the menu camera looked 2.18° off against this
run's Studio capture (tolerance 2°); the round-12 build measures the same
2.18° against it, so it comes from the Studio reference's timing, not from
this round. A night calibration scene (Place A's chapel lighting in a plain
room, `tools/fidelity/corpus/night.rbxlx`) measured MAE 20.4 and located
the chapel gap in Soft spot lights; the spawn ForceField bubble Studio
draws at 10 s is the other visible gap in demo and control.

Harness determinism fixed on the way (not loosened): Studio spawns the
character at a random point on the SpawnLocation, so both engines now get a
prelude that puts it on the centre (demo settled MAE 40 → 21.7; thresholds
lowered to demo 24, control 25); Place A's menu camera sways on `os.clock()`, so
roblox-editor's `os.clock` now counts like Studio's (from the process start) and
the harness passes Studio's reading at Play (`ROBLOX_EDITOR_CLOCK_BASE`): Place A
camera 75 → 100 with the 2° tolerance unchanged.

## Materials and lighting from December 2026

Done (MECHANICS.md, test places in `tests/fixtures/materials-2026/`):
Atmosphere.StartDistance, Lighting.AmbientOcclusionIntensity, sky
reflections and sun shadow maps following PrioritizeLightingQuality, and
SurfaceAppearance's surface controls, coat and occlusion (devforum 5027583,
Early Access). Still open:

- **SurfaceAppearance (Dec 2026)**: its controls draw only where the
  SurfaceAppearance itself draws (a ColorMap, PBR maps or an emissive
  mask); no occlusion under a TexturePack (its composite has no occlusion
  layer); more than 255 distinct settings (32 on compact devices) draw as
  before. The coat darkening and micro-occlusion curves are estimates:
  the Early Access build isn't in the Studio we measure against, and its
  members aren't in the public API dump yet (they load through the
  reflection defaults; add them to `api-dump.json` when they are).
- **ProjectedDecal**: no primary-source description of the class or its
  properties found; not added.
- **SDF terrain, Virtual Texturing**: need a public serialization format
  for the new terrain data and API documentation; nothing to build against.
- **MaterialVariant textures** pack at 1024² (`matpack` LAYER_SIZE) where
  4K ColorMaps load at 4096 on desktop (devforum 4316229).
- **Release notes 749 to 751, renderer side, not done**:
  automatic resolution scaling by device memory, fewer ambient-occlusion creases near
  the camera, narrow spot and surface light banding at half precision (750);
  MaterialService:SetUse2022Materials (in the current API dump).

## Faces (FACS), December 2026

A head whose mesh carries FACS data is posed by its FaceControls: values a
script sets (Dec 2026: also before the first Play frame), and the
FaceControls channels of KeyframeSequences and CurveAnimations playing on an
Animator, blended as joints are. Rules: the public mesh format description
(devforum 326114) and the FaceControls reference; checked on Roblox's public
heads 13021695400 and 13020957350 with its public moods 138554339515833,
10789316847 and 10789320410. The values stay on the side that set them (API
dump: NotReplicated). Open:

- **The default character has no face to move**: the public default head
  11445807850 has face bones but no FACS data and its template no
  FaceControls; the current one (123480233606534) answers 401 signed out.
- **Moods** play from `Animate.mood` on the player's own client, and
  HumanoidDescription.StaticFacialAnimation holds one still. The track's
  priority, its fade and the still frame (the first) are estimates; NPCs
  play none by themselves.
- **FaceControls:GetStaticFacialPose / SetStaticFacialPose** answer plugins
  with the controls' values (a copy; an estimate, the shape isn't documented).
- **Tracking classes** (RTAnimationTracker, TrackerStreamAnimation,
  FaceAnimatorService): there is no camera tracker, so they answer their
  defaults and their events don't fire.
- **Not compared with Studio**: no reference pictures. Estimates: Bone
  instances named as the face rig's bones take the pose too; the server's
  Animator evaluates faces.
- **Script access**: old reports (devforum 2005160, 2512205) say game scripts
  couldn't use FaceControls' properties; the API dump of today gives them no
  security, so scripts here can.

## Rendering against Roblox's documentation (December 2026)

Open, with the reason:

- **HandleAdornment.AdornCullingMode**: every adornment draws at any
  distance (what Never does). Automatic is documented as culling by distance,
  without the distance.
- **SpecialMesh Prism, Pyramid, ParallelRamp and RightAngleRamp**: drawn
  as blocks. The documentation only names them. Torso is "a block with sloped
  sides"; how much they slope isn't published.
- **Model.LevelOfDetail**: StreamingMesh and SLIM stand in for models outside
  the streamed area. No imposter is drawn there.
- **ImageHandleAdornment.DoubleSided**: always drawn from both sides; which
  side is the front isn't documented.
- **TextDirection in rich text**: each run of tags resolves its own
  direction, as Auto does.
- **R6 limbs in browser previews** are boxes: the avatar pack a host delivers
  carries the head mesh, not the limb meshes.
- **Signed-out characters**: a user's dynamic head answers 401 without a
  session, so that character is drawn without a head.

## Studio-side services plugins call

StudioDeviceSimulatorService:GetDeviceAsync (a cloud plugin's
`Photo.SceneControl` emulatorEnforcement errored "not a valid member" on
Play) answers `"default"` when no device is emulated
(`crates/roblox-editor-engine/src/domains/testing_studio.rs`). Still open: the service's other 16 members
(GetDeviceInfoAsync, GetDeviceListAsync, SetDeviceAsync, Get/Set
Orientation / Resolution / PixelDensity / ScalingMode `…Async`,
Create/Remove/UpdateDeviceAsync, StopSimulationAsync, ConfigurationChanged),
not implemented.

## Next (open, by how much they block real games)

1. **Soft spot lights** (render): Studio spreads a SpotLight's light well
   outside its cone in LightingStyle Soft (night calibration, MECHANICS.md
   round 13); the Place A chapel's darkness comes mostly from this.
   **ForceField visual**: Studio draws the spawn bubble at 10 s in demo and
   control; roblox-editor draws none. Terrain editing from scripts (FillBlock …).
2. ~~PathfindingService:CreatePath / Path:ComputeAsync / GetWaypoints~~
   work on persistent one-stud navigation tiles. Remaining Studio differences
   include corner placement, slope boundaries and rebuild timing. See
   [geometry parity](../checks/parity/geometry.md#pathfinding).
3. ~~**TextService:GetTextSize / GetTextBoundsAsync** — UI layout code.~~ (done: `domains/services_core.rs`, measured against Studio's edit/server rules; this list lagged the code)
4. ~~GuiService.MenuOpened / MenuClosed with an in-game Esc menu~~ (round 13).
5. ~~Gamepad input (GamepadConnected / Disconnected, gamepad KeyCodes)~~ (crates/roblox-editor-player/src/gamepad.rs).
6. The rest of `missing_game_members_by_class` in the coverage report.
   Since: `Workspace:CalculateJumpHeight` / `CalculateJumpPower` /
   `CalculateJumpDistance` (RobloxScriptSecurity; the Studio-measured
   7.1585116386414 at gravity 196.2, JumpPower 50 — take-off at
   `mech::JUMP_TAKEOFF_FACTOR` × JumpPower).

### Legacy motors and ladder sensors (checked 22 December 2026)

- A `VelocityMotor` on a `Hole` (a `MotorFeature` in a part) does nothing here. Studio's
  capture only covers one without a Hole, which does nothing there either. All three classes
  are deprecated, and how a feature places its axis has no reference yet.

### UIBlur (Studio 0.750)

UIBlur and UIBlurStrength round-trip in places. File → Beta Features enables insertion and ScreenGui backdrop rendering on native wgpu. CanvasGroup and world-space UI are excluded.

### Collision group notifications

Studio reflection and script captures expose `PhysicsService.CollisionGroupCollidableChanged`
even though it is absent from the public API dump. Scripts can connect, but changing
a collision pair does not deliver a notification to game scripts.

## API dump 0.751.0.7511598

`api-dump.json` is the Roblox Client Tracker's public `API-Dump.json` for
0.751.0.7511598 (MaximumADHD/Roblox-Client-Tracker, commit b044d34a6e6a,
2026-12-18). 978 classes, 3947 properties, 3646 functions, 877 events, 682
enums. `tools/gen_stubs.py` regenerated `api_stubs.rs` (7401 members); its
`KNOWN_DEFAULTS` keeps the defaults that differ from the typed empty value
(the tracker's Full-API-Dump "Default"), and a `Content` stub reads
`Content.none`. ReflectionService's hidden classes are Studio 0.750's
measured `GetClasses()` taken against this dump.

Closed with it:

- **ParticleEmitter Detail & Warp** (DetailEnabled … AlphaErosion): read
  their Studio defaults, refuse a value of another DataType, cast a bool,
  and go with a Clone (stub writes are copied).
- **HandleAdornment.DoubleSided**, **Humanoid.UsesAvatarCollider**, the
  0.748 capability changes (REE `capability_0748`), the Player members the
  runtime used to add by hand (AgeChecked, DeviceTrustLevel,
  FrustumStreaming, HasRobloxSubscription, User).
- **SecurityCapabilities**: Studio's names (AssetRequire is
  LoadUnownedAsset, Avatar AvatarAppearance) and print order; Add / Remove
  answer a new set; only SecurityCapability items are taken.

- **Conditional bindings** (`if local` / `if const` / `while local`,
  released 2026-12-02) compile, in expressions too. **BindToSimulation** runs
  at Hz60 unless asked (Hz30 up to 0.749).
- **Player.Presence** (joins as Loading, Connected once the client has the
  game; for a networked client when it says so).
- **Color3:GetLuminance / GetContrastRatio / GetContrastingColor** answer
  always (released 2026-11-03).
- **RaycastParams.Margin / SizeGradient** in every cast, against parts,
  collision pieces and terrain. The text of the size error of a ray's margin
  is an estimate (the Shapecast one).
- **Player.RespawnLocation**: the player spawns there while it is an enabled
  SpawnLocation in Workspace, Neutral or of the player's TeamColor.
- **SerializationService:SerializeValue / DeserializeValue** for every
  documented type and limit. The bytes are this engine's own (Roblox does not
  publish its format), so a buffer made in Roblox is refused here and the
  other way round. The error texts are estimates.
- **EditableImage** draws with the blend modes Darken to Difference and with
  ImageAlphaType in every call (released 2026-12-03). SoftLight's curve and
  the rounding of the seven modes are estimates.
- **BasePart:BindToCollisionSummaries**: one summary a contact patch and
  world tick, in one call a frame, on the side that owns the collision. The
  text of the error for a part outside Workspace is an estimate, as is the
  angle by which terrain contacts are split into patches.
- **RunService:BindToSimulationParallel / BindToAnimationParallel**: the
  serial bindings run first, then each Actor's parallel ones by priority, in
  the same simulation frame. The error for a script outside an Actor has
  ConnectParallel's words (an estimate).
- **GeometryService:SplitApartAsync** for unions, intersections and
  MeshParts. The pieces carry no history for Separate. The error for other
  classes is an estimate.
- **GeometryService:FragmentAsync** gives MeshParts with a white Color, their
  face colours and the main mesh's texture coordinates ("Colors and UVs" in
  Roblox's solid-modeling page). The faces of the cut take the part's Color
  and, on a textured mesh, the texture coordinates (0, 0): Roblox documents
  that for faces of other parts, for a cut it is an estimate. Roblox asks for
  watertight meshes and publishes no result for others; here such a mesh is
  cut too, its pieces stay open where it was open, and none is larger than
  the mesh.
- **InstanceHandle:Wait**, and handles that name an instance the other side
  does not have yet, in remotes and attributes. A copy that streaming took
  out but that a script still holds is still found by Get.
- **FluidForceSensor:EvaluateAsync** reports the whole assembly's force and
  torque and its centre of pressure.
- **ParticleEmitter's Detail, Warp and AlphaErosion** (a Studio beta). Roblox
  publishes no shader: the erosion curve, the detail lying over the image by
  its own alpha, and scrolling along the particle's own axes are estimates.
  A ParticleEmitter2D under a SurfaceGui or BillboardGui draws them one frame
  late.
- **AssetService:ComposeDecalAsync** flattens up to eight layers on the CPU
  (`domains/assets_cloud_compose.rs`). The blending on stored values, the
  result's size and the error texts are estimates.
- **A Humanoid's scale values** (BodyHeightScale and the others) resize an R15
  body when they change, unless AutomaticScalingEnabled is off. Accessories
  that are not on the head, and layered clothing, keep their size.
- **StarterPlayer.ClassicDeath, CharacterBreakJointsOnDeath and
  UserEmotesEnabled** act at spawn and, for the ragdoll, on death. That the
  AnimationConstraints are disabled for the ragdoll is an estimate; a body
  with Motor6Ds stays stiff.
- **Members newer than the bundled reflection database** are properties of
  their instance like any other: saved in both file formats, cloned,
  replicated, with their published defaults (`newer_api.rs`,
  `tools/api-defaults.json`).
- **Lighting.LightAttenuationMode** stays without effect: release notes 748 name
  it, but neither its curve nor a date is published.

Members that are kept without effect are listed in `no_effect.rs`: the first
use in a game script says so in Output, as does an unknown callback. Take a
member off the list with the change that makes it work.

What 0.750 changes against the 0.747 REE captures (not gaps: the dump is
what users run): WrapLayer.RotateScaleDeformationMap /
ScaleOnlyDeformationMap, HttpRbxApiService.GetDocumentationUrl, three
AnimatedImageService functions, Workspace.ReplicateInstanceDestroySetting,
DomainType EXPERIENCE / OAUTH and nine ModerationResultLabel items are gone;
WrapLayer.TargetShaping is writable; HttpService.RequestAccessTokenScopesAsync
and InstanceRegistryService.GetIdentity need PluginOrOpenCloud;
InputActionType gains CFrame and KeyCode nine items.

## Services that need Roblox's servers (2026-12-23)

Many games call these, and a call that never ends stops the script behind it.
Each call, prompt and event now ends. Output says why once for each function
(`web_social_cloud.rs`, `web_social_purchase.rs`).

| Members | Without Roblox's servers |
|---|---|
| `GenerationService` Generate, Start, Get, List | throw, as documented for a service error. `GetModelGenerationStatus` and `LoadModelGenerationResultAsync` throw for a job that does not exist |
| `MarketplaceService` product, pass, asset, bundle, subscription, bulk and Robux transfer prompts, `CommerceService:PromptCommerceProductPurchase` | offline, a prompt sells a test item for 0 Robux ("Test product 123"). Receipts, ownership and finished events follow as for a real purchase. Cancel gives the cancelled result |
| `WebSocketService` | `GetService` gives nil to every script, as in Studio. Scripts use `HttpService:CreateWebStreamClient`: a real connection in the native programs, its `Error` event where there is none |
| `CaptureService` permission and upload | false, and `NeedPermission`. `CaptureBegan` and `CaptureEnded` fire around a screenshot. The website's preview takes the picture from its own canvas |
| `SocialService:PromptRateExperienceAsync`, `AuthService` account links | `NotAllowed`, `DeviceIneligible` |
| `AssetService` CreatePlace, SavePlace and platform content, `ModerationService:CreateReviewableContentAsync` | throw. The prompt returns `UploadFailed` |

The words of errors Roblox does not publish are ours. The browser build used to
leave out the purchase, social, teleport and subscription modules, so their
prompts had no finished events there. It now has the same ones as the native programs.

Offline data stores (`data_local.rs`, `data_journal.rs`): the preview and the
Nexa player keep them for the life of the process, shared by every Actor's VM
and by a new Play after Stop. They have the live stores' request budgets, one
version for each key and UTC hour, `AllScopes`, and `UpdateAsync` callbacks that
must not yield. `MemoryStoreService` and its request
budget are shared and kept the same way.

`Workspace.NextGenerationPhysicsSolver`: Roblox's next generation solver is not
here. A place that sets Enabled keeps the setting, plays with the existing
solver and says so once in Output. `ROBLOX_EDITOR_SOLVER=studio-nextgen` starts
an unfinished one without contacts and joints: parts fall through the floor.
