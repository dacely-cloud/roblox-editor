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
  let decoded = [];
  // The Audio* graph's queue at the page: when it was reported and the frames sent since.
  let graph = null;
  let graphSent = 0;
  // This clock stands still with the game: `missed` is what it has left out.
  let held = null, missed = 0;
  const now = () => performance.timeOrigin + performance.now();
  const clock = () => (held ?? now()) - missed;
  // A time in the page's report, on this clock.
  const told = at => Math.min(at - missed, clock());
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
    const reached = voice.position + Math.max(0, clock() - voice.at) / 1000 * voice.speed;
    const length = durations.get(voice.hash) ?? Infinity;
    return voice.looped ? reached % length : Math.min(reached, length);
  }
  function place(voice, at) {
    voice.position = at;
    voice.at = clock();
  }
  return {
    play(key, bytes, hash, volume, speed, looped, start, ...region) {
      // The page forgets a sound's level when it ends, perhaps before this hears of it.
      const level = levels.get(key);
      if (level) send('configure', key, level);
      moved.push(bytes.buffer);
      const seq = send('play', key, bytes, hash, volume, speed, looped, start, ...region);
      voices.set(key, {born: seq, seq, hash, volume, speed, looped, playing: true, paused: false, position: start, at: clock()});
    },
    configure(key, level) {
      if (levels.get(key) === level) return;
      levels.set(key, level);
      send('configure', key, level);
    },
    setRoom(...room) { send('setRoom', ...room); },
    graphQueued() {
      if (!graph) {
        graph = {queued: null};
        send('graphQueued');
      }
      if (graph.queued === null) return null;
      return graph.queued - (clock() - graph.at) * 48 + graphSent - graph.frames;
    },
    graph(samples) {
      graphSent += samples.length >> 1;
      moved.push(samples.buffer);
      send('graph', samples);
    },
    decode(id, bytes) {
      moved.push(bytes.buffer);
      send('decode', id, bytes);
    },
    takeDecoded: () => decoded.splice(0),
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
    cut(key) {
      const known = voices.delete(key);
      if (levels.delete(key) || known) send('cut', key);
    },
    stopAll() {
      voices.clear();
      levels.clear();
      loops.clear();
      finished = [];
      decoded = [];
      graph = null;
      graphSent = 0;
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
    // The game stands still or goes on. The page does the same to what sounds.
    hold(on, since = now()) {
      if (on) held ??= since;
      else if (held !== null) {
        missed += now() - held;
        held = null;
      }
    },
    // The page's report. It cannot speak for changes it had not received yet.
    update(report) {
      running = report.running;
      decoded.push(...report.decoded);
      if (graph && report.graph) {
        const [frames, queued] = report.graph;
        // A report from before the last Stop counts another game's frames.
        if (frames <= graphSent) graph = {frames, queued, at: told(report.at)};
      }
      for (const [hash, seconds] of report.durations) durations.set(hash, seconds);
      const known = key => voices.get(key)?.born <= report.seq;
      finished.push(...report.finished.filter(known));
      for (const [key, count] of report.loops) if (known(key)) loops.set(key, (loops.get(key) ?? 0) + count);
      const heard = new Set();
      for (const [key, playing, at] of report.voices) {
        heard.add(key);
        const voice = voices.get(key);
        if (voice?.seq <= report.seq) Object.assign(voice, {playing, position: at, at: told(report.at)});
      }
      for (const key of voices.keys()) {
        if (heard.has(key) || !known(key)) continue;
        voices.delete(key);
        levels.delete(key);
      }
    },
  };
}

// What was thrown, for the message on the page and for its log: `from` says which part
// of the player heard it. Addresses are cut to the file's name, since they can hold a
// whole script or name the page somebody looks at. The page leaves out names and ids
// and cuts to size after that, so this says more than it keeps.
function reasonOf(from, thrown) {
  if (thrown?.from) return thrown;
  const plain = (text, most) => String(text ?? '').slice(0, 20_000)
    .replace(/\b(?:data|blob|https?|file|[a-z]+-extension):[^\s)'"]*/g, address => {
      const place = /(?::\d+){1,2}$/.exec(address)?.[0] ?? '';
      const name = address.startsWith('data:') ? 'data' : address.slice(0, address.length - place.length).split(/[?#]/)[0].split('/').pop();
      // (an extension's script is worth knowing as one)
      return (/^[a-z]+-extension:/.test(address) ? 'extension/' : '') + name.slice(0, 60) + place;
    }).slice(0, most);
  // (a worker's error arrives here as an event with its words alone)
  const told = typeof thrown?.type === 'string';
  const error = thrown?.error ?? thrown?.reason ?? (told ? thrown.message : thrown);
  const text = (error?.message ? `${error.name ?? 'Error'}: ${error.message}`
    : (typeof error === 'string' && error) || 'Unknown error').replace(/^Uncaught /, '');
  const file = thrown?.filename ? `${thrown.filename}:${thrown.lineno}:${thrown.colno}` : '';
  // A panic traps as "unreachable". What it said went to the console just before.
  const panic = error instanceof WebAssembly.RuntimeError || /RuntimeError|Module terminated/.test(text) ? self.__rswPanic ?? '' : '';
  // Refused memory traps without a word too. Of such traps only the one in the allocator's
  // own end counts. A failed ArrayBuffer is a RangeError with each browser's own words.
  const memory = !panic && (/\b(?:rust_oom|handle_alloc_error)\b/.test(error?.stack ?? '') || (/^RangeError/.test(text) && /memory|allocat/i.test(text)));
  return {from, text: plain(memory ? `Out of memory: ${text}` : panic || text, 2000), file: plain(file, 120), stack: plain(error?.stack, 6000)};
}

// Keeps the first words of the engine's panic for reasonOf.
function hearPanics() {
  const {error} = console;
  console.error = (...args) => {
    const said = /^(?:.*\n)?.*panicked at [^\n]*(?:\n[^\n]+)?/.exec(typeof args[0] === 'string' ? args[0].slice(0, 2000) : '');
    if (said) self.__rswPanic ??= said[0].replace('\n', ' ');
    error.apply(console, args);
  };
}

// Match the editor's WebGL2 depth texture setup in web/index.html. wgpu-hal
// 30 leaves the default linear filters on depth textures used by texelFetch.
// Without an explicit sampler the texture is incomplete and depth reads
// return zero, so water and glass cover objects in front of them.
function installDepthFilters() {
  if (typeof WebGL2RenderingContext === 'undefined' || installDepthFilters.installed) return;
  const gl = WebGL2RenderingContext.prototype;
  const depth = new Set([gl.DEPTH_COMPONENT16, gl.DEPTH_COMPONENT24, gl.DEPTH_COMPONENT32F,
    gl.DEPTH24_STENCIL8, gl.DEPTH32F_STENCIL8]);
  for (const name of ['texStorage2D', 'texImage2D']) {
    const allocate = gl[name];
    gl[name] = function (...args) {
      const result = allocate.apply(this, args);
      if (depth.has(args[2])) {
        this.texParameteri(args[0], this.TEXTURE_MIN_FILTER, this.NEAREST);
        this.texParameteri(args[0], this.TEXTURE_MAG_FILTER, this.NEAREST);
      }
      return result;
    };
  }
  installDepthFilters.installed = true;
}

// Lets the engine make pipelines while the picture goes on (crates/roblox-editor-render/src/ahead.rs).
// A pipeline made the usual way stops the browser's graphics process, and with it the page,
// until its shaders are compiled. Between begin() and end() the browser compiles beside the
// picture instead: WebGPU has a call for it, WebGL2 does it by itself as long as nobody asks for
// the result, and KHR_parallel_shader_compile says when it is there. Without that extension they
// are made as ever. The engine gets a stand-in at once. What it draws before the real one is ready
// waits for it, or stays out of that picture when the engine said so (begin(true)).
// Call it before each canvas: what the last one still owed or had against a shader is not the next one's.
function pipelinesAhead() {
  if (self.__rswAhead) return self.__rswAhead.forget();
  let making = false;
  let soft = false;
  let asked = 0;
  let skipped = 0;
  let fault = '';
  // The WebGPU pipelines that the browser had to stop for.
  let blocking = [];
  // Number to what still compiles, oldest first.
  const open = new Map();
  const done = [];
  const settle = () => { for (const [number, job] of open) if (job.settled?.()) open.delete(number); };
  self.__rswAhead = {
    begin(skips) {
      if (making) return false;
      making = true;
      soft = skips;
      return true;
    },
    end() {
      making = false;
      for (const stop of done.splice(0)) stop();
    },
    asked: () => asked,
    skipped: () => skipped,
    leaveOut: () => { skipped++; },
    fault: () => fault,
    blocking: () => blocking,
    forget() {
      fault = '';
      blocking = [];
      open.clear();
    },
    ready(number) {
      settle();
      const [oldest] = open.keys();
      return oldest === undefined || oldest > number;
    },
  };
  const nothing = () => {};

  const gpu = self.GPUDevice?.prototype;
  if (gpu?.createRenderPipelineAsync) {
    const {createRenderPipelineAsync, createComputePipelineAsync} = gpu;
    const stops = create => function (descriptor) {
      blocking.push(descriptor.label);
      return create.call(this, descriptor);
    };
    const createRenderPipeline = stops(gpu.createRenderPipeline);
    const createComputePipeline = stops(gpu.createComputePipeline);
    class Pipeline {
      constructor(device, descriptor, create, createBeside) {
        this.device = device;
        this.descriptor = descriptor;
        this.create = create;
        this.soft = soft;
        const number = ++asked;
        open.set(number, this);
        createBeside.call(device, descriptor)
          .then(real => { this.real ??= real; }, nothing)
          .finally(() => { this.tried = true; open.delete(number); });
      }
      // Made the usual way if it is needed at once, or to report what is wrong with it.
      get now() {
        this.real ??= this.create.call(this.device, this.descriptor);
        return this.real;
      }
      getBindGroupLayout(index) { return this.now.getBindGroupLayout(index); }
    }
    gpu.createRenderPipeline = function (descriptor) {
      return making ? new Pipeline(this, descriptor, createRenderPipeline, createRenderPipelineAsync) : createRenderPipeline.call(this, descriptor);
    };
    gpu.createComputePipeline = function (descriptor) {
      return making ? new Pipeline(this, descriptor, createComputePipeline, createComputePipelineAsync) : createComputePipeline.call(this, descriptor);
    };
    // What is computed is kept, so it is never left out.
    const compute = GPUComputePassEncoder.prototype;
    const setComputePipeline = compute.setPipeline;
    compute.setPipeline = function (pipeline) {
      setComputePipeline.call(this, pipeline instanceof Pipeline ? pipeline.now : pipeline);
    };
    const pass = GPURenderPassEncoder.prototype;
    const {setPipeline} = pass;
    pass.setPipeline = function (pipeline) {
      if (this.leavesOut) {
        delete this.draw;
        delete this.drawIndexed;
        this.leavesOut = false;
      }
      if (!(pipeline instanceof Pipeline)) return setPipeline.call(this, pipeline);
      if (pipeline.soft && !pipeline.real && !pipeline.tried) {
        skipped++;
        this.leavesOut = true;
        this.draw = this.drawIndexed = nothing;
        return;
      }
      setPipeline.call(this, pipeline.now);
    };
  }

  const gl = self.WebGL2RenderingContext?.prototype;
  if (!gl) return;
  const COMPLETION_STATUS_KHR = 0x91B1;
  const {createProgram, getProgramParameter, getProgramInfoLog, getUniformLocation, getUniformBlockIndex, uniformBlockBinding, useProgram} = gl;
  const draws = ['drawArrays', 'drawElements', 'drawArraysInstanced', 'drawElementsInstanced'];
  // A uniform whose place in the program is not known yet.
  class Uniform {
    constructor(name) {
      this.name = name;
      this.place = null;
    }
  }
  const contexts = new WeakMap();
  // Programs of one context that still compile, by program. Null if nobody can tell.
  function programs(context) {
    let known = contexts.get(context);
    if (known !== undefined) return known;
    known = context.getExtension('KHR_parallel_shader_compile') && new Map();
    contexts.set(context, known);
    if (!known) return null;
    context.useProgram = program => {
      if (known.leavesOut) {
        for (const draw of draws) delete context[draw];
        known.leavesOut = false;
      }
      const job = known.size ? known.get(program) : undefined;
      if (job?.soft && !job.settled()) {
        skipped++;
        known.leavesOut = true;
        for (const draw of draws) context[draw] = nothing;
        return;
      }
      job?.finish();
      useProgram.call(context, program);
    };
    for (const name of Object.getOwnPropertyNames(gl)) {
      if (!/^uniform(\d|Matrix)/.test(name)) continue;
      const set = gl[name];
      context[name] = /^uniform1(i|ui|f)$/.test(name)
        ? (place, value) => set.call(context, place instanceof Uniform ? place.place : place, value)
        : (place, ...values) => set.call(context, place instanceof Uniform ? place.place : place, ...values);
    }
    return known;
  }
  gl.createProgram = function () {
    const program = createProgram.call(this);
    if (!making || !program) return program;
    const context = this;
    const known = programs(context);
    if (!known) return program;
    const number = ++asked;
    const uniforms = [];
    const blocks = [];
    const steps = [];
    const job = {
      soft,
      settled() {
        if (!known.has(program)) return true;
        // (null: the engine has deleted it)
        if (getProgramParameter.call(context, program, COMPLETION_STATUS_KHR) === false) return false;
        job.finish();
        return true;
      },
      // What the engine wanted to know and set when it made the program.
      finish() {
        if (!known.delete(program)) return;
        open.delete(number);
        if (!context.isProgram(program)) return;
        if (!getProgramParameter.call(context, program, context.LINK_STATUS)) {
          if (!context.isContextLost()) fault ||= 'A shader does not link: ' + getProgramInfoLog.call(context, program);
          return;
        }
        useProgram.call(context, program);
        for (const uniform of uniforms) uniform.place = getUniformLocation.call(context, program, uniform.name);
        for (const step of steps) step();
      },
    };
    known.set(program, job);
    open.set(number, job);
    // Until end() or the next program this context answers without asking the browser.
    for (const stop of done.splice(0)) stop();
    const own = context.useProgram;
    const answers = {
      getShaderParameter: () => true,
      getShaderInfoLog: () => '',
      getProgramParameter: () => true,
      getProgramInfoLog: () => '',
      useProgram: nothing,
      getUniformBlockIndex: (_, name) => blocks.push(name) - 1,
      uniformBlockBinding(_, block, slot) {
        steps.push(() => uniformBlockBinding.call(context, program, getUniformBlockIndex.call(context, program, blocks[block]), slot));
      },
      getUniformLocation(_, name) {
        const uniform = new Uniform(name);
        uniforms.push(uniform);
        return uniform;
      },
      uniform1i(uniform, value) {
        steps.push(() => gl.uniform1i.call(context, uniform.place, value));
      },
    };
    const {uniform1i} = context;
    Object.assign(context, answers);
    done.push(() => {
      for (const name of Object.keys(answers)) delete context[name];
      context.useProgram = own;
      context.uniform1i = uniform1i;
    });
    return program;
  };
}

// Runs the player on a canvas the page transfers. Every message has a type.
// Those with an id are answered by a "done" message with the same id.
function playerWorker(simulationScript) {
  hearPanics();
  installDepthFilters();
  const post = (data, transfer = []) => self.postMessage(data, transfer);
  // The engine looks for the page's hooks on the window, and web_sys checks its class.
  self.window = self;
  self.Window = self.DedicatedWorkerGlobalScope;
  const audio = relayedAudio(post);
  self.__rswAudio = audio;
  self.__rswSleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  self.__rswSetPointerLock = (on, held) => post({type: 'lock', on, held});
  self.__rswHaptics = (pad, levels) => post({type: 'haptics', pad, levels});
  let turned = [0, 0];
  self.__rswTakeLockDelta = () => {
    const delta = turned;
    turned = [0, 0];
    return delta;
  };
  const pads = gamepadStates();
  self.addEventListener('unhandledrejection', event => post({type: 'crash', reason: reasonOf('player', event)}));

  let bridge;
  // None between a lost canvas and the next.
  let player;
  // The canvas in use, and what this worker was started with.
  let opened;
  let given;
  let visible = true;
  let crewAnswer;
  function askCrew() {
    crewAnswer = Promise.withResolvers();
    post({type: 'crew'});
    return crewAnswer.promise;
  }
  const input = new Set(['resize', 'focus', 'pointer_moved', 'pointer_button', 'pointer_gone',
    'wheel', 'zoom', 'touch', 'key', 'text', 'erase', 'compose', 'commit', 'paste', 'copy', 'cut']);
  // Starts a renderer on `canvas`. It reports only its own end, and only once.
  async function open(canvas, webgl) {
    pipelinesAhead();
    const turn = opened = {backend: null, shared: false};
    const {desktop, touch, search} = given;
    function lose(type, detail) {
      if (opened !== turn) return;
      opened = undefined;
      const last = player;
      player = undefined;
      post({type, cause: 'drawing', detail, unseen: !visible, kept: !!bridge?.leave(() => { last?.stop(); last?.free(); })});
    }
    const lost = detail => lose('gpuLost', detail);
    canvas.addEventListener('webglcontextlost', event => lost('WebGL ' + event.statusMessage), {once: true});
    const next = await WorkerPreview.open(canvas, {
      checkAdapter(backend, name, cpu, deviceLost) {
        if (backend === 'webgpu') deviceLost.then(info => lost(`WebGPU ${info.reason} ${info.message}`), () => lost('WebGPU'));
        // The page checks again in its own player before it refuses the playtest.
        if (desktop && !hardwareAdapter(backend, name, cpu, navigator.platform)) return false;
        turn.shared = sharedSimulation(backend, name, cpu);
        turn.backend = backend;
        return true;
      },
      stopped() {
        bridge.stopped();
        audio.stopAll();
        post({type: 'stopped'});
      },
      missing: id => post({type: 'missing', id}),
      output: (lines, cleared) => post({type: 'output', lines, cleared}),
      framePresent: polling => post(polling ? {type: 'rendering'} : {type: 'frame', viewport: true}),
      profiling: on => bridge?.profile(on),
      profileExport: (file, chrome) => post({type: 'profileExport', bytes: file.buffer, chrome}, [file.buffer]),
      quality: (level, smoothing) => post({type: 'quality', level, smoothing}),
      // The player reports from inside its own frame and must return first.
      takeover: () => queueMicrotask(() => bridge.halt('takeover')),
      cursor: name => post({type: 'cursor', name}),
      copy: text => post({type: 'copy', text}),
      typing: (place, another) => post({type: 'typing', place, another}),
      drawn: () => bridge.drawn(),
      // (The player may be the one asking, and must return first.)
      apartDone: () => queueMicrotask(() => { if (opened === turn && visible) self.onmessage({data: {type: 'apartDone'}}); }),
      fault: detail => queueMicrotask(() => lose('fault', detail)),
    }, webgl ? search + '&webgl=1' : search, touch);
    if (opened !== turn) {
      next.free();
      throw new Error('The canvas was lost while it opened');
    }
    player = next;
    return turn;
  }
  const actions = {
    async start({canvas, wasm, decoder, decoders, desktop, search, touch, crew}) {
      given = {desktop, search, touch};
      const module = await compilePlayer(wasm);
      await __wbg_init({module_or_path: module});
      decodeWorkers(module, decoder, decoders);
      const {backend, shared} = await open(canvas);
      bridge = simulationBridge(player, module, touch, shared ? null : simulationScript, audio, post, SimulationWorker, crew ? askCrew : null);
      return {renderer: backend, shared};
    },
    // The game goes on where it was, on another canvas.
    async reopen({canvas, webgl}) {
      // (one that opened and could not show the game)
      const last = player;
      if (last) bridge.leave(() => last.free());
      player = undefined;
      await open(canvas, webgl);
    },
    rejoin: data => bridge.rejoin(player, data),
    crew: ({port}) => crewAnswer.resolve(port),
    load: data => bridge.load(data),
    useCrew: data => bridge.useCrew(data),
    addAssets: data => bridge.addAssets(data),
    play: data => bridge.play(data),
    stop: () => bridge.stop(),
    quality: data => bridge.quality(data),
    observe: () => bridge.observe(),
    act: data => bridge.act(data.action),
    halt: () => bridge.halt('halted'),
    input({name, args}) { if (input.has(name)) player?.[name](...args); },
    turn({x, y}) { turned = [turned[0] + x, turned[1] + y]; },
    audio(data) { if (bridge) bridge.audio(data); else audio.update(data.report); },
    gamepads(data) { pads(data.list); bridge.gamepads(data); },
    visible(data) {
      visible = data.on;
      bridge.visible(data);
    },
    // The graphics can take the next picture, whatever the display does meanwhile.
    apartDone() { player?.apart_done(); },
    refresh({at}) { player?.refreshed(at); },
    async frame({time}, done) {
      if (!visible) return;
      player?.draw_waiting();
      if (!await bridge.frame(time, true)) return;
      // When the next pose is already on its way, this request has been
      // consumed. Let the page send its next refresh during the draw. A
      // reply that gets here first would otherwise leave the scripts idle.
      if (bridge.preparingPose()) done?.();
      player?.tick();
    },
  };
  self.onmessage = async ({data}) => {
    if (!Object.hasOwn(actions, data.type)) return;
    if (data.id === undefined) return void actions[data.type](data);
    let answered = false;
    const done = result => {
      if (answered) return;
      post({type: 'done', id: data.id, result});
      answered = true;
    };
    try {
      done(await actions[data.type](data, done));
    } catch (error) {
      const reason = typeof error === 'string' ? error : reasonOf('player', error);
      if (answered) post({type: 'crash', reason});
      else post({type: 'done', id: data.id, failed: true, error: reason});
    }
  };
  // Say first whether this browser can draw from a worker. The page keeps its canvas if not.
  function canDraw() {
    if (typeof OffscreenCanvas !== 'function') return false;
    if (navigator.gpu) return true;
    // Acquiring a context may wait behind the previous canvas on the GPU.
    // Let the page know the worker started before making the blocking call.
    post({type: 'probing'});
    const probe = new OffscreenCanvas(1, 1).getContext('webgl2');
    probe?.getExtension('WEBGL_lose_context')?.loseContext();
    return !!probe;
  }
  post({type: 'alive', supported: canDraw(), gpu: !!navigator.gpu});
}

// Shared by the OffscreenCanvas renderer and browsers that draw on the page.
// `crew`, where the page can share memory, opens the simulation for Actors
// (page.js openCrew). `engine` is the class SimulationWorker of this memory.
function simulationBridge(player, module, mobile, simulationScript, audio, post, engine, crew) {
  // Ask the canvas that will draw this game, including after a device loss.
  // Shared planar views also work with too few samplers for screen reflections.
  const capabilities = view => ({reflections: view.surface_reflections(), planar: view.planar_reflections()});
  let quality, simulation, running, pending, queued, last, visible = true;
  let profiling = false;
  let epoch = 0;
  // `started` settles with the first complete frame. Until then each pose
  // counts as a sign of life for the page.
  let loaded, started, shown = true, ready = false;
  // This player has been closed, or its scripts' worker has.
  let gone = false;
  // Seconds since the pulse of the scripts' worker, undefined before the first.
  // It comes from a worker inside that one, which ends with it and is never busy.
  let stopped;
  // What the scripts' worker does before the place has loaded: nothing yet,
  // or it has answered and loads.
  let began = false, loading = false;
  // Seconds the scripts have owed an answer. A busy script is no dead worker:
  // say so and wait. Only where no pulse ever came does silence count as its
  // end: a minute, or two for a place that loads. All of this counts while the
  // page itself runs, not by the clock.
  let silent = 0;
  let watch, pulse;
  // The canvas was lost, and the game waits for the next one to show it.
  let away = false;
  let still = false;
  // The one place that decides when the game stands still: while its player
  // cannot see it, or nobody could act in it and it would go on unseen. That is
  // right only because every game here belongs to one person. Once several play
  // in one game, it has to go on for the others, and this must say so.
  const standsStill = () => !visible || away;
  const now = () => performance.timeOrigin + performance.now();
  // Everything that keeps time stops together and goes on together: both
  // halves of the game, the scripts' clock and what sounds.
  function settle() {
    if (still === standsStill()) return;
    still = !still;
    last = undefined;
    // A place that loads is told once it is ready.
    if (simulation && !loading) simulation.postMessage({type: 'still', on: still, at: now()});
    else engine?.stand_still(still, 0);
    audio.hold?.(still);
    post({type: 'hold', on: still});
  }
  function look() {
    if (stopped !== undefined && visible && ++stopped === 8) return broke('Their worker ended.');
    // Presentation can suspend requestAnimationFrame on the page. Only
    // an outstanding GPU submission can report rendering from this poll.
    if (visible && running && ready && !pending) player?.poll_graphics?.();
    if (!visible || !player || !loading && (!running || ready && !pending)) return heard();
    silent++;
    if (silent % 2 === 0) post({type: 'frame'});
    if (silent === 8 && running && shown) post({type: 'waiting', on: true});
    if (silent === (loading && began ? 120 : 60) && stopped === undefined) broke('They did not answer.');
  }
  function heard() {
    if (silent >= 8 && running) post({type: 'waiting', on: false});
    silent = 0;
  }
  // Lets go of the address of the scripts' worker's code.
  let forget = () => {};
  // Settles once the scripts' worker was sent the place. Assets that arrive before it wait.
  let opening;
  // One act at a time, and the questions the simulation has not answered yet.
  let act, asked = 0;
  const GAME_STEP_MAX = 1 / 15; // mech::MAX_FRAME_DT
  const questions = new Map();
  function cancelFrames() {
    pending?.resolve(false);
    queued?.resolve(false);
    pending = queued = undefined;
  }
  function requestPose(time, bytes, reply) {
    // The clocks are running already, so the first frame is worth one step.
    last ??= time - 1000 / 60;
    const dt = (time - last) / 1000;
    last = time;
    pending = reply;
    const frame = {type: 'frame', bytes, dt, epoch};
    if (profiling) frame.sent = now();
    simulation.postMessage(frame, [bytes.buffer]);
    return reply.promise;
  }
  // The one spare request may wait for either the current pose or space
  // in the render queue. Use fresh input and count the wait once at dispatch.
  function continueFrame(input) {
    const reply = queued;
    queued = undefined;
    if (input?.length) requestPose(reply.offset + performance.now(), input, reply);
    else if (input && shown && !away && player.wait_for_queue?.(queueReady)) queued = reply;
    else reply.resolve(false);
  }
  // A GPU callback can arrive inside a player call. Let that call finish
  // before asking for current input and checking the queue limit again.
  function queueReady() {
    const reply = queued;
    if (!reply || pending) return;
    queueMicrotask(() => {
      if (reply !== queued || pending || gone || !running || !visible || !ready || !shown || away) return;
      try {
        continueFrame(player.controls(false));
      } catch (error) {
        queued = undefined;
        reply.reject(error);
      }
    });
  }
  function receive({data}) {
    if (data.type === 'loaded') return loaded.resolve();
    if (data.type === 'missing') return engine.request(data.id);
    if (data.type === 'decode') return void decode(data);
    if (data.type === 'control') {
      const question = questions.get(data.id);
      questions.delete(data.id);
      if (data.failed) question?.reject(data.result);
      else question?.resolve(data.result);
      return;
    }
    if (data.type !== 'pose') return post(data);
    if (!running || !player || data.epoch !== epoch) return;
    if (!data.initial && !pending) return;
    if (profiling && data.timing) {
      const [posted, client, server, other, controls, render, packet] = data.timing;
      engine.profile_reply(client, server, other, controls, render, packet, now() - posted);
      engine.profile_spans(data.spans, now() - data.taken);
    }
    heard();
    // Take input against the last displayed picture before applying the
    // incoming pose. Never let a waiting request skip the GPU backpressure.
    const input = queued && !data.initial && visible && !away ? player.controls(true) : null;
    if (!player.present(data.bytes, data.initial === true, Boolean(input?.length))) {
      actions.stop();
      post({type: 'stopped'});
      return;
    }
    if (!shown) post({type: 'frame'});
    if (data.initial) ready = true;
    else {
      pending.resolve(true);
      pending = undefined;
      if (queued) continueFrame(input);
    }
  }
  // The scripts' worker decodes on the same workers as this player (preview.js decodeWorkers).
  async function decode({id, kind, bytes, args}) {
    const requester = simulation;
    let result;
    try {
      result = await window.__rswOffload(kind, bytes, args);
    } catch {
      // No answer: it decodes this one in its own thread.
    }
    if (!gone && simulation === requester) requester.postMessage({type: 'decoded', id, result}, result instanceof Uint8Array ? [result.buffer] : []);
  }
  async function control(call, value = {}) {
    const text = JSON.stringify(value);
    if (!simulation) return JSON.parse(player.control(call, text));
    const question = Promise.withResolvers();
    questions.set(++asked, question);
    simulation.postMessage({type: 'control', id: asked, call, text});
    return JSON.parse(await question.promise);
  }
  // Asks what to hold next and holds it, once per drawn frame. A long frame moves the
  // game by GAME_STEP_MAX at most, so the hand's waits count no more of it either:
  // at a frame a second, two seconds of patience would be over before a jump rises.
  async function steer(time) {
    const current = act;
    if (!current?.ready || current.busy || still) return;
    current.busy = true;
    const dt = current.time === undefined ? 0 : Math.min((time - current.time) / 1000, GAME_STEP_MAX);
    current.time = time;
    try {
      const hold = await control('step', {dt});
      if (act !== current) return;
      if (hold.done) return finish(hold.ok, hold.say);
      if (!player) return;
      if (!player.steer(JSON.stringify(hold))) return finish(false, "Roblox's own interface is in the way there. Only the person can use it.");
      if (hold.point && hold.button && !current.pressing) post({type: 'pointing', x: hold.point[0], y: hold.point[1]});
      current.pressing = hold.button;
      if (!current.moved && (hold.keys || hold.point)) {
        current.moved = true;
        current.first = performance.now() - current.began;
      }
    } catch {
      if (act === current) finish(false, 'The playtest stopped.');
    } finally {
      current.busy = false;
    }
  }
  function finish(ok, say, ended = 'done') {
    const {tell, first} = act;
    act = undefined;
    player?.release();
    tell({ok, say, ended, first});
  }
  function halt(ended) {
    if (!act) return;
    finish(false, ended === 'takeover' ? 'The person took over the controls.' : 'Stopped.', ended);
    if (ended === 'takeover') post({type: 'takeover'});
    control('cancel').catch(() => {});
  }
  async function load(data) {
    const read = () => player.load(data.name, new Uint8Array(data.bytes), data.assetReplies);
    if (data.shared || !simulationScript || typeof Worker !== 'function' || !/\.rbxlx?$/i.test(data.name)) return void read();
    loaded = Promise.withResolvers();
    const sent = Promise.withResolvers();
    opening = sent.promise;
    loading = true;
    watch = setInterval(look, 1000);
    // Whatever the scripts' worker owes, a player that is given up does not wait for it.
    const answer = owed => Promise.race([owed, loaded.promise]);
    // The scripts' worker comes up while this one reads the place, and then gets the
    // same bytes, since a phone has no memory for a second copy of a large package.
    startSimulation();
    // (A crew has its own module, and this one could not reach it from a data
    // worker, whose origin is another.)
    let parallel, code = module;
    try {
      parallel = read();
    } catch (error) {
      clearInterval(watch);
      loading = false;
      endSimulation();
      sent.resolve();
      throw error;
    }
    if (parallel && crew) {
      endSimulation();
      const port = await answer(crew());
      if (gone) return sent.resolve();
      if (port) {
        port.onmessage = receive;
        simulation = port;
        code = undefined;
      } else startSimulation();
    }
    await loadWorker(data, code, sent);
  }
  async function loadWorker(data, code, sent) {
    open({...data, type: 'load', module: code, actors: !!crew, touch: mobile, decodes: !!window.__rswOffload});
    sent?.resolve();
    try {
      await loaded.promise;
    } finally {
      forget();
      loading = false;
      heard();
    }
    if (gone) return;
    ready = true;
    if (quality) simulation.postMessage({type: 'quality', level: quality});
    simulation.postMessage({type: 'still', on: still, at: now()});
  }
  // The scripts' worker is gone and the place can start again, unless its own
  // code threw while the place loaded, which it would do again.
  function broke(detail, threw) {
    if (gone) return;
    gone = true;
    if (!threw || ready || started) return post({type: 'fault', cause: 'scripts', detail: String(detail).slice(0, 400)});
    loaded.reject();
    post({type: 'crash', reason: reasonOf('scripts', threw)});
  }
  // Sends the place and follows the pulse of the scripts' worker. A browser can end
  // one without any error. That worker reads the place once its pulse beats.
  function open(place) {
    const {port1, port2} = new MessageChannel();
    pulse = port1;
    port1.onmessage = ({data}) => {
      began = true;
      if (data !== 'began') stopped = 0;
    };
    simulation.postMessage({type: 'pulse', port: port2}, [port2]);
    simulation.postMessage(place, [place.bytes]);
  }
  // The place cannot be read, or a crew takes over at load or Restart.
  function endSimulation() {
    pulse?.close();
    for (const question of questions.values()) question.reject(new Error('The simulation ended.'));
    questions.clear();
    simulation.onmessage = simulation.onerror = null;
    simulation.terminate();
    simulation = stopped = undefined;
    began = false;
    forget();
  }
  function startSimulation() {
    const url = self.location.protocol === 'data:'
      ? 'data:text/javascript;charset=utf-8,' + encodeURIComponent(simulationScript)
      : URL.createObjectURL(new Blob([simulationScript], {type: 'text/javascript'}));
    simulation = new Worker(url, {name: 'preview-simulation'});
    simulation.onmessage = receive;
    simulation.onerror = event => {
      // (or this page reports it as its own)
      event.preventDefault();
      broke(event.message, event);
    };
    forget = () => URL.revokeObjectURL(url);
  }
  const actions = {
    load,
    // A running VM cannot change memory. Only replace it on a fresh Play,
    // and only once the page has opened a verified, shared simulation.
    async useCrew({place, assets}) {
      if (!crew || gone || !simulation?.terminate) return false;
      loaded = Promise.withResolvers();
      const port = await Promise.race([crew(), loaded.promise]);
      if (!port || gone) return false;
      const bytes = await place.bytes.arrayBuffer();
      if (gone) return false;
      actions.stop();
      endSimulation();
      simulation = port;
      simulation.onmessage = receive;
      ready = false;
      loading = true;
      await loadWorker({...place, bytes});
      for (const asset of assets) {
        const records = await asset.bytes.arrayBuffer();
        if (gone) return false;
        simulation.postMessage({type: 'addAssets', count: asset.count, bytes: records}, [records]);
      }
      return !gone;
    },
    // The first player, once it has opened.
    use(first) { player = first; },
    profile(on) { profiling = on; },
    // The canvas was lost, and `end` ends the player that drew on it. Whether
    // the game can wait for another: it has to live in a worker of its own,
    // past its loading.
    leave(end) {
      try {
        halt('halted');
        player = undefined;
        profiling = false;
        // Its memory is the next one's.
        end();
      } catch {
        return false;
      }
      if (gone || !simulation || loading) return false;
      away = true;
      ready = false;
      // Nothing of the last canvas counts any more.
      ++epoch;
      cancelFrames();
      settle();
      return true;
    },
    // Shows the waiting game with `next`, which gets the place as it was at
    // first and then the game as it is now. Settles with its first complete
    // picture, and from there the game goes on.
    async rejoin(next, {place, assets}) {
      player = next;
      const bytes = await place.bytes.arrayBuffer();
      if (player !== next) return;
      next.load(place.name, new Uint8Array(bytes), place.assetReplies);
      for (const asset of assets) {
        const records = await asset.bytes.arrayBuffer();
        if (player !== next) return;
        next.add_assets(asset.count, new Uint8Array(records));
      }
      if (quality) next.set_quality(quality);
      if (!running) return actions.drawn();
      if (shown) {
        shown = false;
        started = Promise.withResolvers();
      }
      next.rejoin();
      simulation.postMessage({type: 'join', epoch: ++epoch, ...capabilities(next)});
      await started.promise;
    },
    observe: () => control('observe'),
    async act(action) {
      halt('halted');
      const {promise, resolve: tell} = Promise.withResolvers();
      const current = act = {tell, began: performance.now()};
      // Take the controls now, so the person's own input counts from here on.
      player?.steer('{}');
      control('begin', action).then(({done, ok, say}) => {
        if (act !== current) return;
        if (done) finish(ok, say);
        else current.ready = true;
      }, () => { if (act === current) finish(false, 'The playtest is not running.'); });
      return promise;
    },
    halt,
    async addAssets({count, bytes}) {
      player?.add_assets(count, new Uint8Array(bytes));
      await opening;
      simulation?.postMessage({type: 'addAssets', count, bytes}, [bytes]);
    },
    play({restart}) {
      halt('halted');
      if (restart) audio.stopAll();
      if (started && !restart) return started.promise;
      if (running) actions.stop();
      if (!simulation) player.play(restart);
      shown = false;
      started = Promise.withResolvers();
      if (!simulation) return started.promise;
      running = true;
      ready = false;
      if (!visible) actions.drawn();
      simulation.postMessage({type: 'play', epoch: ++epoch, view: player.view(), ...capabilities(player)});
      return started.promise;
    },
    stop() {
      halt('halted');
      running = false;
      actions.stopped();
      cancelFrames();
      last = undefined;
      simulation?.postMessage({type: 'stop'});
      player?.stop();
      audio.stopAll();
    },
    drawn() {
      shown = true;
      // (`frame` lets a waiting game go on)
      if (away && player && running && visible) return;
      away = away && !player;
      settle();
      started?.resolve();
    },
    // The game has left Play, by itself or by `stop`.
    stopped() {
      actions.drawn();
      started = undefined;
    },
    quality({level}) {
      quality = level;
      player?.set_quality(level);
      if (ready) simulation.postMessage({type: 'quality', level});
    },
    audio({report}) { if (simulation) simulation.postMessage({type: 'audio', report}); else audio.update(report); },
    gamepads({list}) { simulation?.postMessage({type: 'gamepads', list}); },
    visible({on}) {
      visible = on;
      settle();
      if (!on) {
        // No second step from a request made before the page was hidden.
        queued?.resolve(false);
        queued = undefined;
        // A hidden page draws nothing. Release its keys and any wait on that draw.
        halt('halted');
        actions.drawn();
      }
    },
    // Only an accepted queued request can start a pose before the draw.
    preparingPose() { return pending?.offset !== undefined; },
    // The page's input pass can run inside its draw. Claim only a normal
    // request for a running, visible game. Nothing here may re-enter the
    // borrowed player, including steering, joining or starting a game.
    duringDraw(time, failed) {
      if (gone || !running || !visible || !ready || !shown || away || act || pending || !(time > last)) return;
      return bytes => {
        try {
          if (typeof bytes === 'string') throw new Error(bytes);
          requestPose(time, bytes, Promise.withResolvers());
          return true;
        } catch (error) {
          // The page may tear down the renderer. Wait until it returns.
          queueMicrotask(() => failed(error));
          return false;
        }
      };
    },
    frame(time, overlap = false) {
      void steer(time);
      if (!running) return true;
      if (!visible || !ready) return false;
      if (pending) {
        // Compare page requests to one another. A coarse page clock can
        // round a new request down to the preceding worker dispatch.
        if (!overlap || queued || !shown || away || !(time > (pending.requested ?? last))) return false;
        // Map this worker's clock to the page's. During overlapping draws a
        // page request can spend a whole draw waiting in the message queue.
        // Keep the least delayed offset until that chain of poses ends.
        const received = performance.now();
        const measured = time - received;
        const offset = Math.max(measured, pending.offset ?? measured);
        if (!(received + offset > last)) return false;
        queued = {...Promise.withResolvers(), requested: time, offset};
        return queued.promise;
      }
      if (away && !shown) {
        // The standing game, until its picture is complete.
        pending = Promise.withResolvers();
        simulation.postMessage({type: 'picture', epoch});
        return pending.promise;
      }
      if (time <= last) return false;
      // A newer page request supersedes a refresh still waiting on the GPU.
      if (queued) {
        queued.resolve(false);
        queued = undefined;
      }
      // Nothing while the graphics side is behind, as it is with all that is new to
      // it in the first picture. Until then a waiting game stands still.
      const bytes = player.controls(false);
      if (!bytes.length) {
        if (!overlap || !shown || away || !player.wait_for_queue?.(queueReady)) return false;
        queued = {...Promise.withResolvers(), requested: time, offset: time - performance.now()};
        return queued.promise;
      }
      if (away) {
        away = false;
        settle();
        started?.resolve();
      }
      return requestPose(time, bytes, Promise.withResolvers());
    },
    destroy() {
      gone = true;
      clearInterval(watch);
      pulse?.close();
      loaded?.resolve();
      simulation?.terminate?.();
      actions.stopped();
      cancelFrames();
    },
  };
  return actions;
}

// Gives the player on this thread the controllers as the page polled them. It asks until
// nothing is new, so every state waits its turn: a button pressed and let go between
// two frames is heard. Of states with the same buttons down only the last is kept.
function gamepadStates() {
  const waiting = [];
  let now = [];
  const down = list => list.map(pad => pad?.buttons.map(button => Number(button.pressed)).join('')).join();
  self.__rswGamepads = () => now = waiting.shift() ?? now;
  return list => {
    if (waiting.length && down(waiting.at(-1)) === down(list)) waiting.pop();
    waiting.push(list);
  };
}

// Lives in a separate Wasm instance. No canvas or requestAnimationFrame. The
// timer services only the server deadline. `host` is what the bridge posts to:
// the worker itself, or a port from the page to one of a crew.
function simulationWorker(host) {
  self.window = self;
  self.Window = self.DedicatedWorkerGlobalScope;
  self.__rswSleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const postMessage = (data, transfer = []) => host.postMessage(data, transfer);
  const audio = relayedAudio(postMessage);
  self.__rswAudio = audio;
  self.__rswHaptics = (pad, levels) => postMessage({type: 'haptics', pad, levels});
  const pads = gamepadStates();
  let simulation, pulse, beating, timer, epoch, still = false, playing = false;
  // Clips decode on the player's workers: one held a step of the game for up to 67 ms.
  const decoding = new Map();
  let decodes = 0;
  function offload(kind, bytes, args) {
    const answer = Promise.withResolvers();
    decoding.set(++decodes, answer);
    postMessage({type: 'decode', id: decodes, kind, bytes, args}, [bytes.buffer]);
    return answer.promise;
  }
  // When the game last made a step or a frame, on the clock that all workers of a page share.
  let stepped = 0;
  const now = () => performance.timeOrigin + performance.now();
  // This worker advances the client after posting its pose. Only the part
  // after the next request was sent can contribute to that request's queue.
  // Retain the prior client step and latest server tick, even across a long
  // pause between draws. Any earlier ticks remain in other request time.
  let previous;
  // While the profiler is open, the engine here records its scripts and steps.
  let recording = false;
  function record(on) {
    if (recording !== on) SimulationWorker.profile(recording = on);
  }
  function poseTimings(sent, began, controlled) {
    const rendered = performance.timeOrigin + simulation.rendered_at();
    const overlap = (start, end) => start === undefined ? 0 : Math.max(0, Math.min(end, began) - Math.max(start, sent));
    const client = overlap(previous?.clientStart, previous?.clientEnd);
    const server = overlap(previous?.serverStart, previous?.serverEnd);
    const other = Math.max(0, began - sent - client - server);
    const posted = now();
    return [posted, client, server, other, controlled - began, rendered - controlled, posted - rendered];
  }
  const wake = new MessageChannel();
  // One step waits at a time, or every restart of the clock would add another.
  let waking = false;
  wake.port1.onmessage = () => {
    waking = false;
    if (!still && playing) step();
  };
  function schedule() {
    clearTimeout(timer);
    if (still || !playing || waking) return;
    // Browsers clamp nested timers. Yield to messages when already due.
    const delay = simulation.delay();
    if (delay > 0) timer = setTimeout(step, delay);
    else {
      waking = true;
      wake.port2.postMessage(null);
    }
  }
  // Before Play the worker prepares shapes and compiles place scripts in turns.
  let preparing;
  function prepare() {
    clearTimeout(preparing);
    preparing = setTimeout(() => { if (!playing && simulation.prepare()) prepare(); });
  }
  // Once a second, if the server left steps out, a Performance recording is told how many.
  let counted;
  function countSteps() {
    const at = performance.now();
    if (at < counted?.at + 1000) return;
    const last = counted;
    counted = {at, made: simulation.steps_made(), leftOut: simulation.steps_left_out()};
    if (!last || counted.leftOut === last.leftOut) return;
    const made = counted.made - last.made, leftOut = Math.round(counted.leftOut - last.leftOut);
    const name = `server steps: ${leftOut} left out, ${made} made`;
    performance.measure(name, {start: last.at, end: at, detail: {leftOut, made}});
    performance.clearMeasures(name);
  }
  function step() {
    if (previous) previous.serverStart = now();
    simulation.tick();
    stepped = now();
    if (previous) previous.serverEnd = stepped;
    countSteps();
    for (let id; (id = simulation.missing()) !== undefined;) postMessage({type: 'missing', id});
    schedule();
  }
  host.onmessage = ({data}) => {
    switch (data.type) {
      case 'decoded': {
        const answer = decoding.get(data.id);
        decoding.delete(data.id);
        if (data.result === undefined) answer?.reject(new Error('Decode workers stopped'));
        else answer?.resolve(data.result);
        break;
      }
      case 'load':
        if (data.decodes) self.__rswOffload = offload;
        Promise.all([__wbg_init({module_or_path: data.module}), beating]).then(() => {
          simulation = SimulationWorker.load(data.name, new Uint8Array(data.bytes), data.assetReplies, data.touch);
          // A shared simulation tells its page to start the helpers. The
          // ordinary one tells the bridge to prepare a future Play.
          if (data.actors) SimulationWorker.on_parallel(() => {
            if (host === self) postMessage({type: 'parallel'});
            else self.postMessage('parallel');
          });
          postMessage({type: 'loaded'});
          // The engine compiles its own scripts now and not when the person presses Play.
          setTimeout(() => { if (!playing) SimulationWorker.warm(); });
          prepare();
        }).catch(error => { setTimeout(() => { throw error; }); });
        break;
      case 'play': {
        previous = undefined;
        epoch = data.epoch;
        playing = true;
        const bytes = simulation.play(...data.view, data.reflections, data.planar);
        postMessage({type: 'pose', epoch, bytes, initial: true}, [bytes.buffer]);
        schedule();
        break;
      }
      case 'frame':
        if (epoch === data.epoch && playing) {
          // Both workers use performance.timeOrigin + performance.now().
          const began = data.sent === undefined ? undefined : now();
          record(began !== undefined);
          simulation.controls(data.bytes);
          const controlled = began === undefined ? undefined : now();
          const bytes = began === undefined ? simulation.frame(data.dt) : simulation.profile_frame(data.dt);
          const pose = {type: 'pose', epoch, bytes};
          const moved = [bytes.buffer];
          if (began !== undefined) {
            pose.timing = poseTimings(data.sent, began, controlled);
            pose.taken = now();
            pose.spans = SimulationWorker.spans();
            moved.push(pose.spans.buffer);
          }
          postMessage(pose, moved);
          previous = began === undefined ? undefined : {clientStart: now()};
          simulation.simulate(data.dt);
          stepped = now();
          if (previous) previous.clientEnd = stepped;
          // An expired server deadline is served while this pose is drawing, but
          // behind a frame that waits already: the player's input is in it.
          if (!still && simulation.delay() <= 0) schedule();
        }
        break;
      // Another canvas takes the place of the last one: all of the running game.
      case 'join':
      case 'picture':
        if (data.type === 'join') {
          previous = undefined;
          epoch = data.epoch;
        }
        if (epoch === data.epoch && playing) {
          const bytes = data.type === 'join' ? simulation.join(data.reflections, data.planar) : simulation.picture();
          postMessage({type: 'pose', epoch, bytes, initial: data.type === 'join'}, [bytes.buffer]);
        }
        break;
      case 'stop':
        previous = undefined;
        playing = false;
        record(false);
        counted = undefined;
        schedule();
        simulation.stop();
        audio.stopAll();
        break;
      case 'control':
        try {
          postMessage({type: 'control', id: data.id, result: simulation.control(data.call, data.text)});
        } catch (error) {
          postMessage({type: 'control', id: data.id, failed: true, result: String(error)});
        }
        break;
      case 'pulse': {
        data.port.postMessage('began');
        const beat = 'onmessage = ({data}) => { data.postMessage(0); postMessage(0); setInterval(() => data.postMessage(0), 1000); };';
        const url = self.location.protocol === 'data:'
          ? 'data:text/javascript,' + encodeURIComponent(beat)
          : URL.createObjectURL(new Blob([beat], {type: 'text/javascript'}));
        pulse = new Worker(url, {name: 'preview-pulse'});
        // Reading a place keeps this thread from starting it, so the place waits for the
        // first beat, or two seconds without one. (Without it the player waits longer
        // before it calls this worker dead.)
        const first = Promise.withResolvers();
        beating = first.promise;
        pulse.onmessage = first.resolve;
        pulse.onerror = event => {
          event.preventDefault();
          first.resolve();
        };
        setTimeout(first.resolve, 2000);
        pulse.postMessage(data.port, [data.port]);
        break;
      }
      case 'quality': simulation.quality(data.level); break;
      case 'addAssets': if (simulation.assets(data.count, new Uint8Array(data.bytes))) prepare(); break;
      case 'audio': audio.update(data.report); break;
      case 'gamepads': pads(data.list); break;
      case 'still': {
        previous = undefined;
        still = data.on;
        counted = undefined;
        // A browser that stops the page can stop this worker before it hears of it.
        // So the game stands still since the page said so, or its last step after that.
        const since = Math.max(data.at, stepped);
        SimulationWorker.stand_still(still, (now() - since) / 1000);
        audio.hold(still, since);
        if (!still && playing) simulation.resume();
        schedule();
        break;
      }
    }
  };
}

// Every worker of a crew (page.js openCrew). The first one runs the simulation
// and gives the page the memory. The page starts the others on it, and they
// stay in the engine for the Actors' parallel phases.
function crewWorker() {
  self.window = self;
  self.Window = self.DedicatedWorkerGlobalScope;
  // An event listener's rejected promise alone never fires Worker.onerror.
  // The page can recover even while its simulation waits for a failed helper.
  self.onmessage = ({data}) => start(data).catch(error => self.reportError(error));
  async function start(data) {
    if (data.memory) {
      // Until serve_actors this helper owns no jobs. Once inside the engine
      // a crash must reach the page, which can still stop the whole crew.
      try {
        await __wbg_init({module_or_path: data.module, memory: data.memory});
      } catch (error) {
        console.warn('Could not initialize an Actor worker', error);
        return self.close();
      }
      return serve_actors();
    }
    const module = await compilePlayer(data.wasm);
    const {memory} = await __wbg_init({module_or_path: module});
    expect_actor_workers(data.hands);
    simulationWorker(data.port);
    self.postMessage({module, memory});
  }
}
