// Pictures of a place while it loads, in the packed player as Chat opens it.
//   node checks/loading/web.mjs PLAYER.bin PLACE OUT_PREFIX [SECONDS,SECONDS...]
// PLACE is a file, or never-rests: 2,500 parts near the camera that a script
// resizes every frame, before a magenta wall of 1,800 parts. The check fails
// when a part of the wall is missing in the last picture, so loading waited for
// the parts to rest. Only the wall above the near parts counts.
// PLAYER.bin is what package-nexa-offline.mjs writes. CHROME names the browser.
// Drawing is SwiftShader's WebGL2, or its WebGPU with BACKEND=webgpu. WORKERS=2
// keeps the simulation in its own worker, as hardware graphics do; without it
// software WebGL2 shares one.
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
if (process.env.WORKERS === '2') {
  const own = 'function sharedSimulation(backend, name, cpu) {';
  if (!html.includes(own)) throw new Error('The player no longer has sharedSimulation');
  html = html.replace(own, () => own + ' return false;');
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
  window.lines = [];
  const port = await new Promise(done => {
    addEventListener('message', ({data, source, ports}) => { if (source === frame.contentWindow && data?.key === key) done(ports[0]); });
    frame.src = `${URL.createObjectURL(new Blob([page], {type: 'text/html'}))}#${key}`;
    document.body.append(frame);
  });
  port.onmessage = ({data}) => {
    if (data.type === 'output') lines.push(...data.lines.map(String));
    else if (data.type === 'error') state = 'error: ' + data.message;
    else if (data.type === 'ready') port.postMessage({channel, type: 'load', name, bytes}, [bytes]);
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
  ...(webgpu ? ['--enable-unsafe-webgpu', '--use-webgpu-adapter=swiftshader', '--enable-features=Vulkan', '--use-vulkan=swiftshader'] : ['--disable-webgpu']),
  '--use-angle=swiftshader',
  '--autoplay-policy=no-user-gesture-required', '--remote-debugging-pipe', '--user-data-dir=' + profile, 'about:blank'],
{stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
try {
  const pending = new Map();
  // Where the player may draw: the frame's page and its workers. A WebGPU canvas
  // is missing from headless screenshots, so its frames are read back there.
  const drawing = [];
  // (a place that is gone, as a decoding worker's, answers with an error)
  const keep = `globalThis.GPUCanvasContext && !self.keptFrame && ${keepFrames}`;
  function heard({method, params, sessionId}) {
    if (!webgpu) return;
    if (method === 'Runtime.executionContextCreated') drawing.push({contextId: params.context.id, sessionId});
    if (method !== 'Target.attachedToTarget') return;
    const own = params.sessionId;
    if (params.targetInfo.type === 'worker') drawing.push({sessionId: own});
    send('Target.setAutoAttach', {autoAttach: true, waitForDebuggerOnStart: false, flatten: true}, own).catch(() => {});
  }
  async function picture(sessionId) {
    if (!webgpu) return (await send('Page.captureScreenshot', {format: 'png'}, sessionId)).data;
    for (const {contextId, sessionId} of drawing.toReversed()) {
      const evaluate = expression => send('Runtime.evaluate', {expression, contextId, returnByValue: true, awaitPromise: true}, sessionId)
        .then(({result, exceptionDetails}) => exceptionDetails ? undefined : result.value, () => undefined);
      const size = await evaluate('self.keptFrame?.texture && [keptFrame.texture.width, keptFrame.texture.height]');
      if (size) return evaluate(readFrame({x: 0, y: 0, width: size[0], height: size[1]}));
    }
    throw new Error('The player has drawn nothing with WebGPU');
  }
  let id = 0, input = '';
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    pending.set(++id, {resolve, reject});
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
  if (webgpu) {
    await send('Runtime.enable', {}, sessionId);
    await send('Target.setAutoAttach', {autoAttach: true, waitForDebuggerOnStart: false, flatten: true}, sessionId);
  }
  await send('Emulation.setDeviceMetricsOverride', {width: 1280, height: 720, deviceScaleFactor: 1, mobile: false}, sessionId);
  await send('Page.navigate', {url: `http://127.0.0.1:${server.address().port}/`}, sessionId);
  await pause(500);
  const begun = Date.now();
  await run(`(${open})('nexa.roblox.preview.v1', '${bytes.subarray(0, 8).toString() === '<roblox!' ? 'place.rbxl' : 'place.rbxlx'}')`);
  for (let state; state !== 'playing'; await pause(200)) {
    state = await run('state');
    if (state.startsWith('error')) throw new Error(state);
    if (Date.now() - begun > 300_000) throw new Error('The place did not start: ' + state);
  }
  console.log(`playing after ${((Date.now() - begun) / 1000).toFixed(1)} s`);
  const played = Date.now();
  for (const {contextId, sessionId} of drawing) await send('Runtime.evaluate', {expression: keep, contextId}, sessionId).catch(() => {});
  let shot;
  for (const at of times.split(',')) {
    await pause(Math.max(0, played + at * 1000 - Date.now()));
    shot = await picture(sessionId);
    writeFileSync(`${output}-${at}s.png`, Buffer.from(shot, 'base64'));
    console.log(`${at} s: ${await run('state')}`);
  }
  if (fixture) {
    const wall = await run(`(${share})('${shot}')`);
    console.log(`${(wall * 100).toFixed(2)} % of the wall is there`);
    // (one missing part of the wall is 0.08 %)
    if (wall < 0.9995) process.exitCode = 1;
  }
  for (const line of (await run('lines')).slice(0, 12)) console.log(line.slice(0, 200));
} finally {
  browser.kill();
  if (browser.exitCode === null) await once(browser, 'close');
  server.close();
  await rm(profile, {recursive: true, force: true, maxRetries: 5});
}
