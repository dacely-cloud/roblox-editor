// Web Audio API backend for Roblox Sound playback (OGG/MP3/WAV/FLAC decoded
// natively by the browser off the main thread, with 3D spatial gain/pan,
// looping/regions, pause/resume/seek, and SoundGroup mixing).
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
  // Bound concurrent browser decoders independently of the compressed file limit.
  const pump = () => {
    while (!closed && pending < 2 && waiting.length) {
      const job = waiting.shift();
      if (!Array.from(voices.values()).some(v => v.hash === job.hash)) {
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
      const firstKey = bufferCache.keys().next().value;
      if (!firstKey || firstKey === keepKey) break;
      const old = bufferCache.get(firstKey);
      if (old && old.bytes) bufferCacheBytes = Math.max(0, bufferCacheBytes - old.bytes);
      bufferCache.delete(firstKey);
    }
  };
  // Active/paused voices by String(key)
  const voices = new Map();
  // Pre-configured spatial/group settings by String(key) -> { gain, pan }
  const configs = new Map();
  const finishedKeys = [];
  const loopCounts = new Map();

  const updateMaster = () => {
    if (!masterGain || !ctx) return;
    const g = muted ? 0.0 : Math.max(0.0, Math.min(4.0, masterVol * studioMain));
    masterGain.gain.setValueAtTime(g, ctx.currentTime);
  };

  const ensureCtx = () => {
    if (!AudioCtx || closed) return null;
    if (!ctx) {
      try {
        ctx = new AudioCtx();
        masterGain = ctx.createGain();
        masterGain.connect(ctx.destination);
        ctx.onstatechange = () => window.__rswAudioState?.(ctx.state, voices.size);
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
    if (waiting.length >= 32) return Promise.resolve(null);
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

  const applyVoiceGainPan = (v) => {
    if (!ctx) return;
    const cfg = configs.get(v.key);
    const sg = cfg ? cfg.gain : 1.0;
    const pan = cfg ? cfg.pan : 0.0;
    const total = Math.max(0.0, Math.min(4.0, v.volume * sg));
    if (v.gainNode) v.gainNode.gain.setValueAtTime(total, ctx.currentTime);
    if (v.panNode && typeof v.panNode.pan !== "undefined") {
      const p = Number.isFinite(pan) ? Math.max(-1.0, Math.min(1.0, pan)) : 0.0;
      v.panNode.pan.setValueAtTime(p, ctx.currentTime);
    }
  };

  const stopNode = (v) => {
    if (v.src) {
      const s = v.src;
      v.src = null;
      s.onended = null;
      try { s.stop(); } catch {}
      try { s.disconnect(); } catch {}
    }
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
    if (!v.gainNode) {
      v.gainNode = c.createGain();
      if (typeof c.createStereoPanner === "function") {
        v.panNode = c.createStereoPanner();
        v.gainNode.connect(v.panNode);
        v.panNode.connect(masterGain);
      } else {
        v.gainNode.connect(masterGain);
      }
    }
    src.connect(v.gainNode);
    applyVoiceGainPan(v);

    const myGen = v.gen;
    src.onended = () => {
      if (v.src !== src || v.gen !== myGen) return;
      v.src = null;
      if (!v.paused && !v.looped) {
        v.playing = false;
        v.offset = pEnd;
        voices.delete(v.key);
        configs.delete(v.key);
        if (!voices.size) window.__rswAudioState?.(ctx?.state, 0);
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
    configure(keyStr, gain, pan) {
      configs.set(keyStr, { gain: Number.isFinite(gain) ? gain : 1.0, pan: Number.isFinite(pan) ? pan : 0.0 });
      const v = voices.get(keyStr);
      if (v) applyVoiceGainPan(v);
    },
    play(keyStr, bytesU8, hashStr, volume, speed, looped, startSec, playStart, playEnd, loopStart, loopEnd) {
      const c = ensureCtx();
      if (!c) return;
      const prev = voices.get(keyStr);
      if (!prev && voices.size >= 128) return;
      const gen = prev ? prev.gen + 1 : 1;
      if (prev) stopNode(prev);
      const v = {
        key: keyStr, hash: hashStr,
        gen,
        buf: null,
        src: null,
        gainNode: prev ? prev.gainNode : null,
        panNode: prev ? prev.panNode : null,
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
      window.__rswAudioState?.(c.state, voices.size);
      getBuffer(c, bytesU8, hashStr).then((buf) => {
        const cur = voices.get(keyStr);
        // A replacement after Stop or Restart can reuse both key and generation.
        if (cur !== v || cur.gen !== gen) return;
        if (!buf) {
          voices.delete(keyStr);
          configs.delete(keyStr);
          if (!voices.size) window.__rswAudioState?.(ctx?.state, 0);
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
    stop(keyStr) {
      const v = voices.get(keyStr);
      if (v) {
        v.gen += 1;
        v.playing = false;
        stopNode(v);
        if (v.gainNode) { try { v.gainNode.disconnect(); } catch {} }
        if (v.panNode) { try { v.panNode.disconnect(); } catch {} }
        voices.delete(keyStr);
      }
      configs.delete(keyStr);
      if (!voices.size) window.__rswAudioState?.(ctx?.state, 0);
    },
    stopAll() {
      for (const keyStr of Array.from(voices.keys())) {
        this.stop(keyStr);
      }
      for (const job of waiting.splice(0)) job.done(null);
      configs.clear();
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
      applyVoiceGainPan(v);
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
        voices: Array.from(voices, ([key, v]) => [key, v.playing && !v.paused, computePosition(v)]),
      };
    },
  };
})();
