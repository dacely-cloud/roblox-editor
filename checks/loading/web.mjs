// Pictures of a place while it loads, in the packed player as Chat opens it.
//   node checks/loading/web.mjs PLAYER.bin PLACE OUT_PREFIX [SECONDS,SECONDS...]
// PLACE is a file, or never-rests: 2,500 parts near the camera that a script
// resizes every frame, before a magenta wall of 1,800 parts. The check fails
// when a part of the wall is missing in the last picture, so loading waited for
// the parts to rest. Only the wall above the near parts counts.
// PLAYER.bin is what package-nexa-offline.mjs writes. CHROME names the browser.
// Drawing is SwiftShader's WebGL2, or its WebGPU with BACKEND=webgpu. WORKERS=2
// keeps the simulation in its own worker, as hardware graphics do; without it
// software WebGL2 shares one. PAGE=1 draws in the page, as Safari always does.
// FAULT provokes one fault after Play, once, and the check fails unless the
// place starts again and says why:
//   ended    the browser ends the scripts' worker
//   loading  the same while the place loads
//   unborn   the same before that worker has run at all (takes a minute)
//   again    the same at each start: the fourth time ends with a message
//   silent   the same without the worker's pulse (takes a minute)
//   thrown   the scripts' worker throws
//   device   the GPU device is lost (BACKEND=webgpu)
//   refused  the GPU refuses every frame (BACKEND=webgpu)
// FAULT=slow only starts the scripts 20 s late, and FAULT=busy keeps them busy
// for 70 s during play. Nothing may start again then.
// UPLOADS=1 prints what each frame handed to the graphics card (uploads.mjs), with
// BACKEND=webgpu. UPLOADS=still leaves the draws out, so that a software GPU keeps up.
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {once} from 'node:events';
import {readFileSync, writeFileSync} from 'node:fs';
import {mkdtemp, rm} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setTimeout as pause} from 'node:timers/promises';
import {gunzipSync} from 'node:zlib';
import {keepFrames, readFrame} from '../nexa-preview/webgpu-canvas.mjs';
import {record, report} from './uploads.mjs';

const [file, place, output, times = '20,60'] = process.argv.slice(2);
const packed = readFileSync(file);
const fixture = place === 'never-rests';
const webgpu = process.env.BACKEND === 'webgpu';

/** The place never-rests, as Studio's XML. */
function neverRests() {
  let id = 0;
  const item = (type, properties, children = '') => `<Item class="${type}" referent="R${id++}"><Properties>${properties}</Properties>${children}</Item>`;
  const part = (name, [x, y, z], size, color) => item('Part', `<string name="Name">${name}</string><bool name="Anchored">true</bool>
<bool name="CanCollide">false</bool><token name="Material">${name === 'Wall' ? 288 : 272}</token><Color3uint8 name="Color3uint8">${color}</Color3uint8>
<CoordinateFrame name="CFrame"><X>${x}</X><Y>${y}</Y><Z>${z}</Z><R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>
<Vector3 name="size"><X>${size}</X><Y>${size}</Y><Z>${size}</Z></Vector3>`);
  const parts = [];
  for (let i = 0; i < 2500; i++) parts.push(part('Busy', [i % 100 - 50, 0, -10 - Math.floor(i / 100)], 0.4, 0xff20c040));
  for (let i = 0; i < 1800; i++) parts.push(part('Wall', [(i % 60) * 4 - 118, Math.floor(i / 60) * 4 - 48, -130], 4, 0xffff00ff));
  const script = `local camera = workspace.CurrentCamera
camera.CameraType = Enum.CameraType.Scriptable
camera.CFrame = CFrame.new(0, 10, 10)
local busy = {}
for _, p in workspace:GetChildren() do if p.Name == "Busy" then table.insert(busy, p) end end
local n = 0
game:GetService("RunService").RenderStepped:Connect(function()
	n += 1
	local size = Vector3.one * (0.4 + n % 7 * 0.05)
	for _, p in busy do p.Size = size end
end)`;
  const source = item('LocalScript', `<string name="Name">Busy</string><ProtectedString name="Source"><![CDATA[${script}]]></ProtectedString>`);
  return Buffer.from('<roblox version="4">' + item('Workspace', '<string name="Name">Workspace</string>', parts.join('')) +
    item('Players', '<string name="Name">Players</string><bool name="CharacterAutoLoads">false</bool>') +
    item('StarterPlayer', '<string name="Name">StarterPlayer</string>', item('StarterPlayerScripts', '<string name="Name">StarterPlayerScripts</string>', source)) +
    '</roblox>');
}
const bytes = fixture ? neverRests() : readFileSync(place);
// The page and the player's code are two gzip files, one after the other.
let html, wasm;
for (let at = packed.indexOf('\x1f\x8b\x08', 3, 'latin1'); at > 0 && !wasm; at = packed.indexOf('\x1f\x8b\x08', at + 1, 'latin1')) {
  try {
    const text = gunzipSync(packed.subarray(0, at)).toString();
    if (text.trimEnd().endsWith('</html>')) [html, wasm] = [text, packed.subarray(at)];
  } catch { /* These bytes are inside the page. */ }
}
if (!wasm) throw new Error('This is not a packed player');
const page = process.env.PAGE === '1', fault = process.env.FAULT, uploads = process.env.UPLOADS;
/** What the Output says after each fault. */
const reasons = {ended: 'The scripts stopped unexpectedly', loading: 'The scripts stopped unexpectedly', again: 'The game stopped four times', unborn: 'They did not answer', silent: 'They did not answer', thrown: 'provoked', device: 'The graphics device was lost', refused: 'The graphics device refused'};
{
  const change = (own, added) => {
    if (html.split(own).length !== 2) throw new Error('The player no longer has: ' + own);
    html = html.replace(own, () => added);
  };
  if (process.env.WORKERS === '2' || ['ended', 'loading', 'again', 'unborn', 'silent', 'thrown', 'slow', 'busy'].includes(fault)) {
    const own = 'function sharedSimulation(backend, name, cpu) {';
    change(own, own + ' return false;');
  }
  if (page) change('canDraw(), gpu:', 'false, gpu:');
  // (a busy machine needs longer than the player waits before it draws in the page)
  else change('setTimeout(giveUp, 10_000)', 'setTimeout(giveUp, 60_000)');
  // The first player only. The one after it runs in the page.
  const once = `${page ? '' : "typeof document === 'undefined' && "}!self.provoked && (self.provoked = true)`;
  const playing = "simulation.postMessage({type: 'play', epoch: ++epoch});";
  if (fault === 'ended' || fault === 'silent') change(playing, `${playing} if (${once}) { const {terminate} = simulation; setTimeout(() => terminate.call(simulation), 4000); }`);
  const loading = "simulation.postMessage({...data, type: 'load', module: code, touch: mobile}, [data.bytes]);";
  if (fault === 'loading') change(loading, `${loading} if (${once}) simulation.terminate();`);
  if (fault === 'again') {
    change(loading, `${loading} simulation.terminate(); (self.grown ??= []).push(memories.at(-1).buffer.byteLength);`);
    change('<script type="module">', `<script type="module">const {instantiate} = WebAssembly; self.memories = [];
      WebAssembly.instantiate = async (...given) => {
        const made = await instantiate(...given);
        memories.push((made.instance ?? made).exports.memory);
        return made;
      };\n`);
  }
  const start = 'simulation.onmessage = receive;';
  if (fault === 'unborn') change(start, `${start} if (${once}) simulation.terminate();`);
  if (fault === 'silent') change('      stopped = 0;\n      resolve();', '      resolve();');
  if (fault === 'thrown' || fault === 'busy') {
    const act = fault === 'busy' ? 'for (const end = Date.now() + 70_000; Date.now() < end;); break;' : "throw new Error('provoked');";
    change(playing, `${playing} if (${once}) setTimeout(() => simulation.postMessage({type: 'provoke'}), 4000);`);
    change("case 'pulse': {", `case 'provoke': ${act} case 'pulse': {`);
  }
  if (fault === 'slow') change('simulation = SimulationWorker.load(', 'for (const end = Date.now() + 20_000; Date.now() < end;); simulation = SimulationWorker.load(');
  if (fault === 'device' || fault === 'refused') {
    // (runs in the page and in each worker, and only the drawing one asks for a device)
    const provoke = `if (self.GPUAdapter) {
      const make = GPUAdapter.prototype.requestDevice, {submit} = GPUQueue.prototype;
      GPUAdapter.prototype.requestDevice = async function (...given) {
        const device = await make.apply(this, given);
        if (${once}) setTimeout(() => {
          if ('${fault}' === 'device') return device.destroy();
          const same = device.createBuffer({size: 4, usage: GPUBufferUsage.COPY_SRC | GPUBufferUsage.COPY_DST});
          device.queue.submit = function (list) {
            const bad = device.createCommandEncoder();
            bad.copyBufferToBuffer(same, 0, same, 0, 4);
            return submit.call(this, [...list, bad.finish()]);
          };
        }, 25_000);
        return device;
      };
    }`;
    change('<script type="module">', `<script type="module">${provoke}\n`);
    if (!page) change('function playerWorker(simulationScript) {', `function playerWorker(simulationScript) { ${provoke}`);
  }
  if (uploads) {
    const recording = `(${record})(${uploads === 'still'});`;
    change('<script type="module">', `<script type="module">${recording}\n`);
    if (!page) change('function playerWorker(simulationScript) {', `function playerWorker(simulationScript) { ${recording}`);
  }
  const script = /<script type="module">([\s\S]*)<\/script>/.exec(html)[1];
  html = html.replace(/'sha256-[^']+'/, `'sha256-${createHash('sha256').update(script).digest('base64')}'`);
}

async function open(channel, name) {
  const get = path => fetch(path).then(r => r.blob());
  const [page, code, bytes] = [await get('/html'), await get('/wasm'), await (await get('/place')).arrayBuffer()];
  const key = crypto.randomUUID(), frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-scripts allow-pointer-lock');
  frame.style = 'width:1280px;height:720px;border:0';
  window.state = 'opening';
  window.beat = window.longest = 0;
  window.lines = [];
  const port = await new Promise(done => {
    addEventListener('message', ({data, source, ports}) => { if (source === frame.contentWindow && data?.key === key) done(ports[0]); });
    frame.src = `${URL.createObjectURL(new Blob([page], {type: 'text/html'}))}#${key}`;
    document.body.append(frame);
  });
  port.onmessage = ({data}) => {
    // The website gives up after 12 s without a frame while the game plays. It
    // allows a place that opens again as long as the first time.
    if (data.type === 'reopening') {
      window.opening = true;
      window.reopened = (window.reopened ?? 0) + 1;
    }
    if (data.type === 'frame' || data.type === 'playing') {
      const gap = performance.now() - beat;
      if (beat && !window.opening && gap > longest) {
        longest = gap;
        window.gapEnd = state;
      }
      if (data.type === 'playing') window.opening = false;
      beat = performance.now();
    }
    if (data.type === 'output') lines.push(...data.lines.map(String));
    else if (data.type === 'error') state = 'error: ' + data.message;
    else if (data.type === 'ready') port.postMessage({channel, type: 'load', name, bytes, frames: true}, [bytes]);
    else if (data.type === 'loaded') port.postMessage({channel, type: 'play'});
    if (['ready', 'loaded', 'playing'].includes(data.type)) state = data.type;
  };
  port.postMessage(code);
}

/** How much of the wall's place above the near parts is magenta, in a 1280 x 720 picture. */
async function share(data) {
  const image = new Image();
  image.src = 'data:image/png;base64,' + data;
  await image.decode();
  const canvas = new OffscreenCanvas(image.width, image.height), draw = canvas.getContext('2d');
  draw.drawImage(image, 0, 0);
  const rgba = draw.getImageData(196, 140, 888, 325).data;
  let hits = 0;
  for (let i = 0; i < rgba.length; i += 4) hits += rgba[i] > 150 && rgba[i + 1] < 130 && rgba[i + 2] > 150;
  return hits / (rgba.length / 4);
}

const server = createServer((request, response) => {
  const body = {'/html': html, '/wasm': wasm, '/place': bytes}[request.url];
  response.writeHead(200, {'Content-Type': body ? 'application/octet-stream' : 'text/html'});
  response.end(body ?? '<!doctype html><title>host</title><body style="margin:0">');
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const profile = await mkdtemp(join(tmpdir(), 'loading-'));
const browser = spawn(process.env.CHROME ?? 'google-chrome', ['--headless', '--no-sandbox', '--window-size=1280,720',
  '--disable-background-networking', '--enable-unsafe-swiftshader',
  ...(webgpu ? ['--enable-unsafe-webgpu', '--use-webgpu-adapter=swiftshader', '--enable-features=Vulkan', '--use-vulkan=swiftshader'] : ['--disable-features=WebGPU', '--disable-webgpu']),
  '--use-angle=swiftshader',
  '--autoplay-policy=no-user-gesture-required', '--remote-debugging-pipe', '--user-data-dir=' + profile, 'about:blank'],
{stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
try {
  const pending = new Map();
  // Where the player may draw: the frame's page and its workers. A WebGPU canvas
  // is missing from headless screenshots, so its frames are read back there.
  const drawing = [];
  // The workers that draw. The page tries one first, and ends it if it cannot.
  const painters = new Set();
  // (a place that is gone, as a decoding worker's, answers with an error)
  const keep = `globalThis.GPUCanvasContext && !self.keptFrame && ${keepFrames}`;
  function heard({method, params, sessionId}) {
    if (method === 'Target.detachedFromTarget') {
      painters.delete(params.sessionId);
      // (a worker that is gone answers nothing any more)
      for (let i = drawing.length; i--;) if (drawing[i].sessionId === params.sessionId) drawing.splice(i, 1);
      for (const [id, {reject, sessionId}] of pending) if (sessionId === params.sessionId && pending.delete(id)) reject(new Error('Ended'));
    }
    if (method === 'Target.attachedToTarget' && params.targetInfo.title === 'preview-player') painters.add(params.sessionId);
    if (!webgpu && fault !== 'again') return;
    if (method === 'Runtime.executionContextCreated') drawing.push({contextId: params.context.id, sessionId});
    if (method !== 'Target.attachedToTarget') return;
    const own = params.sessionId;
    if (['worker', 'iframe'].includes(params.targetInfo.type)) drawing.push({sessionId: own});
    send('Target.setAutoAttach', {autoAttach: true, waitForDebuggerOnStart: false, flatten: true}, own).catch(() => {});
  }
  // A first frame waits for its shaders, for minutes on a busy machine that
  // draws in software. So this waits for the frame, and tells what it sees.
  async function picture(sessionId) {
    // (refused frames end in WebGL2, which screenshots show)
    if (!webgpu || fault === 'refused') return (await send('Page.captureScreenshot', {format: 'png'}, sessionId)).data;
    for (let begun = Date.now(), told = 0;; await pause(500)) {
      const seen = [];
      for (const {contextId, sessionId} of drawing.toReversed()) {
        const evaluate = expression => send('Runtime.evaluate', {expression, contextId, returnByValue: true, awaitPromise: true}, sessionId)
          .then(({result, exceptionDetails}) => exceptionDetails ? undefined : result.value, () => undefined);
        const size = await evaluate('self.keptFrame?.texture && [keptFrame.texture.width, keptFrame.texture.height]');
        if (size) return evaluate(readFrame({x: 0, y: 0, width: size[0], height: size[1]}));
        const place = await evaluate(`(self.name || self.constructor.name) + (self.keptFrame ? ': no frame' : '')`);
        if (place) seen.push(place);
      }
      const waited = Math.floor((Date.now() - begun) / 1000);
      if (waited > 300) throw new Error('The player has drawn nothing with WebGPU');
      if (waited >= told + 15) console.log(`waiting for a frame, ${told = waited} s: ${seen.join(', ')}`);
    }
  }
  let id = 0, input = '';
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    pending.set(++id, {resolve, reject, sessionId});
    browser.stdio[3].write(JSON.stringify({id, method, params, sessionId}) + '\0');
  });
  browser.on('exit', () => { for (const {reject} of pending.values()) reject(new Error('Browser exited')); });
  browser.stdio[4].setEncoding('utf8').on('data', chunk => {
    input += chunk;
    for (let end; (end = input.indexOf('\0')) !== -1; input = input.slice(end + 1)) {
      const message = JSON.parse(input.slice(0, end)), waiting = pending.get(message.id);
      if (message.method) heard(message);
      pending.delete(message.id);
      if (message.error) waiting?.reject(new Error(message.error.message));
      else waiting?.resolve(message.result);
    }
  });
  const {targetId} = await send('Target.createTarget', {url: 'about:blank'});
  const {sessionId} = await send('Target.attachToTarget', {targetId, flatten: true});
  const run = async expression => {
    const {result, exceptionDetails} = await send('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true}, sessionId);
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };
  if (webgpu || fault === 'again') await send('Runtime.enable', {}, sessionId);
  {
    await send('Target.setAutoAttach', {autoAttach: true, waitForDebuggerOnStart: false, flatten: true}, sessionId);
  }
  await send('Emulation.setDeviceMetricsOverride', {width: 1280, height: 720, deviceScaleFactor: 1, mobile: false}, sessionId);
  await send('Page.navigate', {url: `http://127.0.0.1:${server.address().port}/`}, sessionId);
  await pause(500);
  const begun = Date.now();
  await run(`(${open})('nexa.roblox.preview.v1', '${bytes.subarray(0, 8).toString() === '<roblox!' ? 'place.rbxl' : 'place.rbxlx'}')`);
  for (let state; state !== 'playing'; await pause(200)) {
    state = await run('state');
    if (fault === 'again' && state.includes(reasons.again)) break;
    if (state.startsWith('error')) throw new Error(state);
    if (Date.now() - begun > 600_000) throw new Error('The place did not start: ' + state);
  }
  console.log(`${fault === 'again' ? 'given up' : 'playing'} after ${((Date.now() - begun) / 1000).toFixed(1)} s, drawn in ${painters.size ? 'a worker' : 'the page'}`);
  const played = Date.now();
  for (const {contextId, sessionId} of [...drawing]) await send('Runtime.evaluate', {expression: keep, contextId}, sessionId).catch(() => {});
  let shot;
  for (const at of times.split(',')) {
    await pause(Math.max(0, played + at * 1000 - Date.now()));
    shot = await picture(sessionId);
    writeFileSync(`${output}-${at}s.png`, Buffer.from(shot, 'base64'));
    console.log(`${at} s: ${await run('state')}`);
  }
  if (fault === 'again') {
    const times = await run('reopened'), sizes = [];
    for (const {contextId, sessionId} of [...drawing]) {
      const {result} = await send('Runtime.evaluate', {expression: 'self.grown', contextId, returnByValue: true}, sessionId).catch(() => ({}));
      if (result?.value) sizes.push(...result.value.map(bytes => bytes / 2 ** 20));
    }
    console.log(`started again ${times} times, the page's memory at each start in MiB: ${sizes.join(', ')}`);
    // (what the first worker held can't be read once it ended)
    if (times !== 3 || sizes.length < 3 || sizes.at(-1) > sizes[0] * 1.1) process.exitCode = 1;
  } else if (fixture) {
    const wall = await run(`(${share})('${shot}')`);
    console.log(`${(wall * 100).toFixed(2)} % of the wall is there`);
    // (one missing part of the wall is 0.08 %)
    if (wall < 0.9995) process.exitCode = 1;
  }
  if (uploads) {
    for (const {contextId, sessionId} of [...drawing]) {
      const {result} = await send('Runtime.evaluate', {expression: 'JSON.stringify(self.graphicsLog)', contextId, returnByValue: true}, sessionId).catch(() => ({}));
      const frames = JSON.parse(result?.value ?? '[]');
      if (!frames.length) continue;
      writeFileSync(`${output}-frames.json`, JSON.stringify({played, frames}));
      for (const line of report(frames, played)) console.log(line);
    }
  }
  const lines = await run('lines'), [quiet, last] = await run('[longest, performance.now() - beat]'), when = await run('window.gapEnd');
  for (const line of lines.slice(0, 12)) console.log(line.slice(0, 300));
  if (fault && fault !== 'again') {
    const told = lines.filter(line => Object.values(reasons).some(reason => line.includes(reason)));
    console.log(`the longest time without a sign of life: ${(quiet / 1000).toFixed(1)} s (${when}), the last sign ${(last / 1000).toFixed(1)} s ago`, told);
    if (fault === 'slow' || fault === 'busy' ? told.length : !told.some(line => line.includes(reasons[fault]))) process.exitCode = 1;
    // (a page that draws in software blocks for longer than hardware would, so only the end counts)
    if (last > 30_000) process.exitCode = 1;
  }
} finally {
  browser.kill();
  if (browser.exitCode === null) await once(browser, 'close');
  server.close();
  await rm(profile, {recursive: true, force: true, maxRetries: 5});
}
