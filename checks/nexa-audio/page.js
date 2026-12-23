// Runs web/audio.js on an OfflineAudioContext, whose clock is the rendering
// itself, and measures what comes out. check.mjs serves it.
const RATE = 48000;
const source = await (await fetch('/audio.js')).text();

// A 16-bit WAV of `sample(t)`, for one channel or an array of them.
function wav(seconds, ...sides) {
  const frames = Math.round(seconds * RATE), width = sides.length * 2;
  const view = new DataView(new ArrayBuffer(44 + frames * width));
  const text = (at, word) => [...word].forEach((c, i) => view.setUint8(at + i, c.charCodeAt(0)));
  text(0, 'RIFF'); view.setUint32(4, 36 + frames * width, true); text(8, 'WAVEfmt ');
  view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, sides.length, true);
  view.setUint32(24, RATE, true); view.setUint32(28, RATE * width, true);
  view.setUint16(32, width, true); view.setUint16(34, 16, true);
  text(36, 'data'); view.setUint32(40, frames * width, true);
  for (let i = 0; i < frames; i++) sides.forEach((side, c) =>
    view.setInt16(44 + i * width + c * 2, Math.round(32767 * Math.max(-1, Math.min(1, side(i / RATE)))), true));
  return new Uint8Array(view.buffer);
}
const sine = (hz, gain = 0.25) => t => gain * Math.sin(2 * Math.PI * hz * t);

// Plays `script`, a list of [seconds, action(audio)], and returns both sides
// and the seconds of rendering per second of sound.
async function run(seconds, script) {
  const ctx = new OfflineAudioContext(2, Math.round(seconds * RATE), RATE);
  Object.defineProperty(ctx, 'state', {value: 'running'});
  window.AudioContext = function () { return ctx; };
  window.eval(source);
  const audio = window.__rswAudio;
  const go = () => OfflineAudioContext.prototype.resume.call(ctx);
  const [first, ...later] = script;
  await first[1](audio);
  // Decoding finishes before the clock starts.
  await new Promise(done => setTimeout(done, 150));
  for (const [at, act] of later) void ctx.suspend(at).then(() => { act(audio); return go(); });
  const began = performance.now();
  const out = await ctx.startRendering();
  const cost = (performance.now() - began) / 1000 / seconds;
  return {l: out.getChannelData(0), r: out.getChannelData(1), cost, audio};
}
const heard = (changes = {}) => JSON.stringify({g: 1, p: null, b: null, s: 0, e: [], groups: [], ...changes});
const play = (audio, key, bytes, {looped = false, start = 0, volume = 1, how} = {}) => {
  audio.configure(key, heard(how));
  audio.play(key, bytes, key + bytes.length + Math.random(), volume, 1, looped, start, -1, -1, -1, -1);
};
const part = (x, from, to) => x.subarray(Math.round(from * RATE), Math.round(to * RATE));
const rms = x => Math.sqrt(x.reduce((sum, v) => sum + v * v, 0) / x.length);
const db = x => 20 * Math.log10(Math.max(x, 1e-9));
// Amplitude of one frequency.
function tone(x, hz) {
  let re = 0, im = 0, weight = 0;
  for (let i = 0; i < x.length; i++) {
    const w = 0.5 - 0.5 * Math.cos(2 * Math.PI * i / x.length);
    re += w * x[i] * Math.cos(2 * Math.PI * hz * i / RATE);
    im += w * x[i] * Math.sin(2 * Math.PI * hz * i / RATE);
    weight += w;
  }
  return 2 * Math.hypot(re, im) / weight;
}
// The sharpest corner of a waveform. A click is far above the sound's own.
const corner = x => {
  let most = 0;
  for (let i = 2; i < x.length; i++) most = Math.max(most, Math.abs(x[i] - 2 * x[i - 1] + x[i - 2]));
  return most;
};
const loop = wav(1, sine(440));

const results = {};
{
  // The graph's blocks, uneven as game frames are, join without a seam.
  let sent = 0;
  const wave = sine(997);
  const feed = audio => {
    const target = 4096;
    const frames = Math.max(0, Math.round(target - Math.max(0, audio.graphQueued())));
    const block = new Float32Array(frames * 2);
    for (let i = 0; i < frames; i++, sent++) { block[2 * i] = wave(sent / RATE); block[2 * i + 1] = -block[2 * i]; }
    audio.graph(block);
  };
  const script = [[0, feed]];
  for (let t = 0.0167; t < 1.9; t += 0.008 + 0.03 * ((script.length * 7) % 5) / 5) script.push([Math.ceil(t * 375) / 375, feed]);
  const {l, r} = await run(2, script);
  const from = l.findIndex(v => v !== 0) - 1;
  let error = 0;
  for (let i = 0; i < 1.8 * RATE; i++) error = Math.max(error, Math.abs(l[from + i] - wave(i / RATE)), Math.abs(l[from + i] + r[from + i]));
  results.graph = {blocks: script.length, delay: from / RATE, error};
}
{
  const plain = await run(1, [[0, a => play(a, '1', loop, {looped: true})]]);
  const own = corner(part(plain.l, 0.1, 0.9));
  const at = async (name, ...acts) => {
    const {l} = await run(1, [[0, a => play(a, '1', loop, {looped: true, how: {p: 0}})], ...acts]);
    results.clicks[name] = corner(l) / own;
  };
  results.level = {mono2d: [db(tone(part(plain.l, 0.1, 0.9), 440)), db(tone(part(plain.r, 0.1, 0.9), 440))]};
  results.clicks = {};
  const odd = 0.30133333333333334;
  await at('stop', [odd, a => a.stop('1')]);
  await at('pause and resume', [odd, a => a.pause('1')], [0.6, a => a.resume('1')]);
  await at('seek', [odd, a => a.seek('1', 0.1234)]);
  await at('volume', [odd, a => a.setVolume('1', 0.1)]);
  await at('pan', [odd, a => a.configure('1', heard({p: 1}))], [0.6, a => a.configure('1', heard({p: -1}))]);
  await at('occlusion', [odd, a => a.configure('1', heard({p: 0, b: [0.5, 0.2, 0.05]}))], [0.6, a => a.configure('1', heard({p: 0, b: null}))]);
  await at('mute', [odd, a => a.setMuted(true)]);
}
for (const [name, p] of [['left', -1], ['middle', 0], ['right', 1]]) {
  const {l, r} = await run(0.5, [[0, a => play(a, '1', wav(0.5, sine(440), sine(440)), {how: {p}})]]);
  results.level[name] = [db(rms(part(l, 0.1, 0.4)) * Math.SQRT2), db(rms(part(r, 0.1, 0.4)) * Math.SQRT2)];
}
const chord = [100, 1300, 12000];
const three = wav(1, t => chord.reduce((sum, hz) => sum + sine(hz, 0.2)(t), 0));
const response = async how => {
  const {l} = await run(1, [[0, a => play(a, '1', three, {how})]]);
  return chord.map(hz => db(tone(part(l, 0.3, 0.9), hz) / 0.2));
};
results.bands = await response({b: [0.5, 0.1, 0.01]});
results.equalizer = await response({e: [['1', 'EqualizerSoundEffect', [-20, 0, 6]]]});
results.group = await response({groups: [{id: '7', g: 0.5, e: [['2', 'EqualizerSoundEffect', [0, 0, -40]]]}, {id: '8', g: 0.5, e: []}]});
{
  const click = wav(0.05, t => (t < 0.001 ? 0.8 : 0));
  const {l} = await run(1, [[0, a => play(a, '1', wav(0.9, t => (t < 0.001 ? 0.8 : 0)), {how: {e: [['1', 'EchoSoundEffect', [0.25, 0.5, -6, 0]]]}})]]);
  const start = l.findIndex(v => Math.abs(v) > 0.1);
  const peak = at => Math.max(...part(l, start / RATE + at - 0.002, start / RATE + at + 0.003).map(Math.abs));
  results.echo = [0.003, 0.25, 0.5].map(peak);
  const noise = await run(3, [[0, a => play(a, '1', wav(2.9, t => (t < 0.02 ? Math.random() - 0.5 : 0)), {how: {e: [['1', 'ReverbSoundEffect', [1.5, 1, 1, 0, -80]]]}})]]);
  results.reverb = {fall: db(rms(part(noise.l, 0.2, 0.3))) - db(rms(part(noise.l, 0.95, 1.05))), sides: rms(part(noise.l, 0.2, 0.6)) / rms(part(noise.r, 0.2, 0.6))};
  const simulated = await run(2, [[0, a => {
    a.setRoom(1, 0.5, 0.03);
    play(a, '1', wav(1.9, t => (t < 0.02 ? Math.random() - 0.5 : 0)), {how: {p: 0, s: 1}});
  }]]);
  const from = simulated.l.findIndex(v => v !== 0) / RATE;
  results.room = {dry: db(rms(part(simulated.l, from, from + 0.02))), gap: db(rms(part(simulated.l, from + 0.022, from + 0.028))), wet: db(rms(part(simulated.l, from + 0.05, from + 0.1))),
    fall: db(rms(part(simulated.l, from + 0.1, from + 0.2))) - db(rms(part(simulated.l, from + 0.6, from + 0.7)))};
}
{
  const through = async (kind, values, bytes = loop) => (await run(1, [[0, a => play(a, '1', bytes, {how: {e: [['1', kind, values]]}})]])).l;
  const up = await through('PitchShiftSoundEffect', [2]), down = await through('PitchShiftSoundEffect', [0.5]);
  const near = (x, hz) => Math.max(...Array.from({length: 41}, (_, i) => tone(part(x, 0.2, 0.9), hz - 20 + i)));
  results.pitch = {up: [db(near(up, 880)), db(near(up, 440))], down: [db(near(down, 220)), db(near(down, 440))]};
  const loud = await through('CompressorSoundEffect', [-40, 4, 0.01, 0.1, 0]);
  results.compressor = db(tone(part(loud, 0.5, 0.9), 440));
  const shaken = await through('TremoloSoundEffect', [5, 1, 0.5]);
  const windows = Array.from({length: 80}, (_, i) => rms(part(shaken, 0.1 + i / 100, 0.11 + i / 100)));
  results.tremolo = [Math.min(...windows), Math.max(...windows)];
  const bent = await through('DistortionSoundEffect', [0.5]);
  results.distortion = Math.max(...part(bent, 0.1, 0.9));
  const chorus = await through('ChorusSoundEffect', [0.5, 0.15, 0.5]), flange = await through('FlangeSoundEffect', [0.5, 0.15, 0.5]);
  results.modulated = [corner(part(chorus, 0.2, 0.9)) / corner(loop.length ? part(up, 0.2, 0.9) : up), rms(part(chorus, 0.2, 0.9)), rms(part(flange, 0.2, 0.9))];
}
results.cost = {};
for (const [name, how] of [['plain', {p: 0.3}], ['occluded', {p: 0.3, b: [0.5, 0.2, 0.1]}], ['in a room', {p: 0.3, s: 0.4}], ['effects', {p: 0.3, e: [['1', 'EchoSoundEffect', [0.2, 0.5, -6, 0]], ['2', 'EqualizerSoundEffect', [0, 0, -6]]]}], ['plain', {p: 0.3}]]) {
  const {cost, audio} = await run(4, [[0, a => {
    a.setRoom(1.5, 0.3, 0.02);
    for (let i = 0; i < 200; i++) play(a, String(i), loop, {looped: true, volume: 0.02, how});
  }]]);
  results.cost[name] = {voices: audio.playingCount(), share: cost};
}
{
  const {audio} = await run(0.2, [[0, a => a.decode(5, wav(0.25, sine(440), sine(220)))]]);
  const [[id, rate, sides]] = audio.takeDecoded();
  results.decode = {id, rate, sides: sides.length, frames: sides[0].length};
}
await fetch('/done', {method: 'POST', body: JSON.stringify(results)});
