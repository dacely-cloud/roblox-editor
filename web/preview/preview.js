// Nexa's offline host for Rustudio. Serve only these static assets on this origin.
const channel = 'nexa.roblox.preview.v1';
const canvas = document.getElementById('rustudio_canvas');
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
function documentView(bytes) {
  const view = new DataView(bytes);
  // NEXAPAK1
  if (view.byteLength < 8 || view.getUint32(0) !== 0x4e455841 || view.getUint32(4) !== 0x50414b31) return view;
  if (view.byteLength < 16) return null;
  const length = view.getUint32(8, true);
  const count = view.getUint32(12, true);
  if (!length || !count || count > 128) return null;
  let offset = 16 + length;
  const ids = new Set();
  for (let i = 0; i < count; ++i) {
    if (offset + 12 > view.byteLength) return null;
    const id = view.getBigUint64(offset, true);
    const size = view.getUint32(offset + 8, true);
    if (!id || id > 0x7fffffffffffffffn || ids.has(id) || !size || size > 8 * 1024 * 1024) return null;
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
      !(bytes instanceof ArrayBuffer) || !bytes.byteLength || bytes.byteLength > 32 * 1024 * 1024) {
    return false;
  }
  const view = documentView(bytes);
  if (!view) return false;
  if (view.byteLength < 8 || view.getUint32(0) !== 0x3c726f62 || view.getUint32(4) !== 0x6c6f7821) {
    const prefix = new TextDecoder().decode(new Uint8Array(bytes, view.byteOffset, Math.min(1024, view.byteLength)));
    return /^\s*(?:<\?xml\s|<roblox[\s>])/.test(prefix);
  }
  if (view.byteLength < 32 || view.getUint32(16, true) > 8192 || view.getUint32(20, true) > 200000) {
    return false;
  }
  let expanded = 0;
  for (let offset = 32; offset + 16 <= view.byteLength;) {
    const compressed = view.getUint32(offset + 4, true);
    const length = view.getUint32(offset + 8, true);
    expanded += length;
    if ((compressed && compressed < 4) || expanded > 128 * 1024 * 1024) return false;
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

function installPointerLock() {
  let wanted = false;
  let dx = 0;
  let dy = 0;
  async function requestLock() {
    if (!wanted || document.pointerLockElement === canvas) return;
    try {
      await canvas.requestPointerLock();
    } catch {
      // User activation may be required. Retry only on the next canvas click.
    }
  }
  window.__rswSetPointerLock = (on) => {
    wanted = on;
    if (on) void requestLock();
    else if (document.pointerLockElement === canvas) document.exitPointerLock();
  };
  window.__rswSetCursorVisible = (visible) => { canvas.style.cursor = visible ? '' : 'none'; };
  window.__rswTakeLockDelta = () => {
    const result = [dx, dy];
    dx = dy = 0;
    return result;
  };
  canvas.addEventListener('pointerdown', requestLock);
  document.addEventListener('pointerlockchange', () => { dx = dy = 0; });
  document.addEventListener('mousemove', (event) => {
    if (document.pointerLockElement === canvas) {
      dx += event.movementX;
      dy += event.movementY;
    }
  }, true);
}

function fromParent(event, origin) {
  return event.source === window.parent && event.origin === origin && event.data?.channel === channel;
}

// Desktop uses the GPU selected by wgpu for this canvas. WebGPU reports
// fallback adapters through DeviceType::Cpu. WebGL also needs a renderer
// check because some drivers label software contexts as "Other".
function hardwareAdapter(backend, name, cpu, platform) {
  if (cpu !== false || typeof name !== 'string') return false;
  if (/swiftshader|llvmpipe|softpipe|swrast|software|basic render|\bwarp\b|lavapipe|\bcpu\b/i.test(name)) return false;
  // WebKitGTK may mask llvmpipe as "Apple GPU" even with the major
  // performance caveat flag. An Apple label on Linux is not GPU evidence.
  if (/apple/i.test(name) && !/^Mac/.test(platform)) return false;
  if (backend === 'webgpu') return true;
  return backend === 'webgl2' &&
    /nvidia|geforce|quadro|tesla|intel|amd|radeon|apple|adreno|mali|powervr|vivante|broadcom|v3d/i.test(name);
}

// The worker half of decodeWorkers, appended to the wasm-bindgen glue. It loads
// the frame's compiled module and only ever decodes. A decode error resolves
// with its message; anything else rejects and the engine decodes in the frame.
const decodeWorkerBody = `
let ready;
self.onmessage = async ({data}) => {
  if (data.module) {
    ready = __wbg_init({module_or_path: data.module});
    return;
  }
  try {
    await ready;
    const result = decode_asset(data.kind, data.bytes, data.args);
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
// map load's assets never hold the frame or a page that shares its thread.
// The engine finds window.__rswOffload and falls back when it is missing.
function decodeWorkers(module, glue) {
  const script = glue && classicGlue(glue);
  if (typeof Worker !== 'function' || !(module instanceof WebAssembly.Module) || !script) return null;
  const source = URL.createObjectURL(new Blob([script, decodeWorkerBody], {type: 'text/javascript'}));
  const pending = new Map();
  const workers = [];
  let next = 0;
  function stop() {
    if (window.__rswOffload === offload) delete window.__rswOffload;
    for (const {worker} of workers) worker.terminate();
    for (const job of pending.values()) job.reject(new Error('Decode workers stopped'));
    pending.clear();
    URL.revokeObjectURL(source);
  }
  try {
    // Each worker holds its own runtime memory, so phones and small machines get one.
    const small = matchMedia('(pointer: coarse)').matches || (navigator.hardwareConcurrency ?? 2) < 4;
    const count = small ? 1 : 2;
    for (let i = 0; i < count; ++i) {
      const entry = {worker: new Worker(source, {name: 'rustudio-decode'}), load: 0};
      entry.worker.onmessage = ({data}) => {
        const job = pending.get(data?.id);
        if (!job) return;
        pending.delete(data.id);
        entry.load--;
        if (data.result instanceof Uint8Array) job.resolve(data.result);
        else if (typeof data.error === 'string') job.resolve(data.error.slice(0, 500));
        else job.reject(new Error('Decode worker failed'));
      };
      // A worker's uncaught error would also reach this page, where it ends the
      // playtest. Cancel it: the engine decodes in the frame from here on.
      entry.worker.onerror = event => {
        event.preventDefault();
        stop();
      };
      entry.worker.onmessageerror = stop;
      entry.worker.postMessage({module});
      workers.push(entry);
    }
  } catch {
    stop();
    return null;
  }
  function offload(kind, bytes, args) {
    const entry = workers.reduce((best, each) => (each.load < best.load ? each : best));
    const id = ++next;
    const owned = bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength ? bytes : bytes.slice();
    return new Promise((resolve, reject) => {
      pending.set(id, {resolve, reject});
      entry.load++;
      entry.worker.postMessage({id, kind, bytes: owned, args}, [owned.buffer]);
    });
  }
  window.__rswOffload = offload;
  return {stop};
}

// Compile once in the frame so the decode workers share the same module.
async function compilePlayer(source) {
  const response = await source;
  if (!response.ok) throw new Error('Player download failed');
  if (/^application\/wasm\b/.test(response.headers.get('Content-Type') ?? '')) {
    return WebAssembly.compileStreaming(response);
  }
  return WebAssembly.compile(await response.arrayBuffer());
}

// A website can also supply the pinned runtime over a private port in an
// opaque frame. Only the ordinary dedicated host uses window messaging.
async function boot(origin, isolated) {
  const port = isolated?.port;
  // Cross-origin frames may need their own activation after the host's Play click.
  const audio = window.__rswAudio;
  const enable = document.createElement('button');
  enable.hidden = true;
  enable.textContent = 'Enable sound';
  enable.addEventListener('click', () => {
    audio.resumeContext();
    canvas.focus();
  });
  document.body.append(enable);
  window.__rswAudioState = (state, voices) => {
    enable.hidden = !voices || state !== 'suspended';
  };
  // The page's mute adds to any mute the game sets. Neither can unmute the other.
  let gameMuted = false;
  let pageMuted = false;
  const setMuted = audio.setMuted.bind(audio);
  audio.setMuted = on => {
    gameMuted = !!on;
    setMuted(gameMuted || pageMuted);
  };
  function post(data) {
    if (port) port.postMessage(data);
    else window.parent.postMessage(data, origin);
  }
  let failed = false;
  let loaded = false;
  let reportFrames = false;
  window.addEventListener('pagehide', () => {
    fail('The player closed. Retry to reload the preview.');
  }, {once: true});
  function reply(type, message) {
    if (!failed) post({channel, type, message});
  }
  function fail(message) {
    if (failed) return;
    status.textContent = message;
    reply('error', message);
    failed = true;
    audio.close();
  }
  const crash = () => fail('Playtest interrupted. Reopen the preview to retry.');
  window.addEventListener('error', crash);
  window.addEventListener('unhandledrejection', crash);
  try {
    // Asset workers yield through the same timer bridge as the full editor.
    window.__rswSleep = ms => new Promise(resolve => setTimeout(resolve, ms));
    const {default: init, Preview} = isolated?.bindings ?? await import('./player.js');
    const module = await compilePlayer(isolated ? isolated.module : fetch(new URL('./player_bg.wasm', import.meta.url)));
    const glue = isolated ? isolated.glue : await fetch(new URL('./player.js', import.meta.url))
      .then(response => (response.ok ? response.text() : null), () => null);
    isolated = undefined;
    await init({module_or_path: module});
    const decoders = decodeWorkers(module, glue);
    window.addEventListener('pagehide', () => decoders?.stop(), {once: true});
    installPointerLock();
    const player = new Preview();
    const desktop = location.hash === '#windows' || location.hash === '#desktop';
    let renderer;
    const gpuLost = () => fail('GPU connection lost. Retry to reload the preview.');
    canvas.addEventListener('webglcontextlost', gpuLost, {once: true});
    const touch = touchPrimary(navigator, matchMedia('(pointer: coarse)').matches);
    if (touch) document.body.classList.add('touch');
    await player.start(canvas, () => {
      audio.stopAll();
      reply('stopped');
    }, (backend, name, cpu, deviceLost) => {
      if (backend === 'webgpu') deviceLost.then(gpuLost, gpuLost);
      if (!desktop) return true;
      if (!hardwareAdapter(backend, name, cpu, navigator.platform)) {
        fail('Desktop playtests require a hardware GPU. Enable acceleration or download the place.');
        return false;
      }
      renderer = backend;
      return true;
    }, id => {
      if (!failed && loaded) post({channel, type: 'missingAsset', id});
    }, (lines, cleared) => {
      // At most one message per frame. The page bounds and renders these lines as text only.
      if (!failed && loaded) post({channel, type: 'output', lines, cleared});
    }, touch, () => {
      if (reportFrames) reply('frame');
    });
    if (desktop && !renderer) {
      player.destroy();
      player.free();
      return fail('Could not verify GPU acceleration. Download the place to open it in Studio.');
    }
    window.addEventListener('pagehide', () => {
      player.destroy();
      player.free();
      port?.close();
    }, {once: true});
    (port ?? window).addEventListener('message', event => {
      if (failed || (port ? event.data?.channel !== channel : !fromParent(event, origin))) return;
      const {data} = event;
      try {
        if (data.type === 'load') {
          if (loaded) return fail('Open a new preview for another file.');
          if (!boundedPlace(data)) return fail('Choose a valid Roblox place or model up to 32 MiB.');
          player.load(data.name, new Uint8Array(data.bytes), data.assetReplies === true);
          loaded = true;
          reportFrames = data.frames === true;
          status.textContent = '';
          reply('loaded');
        } else if (loaded && data.type === 'addAssets') {
          if (!(data.bytes instanceof ArrayBuffer) || data.bytes.byteLength > 32 * 1024 * 1024 ||
              !Number.isInteger(data.count) || data.count < 1 || data.count > 128) {
            return reply('assetsRejected');
          }
          try {
            player.add_assets(data.count, new Uint8Array(data.bytes));
          } catch {
            return reply('assetsRejected');
          }
          // The parent toolbar took keyboard focus. Restore the input target
          // before acknowledging so the next key goes to the game.
          canvas.focus({preventScroll: true});
          reply('assetsAdded');
        } else if (loaded && (data.type === 'play' || data.type === 'restart')) {
          if (data.type === 'restart') audio.stopAll();
          player.play(data.type === 'restart');
          canvas.focus();
          reply('playing');
        } else if (data.type === 'mute') {
          pageMuted = data.muted === true;
          setMuted(gameMuted || pageMuted);
        } else if (loaded && data.type === 'stop') {
          player.stop();
          audio.stopAll();
          reply('stopped');
        }
      } catch (error) {
        fail(typeof error === 'string' ? error.slice(0, 200) : 'Rustudio could not run this file.');
      }
    });
    status.textContent = 'Waiting for a place or model…';
    if (!failed) post({channel, type: 'ready', renderer, frames: true, assetUpdates: true, assetReplies: true, output: true, mute: true});
  } catch {
    fail('Could not start Rustudio. Check WebGPU or WebGL2 support.');
  }
}
if (location.protocol !== 'blob:') {
  const origin = embeddingOrigin();
  if (origin && origin !== location.origin) void boot(origin);
  else status.textContent = 'Open this preview from Nexa.';
}
