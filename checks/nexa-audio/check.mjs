// The browser's sound output (web/audio.js) in real Web Audio, measured:
// levels, seams, clicks, effects, groups, the simulated room, and the share of
// one core its audio thread would take. Nothing is played aloud.
//   CHROME=/path/to/chrome node checks/nexa-audio/check.mjs
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

const files = {'/audio.js': '../../web/audio.js', '/page.js': './page.js'};
const {promise, resolve, reject} = Promise.withResolvers();
const server = createServer(async (request, response) => {
  if (request.url === '/done' || request.url === '/failed') {
    const parts = [];
    for await (const part of request) parts.push(part);
    response.end();
    const text = Buffer.concat(parts).toString();
    return request.url === '/done' ? resolve(JSON.parse(text)) : reject(new Error(text));
  }
  const file = files[request.url];
  response.setHeader('content-type', file ? 'text/javascript' : 'text/html');
  response.end(file ? await readFile(new URL(file, import.meta.url)) : `<script>
    const failed = event => fetch('/failed', {method: 'POST', body: String((event.reason ?? event.error)?.stack ?? event.message)});
    addEventListener('error', failed); addEventListener('unhandledrejection', failed);
  </script><script type="module" src="/page.js"></script>`);
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const profile = await mkdtemp(join(tmpdir(), 'nexa-audio-'));
const chrome = spawn(process.env.CHROME ?? 'google-chrome', ['--headless', '--disable-gpu', '--mute-audio',
  '--no-first-run', `--user-data-dir=${profile}`, `http://127.0.0.1:${server.address().port}/`], {stdio: 'ignore'});
const late = setTimeout(() => reject(new Error('The page did not answer')), 120_000);
let got;
try {
  got = await promise;
} finally {
  clearTimeout(late);
  chrome.kill();
  await once(chrome, 'exit');
  server.close();
  await rm(profile, {recursive: true, force: true, maxRetries: 5});
}
console.log(JSON.stringify(got, null, 1));
const near = (value, wanted, slack, what) => assert.ok(Math.abs(value - wanted) <= slack, `${what}: ${value}, expected ${wanted}`);
assert.ok(got.graph.error < 1e-4, 'graph blocks join');
const quarter = 20 * Math.log10(0.25);
for (const side of got.level.mono2d) near(side, quarter, 0.1, 'a mono sound outside the world keeps its level');
near(got.level.left[0], quarter, 0.1, 'left');
assert.ok(got.level.left[1] < -60 && got.level.right[0] < -60, 'fully to one side');
for (const side of got.level.middle) near(side, quarter - 3, 0.1, 'middle');
for (const [what, share] of Object.entries(got.clicks)) {
  // (a cut between two samples is some 300 times the tone's own corner)
  assert.ok(share < 10, `${what} clicks: ${share}`);
}
[-6, -20, -40].forEach((wanted, i) => near(got.bands[i], wanted, 3, 'bands'));
near(got.equalizer[0], -20, 3, 'low gain');
near(got.equalizer[1], 0, 2, 'mid gain');
near(got.equalizer[2], 6, 2, 'high gain');
near(got.group[0], -12, 0.5, 'nested groups');
assert.ok(got.group[2] < -20, 'a group effect');
near(got.echo[1], 0.8 * 0.5, 0.05, 'first echo');
near(got.echo[2] / got.echo[1], 0.5, 0.1, 'second echo');
near(got.reverb.fall, 30, 5, 'reverb falls 60 dB in its DecayTime');
assert.ok(got.room.gap < got.room.dry - 40 && got.room.wet > got.room.gap + 15, 'the room answers after its delay');
near(got.room.fall, 30, 5, 'the room falls 60 dB in its decay');
assert.ok(got.pitch.up[0] > got.pitch.up[1] + 15 && got.pitch.down[0] > got.pitch.down[1] + 15, 'pitch moves an octave');
near(got.compressor, -40 + (quarter + 40) / 4, 4, 'compressed level');
assert.ok(got.tremolo[1] / got.tremolo[0] > 5, 'tremolo');
near(got.distortion, 3 * 0.25 / 1.5, 0.01, 'distortion');
for (const {voices} of Object.values(got.cost)) assert.equal(voices, 200, 'every sound plays');
assert.deepEqual(got.decode, {id: 5, rate: 48000, sides: 2, frames: 12000});
