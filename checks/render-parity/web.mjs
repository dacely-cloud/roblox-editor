// Plays a place in the browser build, times its frames and saves a picture.
//   node checks/render-parity/web.mjs PREVIEW_DIR PLACE.rbxl webgpu|webgl2 OUT.png [QUALITY] [SECONDS]
// call_ms is the draw call on the CPU, drawn_ms until the GPU has finished it.
// CHROME names the browser; SOFTWARE=1 draws with SwiftShader. A place
// needs its own camera script. HOLD=2000 draws nothing for that many ms after
// Play while the simulation goes on, as a busy machine does. Fonts the player
// asks for are answered from assets/fonts, as its host does; FONTS=off does not.
// CONTENT names a player cache (ROBLOX_EDITOR_CACHE_DIR): its nexa-avatar.bin is
// handed over before Play and its assets/ID_vlatest.bin when they are asked for.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdtemp, readFile, readdir, rm, writeFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setTimeout as pause} from 'node:timers/promises';
import {keepFrames, readFrame} from '../nexa-preview/webgpu-canvas.mjs';

const [dir, place, backend, output, quality = '13', seconds = '6'] = process.argv.slice(2);
assert.ok(['webgpu', 'webgl2'].includes(backend) && output, 'PREVIEW_DIR PLACE.rbxl webgpu|webgl2 OUT.png [QUALITY] [SECONDS]');
const [width, height] = [1280, 720];
const fonts = new URL('../../assets/fonts/', import.meta.url);
const files = new Map();
if (process.env.FONTS !== 'off') {
  for (const line of (await readFile(new URL('files.tsv', fonts), 'utf8')).split('\n')) {
    const [id, file] = line.split('\t');
    if (/^\d+$/.test(id)) files.set(id, new URL(file, fonts));
  }
}
const content = process.env.CONTENT;
if (content) {
  for (const file of await readdir(join(content, 'assets'))) {
    const [, id] = file.match(/^(\d+)_vlatest\.bin$/) ?? [];
    if (id) files.set(id, join(content, 'assets', file));
  }
  const avatar = join(content, 'nexa-avatar.bin');
  if (await readFile(avatar).catch(() => undefined)) files.set('avatar', avatar);
}
const types = {html: 'text/html', css: 'text/css', js: 'text/javascript', wasm: 'application/wasm'};
// The player's own code, and what goes in its place to time a frame: the call
// that draws it, then the wait until the GPU has finished it.
const swaps = [
  ['const lost = detail =>', 'self.canvas = canvas; const lost = detail =>'],
  ['play: data => bridge.play(data),', `play(data) { self.held = performance.now() + ${+(process.env.HOLD ?? 0)}; return bridge.play(data); },`],
  ['player.tick();', `if (!(performance.now() < self.held)) {
    const from = performance.now();
    player.tick();
    const called = performance.now();
    if (${backend === 'webgpu'}) await canvas.getContext('webgpu').getConfiguration().device.queue.onSubmittedWorkDone();
    else {
      const gl = canvas.getContext('webgl2');
      gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
    }
    (self.ticks ??= []).push([from, called, performance.now()]);
  }`],
];

const servers = [];
async function listen(handler) {
  const server = createServer(handler).listen(0, '127.0.0.1');
  servers.push(server);
  await once(server, 'listening');
  return 'http://127.0.0.1:' + server.address().port;
}

const profile = await mkdtemp(join(tmpdir(), 'render-parity-'));
let browser;
try {
  const origin = await listen(async (request, response) => {
    const name = request.url.slice('/preview/'.length).split('?')[0];
    if (!/^\w+\.\w+$/.test(name)) return response.writeHead(404).end();
    let bytes = await readFile(join(dir, name));
    if (name === 'preview.js') {
      let source = bytes.toString();
      for (const [was, now] of swaps) {
        assert.equal(source.split(was).length, 2, 'the player no longer says: ' + was);
        source = source.replace(was, () => now);
      }
      // (Dawn can answer null to the first adapter request)
      bytes = 'await navigator.gpu?.requestAdapter();\n' + source;
    }
    response.setHeader('Content-Type', types[name.split('.').pop()]);
    response.end(bytes);
  });
  const host = await listen(async (request, response) => {
    if (request.url === '/place') return response.end(await readFile(place));
    const asset = files.get(request.url.slice('/asset/'.length));
    if (asset) return response.end(await readFile(asset));
    response.setHeader('Content-Type', 'text/html');
    response.end(`<!doctype html><link rel="icon" href="data:,"><body style="margin:0"><script>
      window.messages = [];
      const channel = 'nexa.roblox.preview.v1';
      const assets = new Set(${JSON.stringify([...files.keys()])});
      // One batch at a time: the player answers each with assetsAdded.
      let delivery = Promise.resolve(), added;
      const deliver = async id => {
        const asset = new Uint8Array(await (await fetch('/asset/' + id)).arrayBuffer());
        const record = new DataView(new ArrayBuffer(12 + asset.length));
        if (id === 'avatar') new Uint8Array(record.buffer).set(new TextEncoder().encode('NEXAAVT1'));
        else record.setBigUint64(0, BigInt(id), true);
        record.setUint32(8, asset.length, true);
        new Uint8Array(record.buffer).set(asset, 12);
        const answer = new Promise(resolve => added = resolve);
        say('addAssets', {count: 1, bytes: record.buffer});
        await answer;
      };
      addEventListener('message', ({source, data}) => {
        if (source !== frames[0] || data?.channel !== channel) return;
        if (data.type === 'missingAsset' && assets.has(data.id)) delivery = delivery.then(() => deliver(data.id));
        else if (data.type === 'assetsAdded' || data.type === 'assetsRejected') added();
        else if (!['frame', 'missingAsset', 'output'].includes(data.type)) messages.push(data);
      });
      window.say = async (type, more = {}) => {
        if (type === 'load') more = {name: 'place.rbxl', assetReplies: true, bytes: await (await fetch('/place')).arrayBuffer()};
        frames[0].postMessage({channel, type, ...more}, '${origin}', more.bytes ? [more.bytes] : []);
      };
    </script><iframe width="${width}" height="${height}" style="border:0" referrerpolicy="origin"
      sandbox="allow-same-origin allow-scripts allow-pointer-lock" src="${origin}/preview/index.html${backend === 'webgpu' ? '?webgpu=1' : ''}"></iframe>`);
  });
  const software = process.env.SOFTWARE === '1';
  browser = spawn(process.env.CHROME ?? 'google-chrome', [
    '--headless', '--disable-background-networking', `--window-size=${width},${height}`,
    ...(backend === 'webgl2' ? ['--disable-webgpu'] : ['--enable-unsafe-webgpu', '--enable-features=Vulkan']),
    ...(software ? ['--enable-unsafe-swiftshader', '--use-angle=swiftshader'] : ['--use-gl=angle', '--use-angle=vulkan']),
    '--remote-debugging-pipe', '--user-data-dir=' + profile, 'about:blank',
  ], {stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});

  const pending = new Map();
  const workers = [];
  let id = 0, input = '';
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    pending.set(++id, {resolve, reject});
    browser.stdio[3].write(JSON.stringify({id, method, params, sessionId}) + '\0');
  });
  browser.on('exit', () => { for (const {reject} of pending.values()) reject(new Error('Browser exited')); });
  browser.stdio[4].setEncoding('utf8').on('data', chunk => {
    input += chunk;
    for (let end; (end = input.indexOf('\0')) !== -1; input = input.slice(end + 1)) {
      const message = JSON.parse(input.slice(0, end));
      if (message.method === 'Target.attachedToTarget' && message.params.targetInfo.type === 'worker') workers.push(message.params.sessionId);
      const waiting = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) waiting?.reject(new Error(message.error.message));
      else waiting?.resolve(message.result);
    }
  });
  const {targetId} = await send('Target.createTarget', {url: 'about:blank'});
  const {sessionId} = await send('Target.attachToTarget', {targetId, flatten: true});
  const run = async (expression, session = sessionId) => {
    const {result, exceptionDetails} = await send('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true}, session);
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };
  await send('Target.setAutoAttach', {autoAttach: true, waitForDebuggerOnStart: false, flatten: true}, sessionId);
  await send('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 1, mobile: false}, sessionId);
  await send('Page.navigate', {url: host}, sessionId);
  async function until(type) {
    for (let waited = 0; waited < 180_000; waited += 100) {
      const message = await run('window.messages?.shift()').catch(() => undefined);
      if (message) {
        assert.equal(message.type, type, message.message);
        return;
      }
      await pause(100);
    }
    throw new Error('Timed out waiting for ' + type);
  }
  await until('ready');
  await run(`say('quality', {level: ${Number(quality)}})`);
  await run("say('load')");
  await until('loaded');
  if (files.has('avatar')) await run("delivery = delivery.then(() => deliver('avatar'))");
  await run("say('play')");
  await until('playing');
  await pause(Number(process.env.SETTLE ?? 8) * 1000);
  let player;
  for (const worker of workers) if (await run('!!self.ticks', worker).catch(() => false)) player = worker;
  assert.ok(player, 'no worker draws the game');
  await run('self.ticks = []', player);
  await pause(Number(seconds) * 1000);
  const ticks = await run('self.ticks', player);
  const at = (list, part) => list.toSorted((a, b) => a - b)[Math.floor((list.length - 1) * part)].toFixed(2);
  const spread = list => ({p50: at(list, 0.5), p99: at(list, 0.99)});
  let picture;
  if (backend === 'webgpu') {
    await run(keepFrames, player);
    await pause(1000);
    picture = await run(readFrame({x: 0, y: 0, width, height}), player);
  } else {
    picture = (await send('Page.captureScreenshot', {format: 'png'}, sessionId)).data;
  }
  await writeFile(output, Buffer.from(picture, 'base64'));
  console.log(JSON.stringify({backend, quality: Number(quality), frames: ticks.length,
    call_ms: spread(ticks.map(([from, called]) => called - from)),
    drawn_ms: spread(ticks.map(([from, , drawn]) => drawn - from))}));
} finally {
  for (const server of servers) server.close();
  if (browser?.kill()) await once(browser, 'close');
  await rm(profile, {recursive: true, force: true, maxRetries: 5});
}
