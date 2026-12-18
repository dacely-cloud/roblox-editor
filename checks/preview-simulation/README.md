# Preview simulation and motion

The place preview owns one simulation clock per game. Desktop runs a native thread. In browsers with workers, both the OffscreenCanvas and in-page renderers use a separate worker with its own Wasm instance. It receives a compiled module and the place, then transfers MessagePack buffers containing an initial mirror and ordered changes. This needs no shared memory or cross-origin isolation. The worker owns the local server and client VMs. A slow renderer stops new publications after two outstanding deltas. Simulation continues and the change journal covers the missed steps.

The clock uses the fork's [60 Hz simulation period](https://create.roblox.com/docs/reference/engine/enums/StepFrequency). The existing solver advances four 240 Hz worldsteps per ordinary fixed frame. Roblox describes those worldsteps and adaptive 60/120/240 Hz islands in [Adaptive timestepping](https://create.roblox.com/docs/physics/adaptive-timestepping) and [Physics](https://create.roblox.com/docs/physics). This change keeps the existing solver and does not implement a new adaptive island selector.

The [task scheduler](https://create.roblox.com/docs/performance-optimization/microprofiler/task-scheduler) and [RunService](https://create.roblox.com/docs/reference/engine/classes/RunService) distinguish animation, simulation and presentation phases. The local preview advances both sides through the existing scheduler once per step. The [client-server model](https://create.roblox.com/docs/projects/client-server) describes replication without specifying one universal packet frequency. Local changes can transfer each step, subject to the existing time and ordering budgets. The dedicated worker drops the extra 16-item and 24-creation limits that protected drawing on a shared browser thread.

The preview evaluates tracks and rig joints each simulation step, including distant characters. The old Wasm distance filter could evaluate once every six steps past 220 studs. Every draw samples a pose between the two latest publications, with linear translation and quaternion interpolation for rotation. Presentation includes the camera, rigid part poses and joint and bone transforms. A late frame holds the newest pose. Interpolation adds about one simulation step of latency. Lua callbacks, including render callbacks, stay on the simulation clock.

## Repeating the measurement

Use a disposable checkout with the Nexa-built Riot Coast place (SHA-256 `69b78d3d4405e3407eaa58edcdc504f63a8074918fae11c7965d9814b64b2e32`). Copy this directory into the checkout when testing the baseline at `076e905`. Apply `git apply checks/preview-simulation/counters.patch` and build the native `nexa-player` and `scripts/build-nexa-preview.sh`. Reverse the patch before packaging. The benchmark-only patch starts native Play and injects [the driving script](drive.luau) into ServerScriptService. At four seconds it seats the player in the first active car and supplies throttle and steering. Spawns, streaming and the route vary across runs.

Runs used an RTX 3080, Chrome headless with WebGPU, uncapped display at 960×600 and quality 7, and native Vulkan under Xvfb at 960×600 and quality 21. Compare each platform with itself. Sample windows 7–9 are roughly 12–18 seconds into Play. The counters measure wall time, completed step intervals and changes to drawn transforms, independent of the renderer's FPS readout. Chassis counts frames with a position change on any tracked chassis. Limb counts frames with a rotation change of a left leg relative to its torso on any tracked rig. These include idle and off-camera objects and do not isolate the driver's car. The per-rig column divides changed leg samples by valid leg samples and multiplies by display FPS.

| Run | Steps/s | Draws/s | Chassis changes/s | Limb changes/s | Frames with limb change | Mean changes/s per rig |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Chrome before | 51.5 | 50.7 | 11.6 | 50.7 | 306/306 | 18.1 |
| Chrome after | 58.5 | 323.6 | 309.3 | 316.4 | 1901/1944 | 195.5 |
| Native before | 24.4 | 25.0 | 24.5 | 25.0 | 151/151 | 17.7 |
| Native after | 60.0 | 57.7 | 57.1 | 57.7 | 348/348 | 29.2 |

For the dense samples the Chrome probe tracked 22–23 chassis and 23–36 rigs. Native tracked 24 chassis and 39–40 rigs. The Chrome replication queue had 528, 589 and 341 pending items at the three baseline sample points and 176, 213 and 0 afterwards. The slowest two-second Chrome sample after the change ran at 56.1 Hz. Native sustained 60 Hz with no recorded backlog. Simpler routes with fewer streamed rigs can run faster. Results on other games and devices may vary.

## Where the time went

In a separate instrumented Chrome baseline window, 100 steps took 1,751 ms of 2,003 ms wall time. Per step the physics phase took 4.27 ms, character phase 4.24 ms, server Lua phase 3.96 ms, client Lua phase 3.57 ms and viewport preparation 1.86 ms. Local replication took 0.36 ms, NPC pose 0.14 ms, animation 0.085 ms including Animator 0.054 ms. Subscopes overlap their parent phases. The native baseline at 4–6 seconds averaged 11.33 ms per step including 3.23 ms physics, 2.61 ms character, 2.04 ms server Lua, 1.79 ms client Lua, 0.57 ms replication and 0.087 ms animation. The old previews ran simulation and drawing serially. There was no separate simulation thread waiting for a renderer lock or per-frame byte serialization between them.

Rebuilding constraint descriptions alone took 1.88 ms per Chrome step. Skipping same-body rig constraints while retaining collision masks and caching vehicle attachment links brought that scope to 0.79 ms in a second profiled traffic window. Local replication took 0.58 ms and snapshot capture plus encoding took 0.56 ms including 0.16 ms capture. These diagnostic timings preceded removal of distance skipping. Profiling itself adds clock reads inside hot loops, so the rate measurements use just the lightweight counters.
