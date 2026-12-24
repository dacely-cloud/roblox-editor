# Preview simulation and motion

## Frame boundary

[RunService](https://create.roblox.com/docs/reference/engine/classes/RunService) places the render callbacks before drawing, PreAnimation before animation, Stepped and PreSimulation before physics, then PostSimulation and Heartbeat. The [task scheduler](https://create.roblox.com/docs/performance-optimization/microprofiler/task-scheduler) describes render bindings, camera work and when animation updates joint transforms. Our standalone local Play path does the following.

1. Accept one display request with input and elapsed seconds. Run render bindings, RenderStepped and PreRender on the client. Resolve camera and rig changes and publish the resulting client scene for that draw.
2. While that scene draws, run PreAnimation, client animation, Stepped, PreSimulation, client physics, PostSimulation, tasks and Heartbeat. Finish before handling the next client request. Physics results are visible at the next render boundary. There is no extra pair of local frames to blend.
3. Advance the local server on a separate 60 Hz deadline. Apply replication at receive points and carry contact and humanoid events across the two clocks. Both VMs have the same owner thread, so a long script can delay either deadline. The server catches up within the fork's hitch budget, then resets its deadline.

The [client-server model](https://create.roblox.com/docs/projects/client-server) describes replication. A fixed local server target, our alias ordering within each phase, and the same elapsed delta on all seven client signals are preview choices. RunService documents that simulation and rendering deltas can differ. The render boundary here is publication, without waiting for GPU completion. These changes target the ordinary place preview. Server-authority rollback sessions retain their paired fixed schedule. The optional Rapier backend keeps its shared solve on the server. A browser without Worker support retains the single-instance fallback.

Chrome uses page requestAnimationFrame callbacks. At most one request is in flight. If several callbacks arrive during a draw, the page retains a single request and measures elapsed time with performance.now() at dispatch. A separate worker owns the VMs and transfers MessagePack scene deltas to the renderer. Its timer services only the server. Hidden previews pause and rebase on resume. On desktop the native present loop requests and receives a publication before drawing. The simulation thread services server deadlines while waiting for a request. On Linux the standalone player hands Vulkan presentation to a thread and drains it before the next acquire, resize or teardown. The vendored painter owns the surface texture and the actual present call, so this opt-in has to live there.

## Ownership, animation and physics

[Network ownership](https://create.roblox.com/docs/physics/network-ownership) describes automatic assignment and server overrides. A seat alone does not guarantee driver ownership. We resolve the same mechanism root as SetNetworkOwner, including across seat welds. We use the fork's owner map and character ownership, keeping one collision world with separate time remainders and worldstep phases. Bodies belonging to the other clock remain colliders. Each clock consumes whole 1/240 s increments within the existing catch-up limits. The presentation mirror blends actual remote physics deliveries for one server period. It excludes owned bodies and poses superseded by client writes. Camera, bones and joint transforms use current state. The solver's own intermediate poses for slower islands are separate from network presentation.

The [Animator reference](https://create.roblox.com/docs/reference/engine/classes/Animator) explains playback and how player-character tracks can replicate through a server-created Animator. It does not promise one visible limb change per rig per frame. Our preview evaluates client animation on the client clock and disables distance skipping in both track evaluation and rig posing.

[Adaptive timestepping](https://create.roblox.com/docs/physics/adaptive-timestepping) describes 240 Hz worldsteps, the 60, 120 and 240 Hz island rates, promotion on interaction, and increased demand from speed, acceleration and complex mechanisms. [Workspace](https://create.roblox.com/docs/reference/engine/classes/Workspace) and [PhysicsSteppingMethod](https://create.roblox.com/docs/reference/engine/enums/PhysicsSteppingMethod) describe the authored setting. The fork already had a swept-box velocity test, spring and conditioning requests, island grouping and rate changes. Default and Adaptive allow strides of four, two or one worldstep. Fixed forces one. We added the change in linear velocity per solve and a joint-count estimate. We request at least 120 Hz at twice default gravity and 240 Hz at four times default gravity or three island joints. The fastest demand wins. Roblox does not publish those cutoffs or an exact selection algorithm. These are [our estimates](../../docs/MECHANICS.md).

## Reproduce

Use the Nexa-built Riot Coast place, SHA-256 `69b78d3d4405e3407eaa58edcdc504f63a8074918fae11c7965d9814b64b2e32`. In a disposable checkout run the following.

```sh
git apply checks/preview-simulation/counters.patch
cargo build --release --locked -p roblox-editor-player --bin nexa-player
STUDIO_PLAY_RECORD=/tmp/record.bin scripts/build-nexa-preview.sh
git apply -R checks/preview-simulation/counters.patch
```

Copy just `target/release/nexa-player`, `dist/preview/` and the place as `riot.rbxl` into a private directory on the test machine, and [run.mjs](run.mjs) with [browser.mjs](../browser.mjs) into the same folders as here. Run each command separately, in the private directory. The browser draws in software unless `PREVIEW_GPU=hardware` asks for the real card. Use an isolated benchmark host with Chrome, Node and Xvfb. The harness runs headless Chrome as root without its sandbox, serves only the benchmark on loopback and deletes the temporary browser profile. Rebuild without the counters before packaging.

```sh
PREVIEW_GPU=hardware xvfb-run -a node ../checks/preview-simulation/run.mjs web
PREVIEW_GPU=hardware xvfb-run -a node ../checks/preview-simulation/run.mjs 60
xvfb-run -a node ../checks/preview-simulation/run.mjs native
xvfb-run -a node ../checks/preview-simulation/run.mjs native 60
```

The [drive script](drive.luau) seats the first player in the first active vehicle after four seconds and supplies steering and throttle. Riot Coast's handler explicitly selected server ownership in the original run. This probe waits for it and sets driver ownership on the chassis. Check the owner line and the per-window `owned` count of draws where the solver classified the seated chassis as local. Traffic, streaming and crashes vary. Reject a driver sample if the seat or character disappears. The historical run did not force ownership.

## Reading the counters

The RTX 3080 runs use 960 × 600, Chrome WebGPU at quality 7 and native Vulkan under Xvfb at quality 21. Chrome uncapped disables frame limiting and GPU vsync. Its 60 mode uses the browser refresh clock. Native uses NEXA_PREVIEW_CAP of 0 or 60. Compare each platform to itself.

Use windows 7–9, approximately 12–18 seconds into Play. As in the previous probe, each window counts its opening draw and measures elapsed wall time from that draw, a bias up to about 0.5/s. Counts are server Heartbeat, client RenderStepped and client Heartbeat at signal dispatch. Each publication includes the previous draw's completed Heartbeat. The two pose fractions count changes in position or rotation of the seated chassis and local root across valid consecutive draws within a window. The tolerance is 0.0001. The limb rate is draws/s times changed left-leg rotations relative to the torso divided by valid observations, including idle and offscreen rigs. It measures changes in the drawn image's scene data, not Animator calls. The older any-chassis and any-leg frame counters remain in the output.

The latency probe times frame input capture through scene preparation for that draw, including worker wait and transport. It excludes waiting for the next input sample, GPU presentation and scanout. It is not a physical input-to-photon measurement. At 3abdb7b the extra local interpolation interval was approximately 16.7 ms. The new local path adds zero interpolation intervals. We did not have a comparable request timer in the old asynchronous renderer.

## Work per step

`play_worker::preview::sim_steps::work_per_step` plays a place without a browser: the calls the preview's simulation worker makes, in its order, on simulated time and one thread. It prints the work of the frame, the client step and the server step at p50, p99 and worst, in counted instructions and CPU time, the mean of each bench section, and the slowest steps. Counted instructions (`ROBLOX_EDITOR_BENCH_INSTR=1`, Linux perf events) hold on a busy computer where times do not.

```sh
cargo test --locked --release -p roblox-editor-player --lib --no-run
ROBLOX_EDITOR_NEXA_OFFLINE=1 ROBLOX_EDITOR_DETERMINISTIC=1 ROBLOX_EDITOR_PHYSICS_THREADS=1 RAYON_NUM_THREADS=1 ROBLOX_EDITOR_BENCH_INSTR=1 \
SIM_PLACE=/abs/place.rbxl SIM_STEPS=900 SIM_SKIP=300 SIM_STATES=/abs/states \
target/release/deps/roblox_editor_player-<hash> --ignored --exact play_worker::preview::sim_steps::work_per_step --nocapture
```

`SIM_STATES` writes a hash of every plain value of both documents after each step. Compare the files of two builds with `cmp`; run the old build twice first, since a place that uses real time or random numbers differs from itself. `SIM_DRIVE` and `SIM_DRIVE_CLIENT` add a Luau file to the server or the client, `SIM_KEYS="130:W 400:W,D 430:W"` holds keys from those steps on (the player walks, or drives the seat a `SIM_DRIVE` file put them in), `SIM_LUA=1` adds the scripts' own sections, `SIM_RATE=15` shows so many pictures a second (60 without it) while the server keeps its 60 steps, `SIM_TOP` sets how many sections are listed and `SIM_LOG=1` prints the output of the place. `SIM_PERF="server:479,client:480 /abs/ctl /abs/ack"` lets perf count inside those steps only: make the two fifos and run the program under `perf record -D -1 --control fifo:/abs/ctl,/abs/ack`.

## Dense traffic investigation

The recorded baseline at `3abdb7b` was 323.6 draws/s from 58.5 combined game steps/s in Chrome, and 57.7 draws/s from 60.0 steps/s on desktop. The average rig changed 195.5 and 29.2 times/s respectively. That represented roughly 60% and 51% of drawn frames. Chrome tracked 22–23 chassis and 23–36 rigs, native 24 chassis and 39–40 rigs. Most of the headline difference was the number of opportunities to display an interpolated pose. A counter run on the old Chrome path here also exceeded 300 draws/s. The comparison target for the new Chrome path is **58.5 complete client frames/s**, with a corresponding render signal and client Heartbeat per draw.

In an instrumented native build the synchronous Vulkan present call took 19.8–20.5 ms per dense draw, on top of the wait for the new client pose. That version only drew about 32 frames/s. Requesting immediate presentation alone still blocked under Xvfb. The presentation thread lets that wait overlap the next CPU frame. We also found that the joint solver could skip posing rigs outside the view even with the animation-track distance filter disabled.

In one Chrome profile the vehicle server Heartbeat took 256 ms over 70 calls. Vehicle RenderStepped in a separate sample took 143 ms over 54 calls. We kept the game's raycasts and wheel writes. The two clocks were also revisiting the same collision filters and inert joint descriptions. In one window with 40 rigs the joint phase took 140 ms in about 120 combined client and server visits. With explicit contact masks cached and intra-body joints excluded from pose-only rebuilds it took 43 ms in a 32-rig window. Seat contacts remain live. Topology, body and constraint changes invalidate cached data. The standalone web build uses the optimized release-web profile with link-time optimization. Profiling adds overhead and the routes vary.

An unchanged parent document throttled headless Chrome's **page** animation callbacks even with the frame limiter disabled. A separate empty-page check counted 71 callbacks in 1.21 s with a static page versus 6,053 in 1.20 s with paint invalidation. The uncapped benchmark now alternates one pixel outside the iframe on a 4 ms timer to keep the parent repainting. Doing that on every uncapped callback consumed several cores even when the player was busy. Only page requestAnimationFrame callbacks drive the player. There is no synthetic tick source or change to the scene. The production host does not include this probe.

Using the timeline timestamp from a callback which arrived during the last draw produced alternating long and tiny deltas. In one Chrome diagnostic interval 17 of 80 frames had insufficient accumulated time for even one worldstep. In a 32–40 rig run with the old timestamp handling, the solver owned the car for all 436 frames, yet it changed on just 342 of 433 comparisons. Timing dispatch fixes that source of repeated local poses without rounding deltas or stepping physics early.

## Checks and results

The targeted Rust test `client_callbacks_follow_frames_while_server_keeps_its_period` connects Luau handlers and supplies 240 client frames of 1/240 s alongside 60 server steps, followed by one 23 ms client frame. It verifies all seven event names in order and every delta, including 240 RenderStepped calls in the first simulated second. This checks the scheduler independently of GPU throughput. The physics tests also cover fractional worldsteps, ownership transfer, contact mask edits, adaptive demand and Fixed. The browser tests cover duplicate requests and stale publications after restart.

On the RTX 3080, the uncapped Chrome drive closest to the old Chrome load had 22 chassis and 25, 32 and 36 rigs. It completed 415 draws, 415 RenderStepped and 415 client Heartbeat dispatches in 6.021 s (**68.9 client steps/s**, up from 58.5). The three windows ran at 73.4, 70.5 and 62.9/s. The chassis changed on 409/412 comparisons, the character on 412/412. All 415 draws had local ownership. The server ran at 60.5/s, mean request time was 12.1 ms, and the limb counter averaged 29.9 changes/s per rig.

The table pools dense windows across drives. Rates divide total counts by total wall time. Each draw in the table had one matching render and one client Heartbeat dispatch. Pose columns use only complete windows with the driver seated and the solver reporting local ownership throughout. Other columns retain the full dense windows, including when the driver crashed. Exclude light windows below the old Chrome minimum of 23 tracked rigs. The load is stochastic and the numbers are averages, not guaranteed minimum rates.

| Mode | Rigs / chassis | Seconds | Draws | Draws/s | RenderStepped/s | Client Heartbeat/s | Server/s | Car changes | Character changes | Request ms | Limb changes/s per rig |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Chrome uncapped | 25–41 / 22–25 | 30.112 | 1984 | 65.9 | 65.9 | 65.9 | 60.5 | 1608/1616 | 1616/1616 | 13.3 | 26.8 |
| Chrome 60 | 31–43 / 22–25 | 36.132 | 2106 | 58.3 | 58.3 | 58.3 | 60.5 | 1892/2088 | 2058/2088 | 12.4 | 29.6 |
| Native uncapped | 34–41 / 23–24 | 12.059 | 916 | 76.0 | 76.0 | 76.0 | 60.4 | 906/910 | 908/910 | 7.8 | 34.7 |
| Native 60 | 28–40 / 22–24 | 12.024 | 726 | 60.4 | 60.4 | 60.4 | 60.4 | 604/720 | 602/720 | 6.1 | 24.1 |

All five dense uncapped Chrome drives averaged over 58.5/s. The slowest individual two-second window was 57.2/s with 41 rigs. Three drives lost the driver during window 9. Across the remaining 12 fully seated windows the client completed 1,628 frames in 24.080 s (67.6/s).

The six Chrome 60 runs all kept ownership, averaging 53.5, 56.4, 60.7, 60.0, 58.9 and 60.2/s. The drive closest to the old rig range (31–38 rigs, 24 chassis) had 355 draws, 349/352 chassis and 352/352 root changes in 6.024 s. The heaviest drive had 41–43 rigs and 25 chassis. Its request time reached 18.3 ms and it missed refreshes. This brings the pooled capped mean slightly below 58.5/s. One other drive contributed 190 of the 196 unchanged chassis comparisons. A fixed refresh target does not ensure uninterrupted motion.

Native had local ownership on every sampled frame. In the first capped native drive with 40 rigs the poses changed 357/359 and 359/359 times. In the second drive window 9 had only 14/120 car and 3/120 character changes despite continuous ownership and 121 callbacks of each kind. The counter cannot distinguish a vehicle coming to rest from a simulation stall. That window is included.

The limb totals were 29,683/72,887 valid rig comparisons on uncapped Chrome and 16,390/35,913 on uncapped native. Both uncapped native drives had a changing limb on every draw. The two native means were 26.8 and 42.1 changes/s per rig. Idle rigs, traffic and how many moving rigs stream in affect this metric. The former Chrome figure of 195.5 included synthetic intermediate poses and is no longer a measure of client animation throughput.

## Scripted motion regression

Run `python3 checks/preview-simulation/motion.py` from a scratch directory using the script's absolute path. It writes two small XML places. Both seat the player. The first updates all three movers on a server timer. The second uses [LinearVelocity](https://create.roblox.com/docs/physics/constraints/linear-velocity), [driver ownership](https://create.roblox.com/docs/physics/network-ownership) and a [client render callback](https://create.roblox.com/docs/reference/engine/classes/RunService). The vehicle has forward throttle at rest so the browser comparison needs no input. Check for `DRIVE true`.

For the authoring diagnostic, use the uninstrumented release editor for each place.

```sh
ROBLOX_EDITOR_NEXA_OFFLINE=1 roblox-editor before.rbxlx --play-only --no-render --from-play --fixed-dt 60hz --result before.json --seconds 6 --key W@3:4
ROBLOX_EDITOR_NEXA_OFFLINE=1 roblox-editor after.rbxlx --play-only --no-render --from-play --fixed-dt 60hz --result after.json --seconds 6 --key W@3:4
```

Divide each motion row's intervals by seconds. Expect 5 changes per simulated second for Chassis, Swimmer and Platform at Drive lines 25–27. The second run measured 60 for all three at Drive lines 39 and 38 and Swim line 5. Tests with an isolated editor home used the fallback avatar.

For the independent browser comparison apply `counters.patch`, then `motion.patch` in a disposable checkout before the web build above. The second patch removes the traffic probe. Run each place as riot.rbxl with the existing 60 mode. PROBE prints seconds, frames, signal counts, change counts, instance counts, and camera position. Slots 8–10 are Chassis, Swimmer and Platform. Slot 0 measures camera translation. Compare consecutive draws within each window, excluding its opening draw from the denominator. Use windows 2–6, after seating.

| Chrome WebGPU on 8625d6b | Seconds | Draw intervals | Chassis/s | Swimmer/s | Platform/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Timer 1 | 10.059 | 604 | 4.97 | 4.97 | 4.97 |
| Timer 2 | 10.066 | 604 | 4.97 | 4.97 | 4.97 |
| Physics and local animation 1 | 10.032 | 601 | 59.91 | 59.91 | 59.81 |
| Physics and local animation 2 | 10.051 | 602 | 59.89 | 59.89 | 59.80 |
