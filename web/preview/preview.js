// Nexa's offline host for the Roblox preview player. Serve only these static assets on this origin.
const channel = 'nexa.roblox.preview.v1';
let canvas = document.getElementById('preview_canvas');
const status = document.querySelector('output');

function embeddingOrigin() {
  if (window.parent === window) return null;
  // Some desktop webviews suppress document.referrer for custom schemes.
  if (location.hash === '#desktop') return 'nervachat://localhost';
  if (location.hash === '#windows') return 'https://nervachat.localhost';
  if (!document.referrer) return null;
  const url = new URL(document.referrer);
  const local = ['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname);
  if (url.protocol !== 'https:' && !(local && url.protocol === 'http:')) return null;
  return url.origin === location.origin ? null : url.origin;
}

// Chat may supply pre-authorized assets alongside the original document.
// Keep the transferable intact. Only the document slice is an RBXL or RBXM.
// The most bytes one package may hold, loaded at once or added later. It is
// the player's own frame limit (preview::MAX_BYTES for wasm32), not a file
// count; Chat reads it from the ready message as packageBytes.
const PACKAGE_BYTES = 1024 * 1024 * 1024;
// Smallest NEXAPAK1 entry record: an 8-byte ID, a 4-byte length, one byte.
const MIN_RECORD = 13;

// The decompressed bytes a file of `length` bytes may declare, as in the
// player: 16 times the file, and at least 512 MiB.
function expansionLimit(length) {
  return Math.max(512 * 1024 * 1024, length * 16);
}

function documentView(bytes) {
  const view = new DataView(bytes);
  // NEXAPAK1
  if (view.byteLength < 8 || view.getUint32(0) !== 0x4e455841 || view.getUint32(4) !== 0x50414b31) return view;
  if (view.byteLength < 16) return null;
  const length = view.getUint32(8, true);
  const count = view.getUint32(12, true);
  if (!length || !count || count > (view.byteLength - 16 - length) / MIN_RECORD) return null;
  let offset = 16 + length;
  const ids = new Set();
  for (let i = 0; i < count; ++i) {
    if (offset + 12 > view.byteLength) return null;
    const id = view.getBigUint64(offset, true);
    const size = view.getUint32(offset + 8, true);
    if (!id || id > 0x7fffffffffffffffn || ids.has(id) || !size) return null;
    ids.add(id);
    offset += 12 + size;
  }
  return offset === view.byteLength ? new DataView(bytes, 16, length) : null;
}

// Check declared allocation sizes before handing compressed binary data to
// rbx_binary. The decoder itself checks the magic, chunk contents and references.
function boundedPlace(data) {
  const {name, bytes} = data;
  if (typeof name !== 'string' || name.length > 255 || !/^[^/\\\x00-\x1f]+\.rbx[lm]x?$/i.test(name) ||
      !(bytes instanceof ArrayBuffer) || !bytes.byteLength || bytes.byteLength > PACKAGE_BYTES) {
    return false;
  }
  const view = documentView(bytes);
  if (!view) return false;
  if (view.byteLength < 8 || view.getUint32(0) !== 0x3c726f62 || view.getUint32(4) !== 0x6c6f7821) {
    const prefix = new TextDecoder().decode(new Uint8Array(bytes, view.byteOffset, Math.min(1024, view.byteLength)));
    return /^\s*(?:<\?xml\s|<roblox[\s>])/.test(prefix);
  }
  const limit = expansionLimit(view.byteLength);
  if (view.byteLength < 32 || view.getUint32(16, true) > 8192 || view.getUint32(20, true) > limit / 4) {
    return false;
  }
  let expanded = 0;
  for (let offset = 32; offset + 16 <= view.byteLength;) {
    const compressed = view.getUint32(offset + 4, true);
    const length = view.getUint32(offset + 8, true);
    expanded += length;
    if ((compressed && compressed < 4) || expanded > limit) return false;
    const next = offset + 16 + (compressed || length);
    if (next > view.byteLength) return false;
    if (view.getUint32(offset) === 0x454e4400) return true; // END\0
    offset = next;
  }
  return false;
}

// A touchscreen laptop with a primary mouse must keep normal right-drag
// controls. iPads can report a desktop UA when a trackpad is connected.
function touchPrimary(nav, coarse) {
  return nav.maxTouchPoints > 0 && (coarse || /iPhone|iPad|iPod|Android/.test(nav.userAgent) ||
    (nav.platform === 'MacIntel' && nav.maxTouchPoints > 1));
}

// Reports the mouse's movement to `turn` while the pointer is locked. The browser grants a lock some time
// after it is asked, so one that comes when nobody wants it any more ends at once.
// Whatever the engine is busy with, nobody is left without a pointer: the lock
// that the right button holds ends here as the button comes up or a press is
// lost, and every lock ends while the window is not in front.
function installPointerLock(canvas, turn, signal) {
  let asked = false;
  let byButton = false;
  let buttonDown = false;
  let away = false;
  const wanted = () => asked && !away && (!byButton || buttonDown);
  const settle = () => { if (!wanted() && document.pointerLockElement === canvas) document.exitPointerLock(); };
  for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel']) {
    document.addEventListener(type, event => {
      buttonDown = type !== 'pointercancel' && (event.buttons & 2) !== 0;
      // (a press is proof that the window is in front)
      if (type === 'pointerdown') away = false;
      settle();
    }, {capture: true, signal});
  }
  window.addEventListener('blur', () => {
    away = true;
    buttonDown = false;
    settle();
  }, {signal});
  window.addEventListener('focus', () => {
    away = false;
    void requestLock();
  }, {signal});
  async function requestLock() {
    if (!wanted() || document.pointerLockElement === canvas) return;
    try {
      await canvas.requestPointerLock();
    } catch {
      // User activation may be required. Retry only on the next canvas click.
    }
  }
  window.__rswSetPointerLock = (on, held) => {
    asked = on;
    byButton = held;
    settle();
    void requestLock();
  };
  canvas.addEventListener('pointerdown', requestLock);
  document.addEventListener('pointerlockchange', settle, {signal});
  document.addEventListener('mousemove', (event) => {
    if (document.pointerLockElement === canvas) turn(event.movementX, event.movementY);
  }, {capture: true, signal});
}

function fromParent(event, origin) {
  return event.source === window.parent && event.origin === origin && event.data?.channel === channel;
}

// Software WebGL draws on the CPU, so a separate simulation competes with it for
// cores: on a busy machine frames took 147 to 195 ms with one and 127 to 134 ms
// without. Mesh and image decoding still use workers.
function softwareAdapter(name, cpu) {
  return cpu === true || (typeof name === 'string' && /swiftshader|llvmpipe|softpipe|swrast|software|basic render|\bwarp\b|lavapipe|\bcpu\b/i.test(name));
}

function sharedSimulation(backend, name, cpu) {
  return backend === 'webgl2' && softwareAdapter(name, cpu);
}

// Desktop uses the GPU selected by wgpu for this canvas. WebGPU reports
// fallback adapters through DeviceType::Cpu. WebGL also needs a renderer
// check because some drivers label software contexts as "Other".
function hardwareAdapter(backend, name, cpu, platform) {
  if (cpu !== false || typeof name !== 'string') return false;
  if (softwareAdapter(name, cpu)) return false;
  // WebKitGTK may mask llvmpipe as "Apple GPU" even with the major
  // performance caveat flag. An Apple label on Linux is not GPU evidence.
  if (/apple/i.test(name) && !/^Mac/.test(platform)) return false;
  if (backend === 'webgpu') return true;
  return backend === 'webgl2' &&
    /nvidia|geforce|quadro|tesla|intel|amd|radeon|apple|adreno|mali|powervr|vivante|broadcom|v3d/i.test(name);
}

// The worker half of decodeWorkers, appended to the wasm-bindgen glue. It loads
// the player's compiled module and only ever decodes. A decode error resolves
// with its message; anything else rejects and the engine decodes in its own thread.
const decodeWorkerBody = `
let ready;
self.onmessage = async ({data}) => {
  if (data.module) {
    ready = __wbg_init({module_or_path: data.module});
    return;
  }
  try {
    await ready;
    const result = decode_asset(data.kind, data.bytes, data.args, data.frames);
    self.postMessage({id: data.id, result}, [result.buffer]);
  } catch (error) {
    self.postMessage({id: data.id, error: typeof error === 'string' ? error : null});
  }
};`;

// Chrome refuses blob module workers in an opaque frame, so the workers run
// the glue as a classic script. Its only module syntax is the exports and an
// import.meta default the workers never reach. Anything else keeps no pool.
function classicGlue(glue) {
  const text = glue
    .replace(/^export (class|function|async function) /gm, '$1 ')
    .replace(/^export \{[^}\n]*\};?$/m, '')
    .replaceAll('import.meta.url', 'self.location.href');
  return /^\s*(import|export)\b|import\.meta/m.test(text) ? null : text;
}

// Large images and meshes decode on workers running this same module, so a
// map load's assets never hold the game, or a page that shares its thread. The
// engine finds window.__rswOffload and falls back when it is missing. This runs
// wherever the player does, so it uses nothing else in this file.
function decodeWorkers(module, script, count) {
  if (typeof Worker !== 'function' || !(module instanceof WebAssembly.Module) || !script) return null;
  const source = URL.createObjectURL(new Blob([script], {type: 'text/javascript'}));
  const pending = new Map();
  const workers = [];
  let next = 0;
  let idle = 0;
  // A worker's memory stays as large as its largest picture made it (200 MB for one
  // of 4096), so none stays once there is nothing left to decode. The wait is for the
  // engine's next job, which often follows the answer to the last one.
  function rest() {
    clearTimeout(idle);
    if (pending.size) return;
    idle = setTimeout(() => {
      for (const {worker} of workers.splice(0)) worker.terminate();
    }, 10000);
  }
  function stop() {
    clearTimeout(idle);
    if (window.__rswOffload === offload) delete window.__rswOffload;
    for (const {worker} of workers) worker.terminate();
    for (const job of pending.values()) job.reject(new Error('Decode workers stopped'));
    pending.clear();
    URL.revokeObjectURL(source);
  }
  // A job broke this worker, and its engine with it. The next job starts another;
  // those that waited behind it are done by the engine itself.
  function retire(entry) {
    workers.splice(workers.indexOf(entry), 1);
    entry.worker.terminate();
    for (const [id, job] of pending) {
      if (job.entry !== entry) continue;
      pending.delete(id);
      job.reject(new Error('Decode worker stopped'));
    }
  }
  // Each worker holds the engine's memory a second time, so none starts before
  // there is something to decode, and the next only when the others are busy.
  function startWorker() {
    const entry = {worker: new Worker(source, {name: 'preview-decode'}), load: 0, answered: false};
    entry.worker.onmessage = ({data}) => {
      const job = pending.get(data?.id);
      if (!job) return;
      pending.delete(data.id);
      entry.load--;
      const answer = data.result instanceof Uint8Array ? data.result : data.error?.slice(0, 500);
      if (answer !== undefined) {
        entry.answered = true;
        job.resolve(answer);
        rest();
        return;
      }
      job.reject(new Error('Decode worker failed'));
      // One that never decoded anything would be followed by others like it.
      if (!entry.answered) return void stop();
      retire(entry);
      rest();
    };
    // A worker's uncaught error would also reach its creator, where it ends the
    // playtest. Cancel it: the engine decodes in its own thread from here on.
    entry.worker.onerror = event => {
      event.preventDefault();
      stop();
    };
    entry.worker.onmessageerror = stop;
    entry.worker.postMessage({module});
    workers.push(entry);
    return entry;
  }
  async function offload(kind, bytes, args, frames) {
    let entry = workers.reduce((best, each) => (best && best.load <= each.load ? best : each), null);
    if (!entry || (entry.load && workers.length < count)) {
      try {
        entry = startWorker();
      } catch (error) {
        stop();
        throw error;
      }
    }
    clearTimeout(idle);
    const id = ++next;
    const owned = bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength ? bytes : bytes.slice();
    return new Promise((resolve, reject) => {
      pending.set(id, {resolve, reject, entry});
      entry.load++;
      // offload.rs lends shared frames or supplies single-use copies.
      // A stored picture must remain readable after posting a job.
      try {
        const transfer = [owned.buffer];
        if (frames) for (const frame of frames) {
          if (frame.buffer instanceof ArrayBuffer) transfer.push(frame.buffer);
        }
        entry.worker.postMessage({id, kind, bytes: owned, args, frames}, transfer);
      } catch (error) {
        pending.delete(id);
        entry.load--;
        rest();
        reject(error);
      }
    });
  }
  // (the engine keeps fewer pictures waiting beside a single worker: offload.rs `room`)
  offload.workers = count;
  window.__rswOffload = offload;
  return {stop};
}

// Compiles the player from its download or its address. Compiling holds the thread
// that asks, so the player's worker does it for itself
// and shares the module with the decode workers.
async function compilePlayer(source) {
  const response = source instanceof Blob
    ? new Response(source, {headers: {'Content-Type': 'application/wasm'}})
    : await fetch(source);
  if (!response.ok) throw new Error('Player download failed');
  if (/^application\/wasm\b/.test(response.headers.get('Content-Type') ?? '')) {
    return WebAssembly.compileStreaming(response);
  }
  return WebAssembly.compile(await response.arrayBuffer());
}

// Names a worker's script. An opaque frame starts its workers from data: URLs that
// hold the whole script, and every stack frame repeats the script's address: a
// Performance recording wrote 3.7 MB for one setTimeout and held the worker for it.
const named = name => `\n//# sourceURL=${name}.js`;

// Opaque frames start data: workers. They lose the secure page's coarse RAM
// estimate, even when the page itself can read it. Pass just that number to
// each host of a Play client. An unavailable hint stays unavailable.
function deviceMemoryScript() {
  const gib = globalThis.navigator?.deviceMemory;
  return Number.isFinite(gib) && gib > 0 ? `self.__rswDeviceGiB = ${gib};` : '';
}

// The script of the worker that runs the scripts (worker.js).
function simulationWorkerScript(glue) {
  return [glue, deviceMemoryScript(), relayedAudio, gamepadStates, simulationWorker, 'simulationWorker(self);'].join('\n') + named('preview-simulation');
}

// The script of a crew's workers, from the glue of the build that shares memory.
function crewWorkerScript(glue) {
  return [glue, deviceMemoryScript(), relayedAudio, gamepadStates, compilePlayer, simulationWorker, crewWorker, 'crewWorker();'].join('\n');
}

function playerWorkerScript(glue) {
  const simulation = simulationWorkerScript(glue);
  return [glue, deviceMemoryScript(), relayedAudio, gamepadStates, reasonOf, hearPanics, softwareAdapter, sharedSimulation, hardwareAdapter, compilePlayer, decodeWorkers, simulationBridge, installDepthFilters, pipelinesAhead, playerWorker,
    `playerWorker(${JSON.stringify(simulation)});`].join('\n') + named('preview-player');
}

// Runs the player in this page, where loading a place holds it and any page that
// shares its thread. Only for browsers that cannot draw from a worker.
async function framePlayer(canvas, {bindings, wasm, simulation, decoder, decoders, desktop, touch, audio, crew, webgl, on}) {
  installDepthFilters();
  const {default: init, Preview, SimulationWorker} = await bindings();
  const module = await compilePlayer(wasm);
  on.engine(await init({module_or_path: module}));
  const pool = decodeWorkers(module, decoder, decoders);
  // Asset workers yield through the same timer bridge as the full editor.
  window.__rswSleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  let turned = [0, 0];
  window.__rswSetCursorVisible = visible => { canvas.style.cursor = visible ? '' : 'none'; };
  window.__rswTakeLockDelta = () => {
    const delta = turned;
    turned = [0, 0];
    return delta;
  };
  const ended = new AbortController();
  // Of the canvas in use, and the player that draws on it.
  let shown = new AbortController();
  let player;
  const relay = playRelayed(audio, data => bridge.audio(data));
  const haptics = playHaptics(ended.signal);
  window.__rswHaptics = haptics.turn;
  const bridge = simulationBridge(undefined, module, touch, simulation, audio, data => {
    if (data.type === 'audio') relay(data);
    else if (data.type === 'haptics') haptics.turn(data.pad, data.levels);
    else if (data.type === 'hold') audio.hold(data.on);
    else if (data.type === 'fault') {
      if (ended.signal.aborted) return;
      ended.abort();
      void on.fault(data);
    }
    else on[data.type]?.(data);
  }, SimulationWorker, crew ? startCrew : null);
  let stopCrew;
  async function startCrew() {
    const opened = await openCrew(crew, on.crash);
    if (ended.signal.aborted) opened?.stop();
    else stopCrew = opened?.stop;
    return opened?.port;
  }
  const {signal} = ended;
  const pads = gamepadStates();
  forwardGamepads(data => { pads(data.list); bridge.gamepads(data); }, signal);
  const visibility = () => bridge.visible({on: !document.hidden});
  document.addEventListener('visibilitychange', visibility, {signal});
  visibility();
  function stopped(error) {
    if (!signal.aborted) on.crash(reasonOf('player', error));
  }
  // The browser calls this and the player's own drawing in the same animation frame, in
  // either order. If this comes first, send the input as soon as this pose has
  // it. Waiting for the draw to finish adds its whole cost to the scripts' time.
  let owed;
  function ask(time) {
    if (signal.aborted) return;
    // (the loop would end here without a word)
    try {
      Promise.resolve(bridge.frame(time)).catch(stopped);
    } catch (error) {
      stopped(error);
    }
  }
  function posed(canOverlap) {
    if (owed === undefined) return;
    const time = owed;
    owed = undefined;
    if (canOverlap) {
      const send = bridge.duringDraw(time, stopped);
      if (send) return send;
    }
    // A text box, act or other full input pass must finish before controls().
    queueMicrotask(() => ask(time));
  }
  function controls(time) {
    if (signal.aborted) return;
    owed = undefined;
    if (player?.awaits_drawing()) owed = time;
    else ask(time);
    requestAnimationFrame(controls);
  }
  requestAnimationFrame(controls);
  function destroy() {
    ended.abort();
    shown.abort();
    audio.hold?.(false);
    bridge.destroy();
    stopCrew?.();
    pool?.stop();
    player?.destroy();
    player?.free();
  }
  // Starts a player on the canvas. It tells of its own end once, and never of
  // one that was shut down on purpose or did not start.
  async function open() {
    pipelinesAhead();
    const turn = shown = new AbortController();
    const {signal} = turn;
    const next = new Preview();
    const about = {next, renderer: null, shared: false};
    function lose(type, data) {
      if (signal.aborted) return;
      turn.abort();
      if (player !== next) return;
      const kept = bridge.leave(() => {
        player = undefined;
        next.destroy();
        next.free();
      });
      if (!kept) ended.abort();
      else haptics.stop();
      void on[type](data, kept && resume);
    }
    const lost = () => lose('gpuLost', {unseen: document.hidden});
    canvas.addEventListener('webglcontextlost', lost);
    installPointerLock(canvas, (x, y) => { turned = [turned[0] + x, turned[1] + y]; }, signal);
    const hooks = {
      checkAdapter(backend, name, cpu, deviceLost) {
        if (backend === 'webgpu') deviceLost.then(lost, lost);
        if (desktop && !hardwareAdapter(backend, name, cpu, navigator.platform)) {
          on.refused();
          return false;
        }
        about.shared = sharedSimulation(backend, name, cpu);
        about.renderer = backend;
        return true;
      },
      webgl,
      stopped() {
        bridge.stopped();
        audio.stopAll();
        haptics.stop();
        on.stopped();
      },
      drawn: () => bridge.drawn(),
      // (from inside the player's own frame, as `takeover`)
      fault: detail => queueMicrotask(() => lose('fault', {cause: 'drawing', detail})),
      taken: posed,
      missing: id => on.missing({id}),
      output: (lines, cleared) => on.output({lines, cleared}),
      framePresent: polling => polling ? on.rendering() : on.frame({viewport: true}),
      profiling: on => bridge.profile(on),
      profileExport: (file, chrome) => on.profileExport({bytes: file.buffer, chrome}),
      quality: (level, smoothing) => on.quality({level, smoothing}),
      // The player reports from inside its own frame and must return first.
      takeover: () => queueMicrotask(() => bridge.halt('takeover')),
    };
    try {
      await next.start(canvas, hooks, touch);
      if (signal.aborted) throw new Error('The GPU went away while the player started');
    } catch (error) {
      turn.abort();
      next.destroy();
      next.free();
      throw error;
    }
    forwardTouches(canvas, (...finger) => next.touch(...finger), signal);
    return about;
  }
  // The waiting game goes on, on `fresh`.
  async function resume(fresh, given) {
    shown.abort();
    // (one that opened and could not show the game)
    const last = player;
    player = undefined;
    if (last) {
      bridge.leave(() => {
        last.destroy();
        last.free();
      });
    }
    canvas = fresh;
    ({webgl} = given);
    ({next: player} = await open());
    await bridge.rejoin(player, given);
    haptics.start();
  }
  let renderer, shared;
  try {
    ({next: player, renderer, shared} = await open());
    bridge.use(player);
  } catch (error) {
    destroy();
    throw error;
  }
  return {
    renderer,
    layout: shared ? 'page-together' : 'page-apart',
    load: (name, bytes, assetReplies) => bridge.load({name, bytes, assetReplies, shared}),
    useCrew: bridge.useCrew,
    addAssets: async (count, bytes) => bridge.addAssets({count, bytes}),
    async play(restart) {
      haptics.start();
      return bridge.play({restart});
    },
    stop: async () => bridge.stop(),
    quality: async level => bridge.quality({level}),
    observe: bridge.observe,
    act: bridge.act,
    halt: () => bridge.halt('halted'),
    destroy,
  };
}

// Chrome refuses WebGL for about two minutes to a document that was open during
// two GPU crashes. It allows a new document, which Retry makes, at once.
function graphicsBlocked() {
  const probe = document.createElement('canvas');
  let blocked = false;
  probe.addEventListener('webglcontextcreationerror', ({statusMessage}) => { blocked = /blocked/i.test(statusMessage); });
  probe.getContext('webgl2')?.getExtension('WEBGL_lose_context')?.loseContext();
  return blocked;
}

// Until somebody looks at the page.
function inSight() {
  return new Promise(resolve => {
    const look = () => {
      if (document.hidden) return;
      document.removeEventListener('visibilitychange', look);
      resolve();
    };
    document.addEventListener('visibilitychange', look);
    look();
  });
}

// Runs `open` again for as long as a browser takes to bring its GPU process back.
// Until then it refuses every new canvas.
async function afterGpuRestart(open) {
  for (const wait of [500, 1500, 4000]) {
    try {
      return await open();
    } catch (error) {
      if (graphicsBlocked()) throw error;
      await new Promise(resolve => setTimeout(resolve, wait));
    }
  }
  return open();
}

// The fields of an act the game script reads, or null. Everything else is dropped.
function gameAct(value) {
  const {act, ref, text, to, amount} = value ?? {};
  if (!['move-to', 'jump', 'look', 'use', 'press', 'equip', 'type'].includes(act)) return null;
  const point = Array.isArray(to) && to.length === 3 && to.every(Number.isFinite) ? to : undefined;
  if (act === 'move-to' && !point && typeof ref !== 'string') return null;
  return {
    act,
    to: point,
    ref: typeof ref === 'string' ? ref.slice(0, 40) : undefined,
    text: typeof text === 'string' ? text.slice(0, 500) : undefined,
    amount: Number.isFinite(amount) ? Math.max(-360, Math.min(360, amount)) : undefined,
  };
}

// How long a place may take to open again after a fault.
const REOPENING_MS = 90_000;
// How long a game has to run before its earlier faults are forgotten.
const STEADY_MS = 300_000;
const LOST_THE_GAME = 'The graphics device was lost and the running game could not be shown again, so it started from the beginning.';
const LOST_TOO_OFTEN = 'This device took the picture of the game away four times in a row. It may be short of memory: close other tabs and apps, then retry.';
const TOO_LARGE = 'This place needs more memory than the browser gives it on this device. Close other tabs and apps and retry, or open it on a computer.';
const outOfMemory = reason => /^Out of memory/.test(reason?.text ?? '');
const TOO_OFTEN = 'The game stopped four times in a row. This device may be short of memory: close other tabs and apps, then retry.';

// A website can also supply the pinned runtime over a private port in an
// opaque frame. Only the ordinary dedicated host uses window messaging.
async function boot(origin, isolated) {
  const port = isolated?.port;
  const audio = window.__rswAudio;
  // A page that focuses this frame again reaches its body. The next key belongs to the game.
  window.addEventListener('focus', () => focusPlayerCanvas(canvas));
  // Keys let go while another window or frame has the keyboard are never reported.
  window.addEventListener('blur', () => {
    if (document.activeElement === canvas) canvas.blur();
  });
  // The page's mute adds to any mute the game sets. Neither can unmute the other.
  let gameMuted = false;
  let pageMuted = false;
  const setMuted = audio.setMuted.bind(audio);
  audio.setMuted = on => {
    gameMuted = !!on;
    setMuted(gameMuted || pageMuted);
  };
  function post(data, transfer = []) {
    if (port) port.postMessage(data, transfer);
    else window.parent.postMessage(data, origin, transfer);
  }
  let failed = false;
  let loaded = false;
  // Files the first pictures wanted. The player names each file once, and the host listens from `loaded` on.
  const early = [];
  let reportFrames = false;
  window.addEventListener('pagehide', () => {
    fail('The player closed. Retry to reload the preview.');
  }, {once: true});
  function reply(type, message) {
    if (!failed) post({channel, type, message});
  }
  // How this player draws, once one has opened: the page logs it with every fault.
  let drawing;
  // `reason` is what the page logs beside the message (reasonOf).
  function fail(message, reason) {
    if (failed) return;
    status.textContent = message;
    post({channel, type: 'error', message, reason, drawing});
    failed = true;
    audio.close();
  }
  const lostGpu = reason => fail(graphicsBlocked()
    ? 'Your browser paused 3D graphics after the GPU crashed twice. Retry to reopen the place.'
    : 'GPU connection lost. Retry to reload the preview.', reason);
  const crash = reason => fail(outOfMemory(reason) ? TOO_LARGE : `The player stopped: ${(reason?.text ?? 'Unknown error').replace(/\s+/g, ' ').slice(0, 180)}. Retry to start it again.`, reason);
  let notes = 0;
  // Something that did not end the game, for the page's log.
  function note(reason) {
    if (!failed && ++notes <= 5) post({channel, type: 'note', reason, drawing});
  }
  let pictures = 0;
  let underway = () => false;
  // The engine in this page, while the player runs here (wasm-bindgen's exports).
  let engine;
  const engineEnded = () => !!engine?.__instance_terminated &&
    new Int32Array(engine.memory.buffer)[engine.__instance_terminated.value / 4] !== 0;
  // An uncaught error in this window need not be the player's: browsers and extensions
  // run scripts here too, and a script of another origin hides its error's source. So
  // it is what stopped that counts, not who threw. The workers and both frame loops
  // report their own end. This looks whether the engine has ended, or whether the
  // running game shows no picture any more.
  function uncaught(event) {
    const reason = reasonOf('page', event);
    if (engineEnded()) return crash(reason);
    note(reason);
    const before = pictures;
    let left = 8;
    // A browser draws nothing in a hidden page or a frame that is scrolled out of sight.
    let draws = false;
    const look = setInterval(() => {
      if (failed || pictures !== before || !underway()) return clearInterval(look);
      if (draws) left--;
      draws = false;
      requestAnimationFrame(() => { draws = true; });
      if (left) return;
      clearInterval(look);
      crash(reason);
    }, 1000);
  }
  hearPanics();
  window.addEventListener('error', uncaught);
  window.addEventListener('unhandledrejection', uncaught);
  try {
    const bindings = isolated ? isolated.bindings : () => import('./player.js');
    const wasm = isolated ? isolated.wasm : new URL('./player_bg.wasm', import.meta.url).href;
    const source = isolated ? isolated.glue : await fetch(new URL('./player.js', import.meta.url))
      .then(response => (response.ok ? response.text() : null), () => null);
    // Shared memory needs an isolated document: Chat's own address for this
    // frame has it in browsers with Document-Isolation-Policy.
    const request = crossOriginIsolated && crewHands() > 0 && isolated ? isolated.crew : null;
    let pendingCrew, parallel = false;
    const crew = request && (() => pendingCrew ??= request().finally(() => { pendingCrew = undefined; }));
    isolated = undefined;
    const glue = source && classicGlue(source);
    const desktop = location.hash === '#windows' || location.hash === '#desktop';
    const coarse = matchMedia('(pointer: coarse)').matches;
    const touch = touchPrimary(navigator, coarse);
    if (touch) document.body.classList.add('touch');
    // What the game was given, to open the place again if it loses the GPU.
    const given = {place: null, assets: [], playing: null, before: 0, quality: null, webgl: false, losses: 0, since: 0};
    // Not before its first picture: a slow phone may need longer than that to start a big
    // place, and the host ends a start that stays silent.
    underway = () => loaded && given.playing !== null && pictures > given.before;
    // A queue can slow down abruptly when the camera moves. A responsive
    // renderer gets the same recovery time as it would for a lost device.
    // A poll neither counts as a picture nor restarts the recovery clock.
    let waitingForGraphics;
    function resetDelivery() {
      waitingForGraphics = undefined;
    }
    document.addEventListener('visibilitychange', resetDelivery);
    const options = {
      bindings, wasm, desktop, touch, audio, crew,
      simulation: glue && simulationWorkerScript(glue),
      decoder: glue && glue + decodeWorkerBody,
      // Each worker holds its own runtime memory, so phones and small machines get one.
      decoders: coarse || (navigator.hardwareConcurrency ?? 2) < 4 ? 1 : 2,
      script: glue && playerWorkerScript(glue),
      on: {
        crash,
        note,
        // A script created its Actor after loading. Its current VM keeps
        // running while Chat prepares the module for the next fresh Play.
        parallel() {
          parallel = true;
          void crew?.();
        },
        engine: exports => { engine = exports; },
        // `resume` where the scripts and the whole game have outlived the canvas.
        gpuLost: ({unseen, detail}, resume) => recover(resume
          ? 'The graphics device was lost. The game waited for a new picture and went on from there.'
          : 'The graphics device was lost, so the game started again from the beginning.', () => lostGpu(reasonOf('graphics', detail ?? 'The device was lost.')), resume, unseen),
        fault({cause, detail, unseen}, resume) {
          if (cause === 'scripts') return recover(`The scripts stopped unexpectedly, so the game started again from the beginning. ${detail}`, () => crash(reasonOf('scripts', detail)), null, false, true);
          // WebGPU here cannot draw this game. WebGL2 is other code in the browser.
          given.webgl = options.webgl = true;
          return recover(resume
            ? `The graphics device refused the picture. The game waited and went on with WebGL2. ${detail}`
            : `The graphics device refused the picture, so the game started again from the beginning with WebGL2. ${detail}`, () => lostGpu(reasonOf('graphics', detail)), resume, unseen);
        },
        refused: () => fail('Desktop playtests require a hardware GPU. Enable acceleration or download the place.'),
        stopped() {
          given.playing = null;
          reply('stopped');
        },
        missing({id}) {
          if (failed) return;
          if (loaded) post({channel, type: 'missingAsset', id});
          else early.push(id);
        },
        output({lines, cleared}) {
          // At most one message per frame. The page bounds and renders these lines as text only.
          if (!failed && loaded) post({channel, type: 'output', lines, cleared});
        },
        profileExport({bytes, chrome}) {
          // Transfer only the requested capture. The host owns the Save action.
          if (!failed && loaded) post({channel, type: 'profileExport', bytes, chrome}, [bytes]);
        },
        frame({viewport} = {}) {
          pictures++;
          if (viewport) resetDelivery();
          if (reportFrames) reply('frame');
        },
        rendering() {
          if (!reportFrames || document.hidden) return;
          const now = performance.now();
          waitingForGraphics ??= now;
          if (now - waitingForGraphics < REOPENING_MS) reply('frame');
        },
        waiting({on}) { status.textContent = on ? 'The scripts are not answering…' : ''; },
        quality({level, smoothing}) {
          canvas.dataset.renderQuality = level;
          canvas.dataset.antiAliasing = smoothing;
        },
        takeover() { reply('takeover'); },
        // Where an act presses, in this page's pixels, for the host to mark.
        pointing({x, y}) {
          if (!failed) post({channel, type: 'pointing', x, y});
        },
      },
    };
    // A canvas handed to a worker never comes back.
    function freshCanvas() {
      const fresh = canvas.cloneNode();
      canvas.replaceWith(fresh);
      return canvas = fresh;
    }
    const inPage = () => framePlayer(freshCanvas(), options);
    // The player that runs or loads now. `player` promises it once it is ready.
    let current;
    // Ends it at once: what it still owed settles, and its memory is free for the next.
    function giveBack() {
      try {
        current?.destroy();
      } catch {
        // A player without its GPU may not shut down cleanly.
      }
      current = undefined;
    }
    // A full reopen starts the replacement itself. The first player may
    // still settle its Play call when destroyed, or after a Stop or Restart.
    // Only the player and request that still own Play can announce it.
    async function startGame(target, restart) {
      const request = given.playing = {restart};
      const game = await target;
      if (given.playing !== request || current !== game) return;
      await game.play(request.restart);
      if (given.playing === request && current === game) reply('playing');
    }
    let tries = 0;
    // A waiting game could not be shown again, and started from the beginning.
    let unsaved = false;
    // Gives the waiting game a new canvas. `resume` is the player's own.
    // Where that fails, the place opens again instead.
    async function redraw(resume) {
      const same = current;
      const focused = document.hasFocus();
      const turn = ++tries;
      await inSight();
      if (turn !== tries) return player;
      try {
        await afterGpuRestart(async () => {
          if (turn === tries) await resume(freshCanvas(), given);
        });
      } catch {
        if (turn !== tries) return player;
        unsaved = true;
        audio.stopAll();
        reply('reopening');
        return reopen();
      }
      if (turn !== tries) return player;
      if (focused) focusPlayerCanvas(canvas);
      return same;
    }
    async function reopen() {
      resetDelivery();
      const focused = document.hasFocus() && document.activeElement !== document.body;
      const turn = ++tries;
      giveBack();
      // A phone takes the GPU from a page nobody sees, and would take the next one too.
      await inSight();
      if (turn !== tries) return player;
      try {
        const next = await afterGpuRestart(inPage);
        if (turn !== tries) {
          next.destroy();
          return player;
        }
        current = next;
        if (given.place) {
          const {name, bytes, assetReplies} = given.place;
          await next.load(name, await bytes.arrayBuffer(), assetReplies);
        }
        for (const {count, bytes} of given.assets) await next.addAssets(count, await bytes.arrayBuffer());
        if (given.quality !== null) await next.quality(given.quality);
        if (given.playing) await startGame(next, false);
        // This one may have ended meanwhile too. Then the one after it counts.
        if (turn !== tries) return player;
        if (focused) focusPlayerCanvas(canvas);
        return next;
      } catch (error) {
        if (turn !== tries) return player;
        throw error;
      }
    }
    // Starts the place again. `why` goes to the Output the new game has cleared.
    // With `resume` only the picture is made again.
    async function recover(why, giveUp, resume = null, unseen = false, scripts = false) {
      // A game that ends again within STEADY_MS of each start gets the message
      // instead of a fourth try. The start itself does not count: a slow phone
      // may need a minute for it, and would go on for ever.
      // Nor does an end while nobody looked: that was the phone, not the game.
      // A page that slept hears of it (`unseen`) once somebody looks again.
      const now = performance.now();
      if (!document.hidden && !unseen) given.losses = given.since && now - given.since >= STEADY_MS ? 1 : given.losses + 1;
      given.since = 0;
      if (failed || !player) return giveUp();
      if (given.losses > 3) {
        fail(scripts ? TOO_OFTEN : LOST_TOO_OFTEN, reasonOf(scripts ? 'scripts' : 'graphics', why));
        return giveBack();
      }
      if (!resume) audio.stopAll();
      status.textContent = !given.playing ? 'Reopening the place…'
        : resume ? 'The game is paused while its picture comes back…'
          : 'The game stopped and starts again from the beginning…';
      // A waiting game is still the one the host plays: only the line above tells of it.
      if (!resume) reply('reopening');
      unsaved = false;
      const attempt = resume ? redraw(resume) : reopen();
      player = attempt;
      // The host takes 12 s without a frame for a dead player, and loading again may take longer.
      let until = now + REOPENING_MS;
      const alive = setInterval(() => {
        if (document.hidden) until = performance.now() + REOPENING_MS;
        if (performance.now() < until) options.on.frame();
      }, 2000);
      try {
        const next = await attempt;
        if (failed) giveBack();
        else if (player === attempt) {
          given.since = performance.now();
          status.textContent = '';
          if (given.webgl) drawing = {...drawing, graphics: 'webgl2'};
          const kept = resume && !unsaved;
          post({channel, type: 'output', lines: [kept ? ['warn', why] : ['error', unsaved ? LOST_THE_GAME : why]], cleared: false});
        }
      } catch {
        if (player === attempt) giveUp();
      } finally {
        clearInterval(alive);
      }
    }
    let player;
    player = await backgroundPlayer(canvas, options);
    if (failed) return player?.destroy();
    player ??= await inPage();
    current = player;
    drawing = {graphics: player.renderer, layout: player.layout};
    if (desktop && !player.renderer) {
      player.destroy();
      return fail('Could not verify GPU acceleration. Download the place to open it in Studio.');
    }
    window.addEventListener('pagehide', () => {
      port?.close();
      giveBack();
    }, {once: true});
    let opened = false;
    (port ?? window).addEventListener('message', async event => {
      if (failed || (port ? event.data?.channel !== channel : !fromParent(event, origin))) return;
      const {data} = event;
      try {
        if (data.type === 'load') {
          if (opened) return fail('Open a new preview for another file.');
          if (!boundedPlace(data)) return fail(`Choose a valid Roblox place or model up to ${PACKAGE_BYTES >> 20} MiB.`);
          opened = true;
          reportFrames = data.frames === true;
          const assetReplies = data.assetReplies === true;
          given.place = {name: data.name, bytes: new Blob([data.bytes]), assetReplies};
          await (await player).load(data.name, data.bytes, assetReplies);
          // A player that went away meanwhile has another one load the place.
          for (let next; next !== player;) await (next = player);
          loaded = true;
          if (!failed) status.textContent = '';
          reply('loaded');
          for (const id of early.splice(0)) post({channel, type: 'missingAsset', id});
        } else if (opened && data.type === 'addAssets') {
          if (!(data.bytes instanceof ArrayBuffer) || data.bytes.byteLength > PACKAGE_BYTES ||
              !Number.isInteger(data.count) || data.count < 1 || data.count > data.bytes.byteLength / MIN_RECORD) {
            return reply('assetsRejected');
          }
          try {
            given.assets.push({count: data.count, bytes: new Blob([data.bytes])});
            await (await player).addAssets(data.count, data.bytes);
          } catch {
            return reply('assetsRejected');
          }
          reply('assetsAdded');
        } else if (opened && (data.type === 'play' || data.type === 'restart')) {
          if (parallel && (!given.playing || data.type === 'restart')) {
            // Serialize later asset deliveries behind this snapshot. The
            // renderer has the assets already. Only the simulation changes.
            const input = {place: given.place, assets: given.assets.slice()};
            player = Promise.resolve(player).then(async current => {
              if (await current.useCrew(input)) parallel = false;
              return current;
            });
          }
          given.before = pictures;
          resetDelivery();
          await startGame(player, data.type === 'restart');
        } else if (data.type === 'mute') {
          pageMuted = data.muted === true;
          setMuted(gameMuted || pageMuted);
        } else if (data.type === 'quality') {
          // Graphics quality 1 (lowest) to 21 (highest); scripts read it as SavedQualityLevel.
          if (!Number.isInteger(data.level) || data.level < 1 || data.level > 21) return;
          given.quality = data.level;
          await (await player).quality(data.level);
        } else if (opened && data.type === 'observe' && Number.isSafeInteger(data.id)) {
          const value = await (await player).observe().catch(() => null);
          if (!failed) post({channel, type: 'observation', id: data.id, value});
        } else if (opened && data.type === 'act' && Number.isSafeInteger(data.id)) {
          const action = gameAct(data.action);
          const result = action ? await (await player).act(action) : {ok: false, say: 'The game cannot do that.', ended: 'done'};
          if (!failed) post({channel, type: 'acted', id: data.id, ...result});
        } else if (opened && data.type === 'halt') {
          (await player).halt();
        } else if (opened && data.type === 'stop') {
          given.playing = null;
          await (await player).stop();
          reply('stopped');
        }
      } catch (error) {
        const reason = reasonOf('player', error);
        fail(typeof error === 'string' ? error.slice(0, 200) : outOfMemory(reason) ? TOO_LARGE : 'The preview could not run this file.', reason);
      }
    });
    status.textContent = 'Waiting for a place or model…';
    if (!failed) post({channel, type: 'ready', renderer: desktop ? player.renderer : undefined, frames: true, assetUpdates: true, assetReplies: true, output: true, mute: true, quality: true, control: true, guarded: true, packageBytes: PACKAGE_BYTES});
  } catch (error) {
    fail(graphicsBlocked()
      ? 'Your browser still pauses 3D graphics after the GPU crashed. Wait two minutes, then retry.'
      : 'Could not start the preview. Check WebGPU or WebGL2 support.', reasonOf('start', error));
  }
}
// A page that supplies the runtime itself names its key (isolated.js).
if (location.protocol !== 'blob:' && !/^#[0-9a-f-]{36}$/.test(location.hash)) {
  const origin = embeddingOrigin();
  if (origin && origin !== location.origin) void boot(origin);
  else status.textContent = 'Open this preview from Nexa.';
}
