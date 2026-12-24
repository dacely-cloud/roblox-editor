import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {setImmediate as tick} from 'node:timers/promises';
import {runInNewContext} from 'node:vm';
import {audioSnapshot} from '../checks/nexa-preview/audio-snapshot.mjs';

const code = readFileSync(new URL('../web/audio.js', import.meta.url), 'utf8');
const bytes = audioSnapshot.subarray(28 + audioSnapshot.readUInt32LE(8));

// Hold decoding until after Restart to reproduce a key being reused by a new game.
function player() {
  const pending = [];
  const sources = [];
  const gains = [];
  const contexts = [];
  class Context {
    constructor() { contexts.push(this); }
    state = 'running';
    currentTime = 0;
    createGain() {
      const gain = {value: 1, cancelScheduledValues() {}, setValueAtTime(value) { this.value = value; }, linearRampToValueAtTime(value) { this.value = value; }};
      gains.push(gain);
      return {gain, connect: node => node, disconnect() {}};
    }
    createBufferSource() {
      const source = {
        playbackRate: {}, connect: node => node, disconnect() {},
        start(_, offset) { this.offset = offset; },
        stop() { this.stopped = true; },
      };
      sources.push(source);
      return source;
    }
    decodeAudioData(data) {
      assert.equal(Buffer.from(data).toString('ascii', 0, 4), 'RIFF');
      return new Promise(resolve => pending.push(() => resolve({
        duration: 0.5, length: 8000, numberOfChannels: 1,
      })));
    }
    async resume() { this.resumed = (this.resumed ?? 0) + 1; }
    async close() { this.state = 'closed'; }
  }
  const heard = new Map();
  const window = {
    AudioContext: Context,
    addEventListener(type, listener) { heard.set(type, listener); },
    removeEventListener(type) { heard.delete(type); },
  };
  runInNewContext(code, {window, setTimeout, clearTimeout});
  const audio = window.__rswAudio;
  const play = (key, hash) => audio.play(key, bytes, hash, 0.5, 1, true, 0, 0, 0, 0, 0);
  return {audio, play, pending, sources, gains, heard, contexts};
}

test('Restart ignores a late decode, keeps loops and supports mute, seek and stop', async () => {
  const {audio, play, pending, sources, gains} = player();
  play('1', 'first');
  audio.stopAll();
  play('1', 'second');
  pending.shift()();
  await tick();
  assert.equal(sources.length, 0);
  pending.shift()();
  await tick();
  assert.equal(sources.length, 1);
  assert.equal(sources[0].loop, true);
  audio.setMuted(true);
  assert.equal(gains[0].value, 0);
  audio.setMuted(false);
  assert.equal(gains[0].value, 1);
  assert.ok(audio.seek('1', 0.25));
  assert.ok(sources[0].stopped);
  assert.equal(sources[1].offset, 0.25);
  audio.stopAll();
  assert.ok(sources[1].stopped);
  assert.equal(audio.playingCount(), 0);
  audio.close();
});

test('A lifted finger lets held back and interrupted sound go on', () => {
  const {audio, play, heard, contexts} = player();
  play('1', 'first');
  const [context] = contexts;
  heard.get('touchend')();
  assert.equal(context.resumed, undefined);
  for (const state of ['suspended', 'interrupted']) {
    context.state = state;
    context.resumed = 0;
    for (const gesture of ['pointerdown', 'pointerup', 'touchend', 'keydown']) heard.get(gesture)();
    assert.equal(context.resumed, 4);
  }
  audio.close();
  assert.equal(heard.size, 0);
});

test('Decode parallelism is bounded and closing the frame discards queued sounds', async () => {
  const {audio, play, pending, sources} = player();
  for (let i = 0; i < 40; ++i) play(String(i), String(i));
  await tick();
  assert.equal(pending.length, 2);
  // Every sound waits its turn: a place may start more at once than are decoded together.
  assert.equal(audio.playingCount(), 40);
  audio.close();
  for (const finish of pending.splice(0)) finish();
  await tick();
  assert.equal(pending.length, 0);
  assert.equal(audio.playingCount(), 0);
  assert.equal(sources.length, 0);
});
