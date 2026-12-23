// Web Audio API backend for Roblox Sound playback (OGG/MP3/WAV/FLAC decoded
// natively by the browser off the main thread, with 3D spatial gain/pan,
// looping/regions, pause/resume/seek, SoundEffects and SoundGroup buses), and
// the output of the Audio* graph, which the engine renders in blocks.
(() => {
  const AudioCtx = window.AudioContext || window.webkitAudioContext;
  let ctx = null;
  let masterGain = null;
  let masterVol = 1.0;
  let studioMain = 1.0;
  let muted = false;
  let closed = false;
  let pending = 0;
  const waiting = [];
  // The engine's and Studio's rate. The browser resamples the whole output once.
  const RATE = 48000;
  // Files decoded for the engine's own use, until it takes them.
  let decoded = [];
  let decoding = 0;
  // The end of the graph's last block in frames of the context's clock.
  let graphEnd = 0;
  let graphFrames = 0;
  let graphOpen = false;
  // Bound concurrent browser decoders independently of the compressed file limit.
  const pump = () => {
    while (!closed && pending < 2 && waiting.length) {
      const job = waiting.shift();
      if (job.hash && !Array.from(voices.values()).some(v => v.hash === job.hash)) {
        job.done(null);
        continue;
      }
      pending++;
      void job.ctx.decodeAudioData(job.bytes).then(job.done, () => job.done(null)).finally(() => {
        pending--;
        pump();
      });
    }
  };

  // Decoded AudioBuffer cache by content hash -> { buf, promise, duration, bytes }
  const bufferCache = new Map();
  let bufferCacheBytes = 0;
  const maxAudioCacheBytes = () =>
    (typeof window.__rswIsMobile === "function" && window.__rswIsMobile())
      ? 24 * 1024 * 1024
      : 128 * 1024 * 1024;
  const evictAudioCache = (keepKey) => {
    const limit = maxAudioCacheBytes();
    while ((bufferCacheBytes > limit || bufferCache.size > 192) && bufferCache.size > 0) {
      // (one still decoding holds nothing yet, and a sound waits for it)
      const firstKey = bufferCache.keys().find(key => !bufferCache.get(key).promise);
      if (!firstKey || firstKey === keepKey) break;
      const old = bufferCache.get(firstKey);
      if (old && old.bytes) bufferCacheBytes = Math.max(0, bufferCacheBytes - old.bytes);
      bufferCache.delete(firstKey);
    }
  };
  // Active/paused voices by String(key)
  const voices = new Map();
  // How each sound is heard, by String(key): {o its own id, g gain, p pan or
  // null, b bands, s share of the room, e effects [id, kind, parameters,
  // seconds it rings on, id of its side chain], groups root first [{id, g, e}]}
  const configs = new Map();
  const plain = {o: '0', g: 1, p: null, b: null, s: 0, e: [], groups: []};
  const buses = new Map();
  let room = null;
  const finishedKeys = [];
  const loopCounts = new Map();

  const updateMaster = () => {
    if (!masterGain || !ctx) return;
    const g = muted ? 0.0 : Math.max(0.0, Math.min(4.0, masterVol * studioMain));
    glide(masterGain.gain, g);
  };

  // A gain that jumps clicks. The first value a node gets is where it starts.
  // (Ramps end: a param with an open one is computed for every sample.)
  const glides = new WeakMap();
  const glide = (param, value, seconds = 0.01) => {
    const now = ctx.currentTime, last = glides.get(param);
    if (last?.value === value) return;
    if (last) {
      const at = last.value + (last.from - last.value) * within((last.end - now) / last.seconds, 0, 1);
      param.cancelScheduledValues(now);
      param.setValueAtTime(at, now);
      param.linearRampToValueAtTime(value, now + seconds);
      glides.set(param, {value, from: at, end: now + seconds, seconds});
    } else {
      param.setValueAtTime(value, now);
      glides.set(param, {value, from: value, end: now, seconds});
    }
  };
  const level = value => {
    const node = ctx.createGain();
    glide(node.gain, value);
    return node;
  };
  const db = value => 10 ** (value / 20);
  const within = (value, low, high) => Math.max(low, Math.min(high, value));

  // Three bands split at 400 Hz and 4 kHz with a gain each. Transparent at [1, 1, 1].
  const bandSplit = () => {
    const [mid, high] = [400, 4000].map(hz => {
      const shelf = ctx.createBiquadFilter();
      shelf.type = 'highshelf';
      shelf.frequency.value = hz;
      shelf.gain.automationRate = 'k-rate';
      return shelf;
    });
    const output = level(1);
    mid.connect(high).connect(output);
    const part = (a, b) => within(20 * Math.log10(Math.max(a, 1e-4) / Math.max(b, 1e-4)), -80, 80);
    return {
      input: mid, output,
      set([a, b, c]) {
        glide(output.gain, a);
        glide(mid.gain, part(b, a));
        glide(high.gain, part(c, b));
      },
    };
  };

  // A stereo impulse response of `decay` seconds to -60 dB, high tones first.
  const tail = (decay, energy) => {
    const seconds = within(decay, 0.1, 8);
    const length = Math.ceil(seconds * ctx.sampleRate);
    const buffer = ctx.createBuffer(2, length, ctx.sampleRate);
    for (let c = 0; c < 2; c++) {
      const data = buffer.getChannelData(c);
      let smooth = 0, sum = 0;
      for (let i = 0; i < length; i++) {
        const t = i / length;
        smooth += (0.9 - 0.75 * t) * (Math.random() * 2 - 1 - smooth);
        data[i] = smooth * 10 ** (-3 * t);
        sum += data[i] * data[i];
      }
      const scale = Math.sqrt(energy / sum);
      for (let i = 0; i < length; i++) data[i] *= scale;
    }
    return buffer;
  };
  const convolver = (decay, energy) => {
    const node = ctx.createConvolver();
    node.normalize = false;
    node.buffer = tail(decay, energy);
    return node;
  };

  const oscillator = (hz, cosine) => {
    const node = ctx.createOscillator();
    if (cosine) node.setPeriodicWave(ctx.createPeriodicWave(new Float32Array([0, 1]), new Float32Array(2), {disableNormalization: true}));
    glide(node.frequency, hz);
    node.start();
    return node;
  };

  // A looped control signal for the two reading heads of a pitch shift.
  const sweep = (shape, offset) => {
    const length = Math.round(ctx.sampleRate / 10);
    const buffer = ctx.createBuffer(1, length, ctx.sampleRate);
    const data = buffer.getChannelData(0);
    for (let i = 0; i < length; i++) data[i] = shape((i / length + offset) % 1);
    const node = ctx.createBufferSource();
    node.buffer = buffer;
    node.loop = true;
    node.start();
    return node;
  };

  // One node chain per SoundEffect, with the arithmetic of the native mixer's
  // (audio_dsp.rs). Each returns {input, output, set(parameters), sources}.
  const effects = {
    EqualizerSoundEffect() {
      const bands = bandSplit();
      return {...bands, set: p => bands.set(p.map(gain => db(within(gain, -80, 10))))};
    },
    EchoSoundEffect() {
      const input = level(1), output = level(1), delay = ctx.createDelay(5);
      const back = level(0), wet = level(0), dry = level(1);
      input.connect(dry).connect(output);
      input.connect(delay).connect(wet).connect(output);
      delay.connect(back).connect(delay);
      return {
        input, output,
        set([time, feedback, wetLevel, dryLevel]) {
          glide(delay.delayTime, within(time, 0.003, 5));
          glide(back.gain, within(feedback, 0, 0.99));
          glide(wet.gain, db(wetLevel));
          glide(dry.gain, db(dryLevel));
        },
      };
    },
    ReverbSoundEffect() {
      const input = level(1), output = level(1), wet = level(0), dry = level(1);
      input.connect(dry).connect(output);
      wet.connect(output);
      let shape, convolve;
      return {
        input, output,
        set([decay, density, diffusion, wetLevel, dryLevel]) {
          glide(wet.gain, db(wetLevel));
          glide(dry.gain, db(dryLevel));
          const next = `${decay} ${diffusion}`;
          if (next === shape) return;
          shape = next;
          if (convolve) { input.disconnect(convolve); convolve.disconnect(); }
          // The steady level of the native mixer's four combs.
          const kept = 10 ** (-3 * 0.0379 / Math.max(0.1, decay)) * (1 - 0.15 * diffusion);
          convolve = convolver(decay, 0.25 / (1 - kept * kept));
          input.connect(convolve).connect(wet);
        },
      };
    },
    CompressorSoundEffect(side) {
      const press = ctx.createDynamicsCompressor(), makeUp = level(1);
      press.knee.value = 0;
      const set = ([threshold, ratio, attack, release, makeup]) => {
        const low = within(threshold, -100, 0), r = within(ratio, 1, 20);
        glide(press.threshold, low);
        glide(press.ratio, r);
        glide(press.attack, within(attack, 0, 1));
        glide(press.release, within(release, 0, 1));
        // Web Audio adds its own make-up gain, 0.6 of the reduction at 0 dB.
        glide(makeUp.gain, db(makeup + 0.6 * low * (1 - 1 / r)));
      };
      if (side === '0') {
        press.connect(makeUp);
        return {input: press, output: makeUp, set};
      }
      // The node gives both its channels one gain, from the louder. The side
      // chain is the left one; a steady signal far below any threshold is the
      // right one and comes out as that gain, which the sound is multiplied by.
      const PILOT = 1e-6;
      const input = level(0), merge = ctx.createChannelMerger(2), split = ctx.createChannelSplitter(2);
      const pilot = ctx.createConstantSource(), scale = level(1 / PILOT);
      pilot.offset.value = PILOT;
      pilot.connect(merge, 0, 1);
      merge.connect(press).connect(split);
      split.connect(scale, 1);
      scale.connect(makeUp).connect(input.gain);
      pilot.start();
      let from;
      const follow = next => {
        if (next === from) return;
        // (an output that has ended is disconnected already)
        try { from?.disconnect(merge); } catch {}
        next?.connect(merge, 0, 0);
        from = next;
      };
      const update = () => follow(heard.get(side));
      followers.add(update);
      update();
      return {
        input, output: input, set, sources: [pilot],
        end() { followers.delete(update); follow(); },
      };
    },
    ChorusSoundEffect: () => modulated(0.02, 0),
    // (a delay inside a loop is at least one block of 128 frames)
    FlangeSoundEffect: () => modulated(0.002, 0.5),
    DistortionSoundEffect() {
      const input = ctx.createWaveShaper();
      return {
        input, output: input,
        set([amount]) {
          const part = within(amount, 0, 0.9999), k = 2 * part / (1 - part);
          input.curve = Float32Array.from({length: 4097}, (_, i) => {
            const x = i / 2048 - 1;
            return (1 + k) * x / (1 + k * Math.abs(x));
          });
        },
      };
    },
    TremoloSoundEffect() {
      const input = level(1), depth = level(0), wave = oscillator(5);
      wave.connect(depth).connect(input.gain);
      return {
        input, output: input, sources: [wave],
        set([hz, amount]) {
          const d = within(amount, 0, 1) / 2;
          glide(wave.frequency, hz);
          glide(input.gain, 1 - d);
          glide(depth.gain, -d);
        },
      };
    },
    PitchShiftSoundEffect() {
      const input = level(1), output = level(1), dry = level(1), wet = level(0);
      input.connect(dry).connect(output);
      wet.connect(output);
      const sources = [], ramps = [];
      for (const offset of [0, 0.5]) {
        const delay = ctx.createDelay(0.1), head = level(0);
        const up = sweep(t => t, offset), down = sweep(t => 1 - t, offset), fade = sweep(t => 1 - Math.abs(2 * t - 1), offset);
        const rise = level(0), fall = level(0);
        up.connect(rise).connect(delay.delayTime);
        down.connect(fall).connect(delay.delayTime);
        fade.connect(head.gain);
        input.connect(delay).connect(head).connect(wet);
        sources.push(up, down, fade);
        ramps.push([rise, fall]);
      }
      return {
        input, output, sources,
        set([octave]) {
          const pitch = within(octave, 0.5, 2), on = Math.abs(pitch - 1) > 1e-6;
          glide(dry.gain, on ? 0 : 1);
          glide(wet.gain, on ? 1 : 0);
          for (const source of sources) glide(source.playbackRate, 2 * Math.abs(1 - pitch));
          for (const [rise, fall] of ramps) {
            glide(rise.gain, pitch < 1 ? 0.05 : 0);
            glide(fall.gain, pitch > 1 ? 0.05 : 0);
          }
        },
      };
    },
  };

  function modulated(base, feedback) {
    const input = level(1), output = level(1), dry = level(1), wet = level(0);
    input.channelCount = 2;
    input.channelCountMode = 'explicit';
    const split = ctx.createChannelSplitter(2), merge = ctx.createChannelMerger(2);
    input.connect(dry).connect(output);
    input.connect(split);
    merge.connect(wet).connect(output);
    const sources = [oscillator(0.5), oscillator(0.5, true)];
    const swings = sources.map((wave, c) => {
      const delay = ctx.createDelay(0.1), swing = level(0);
      delay.delayTime.value = base;
      wave.connect(swing).connect(delay.delayTime);
      split.connect(delay, c);
      delay.connect(merge, 0, c);
      if (feedback) delay.connect(level(feedback)).connect(delay);
      return swing;
    });
    return {
      input, output, sources,
      set([rate, depth, mix]) {
        const m = within(mix, 0, 1);
        for (const wave of sources) glide(wave.frequency, within(rate, 0, 20));
        for (const swing of swings) glide(swing.gain, base * within(depth, 0, 1));
        glide(dry.gain, 1 - m);
        glide(wet.gain, m);
      },
    };
  }

  // `strip` leads its input through its effects to its output, whichever they are now.
  // Where the Sounds and SoundGroups that play now come out, by their own id.
  const heard = new Map();
  const followers = new Set();
  const hear = (id, output) => {
    if (heard.get(id) === output) return;
    if (output) heard.set(id, output);
    else heard.delete(id);
    for (const update of followers) update();
  };
  const newStrip = () => ({input: level(1), output: ctx.createGain(), chain: [], shape: null, bands: null});
  const release = nodes => {
    for (const {output, sources = [], end} of nodes) {
      output.disconnect();
      end?.();
      for (const source of sources) source.stop();
    }
  };
  const wire = (strip, list, bands) => {
    const known = list.filter(([, kind]) => Object.hasOwn(effects, kind));
    if (bands && !strip.bands) {
      strip.bands = bandSplit();
      // A sound already heard glides into it.
      if (strip.shape !== null) strip.bands.set([1, 1, 1]);
    }
    const name = ([id, kind, , , side]) => id + kind + side;
    const shape = known.map(name).join() + !!strip.bands;
    if (shape !== strip.shape) {
      strip.shape = shape;
      const old = new Map(strip.chain.map(effect => [effect.key, effect]));
      strip.input.disconnect();
      for (const effect of strip.chain) effect.output.disconnect();
      strip.chain = known.map(effect => {
        const key = name(effect), kept = old.get(key);
        old.delete(key);
        return kept ?? {...effects[effect[1]](effect[4]), key};
      });
      release(old.values());
      let last = strip.input;
      for (const effect of strip.chain) { last.connect(effect.input); last = effect.output; }
      // The room takes the sound here, before what the way does to it.
      strip.tap = last;
      strip.send = null;
      if (strip.bands) { last.connect(strip.bands.input); last = strip.bands.output; }
      last.connect(strip.output);
    }
    known.forEach(([, , values], i) => {
      const effect = strip.chain[i], text = values.join();
      if (effect.text !== text) effect.set(values);
      effect.text = text;
    });
    strip.ring = known.reduce((sum, [, , , seconds]) => sum + seconds, 0);
    strip.bands?.set(bands ?? [1, 1, 1]);
  };
  const busFor = groups => {
    let parent = masterGain;
    for (const {id, g, e} of groups) {
      let bus = buses.get(id);
      if (!bus) {
        buses.set(id, bus = newStrip());
        bus.output.connect(parent);
        hear(id, bus.output);
      }
      glide(bus.output.gain, g);
      wire(bus, e);
      parent = bus.input;
    }
    return parent;
  };

  const sounding = () => voices.size + (graphOpen ? 1 : 0);
  const ensureCtx = () => {
    if (!AudioCtx || closed) return null;
    if (!ctx) {
      try {
        try { ctx = new AudioCtx({sampleRate: RATE}); } catch { ctx = new AudioCtx(); }
        masterGain = ctx.createGain();
        masterGain.connect(ctx.destination);
        ctx.onstatechange = () => window.__rswAudioState?.(ctx.state, sounding());
        updateMaster();
      } catch {
        return null;
      }
    }
    if (ctx.state === "suspended") {
      ctx.resume().catch(() => {});
    }
    return ctx;
  };

  const unlockOnGesture = () => {
    if (ctx && ctx.state === "suspended") {
      ctx.resume().catch(() => {});
    }
  };
  window.addEventListener("pointerdown", unlockOnGesture, { capture: true, passive: true });
  window.addEventListener("keydown", unlockOnGesture, { capture: true, passive: true });
  window.addEventListener("touchstart", unlockOnGesture, { capture: true, passive: true });

  const getBuffer = (c, bytesU8, hashStr) => {
    const hit = bufferCache.get(hashStr);
    if (hit && hit.buf) return Promise.resolve(hit.buf);
    if (hit && hit.promise) return hit.promise;
    // Slice to an independent ArrayBuffer because decodeAudioData detaches it.
    const ab = bytesU8.buffer.slice(bytesU8.byteOffset, bytesU8.byteOffset + bytesU8.byteLength);
    const entry = { buf: null, duration: hit ? hit.duration : -1, bytes: 0, promise: null };
    const decoded = new Promise(done => waiting.push({ctx: c, hash: hashStr, bytes: ab, done}));
    pump();
    entry.promise = decoded.then(
      (buf) => {
        if (closed || bufferCache.get(hashStr) !== entry) return null;
        entry.promise = null;
        if (!buf) {
          bufferCache.delete(hashStr);
          return null;
        }
        const pcmBytes = (buf.length || 0) * (buf.numberOfChannels || 1) * 4;
        entry.duration = buf.duration || 0;
        const limit = maxAudioCacheBytes();
        if (pcmBytes <= limit) {
          entry.buf = buf;
          entry.bytes = pcmBytes;
          bufferCacheBytes += pcmBytes;
          evictAudioCache(hashStr);
        } else {
          // Too large to pin in cache (e.g. long RPG BGM on mobile): keep duration only,
          // let the active voice hold `buf` and GC it as soon as playback stops.
          entry.buf = null;
          entry.bytes = 0;
        }
        return buf;
      },
      () => {
        bufferCache.delete(hashStr);
        return null;
      }
    );
    bufferCache.set(hashStr, entry);
    return entry.promise;
  };

  const applyVoice = (v) => {
    if (!ctx || !v.strip) return;
    const how = configs.get(v.key) ?? plain;
    const {strip} = v;
    if (how.o !== '0') hear(v.own = how.o, strip.output);
    wire(strip, how.e, how.b);
    glide(strip.output.gain, Math.max(0, v.volume * how.g));
    // In the world a sound is one point. Elsewhere it keeps its channels.
    const placed = how.p !== null && !!v.pan;
    strip.output.channelCountMode = placed ? 'explicit' : 'max';
    strip.output.channelCount = placed ? 1 : 2;
    if (placed) glide(v.pan.pan, within(how.p, -1, 1));
    const bus = busFor(how.groups);
    if (v.bus !== bus || v.placed !== placed) {
      strip.output.disconnect();
      v.pan?.disconnect();
      if (placed) strip.output.connect(v.pan).connect(bus);
      else strip.output.connect(bus);
      v.bus = bus;
      v.placed = placed;
    }
    if (how.s > 0 && !strip.send && room) {
      strip.send = level(0);
      strip.tap.connect(strip.send).connect(room.input);
    }
    if (strip.send) glide(strip.send.gain, room ? v.volume * how.s : 0);
  };

  // Fades the recording out within a hundredth of a second, then ends it.
  const stopNode = (v) => {
    if (!v.src) return;
    const {src, cut} = v;
    v.src = v.cut = null;
    src.onended = () => cut.disconnect();
    glide(cut.gain, 0);
    try { src.stop(ctx.currentTime + 0.015); } catch {}
  };
  // Voices that ended and whose effects still sound, with what ends each.
  const ringing = new Map();
  const dropVoice = (v, cut = false) => {
    stopNode(v);
    const {strip, pan} = v;
    if (!strip) return;
    v.strip = null;
    if (heard.get(v.own) === strip.output) hear(v.own);
    const end = () => {
      ringing.delete(strip);
      release([...strip.chain, strip]);
      strip.send?.disconnect();
      pan?.disconnect();
    };
    if (cut) glide(strip.output.gain, 0);
    ringing.set(strip, [setTimeout(end, 40 + (cut ? 0 : 1000 * (strip.ring ?? 0))), end]);
  };

  const computePosition = (v) => {
    if (!v) return 0;
    const dur = v.buf ? v.buf.duration : 0;
    if (!v.playing || !ctx || v.paused) return v.offset;
    const elapsed = Math.max(0, (ctx.currentTime - v.startedAt) * v.speed);
    let pos = v.offset + elapsed;
    if (v.looped && dur > 0) {
      const lStart = v.loopStart >= 0 ? Math.min(v.loopStart, dur) : (v.playStart >= 0 ? Math.min(v.playStart, dur) : 0);
      const lEnd = v.loopEnd > lStart ? Math.min(v.loopEnd, dur) : (v.playEnd > lStart ? Math.min(v.playEnd, dur) : dur);
      const span = Math.max(0.001, lEnd - lStart);
      if (pos >= lEnd) {
        const loops = Math.floor((pos - lStart) / span);
        if (loops > v.reportedLoops) {
          const delta = loops - v.reportedLoops;
          v.reportedLoops = loops;
          loopCounts.set(v.key, (loopCounts.get(v.key) || 0) + delta);
        }
        pos = lStart + ((pos - lStart) % span);
      }
    } else if (dur > 0) {
      const end = v.playEnd > 0 ? Math.min(v.playEnd, dur) : dur;
      if (pos > end) pos = end;
    }
    return pos;
  };

  const startSource = (v, offsetSec) => {
    const c = ensureCtx();
    if (!c || !v.buf) return;
    stopNode(v);
    const dur = v.buf.duration || 0;
    const pStart = v.playStart >= 0 ? Math.min(v.playStart, dur) : 0;
    const pEnd = v.playEnd > pStart ? Math.min(v.playEnd, dur) : dur;
    let off = Math.max(pStart, offsetSec);
    if (dur > 0 && off >= pEnd) off = pStart;

    const src = c.createBufferSource();
    src.buffer = v.buf;
    src.playbackRate.value = Math.max(0.01, Math.min(20.0, v.speed || 1.0));
    src.loop = !!v.looped;
    if (v.looped) {
      const lStart = v.loopStart >= 0 ? Math.min(v.loopStart, dur) : pStart;
      const lEnd = v.loopEnd > lStart ? Math.min(v.loopEnd, dur) : pEnd;
      if (lStart > 0 || lEnd < dur) {
        src.loopStart = lStart;
        src.loopEnd = lEnd;
      }
    }
    if (!v.strip) {
      v.strip = newStrip();
      v.pan = c.createStereoPanner?.() ?? null;
    }
    // A recording entered midway fades in, or it clicks.
    const cut = level(off > 0 ? 0 : 1);
    glide(cut.gain, 1);
    src.connect(cut).connect(v.strip.input);
    v.cut = cut;
    applyVoice(v);

    const myGen = v.gen;
    src.onended = () => {
      if (v.src !== src || v.gen !== myGen) return;
      v.src = v.cut = null;
      cut.disconnect();
      if (!v.paused && !v.looped) {
        v.playing = false;
        v.offset = pEnd;
        dropVoice(v);
        voices.delete(v.key);
        configs.delete(v.key);
        if (!voices.size) window.__rswAudioState?.(ctx?.state, sounding());
        finishedKeys.push(v.key);
      }
    };

    v.src = src;
    v.offset = off;
    v.startedAt = c.currentTime;
    v.playing = true;
    v.paused = false;
    v.reportedLoops = 0;

    try {
      if (!v.looped && pEnd < dur) {
        src.start(0, off, Math.max(0.001, pEnd - off));
      } else {
        src.start(0, off);
      }
    } catch {
      v.playing = false;
      v.src = null;
    }
  };

  window.__rswAudio = {
    resumeContext() { unlockOnGesture(); },
    close() {
      if (closed) return;
      closed = true;
      this.stopAll();
      bufferCache.clear();
      bufferCacheBytes = 0;
      window.removeEventListener("pointerdown", unlockOnGesture, true);
      window.removeEventListener("keydown", unlockOnGesture, true);
      window.removeEventListener("touchstart", unlockOnGesture, true);
      if (ctx) {
        ctx.onstatechange = null;
        void ctx.close().catch(() => {});
      }
    },
    setMaster(v) { masterVol = Math.max(0, Number(v) || 0); updateMaster(); },
    setStudioMain(v) { studioMain = Math.max(0, Number(v) || 0); updateMaster(); },
    setMuted(on) { muted = !!on; updateMaster(); },
    durationForHash(hashStr) {
      const hit = bufferCache.get(hashStr);
      return hit && hit.duration > 0 ? hit.duration : -1;
    },
    configure(keyStr, text) {
      configs.set(keyStr, JSON.parse(text));
      const v = voices.get(keyStr);
      if (v) applyVoice(v);
    },
    // The simulated surroundings of the listener, or nothing.
    setRoom(decay, wet, delay) {
      if (!decay) {
        if (room) glide(room.wet.gain, 0);
        return;
      }
      if (!ensureCtx()) return;
      if (!room) {
        room = {input: ctx.createGain(), wait: ctx.createDelay(0.2), wet: level(0), decay: 0, tail: null};
        room.input.connect(room.wait);
        room.wet.connect(masterGain);
      }
      glide(room.wet.gain, wet);
      glide(room.wait.delayTime, delay);
      if (Math.abs(Math.log(decay / (room.decay || 1e-6))) < 0.15) return;
      room.decay = decay;
      const old = room.tail, next = level(0);
      const node = convolver(decay, 1);
      room.wait.connect(node).connect(next).connect(room.wet);
      glide(next.gain, 1, 0.2);
      room.tail = {node, fade: next};
      if (old) {
        glide(old.fade.gain, 0, 0.2);
        setTimeout(() => { room.wait.disconnect(old.node); old.fade.disconnect(); }, 400);
      }
    },
    // How many frames of the graph wait to be heard, fewer than none after a
    // gap, or null while the browser holds sound back.
    graphQueued() {
      graphOpen = true;
      const c = ensureCtx();
      if (c?.state !== 'running') return null;
      return graphFrames ? graphEnd - c.currentTime * RATE : 0;
    },
    // Interleaved stereo at 48 kHz, heard right after the last block.
    graph(samples) {
      graphOpen = true;
      const c = ensureCtx();
      if (c?.state !== 'running' || samples.length < 2) return;
      const frames = samples.length >> 1;
      const now = Math.ceil(c.currentTime * RATE);
      if (graphEnd < now + 128) graphEnd = now + 256;
      graphFrames += frames;
      if (graphEnd > now + RATE / 2) return;
      const block = c.createBuffer(2, frames, RATE);
      for (let side = 0; side < 2; side++) {
        const data = block.getChannelData(side);
        for (let i = 0; i < frames; i++) data[i] = samples[2 * i + side];
      }
      const src = c.createBufferSource();
      src.buffer = block;
      src.connect(masterGain);
      src.start(graphEnd / RATE);
      graphEnd += frames;
    },
    // Decodes a file for the engine (AudioPlayer, waveforms). See takeDecoded.
    decode(id, bytes) {
      const c = ensureCtx();
      if (!c) return void decoded.push([id, 0, []]);
      decoding++;
      const file = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
      new Promise(done => { waiting.push({ctx: c, hash: null, bytes: file, done}); pump(); }).then(buf => {
        decoding--;
        decoded.push(buf
          ? [id, buf.sampleRate, Array.from({length: buf.numberOfChannels}, (_, i) => buf.getChannelData(i).slice())]
          : [id, 0, []]);
      });
    },
    takeDecoded: () => decoded.splice(0),
    play(keyStr, bytesU8, hashStr, volume, speed, looped, startSec, playStart, playEnd, loopStart, loopEnd) {
      const c = ensureCtx();
      if (!c) return;
      const prev = voices.get(keyStr);
      const gen = prev ? prev.gen + 1 : 1;
      if (prev) stopNode(prev);
      const v = {
        key: keyStr, hash: hashStr,
        gen,
        buf: null,
        src: null,
        cut: null,
        strip: prev ? prev.strip : null,
        pan: prev ? prev.pan : null,
        bus: prev ? prev.bus : null,
        placed: prev?.placed,
        volume: Math.max(0, Number(volume) || 0),
        speed: Math.max(0.01, Number(speed) || 1.0),
        looped: !!looped,
        offset: Math.max(0, Number(startSec) || 0),
        playStart: Number(playStart),
        playEnd: Number(playEnd),
        loopStart: Number(loopStart),
        loopEnd: Number(loopEnd),
        startedAt: c.currentTime,
        playing: true,
        paused: false,
        reportedLoops: 0,
      };
      voices.set(keyStr, v);
      window.__rswAudioState?.(c.state, sounding());
      getBuffer(c, bytesU8, hashStr).then((buf) => {
        const cur = voices.get(keyStr);
        // A replacement after Stop or Restart can reuse both key and generation.
        if (cur !== v || cur.gen !== gen) return;
        if (!buf) {
          dropVoice(cur);
          voices.delete(keyStr);
          configs.delete(keyStr);
          if (!voices.size) window.__rswAudioState?.(ctx?.state, sounding());
          finishedKeys.push(keyStr);
          return;
        }
        cur.buf = buf;
        if (!cur.paused) {
          startSource(cur, cur.offset);
        }
      });
    },
    seek(keyStr, t) {
      const v = voices.get(keyStr);
      if (!v) return false;
      const target = Math.max(0, Number(t) || 0);
      v.offset = target;
      if (v.buf && v.playing && !v.paused) {
        startSource(v, target);
      }
      return true;
    },
    pause(keyStr) {
      const v = voices.get(keyStr);
      if (!v || v.paused) return;
      v.offset = computePosition(v);
      v.paused = true;
      v.playing = false;
      stopNode(v);
    },
    resume(keyStr) {
      const v = voices.get(keyStr);
      if (!v || !v.paused) return;
      v.paused = false;
      v.playing = true;
      if (v.buf) startSource(v, v.offset);
    },
    // Stops a sound that has left the game, its effects with it.
    cut(keyStr) { this.stop(keyStr, true); },
    stop(keyStr, cut = false) {
      const v = voices.get(keyStr);
      if (v) {
        v.gen += 1;
        v.playing = false;
        dropVoice(v, cut);
        voices.delete(keyStr);
      }
      configs.delete(keyStr);
      if (!voices.size) window.__rswAudioState?.(ctx?.state, sounding());
    },
    stopAll() {
      for (const keyStr of Array.from(voices.keys())) {
        this.cut(keyStr);
      }
      for (const [timer, end] of ringing.values()) { clearTimeout(timer); end(); }
      for (const job of waiting.splice(0)) job.done(null);
      configs.clear();
      release(Array.from(buses.values(), bus => bus.chain).flat());
      for (const bus of buses.values()) release([bus]);
      buses.clear();
      heard.clear();
      if (room) { room.wet.disconnect(); room = null; }
      graphOpen = false;
      graphFrames = 0;
      decoded = [];
      window.__rswAudioState?.(ctx?.state, 0);
      finishedKeys.length = 0;
      loopCounts.clear();
      if (typeof window.__rswIsMobile === "function" && window.__rswIsMobile()) {
        bufferCache.clear();
        bufferCacheBytes = 0;
      }
    },
    setVolume(keyStr, vol) {
      const v = voices.get(keyStr);
      if (!v) return;
      v.volume = Math.max(0, Number(vol) || 0);
      applyVoice(v);
    },
    setSpeed(keyStr, sp) {
      const v = voices.get(keyStr);
      if (!v) return;
      const next = Math.max(0.01, Math.min(20.0, Number(sp) || 1.0));
      if (v.playing && !v.paused && ctx) {
        v.offset = computePosition(v);
        v.startedAt = ctx.currentTime;
      }
      v.speed = next;
      if (v.src) v.src.playbackRate.value = next;
    },
    setLooped(keyStr, l) {
      const v = voices.get(keyStr);
      if (!v) return;
      v.looped = !!l;
      if (v.src) v.src.loop = v.looped;
    },
    isPlaying(keyStr) {
      const v = voices.get(keyStr);
      return !!(v && v.playing && !v.paused);
    },
    position(keyStr) {
      const v = voices.get(keyStr);
      return v ? computePosition(v) : 0;
    },
    playingCount() {
      let n = 0;
      for (const v of voices.values()) {
        if (v.playing && !v.paused) n++;
      }
      return n;
    },
    pollFinished() {
      if (finishedKeys.length === 0) return [];
      return finishedKeys.splice(0);
    },
    pollLooped() {
      // Advance loop tracking for all active looped voices.
      for (const v of voices.values()) {
        if (v.playing && !v.paused && v.looped) computePosition(v);
      }
      if (loopCounts.size === 0) return [];
      const out = [];
      for (const [k, c] of loopCounts.entries()) out.push([k, c]);
      loopCounts.clear();
      return out;
    },
    // Everything the methods above answer, for a player that asks from a worker.
    snapshot() {
      return {
        running: ctx?.state === "running",
        loops: this.pollLooped(),
        finished: this.pollFinished(),
        decoded: this.takeDecoded(),
        busy: voices.size + decoding > 0 || graphOpen,
        graph: graphOpen ? [graphFrames, this.graphQueued()] : null,
        voices: Array.from(voices, ([key, v]) => [key, v.playing && !v.paused, computePosition(v)]),
      };
    },
  };
})();
