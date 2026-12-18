// What runs inside the player's worker. The page turns these functions into the
// worker's script, after the wasm-bindgen glue (page.js workerPlayer), so they
// may use the glue, each other and what they are passed, but nothing else here.

// Sound for a worker, which has no Web Audio. It has the methods of audio.js
// that the engine calls. Changes go to the page in one message per frame.
// Questions are answered here from the page's last report.
function relayedAudio(post) {
  const voices = new Map();
  const levels = new Map();
  const durations = new Map();
  const loops = new Map();
  let finished = [];
  let calls = [];
  let moved = [];
  let sent = 0;
  let running = false;
  const clock = () => performance.timeOrigin + performance.now();
  function flush() {
    post({type: 'audio', seq: sent, calls}, moved);
    calls = [];
    moved = [];
  }
  function send(...call) {
    if (!calls.length) queueMicrotask(flush);
    calls.push(call);
    return ++sent;
  }
  function position(voice) {
    if (!voice.playing || !running) return voice.position;
    const now = voice.position + Math.max(0, clock() - voice.at) / 1000 * voice.speed;
    const length = durations.get(voice.hash) ?? Infinity;
    return voice.looped ? now % length : Math.min(now, length);
  }
  function place(voice, at) {
    voice.position = at;
    voice.at = clock();
  }
  return {
    play(key, bytes, hash, volume, speed, looped, start, ...region) {
      if (!voices.has(key) && voices.size >= 128) return;
      // The page forgets a sound's level when it ends, perhaps before this hears of it.
      const level = levels.get(key);
      if (level) send('configure', key, ...level);
      moved.push(bytes.buffer);
      const seq = send('play', key, bytes, hash, volume, speed, looped, start, ...region);
      voices.set(key, {born: seq, seq, hash, volume, speed, looped, playing: true, paused: false, position: start, at: clock()});
    },
    configure(key, gain, pan) {
      const level = levels.get(key);
      if (level && level[0] === gain && level[1] === pan) return;
      levels.set(key, [gain, pan]);
      send('configure', key, gain, pan);
    },
    seek(key, at) {
      const voice = voices.get(key);
      if (!voice) return false;
      place(voice, at);
      voice.seq = send('seek', key, at);
      return true;
    },
    pause(key) {
      const voice = voices.get(key);
      if (!voice || voice.paused) return;
      place(voice, position(voice));
      voice.paused = true;
      voice.playing = false;
      voice.seq = send('pause', key);
    },
    resume(key) {
      const voice = voices.get(key);
      if (!voice?.paused) return;
      place(voice, voice.position);
      voice.paused = false;
      voice.playing = true;
      voice.seq = send('resume', key);
    },
    stop(key) {
      const known = voices.delete(key);
      if (levels.delete(key) || known) send('stop', key);
    },
    stopAll() {
      voices.clear();
      levels.clear();
      loops.clear();
      finished = [];
      send('stopAll');
    },
    setVolume(key, volume) {
      const voice = voices.get(key);
      if (!voice || voice.volume === volume) return;
      voice.volume = volume;
      send('setVolume', key, volume);
    },
    setSpeed(key, speed) {
      const voice = voices.get(key);
      if (!voice || voice.speed === speed) return;
      place(voice, position(voice));
      voice.speed = speed;
      voice.seq = send('setSpeed', key, speed);
    },
    setLooped(key, looped) {
      const voice = voices.get(key);
      if (!voice || voice.looped === looped) return;
      voice.looped = looped;
      send('setLooped', key, looped);
    },
    setMaster(volume) { send('setMaster', volume); },
    setStudioMain(volume) { send('setStudioMain', volume); },
    setMuted(on) { send('setMuted', on); },
    durationForHash: hash => durations.get(hash) ?? -1,
    isPlaying: key => voices.get(key)?.playing ?? false,
    position: key => (voices.has(key) ? position(voices.get(key)) : 0),
    playingCount: () => Array.from(voices.values()).filter(voice => voice.playing).length,
    pollFinished: () => finished.splice(0),
    pollLooped() {
      const counts = [...loops];
      loops.clear();
      return counts;
    },
    // The page's report. It cannot speak for changes it had not received yet.
    update(report) {
      running = report.running;
      for (const [hash, seconds] of report.durations) durations.set(hash, seconds);
      const known = key => voices.get(key)?.born <= report.seq;
      finished.push(...report.finished.filter(known));
      for (const [key, count] of report.loops) if (known(key)) loops.set(key, (loops.get(key) ?? 0) + count);
      const heard = new Set();
      for (const [key, playing, at] of report.voices) {
        heard.add(key);
        const voice = voices.get(key);
        if (voice?.seq <= report.seq) Object.assign(voice, {playing, position: at, at: report.at});
      }
      for (const key of voices.keys()) {
        if (heard.has(key) || !known(key)) continue;
        voices.delete(key);
        levels.delete(key);
      }
    },
  };
}

// Runs the player on a canvas the page transfers. Every message has a type.
// Those with an id are answered by a "done" message with the same id.
function playerWorker() {
  const post = (data, transfer = []) => self.postMessage(data, transfer);
  // The engine looks for the page's hooks on the window, and web_sys checks its class.
  self.window = self;
  self.Window = self.DedicatedWorkerGlobalScope;
  const audio = relayedAudio(post);
  self.__rswAudio = audio;
  self.__rswSleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  self.__rswSetPointerLock = on => post({type: 'lock', on});
  let turned = [0, 0];
  self.__rswTakeLockDelta = () => {
    const delta = turned;
    turned = [0, 0];
    return delta;
  };
  let pads = [];
  Object.defineProperty(navigator, 'getGamepads', {value: () => pads});
  self.addEventListener('unhandledrejection', () => post({type: 'crash'}));

  let player;
  let visible = true;
  let scheduled = false;
  function draw() {
    scheduled = false;
    if (!visible) return;
    player.tick();
    schedule();
  }
  function schedule() {
    if (scheduled || !player) return;
    scheduled = true;
    requestAnimationFrame(draw);
  }
  const input = new Set(['resize', 'focus', 'pointer_moved', 'pointer_button', 'pointer_gone',
    'wheel', 'zoom', 'touch', 'key', 'text', 'erase', 'compose', 'commit', 'paste', 'copy', 'cut']);
  const actions = {
    async start({canvas, wasm, decoder, decoders, desktop, search, touch}) {
      const lost = detail => post({type: 'gpuLost', detail});
      canvas.addEventListener('webglcontextlost', event => lost('WebGL ' + event.statusMessage), {once: true});
      const module = await compilePlayer(wasm);
      await __wbg_init({module_or_path: module});
      decodeWorkers(module, decoder, decoders);
      let renderer;
      player = await WorkerPreview.open(canvas, {
        checkAdapter(backend, name, cpu, deviceLost) {
          if (backend === 'webgpu') deviceLost.then(info => lost(`WebGPU ${info.reason} ${info.message}`), () => lost('WebGPU'));
          // The page checks again in its own player before it refuses the playtest.
          if (desktop && !hardwareAdapter(backend, name, cpu, navigator.platform)) return false;
          renderer = backend;
          return true;
        },
        stopped() {
          audio.stopAll();
          post({type: 'stopped'});
        },
        missing: id => post({type: 'missing', id}),
        output: (lines, cleared) => post({type: 'output', lines, cleared}),
        framePresent: () => post({type: 'frame'}),
        quality: (level, smoothing) => post({type: 'quality', level, smoothing}),
        cursor: name => post({type: 'cursor', name}),
        copy: text => post({type: 'copy', text}),
        typing: (place, another) => post({type: 'typing', place, another}),
      }, search, touch);
      schedule();
      return renderer;
    },
    load({name, bytes, assetReplies}) { player.load(name, new Uint8Array(bytes), assetReplies); },
    addAssets({count, bytes}) { player.add_assets(count, new Uint8Array(bytes)); },
    play({restart}) {
      if (restart) audio.stopAll();
      player.play(restart);
    },
    stop() {
      player.stop();
      audio.stopAll();
    },
    quality({level}) { player.set_quality(level); },
    input({name, args}) { if (input.has(name)) player[name](...args); },
    turn({x, y}) { turned = [turned[0] + x, turned[1] + y]; },
    unlocked() { turned = [0, 0]; },
    audio({report}) { audio.update(report); },
    gamepads({list}) { pads = list; },
    visible({on}) {
      visible = on;
      schedule();
    },
  };
  self.onmessage = async ({data}) => {
    if (!Object.hasOwn(actions, data.type)) return;
    if (data.id === undefined) return void actions[data.type](data);
    try {
      post({type: 'done', id: data.id, result: await actions[data.type](data)});
    } catch (error) {
      post({type: 'done', id: data.id, failed: true, error: typeof error === 'string' ? error : null});
    }
  };
  // Say first whether this browser can draw from a worker. The page keeps its canvas if not.
  function canDraw() {
    if (typeof requestAnimationFrame !== 'function' || typeof OffscreenCanvas !== 'function') return false;
    const probe = new OffscreenCanvas(1, 1).getContext('webgl2');
    probe?.getExtension('WEBGL_lose_context')?.loseContext();
    return !!probe || !!navigator.gpu;
  }
  post({type: 'alive', supported: canDraw(), gpu: !!navigator.gpu});
}
