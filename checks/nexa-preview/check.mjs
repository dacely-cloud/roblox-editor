// Run from the checkout after scripts/build-nexa-preview.sh. No npm install needed.
import assert from 'node:assert/strict';
import {isDeepStrictEqual} from 'node:util';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {createReadStream} from 'node:fs';
import {access, mkdtemp, readFile, rm} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setTimeout as pause} from 'node:timers/promises';
import {graphicsEnvironment, graphicsFlags, hardware} from '../browser.mjs';
import {keepFrames, readFrame} from './webgpu-canvas.mjs';
import {traceStart} from './start-trace.mjs';

const base = new URL('../../dist/preview/', import.meta.url);
const assets = new Map([
  ['index.html', 'text/html'], ['preview.css', 'text/css'],
  ['preview.js', 'text/javascript'], ['player.js', 'text/javascript'],
  ['player_bg.wasm', 'application/wasm'],
]);
for (const name of assets.keys()) await access(new URL(name, base));
const standalone = process.env.PREVIEW_ASSETS === 'clip';
const avatar = process.env.PREVIEW_ASSETS === 'avatar';
const fixture = avatar ? new URL('./avatar.rbxlx', import.meta.url) : standalone ? 'Lift.rbxmx' : process.argv[2] ?? new URL('./play.rbxlx', import.meta.url);
const extension = /\.(rbx[lm]x?)$/i.exec(String(fixture))?.[1];
assert.ok(extension, 'Expected a Roblox place or model fixture');
const model = /^rbxm/i.test(extension);
const gpu = process.env.PREVIEW_GPU;
// Chrome's own software adapter for WebGPU, on a computer without a GPU.
const softwareWebGpu = gpu === 'webgpu';
const lossBackend = process.env.PREVIEW_GPU_LOSS;
const loseContext = ['webgl2', 'webgpu', 'process'].includes(lossBackend);
if (lossBackend !== undefined) {
  assert.ok(loseContext && gpu !== 'reject-software', 'Specify webgl2, webgpu or process for PREVIEW_GPU_LOSS with a playable browser');
}
const loseLater = loseContext && process.env.PREVIEW_GPU_LOSS_AT !== 'load';
const desktop = !loseContext && (hardware || gpu === 'reject-software');
const script = await readFile(new URL('preview.js', base), 'utf8');
// With a GPU the game's scripts run in a worker of their own, apart from the
// player that draws. Software rendering keeps the two together, so a check
// without a GPU sees what visitors get only if it asks for the other way too.
const decision = "return backend === 'webgl2' && softwareAdapter(name, cpu);";
assert.ok(script.includes(decision), 'sharedSimulation() changed: update this check');
const scriptApart = script.replace(decision, 'return false;');
const layouts = hardware || desktop || softwareWebGpu || lossBackend === 'webgpu' ? ['apart'] : process.env.PREVIEW_SIMULATION ? [process.env.PREVIEW_SIMULATION] : ['together', 'apart'];
assert.ok(layouts.every(layout => ['together', 'apart'].includes(layout)), 'PREVIEW_SIMULATION is together or apart');
// "frame" takes away worker canvases, so the player has to run in its page.
const inFrame = process.env.PREVIEW_THREAD === 'frame';
const kind = process.env.PREVIEW_ASSETS;
// This place is drawn twice, the second time by a browser that links WebGL2 programs slowly.
const links = String(fixture).endsWith('links.rbxlx') ? await import('./links.mjs') : undefined;
// This place shows everything for the first time while the game runs.
const late = String(fixture).endsWith('late.rbxlx') ? await import('./late.mjs') : undefined;
assert.ok(!late || softwareWebGpu || hardware, 'late.rbxlx needs PREVIEW_GPU=webgpu or hardware');
let slow = false;
const playback = ['sound', 'animation'].includes(kind);
const discover = kind === 'discover' || kind === 'crowded' || playback;
const hearing = kind === 'hearing';
const snapshot = kind === '1' || hearing;
const fixtureAssets = playback
  ? (await import('./playback-snapshot.mjs')).playback(kind)
  : hearing ? await import('./hearing.mjs')
  : kind === 'crowded' ? (await import('./asset-snapshot.mjs')).crowdedScene()
  : await import('./asset-snapshot.mjs');
const place = standalone ? (await import('./playback-snapshot.mjs')).clip : discover ? fixtureAssets.dynamicDocument : snapshot && !process.argv[2]
  ? fixtureAssets.assetSnapshot
  : await readFile(fixture);
if (snapshot) assert.equal(place.subarray(0, 8).toString(), 'NEXAPAK1', 'Supply the prepared asset snapshot');
assert.ok(place.length < 64 * 1024, 'Use the test place or its binary conversion');
const fingers = String(fixture).endsWith('fingers.rbxlx');
const windows = String(fixture).endsWith('windows.rbxlx');
const mobile = fingers || String(fixture).endsWith('mobile.rbxlx') || windows && process.env.PREVIEW_TOUCH === '1';
// The record the website plays with: Roblox's own scripts and character (docs/NEXA-PREVIEW.md).
const record = mobile && process.env.STUDIO_PLAY_RECORD ? await readFile(process.env.STUDIO_PLAY_RECORD) : undefined;
if (record) assert.equal(record.subarray(0, 8).toString(), 'NEXAAVT1', 'STUDIO_PLAY_RECORD is no play record');
const sizes = record ? [{width: 390, height: 664}, {width: 750, height: 340}] : late ? [{width: 200, height: 120}] : [{width: 600, height: 400}];
// With the scripts in a worker of their own the running game outlives its canvas.
const kept = loseLater && !process.argv[2] ? await import('./kept.mjs') : undefined;
const keeps = layout => kept && layout === 'apart';
const servers = [];
async function listen(handler) {
  const server = createServer(handler).listen(0, '127.0.0.1');
  servers.push(server);
  await once(server, 'listening');
  return 'http://127.0.0.1:' + server.address().port;
}

const watchWorkers = {autoAttach: true, waitForDebuggerOnStart: true, flatten: true};

// Chromium's test pipe carries NUL-delimited JSON and needs no listening port.
function browserSession(browser, onEvent, onWorker, onContext) {
  const pending = new Map();
  let id = 0;
  let input = '';
  let gone;
  const fail = (error) => {
    gone = error;
    for (const {reply} of pending.values()) reply?.reject(error);
    pending.clear();
  };
  function request(method, params, sessionId, reply) {
    if (gone) return reply?.reject(gone);
    pending.set(++id, {sessionId, reply});
    browser.stdio[3].write(JSON.stringify({id, method, params, sessionId}) + '\0');
  }
  browser.on('error', fail);
  browser.on('exit', () => fail(new Error('Browser exited')));
  browser.stdio[4].setEncoding('utf8').on('data', chunk => {
    input += chunk;
    let end;
    while ((end = input.indexOf('\0')) !== -1) {
      const message = JSON.parse(input.slice(0, end));
      input = input.slice(end + 1);
      if (message.method) onEvent(message);
      if (message.method === 'Inspector.targetCrashed') fail(new Error('The browser lost the page. On a full machine that is often the guard against a lack of memory.'));
      if (message.method === 'Runtime.executionContextCreated') onContext(message.params.context);
      if (message.method === 'Target.attachedToTarget' && message.params.targetInfo.type === 'worker') {
        onWorker(message.params, (method, params = {}) => request(method, params, message.params.sessionId));
      }
      // Losing the canvas during load can retire a worker before Chrome answers
      // its setup commands. Still reject any outstanding check on that worker.
      if (message.method === 'Target.detachedFromTarget') {
        for (const [key, command] of pending) {
          if (command.sessionId !== message.params.sessionId) continue;
          pending.delete(key);
          command.reply?.reject(new Error('The browser detached the worker'));
        }
      }
      const command = pending.get(message.id);
      if (!command) continue;
      pending.delete(message.id);
      if (message.error) (command.reply?.reject ?? fail)(new Error(message.error.message));
      else command.reply?.resolve(message.result);
    }
  });
  return (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    request(method, params, sessionId, {resolve, reject});
  });
}

async function verify(browser, host, origin, layout, size) {
  const requests = [];
  const workers = [];
  const contexts = [];
  const events = [];
  const send = browserSession(browser, event => {
    events.push(event);
    if (event.method !== 'Network.requestWillBeSent') return;
    // The player's workers start from blobs it wrote itself, not from the network.
    const {url} = event.params.request;
    if (!url.startsWith('blob:' + origin + '/')) requests.push(url.slice(0, 180));
  }, (worker, within) => {
    workers.push(worker);
    // The game's own requests come from here. It waits until they are being watched.
    within('Network.enable');
    within('Target.setAutoAttach', watchWorkers);
    if (slow) within('Runtime.evaluate', {expression: links.slowLinks});
    if (late) within('Runtime.evaluate', {expression: late.watchPipelines});
    // Nothing outside the player can reach its canvas, so note it for the GPU loss check.
    if (keeps(layout)) within('Runtime.evaluate', {expression: kept.watch});
    if (loseContext) within('Runtime.evaluate', {expression: `{
      const getContext = OffscreenCanvas.prototype.getContext;
      OffscreenCanvas.prototype.getContext = function (...args) {
        if (this.width > 1) self.checkedCanvas = this;
        return getContext.apply(this, args);
      };
    }`});
    within('Runtime.runIfWaitingForDebugger');
  }, context => contexts.push(context));
  const {targetId} = await send('Target.createTarget', {url: 'about:blank'});
  const {sessionId} = await send('Target.attachToTarget', {targetId, flatten: true});
  const call = (method, params) => send(method, params, sessionId);
  const evaluate = async expression => {
    const {result, exceptionDetails} = await call('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true});
    if (exceptionDetails) throw new Error(exceptionDetails.text);
    return result.value;
  };
  await call('Network.enable');
  await call('Runtime.enable');
  await call('Target.setAutoAttach', watchWorkers);
  if (slow && inFrame) {
    await call('Page.enable');
    await call('Page.addScriptToEvaluateOnNewDocument', {source: links.slowLinks});
  }
  if (inFrame) {
    await call('Page.enable');
    await call('Page.addScriptToEvaluateOnNewDocument', {
      source: 'delete HTMLCanvasElement.prototype.transferControlToOffscreen;',
    });
  }
  if (keeps(layout)) {
    await call('Page.enable');
    await call('Page.addScriptToEvaluateOnNewDocument', {source: kept.watch});
  }
  if (hearing) {
    await call('Page.enable');
    await call('Page.addScriptToEvaluateOnNewDocument', {source: fixtureAssets.microphone});
  }
  if (mobile) {
    await call('Emulation.setTouchEmulationEnabled', {enabled: true, maxTouchPoints: 5});
  }
  if (record) await call('Emulation.setDeviceMetricsOverride', {...size, deviceScaleFactor: 0, mobile: true});
  await call('Page.navigate', {url: host + '/'});
  async function waitFor(type, read) {
    for (let i = 0; i < 180; i++) {
      await pause(250);
      const result = await read();
      if (result) return result;
    }
    // A start that never answers leaves nothing else behind to tell why.
    if (type === 'ready') await traceStart(send, events, sessionId, evaluate);
    throw new Error('Timed out waiting for ' + type);
  }
  async function expect(type) {
    const message = await waitFor(type, () => evaluate('window.messages?.shift()'));
    assert.equal(message.type, type, message.message ?? 'Unexpected player reply: ' + message.type);
    return type === 'ready' ? message.renderer : message.message;
  }
  async function command(type, reply) {
    await evaluate('window.sendCommand(' + JSON.stringify(type) + ')');
    await expect(reply);
  }
  // Evaluates where the player draws. Set once it draws with WebGPU.
  let inPlayer;
  async function screenshot(delay = 1500, clip = {x: 0, y: 0, ...size}) {
    await pause(delay);
    if (inPlayer) return inPlayer(readFrame(clip));
    return (await call('Page.captureScreenshot', {format: 'png', clip: {...clip, scale: 1}})).data;
  }
  // Dispatch browser mouse input instead of setting a script camera. This
  // also exercises the locked mouse bridge when Chromium grants a lock.
  async function turnCamera() {
    const pointer = (type, x, y, buttons) => call('Input.dispatchMouseEvent',
      {type, x, y, button: 'right', buttons, clickCount: 1});
    await pointer('mouseMoved', 250, 160, 0);
    await pause(80);
    await pointer('mousePressed', 250, 160, 2);
    await pause(250);
    for (let step = 1; step <= 15; step++) {
      await pointer('mouseMoved', 250 + step * 12, 160 + step * 4, 2);
      await pause(32);
    }
    await pointer('mouseReleased', 430, 220, 0);
  }
  // The place creates a red part on Play. The model starts far from the
  // origin and must already be framed in blue before its script can run.
  async function hasPart(png, blue = false, centerOnly = false) {
    return evaluate(`(async () => {
      const bytes = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
      const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
      const context = new OffscreenCanvas(image.width, image.height).getContext('2d');
      context.drawImage(image, 0, 0);
      const margin = ${centerOnly} ? Math.floor(image.width / 3) : 0;
      const pixels = context.getImageData(margin, 0, image.width - margin * 2, image.height).data;
      image.close();
      let count = 0;
      let green = 0;
      for (let i = 0; i < pixels.length; i += 4) {
        if (${blue} ? pixels[i + 2] > 130 && pixels[i] < 65 && pixels[i + 1] < 180 :
            pixels[i] > 100 && pixels[i + 1] < 75 && pixels[i + 2] < 75) count++;
        if (${snapshot || discover} && pixels[i] < 35 && pixels[i + 1] > 220 && pixels[i + 2] < 35) green++;
      }
      return count > 300 && (!${snapshot || discover} || green > 300);
    })()`);
  }
  // Whether the middle row of a picture is all alike.
  async function singleColor(png) {
    return evaluate(`(async () => {
      const bytes = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
      const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
      const context = new OffscreenCanvas(image.width, 1).getContext('2d');
      context.drawImage(image, 0, -Math.floor(image.height / 2));
      const row = new Uint32Array(context.getImageData(0, 0, image.width, 1).data.buffer);
      image.close();
      return row.every(pixel => pixel === row[0]);
    })()`);
  }
  // Count one specific Output diagnostic for each verified restart. Script errors
  // and a second report for the same restart must still fail the check.
  const expectedErrors = [];
  async function playingFrame() {
    if (kind === 'sound') {
      // Chrome holds the sound back until the first click in the frame.
      await pause(900);
      for (const type of ['mousePressed', 'mouseReleased']) {
        await call('Input.dispatchMouseEvent', {type, x: 528, y: 370, button: 'left', clickCount: 1});
      }
    }
    let png = await screenshot();
    // On slow adapters Play can begin well before character replication.
    // Wait for the fixture's spawn signal before sending camera input. (The
    // features place waits for its own answers first, each with a limit, and a
    // machine that draws two pictures a second needs minutes for them: the place
    // itself says when something is wrong.)
    if (!kind) {
      const deadline = Date.now() + 600000;
      const errors = () => evaluate("window.output.filter(([level]) => level === 'error').map(([, text]) => text)");
      while (!await hasPart(png) && isDeepStrictEqual(await errors(), expectedErrors) && Date.now() < deadline) png = await screenshot(350);
      assert.deepEqual(await errors(), expectedErrors, 'The place must run without unexpected errors');
    }
    // The first GUI draw can precede the GPU upload of its image.
    if (snapshot || discover) {
      for (let i = 0; i < 14 && !await hasPart(png); i++) png = await screenshot(250);
    }
    return png;
  }
  if (gpu === 'reject-software') {
    // A worker that cannot start reports why before the host tries the
    // page renderer. Both attempts must reject a software adapter.
    if (!inFrame) {
      const notice = await waitFor('worker refusal', () => evaluate('window.messages?.shift()'));
      assert.equal(notice.type, 'note');
      assert.equal(notice.reason?.from, 'start');
      assert.equal(notice.reason?.text, 'GPU renderer unavailable');
    }
    const error = await expect('error');
    const {gpu: device} = await send('SystemInfo.getInfo');
    assert.match(device.auxAttributes.glRenderer, /SwiftShader/i, 'Expected Chrome to use SwiftShader');
    assert.match(error, /hardware GPU/);
    console.log('Desktop refused SwiftShader before loading a place.');
    return;
  }
  const renderer = await expect('ready');
  // A long game would pile its events up; only the start is ever traced.
  events.length = 0;
  let player = workers.find(({targetInfo}) => targetInfo.title === 'preview-player');
  assert.equal(!player, inFrame, 'The player runs on the wrong thread');
  console.log('Player thread:', player ? 'worker' : 'page');
  if (hardware) {
    if (desktop) assert.match(renderer, /^(webgpu|webgl2)$/);
    const {gpu: device} = await send('SystemInfo.getInfo');
    assert.doesNotMatch(device.auxAttributes.glRenderer, /swiftshader|llvmpipe|software/i);
    console.log('Hardware renderer:', renderer ?? '', device.auxAttributes.glRenderer);
  }
  // Evaluates beside the player, in its worker or in the page.
  const beside = worker => async expression => {
    const frame = worker ? undefined : contexts.findLast(context => context.origin === origin && context.auxData.isDefault).id;
    const {result, exceptionDetails} = await send('Runtime.evaluate',
      {expression, contextId: frame, returnByValue: true, awaitPromise: true}, worker?.sessionId ?? sessionId);
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };
  const readGpu = loseContext ? lossBackend === 'webgpu' && !keeps(layout) : (renderer === 'webgpu' || softwareWebGpu) && !late;
  if (readGpu) {
    inPlayer = beside(player);
    await inPlayer(keepFrames);
  }
  // A pipeline made the usual way holds the page until it is compiled (render/src/ahead.rs).
  async function neverHeldThePage() {
    if (inPlayer) assert.deepEqual(await inPlayer('self.__rswAhead.blocking()'), [], 'Every pipeline must compile beside the picture');
  }
  // A full restart moves drawing to the page. A surviving simulation keeps
  // its drawing thread and replaces only its canvas.
  async function watchReopened() {
    player = undefined;
    expectedErrors.push('The graphics device was lost, so the game started again from the beginning.');
    assert.equal(await evaluate('window.reopenings'), expectedErrors.length, 'The page must report every restart');
    const page = beside();
    const backend = await page("document.querySelector('canvas').getContext('webgl2') ? 'webgl2' : 'webgpu'");
    inPlayer = backend === 'webgpu' ? page : undefined;
    if (inPlayer && !await page('!!self.keptFrame')) await page(keepFrames);
    for (let waited = 0; inPlayer && !await page('!!self.keptFrame.texture'); waited += 100) {
      assert.ok(waited < 20_000, 'The reopened player must draw');
      await pause(100);
    }
    return backend;
  }
  // Takes the GPU away from the running player.
  const watchCanvas = loseLater && layout === 'apart' && !keeps(layout);
  const replaced = "document.querySelector('canvas') !== self.previousCanvas.deref()";
  async function loseGpu() {
    if (watchCanvas) await beside()("self.previousCanvas = new WeakRef(document.querySelector('canvas')); true");
    if (lossBackend === 'process') {
      // End the GPU process of the browser this check started, as a driver crash does.
      const {processInfo} = await send('SystemInfo.getProcessInfo');
      const {id} = processInfo.find(({type}) => type === 'GPU');
      process.kill(id);
      return;
    }
    const lose = `async function () {
      const gl = this.getContext('webgl2');
      if (gl) {
        gl.getExtension('WEBGL_lose_context')?.loseContext();
        return gl.isContextLost() && 'webgl2';
      }
      // The canvas takes its device with the first frame.
      let device;
      for (let i = 0; i < 400 && !device; i++) {
        device = this.getContext('webgpu')?.getConfiguration()?.device;
        if (!device) await new Promise(resolve => setTimeout(resolve, 5));
      }
      device?.destroy();
      return device && 'webgpu';
    }`;
    async function loseInFrame() {
      const {frameTree} = await call('Page.getFrameTree');
      const frameId = frameTree.childFrames[0].frame.id;
      const {executionContextId} = await call('Page.createIsolatedWorld', {frameId});
      return call('Runtime.evaluate', {
        contextId: executionContextId,
        expression: `(${lose}).call(document.querySelector('canvas'))`,
        awaitPromise: true,
      });
    }
    const {result} = await (player
      ? send('Runtime.evaluate', {expression: `(${lose}).call(self.checkedCanvas)`, awaitPromise: true}, player.sessionId)
      : loseInFrame());
    assert.equal(result.value, lossBackend, 'Expected to lose the active presentation backend');
  }
  if (loseContext && process.env.PREVIEW_GPU_LOSS_AT === 'load') {
    // The place opens all the same, whatever the worker had done by then.
    await evaluate("window.sendCommand('load')");
    await pause(Number(process.env.PREVIEW_GPU_LOSS_DELAY ?? 0));
    await loseGpu();
    await expect('loaded');
    await command('play', 'playing');
    if (await evaluate('window.reopenings')) await watchReopened();
    assert.ok(await hasPart(await playingFrame()), 'The place must run after losing the GPU while it loaded');
    console.log('Website opened and ran the place after losing', lossBackend, 'while it loaded.');
    return;
  }
  await command('load', 'loaded');
  if (late) {
    const resize = (width, height) => evaluate(`Object.assign(document.querySelector('iframe'), {width: ${width}, height: ${height}}) && 1`);
    return late.checkLate({evaluate, command, beside: beside(player), resize});
  }
  if (links) {
    const compare = (one, two) => evaluate(`(async () => {
      const [a, b] = await Promise.all(['${one}', '${two}'].map(async png => {
        const image = await createImageBitmap(new Blob([Uint8Array.from(atob(png), c => c.charCodeAt(0))], {type: 'image/png'}));
        const context = new OffscreenCanvas(image.width, image.height).getContext('2d');
        context.drawImage(image, 0, 0);
        return new Uint32Array(context.getImageData(0, 0, image.width, image.height).data.buffer);
      }));
      return a.reduce((count, pixel, i) => count + (pixel !== b[i]), 0);
    })()`);
    return links.checkLinks({expect, evaluate, beside: beside(player), screenshot, compare});
  }
  const look = hidden => beside()(`Object.defineProperty(document, 'hidden', {configurable: true, value: ${hidden}});
    document.dispatchEvent(new Event('visibilitychange'))`);
  if (keeps(layout)) {
    const collect = async () => {
      await send('HeapProfiler.enable', {}, player?.sessionId ?? sessionId);
      for (let i = 0; i < 3; i++) {
        await send('HeapProfiler.collectGarbage', {}, player?.sessionId ?? sessionId);
        await pause(150);
      }
    };
    await kept.checkKept({
      backend: lossBackend, call, evaluate, command, expect, look, collect, loseGpu,
      // Chrome hides what it freezes, and only its window shows it again.
      async freeze(on) {
        const {windowId} = await send('Browser.getWindowForTarget', {targetId});
        const turn = windowState => send('Browser.setWindowBounds', {windowId, bounds: {windowState}});
        if (on) await turn('minimized');
        await send('Page.setWebLifecycleState', {state: on ? 'frozen' : 'active'}, sessionId);
        if (on) return;
        await turn('minimized');
        await turn('normal');
      },
      beside: expression => beside(player)(expression),
      async picture() {
        // Headless Chrome leaves a WebGPU canvas out of screenshots.
        if (lossBackend === 'webgpu') return true;
        for (let i = 0; i < 40; i++) if (await hasPart(await screenshot(250))) return true;
        return false;
      },
    });
    return;
  }
  // Read the actual render target, including the single-sample GL fallback.
  // (The place is loaded before its first frame is drawn: a frame that would
  // only wait for pictures is not drawn at all.)
  async function renderQuality() {
    const until = Date.now() + 30_000;
    let attrs;
    do {
      const {documents, strings} = await call('DOMSnapshot.captureSnapshot', {computedStyles: []});
      attrs = documents.flatMap(doc => doc.nodes.attributes)
        .map(list => list.map(id => strings[id])).find(list => list.includes('data-render-quality'));
    } while (!attrs && Date.now() < until && await pause(100, true));
    assert.ok(attrs, 'No preview render target was allocated');
    return {
      level: attrs[attrs.indexOf('data-render-quality') + 1],
      aa: attrs[attrs.indexOf('data-anti-aliasing') + 1],
    };
  }
  const {level, aa} = await renderQuality();
  // The opened place, once a slow machine shows it: the loading screen has a single color across.
  let original = await screenshot();
  for (const until = Date.now() + 20_000; await singleColor(original) && Date.now() < until;) original = await screenshot(250);
  assert.equal(level, '21');
  assert.match(aa, /^(msaa-4|edge-filter)$/);
  console.log('Preview quality', level, 'anti-aliasing', aa);
  if (loseContext) {
    // With a supplied fixture there is no instrumented round to observe. Check
    // the replacement canvas, the first completed draw and the host protocol.
    async function recovered() {
      if (layout !== 'apart') {
        await expect('playing');
        return watchReopened();
      }
      await waitFor('the replacement canvas to draw', async () => {
        assert.deepEqual(await evaluate('window.messages'), [], 'A retained game must not start again');
        assert.equal(await evaluate('window.reopenings'), 0, 'The game must keep its simulation');
        return beside()(replaced + " && !document.querySelector('output').textContent");
      });
      return lossBackend;
    }
    await command('play', 'playing');
    for (let i = 0; i < 40 && !await evaluate('window.framesRendered'); i++) await pause(250);
    assert.ok(await evaluate('window.framesRendered'), 'Expected a viewport report before losing the device');
    // Taken while nobody looks, as phones do: the place waits for the user, and that is no fault of the game.
    if (lossBackend !== 'process') {
      for (let turn = 0; turn < 2; turn++) {
        await look(true);
        await loseGpu();
        await pause(4000);
        assert.equal(await evaluate("window.messages.filter(({type}) => type === 'playing').length"), 0, 'Nothing may start again unseen');
        if (watchCanvas) assert.equal(await beside()(replaced), false, 'Drawing must wait for the page to become visible');
        await look(false);
        await recovered();
        assert.ok(await hasPart(await playingFrame()), 'The restored canvas must show the game');
      }
      console.log('Lost twice while hidden: the place ran again as soon as it was seen.');
    }
    // Three visible recoveries without pressing Retry.
    for (let loss = 1; loss <= 3; loss++) {
      await loseGpu();
      await pause(1200);
      if (lossBackend === 'process' && loss > 1) {
        // Chrome may refuse this document any more graphics. Then the player has to say so, and Retry has to work.
        for (let waited = 0; waited < 3000 && !await evaluate('window.messages.length'); waited += 100) await pause(100);
        const told = (await evaluate('window.messages')).find(({type}) => type !== 'playing');
        if (told) {
          assert.equal(told.message, 'Your browser paused 3D graphics after the GPU crashed twice. Retry to reopen the place.');
          await evaluate("window.messages = []; document.querySelector('iframe').src += ''");
          if (inFrame) {
            // The block covers the page, where this player has to draw, for two minutes.
            await assert.rejects(expect('ready'), /still pauses 3D graphics/);
            await pause(125_000);
            await evaluate("window.messages = []; document.querySelector('iframe').src += ''");
          }
          await expect('ready');
          await command('load', 'loaded');
          await command('play', 'playing');
          await evaluate('window.framesRendered = 0');
          for (let waited = 0; await evaluate('window.framesRendered') < 2; waited += 100) {
            assert.ok(waited < 20_000, 'Retry must bring the place back');
            await pause(100);
          }
          console.log(`Loss ${loss}: Chrome paused 3D graphics, the player said so, and Retry played the place again.`);
          return;
        }
      }
      await evaluate('window.framesRendered = 0');
      for (let waited = 0; await evaluate('window.framesRendered') < 2; waited += 100) {
        assert.ok(waited < 20_000, 'The page must reopen the place after loss ' + loss);
        const told = await evaluate('window.messages');
        assert.ok(told.every(({type}) => type === 'playing'), `After loss ${loss}: ${JSON.stringify(told)}`);
        await pause(100);
      }
      const backend = await recovered();
      assert.ok(await hasPart(await playingFrame()), `The place must run again on ${backend} after loss ${loss}`);
      console.log(`Loss ${loss}: the place runs again on ${backend}.`);
      await command('stop', 'stopped');
      await command('play', 'playing');
    }
    console.log('Website recovered by itself after losing', lossBackend, 'three times during Play.');
    await loseGpu();
    await pause(1200);
    const events = await evaluate('window.messages');
    assert.deepEqual(events.map(event => event.type), ['error']);
    assert.match(events[0].message, /four times in a row/);
    console.log('A fourth loss ended the preview with one message.');
    return;
  }
  if (String(fixture).endsWith('opening.rbxlx')) {
    assert.ok(await hasPart(original, false, true), 'An unposed camera must frame the elevated red arena before Play');
    console.log('Camera without a saved pose opened on the visible level.');
    return;
  }
  if (String(fixture).endsWith('materials.rbxlx')) {
    // The host deliberately supplies no Studio packs. Only the four named
    // materials should request them. Each face must still show its pattern.
    const measure = png => evaluate(`(async () => {
      const bytes = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
      const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
      const context = new OffscreenCanvas(image.width, image.height).getContext('2d', {willReadFrequently: true});
      context.drawImage(image, 0, 0);
      image.close();
      // Sample well inside each face so an edge cannot pass for a texture.
      const samples = [[165,167], [251,167], [350,167], [439,167], [93,279], [235,279], [361,279], [483,279]];
      return samples.map(([x, y]) => {
        const pixels = context.getImageData(x - 20, y - 20, 40, 40).data;
        let sum = 0, squares = 0;
        for (let i = 0; i < pixels.length; i += 4) {
          const light = (pixels[i] + pixels[i + 1] + pixels[i + 2]) / 3;
          sum += light;
          squares += light * light;
        }
        const n = pixels.length / 4;
        return Math.sqrt(squares / n - (sum / n) ** 2);
      });
    })()`);
    // Tiles finish over several frames. The faintest pattern, DiamondPlate,
    // measured 3.4 on SwiftShader. A flat face measured less than 0.4.
    const patterned = value => value > 2;
    let contrast = await measure(original);
    const until = Date.now() + 20_000;
    while (!contrast.every(patterned) && Date.now() < until) contrast = await measure(await screenshot(250));
    const names = ['Brick', 'WoodPlanks', 'DiamondPlate', 'Grass', 'Studs', 'Weld', 'Inlet', 'Universal'];
    names.forEach((name, i) => assert.ok(patterned(contrast[i]), name + ' lost its pattern, contrast ' + contrast[i]));
    assert.deepEqual(await evaluate('window.misses.toSorted()'), ['7546650097', '7547162198', '7547169285', '7547332968']);
    assert.deepEqual(await evaluate("window.output.filter(([level]) => level === 'error')"), []);
    await neverHeldThePage();
    console.log('All eight material and surface patterns appeared without external packs.');
    return;
  }
  if (model && !standalone) assert.ok(await hasPart(original, true), 'An off-origin model must be visible before Play');
  assert.deepEqual(await evaluate('window.misses'), []);
  if (avatar) {
    const {checkAvatar} = await import('./avatar.mjs');
    return checkAvatar({command, evaluate, expect, origin, screenshot});
  }
  if (record) {
    await evaluate(`fetch('/record').then(response => response.arrayBuffer()).then(bytes =>
      frames[0].postMessage({channel, type: 'addAssets', bytes, count: 1}, '${origin}', [bytes]))`);
    await expect('assetsAdded');
  }
  await command('play', 'playing');
  const apart = workers.some(({targetInfo}) => targetInfo.title === 'preview-simulation');
  assert.equal(apart, layout === 'apart' && !model, 'The scripts run on the wrong side');
  if (hearing) return fixtureAssets.checkHearing({call, command, page: beside(), layout});
  if (fingers) {
    const {checkFingers} = await import('./fingers.mjs');
    return checkFingers({call, evaluate, command, contexts, origin, size});
  }
  if (windows) {
    const {checkWindows} = await import('./windows.mjs');
    return checkWindows(call, evaluate, command, origin, mobile);
  }
  if (mobile) {
    const {checkMobile} = await import('./mobile.mjs');
    return checkMobile(call, evaluate, command, screenshot, size, !!record);
  }
  if (String(fixture).endsWith('typing.rbxlx')) {
    const {checkTyping} = await import('./typing.mjs');
    return checkTyping(call, evaluate, command);
  }
  if (String(fixture).endsWith('twins.rbxlx')) {
    const {checkTwins} = await import('./twins.mjs');
    return checkTwins(evaluate, command);
  }
  if (String(fixture).endsWith('control.rbxlx')) {
    const {checkControl} = await import('./control.mjs');
    return checkControl(call, evaluate, command, origin);
  }
  if (standalone) {
    // Exclude the clock, progress bar and pointer. Only the actual 3D pose
    // above the timeline should differ between the two scrub positions.
    const body = () => screenshot(280, {x: 100, y: 0, width: 400, height: 320});
    const scrub = async x => {
      for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
        await call('Input.dispatchMouseEvent', {
          type, x, y: 370, button: 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1
        });
        await pause(100);
      }
      const pose = await body();
      assert.equal(pose === await body(), true, 'Scrubbing must hold the pose');
      return pose;
    };
    await pause(1500);
    const low = await scrub(174);
    const high = await scrub(304);
    assert.equal(low !== high, true, 'A seek must change the animated limb');
    await command('restart', 'playing');
    await pause(1000);
    assert.equal(await body() !== await body(), true, 'Restart must resume motion');
    await command('stop', 'stopped');
    assert.equal(original === await screenshot(500), true, 'Stop must restore the initial rig');
    assert.deepEqual(await evaluate('window.misses'), []);
    console.log('Standalone clip played, scrubbed, restarted and restored its original pose.');
    return;
  }
  if (discover) {
    const expected = (fixtureAssets.expected ?? [fixtureAssets.id.toString()]).toSorted();
    for (let i = 0; i < 36 && await evaluate('window.misses.length') < expected.length; ++i) await pause(250);
    assert.equal(await evaluate('window.misses.length'), expected.length, 'Runtime requests reported');
    assert.deepEqual(await evaluate('window.misses.toSorted()'), expected);
    assert.ok(!await hasPart(await screenshot(300)), 'The missing asset must begin unloaded');
    await command('addAssets', 'assetsAdded');
    const live = await playingFrame();
    assert.ok(await hasPart(live), 'Play must use the delivered asset without Restart');
    assert.notEqual(await screenshot(600), live, 'The existing script must continue animating');
    await command('addAssets', 'assetsRejected');
    assert.ok(await hasPart(await screenshot(300)), 'A duplicate update must leave playback intact');
    await command('restart', 'playing');
    assert.ok(await hasPart(await playingFrame()), 'Restart must retain the approved asset');
    await command('stop', 'stopped');
    assert.deepEqual(await evaluate('window.misses.toSorted()'), expected);
    assert.deepEqual(new Set(requests), new Set([host + '/', ...Array.from(assets.keys(), name => origin + '/preview/' + name)]));
    console.log(playback ? kind : 'texture', 'loaded during Play and survived Restart.');
    return;
  }
  const occlusion = /(?:^|[/\\])occlusion\.rbxlx$/i.test(String(fixture));
  const sides = String(fixture).endsWith('sides.rbxlx');
  const glass = String(fixture).endsWith('glass.rbxlx');
  if (sides || glass || occlusion || /(?:^|[/\\])hud\.rbxlx$/i.test(String(fixture))) {
    async function press(key, windowsVirtualKeyCode, code = key, modifiers = 0) {
      for (const type of ['keyDown', 'keyUp']) {
        await call('Input.dispatchKeyEvent', {type, key, code, windowsVirtualKeyCode, modifiers});
        await pause(90);
      }
    }
    // Evaluates `body` against a screenshot, with count(x, y, width, height,
    // matches) giving how many of the region's pixels match.
    async function measure(delay, body) {
      const png = await screenshot(delay);
      return evaluate(`(async () => {
        const bytes = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
        const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
        const context = new OffscreenCanvas(image.width, image.height).getContext('2d');
        context.drawImage(image, 0, 0);
        image.close();
        function count(x, y, width, height, matches) {
          const pixels = context.getImageData(x, y, width, height).data;
          let hits = 0;
          for (let i = 0; i < pixels.length; i += 4) {
            if (matches(pixels[i], pixels[i + 1], pixels[i + 2])) ++hits;
          }
          return hits;
        }
        ${body}
      })()`);
    }
    if (sides) {
      const {checkSides} = await import('./sides.mjs');
      return checkSides(call, evaluate, measure, press);
    }
    if (glass) {
      const {checkGlass} = await import('./glass.mjs');
      return checkGlass(measure, press);
    }
    async function renderedControls(delay) {
      return measure(delay, `
        if (${occlusion}) {
          const red = (r, g, b) => r > 180 && g < 65 && b < 65;
          const blue = (r, g, b) => b > r + 40 && b > g;
          const covers = (x, matches) => count(x, 180, 40, 40, matches) > 1500;
          return {
            left: covers(180, red), right: covers(380, red),
            pillar: covers(280, blue), overlay: covers(280, red),
          };
        }
        const white = (r, g, b) => Math.min(r, g, b) > 210;
        return {
          label: count(128, 92, 80, 24, white) > 40,
          chat: count(126, 20, 24, 28, (r, g, b) => Math.max(r, g, b) < 65) > 280,
          health: count(460, 24, 68, 18, (r, g, b) => r > 190 && g > 190 && b < 100) > 150,
          tool: count(281, 352, 38, 26, white) > 10,
        };`);
    }
    // In the depth fixture H toggles AlwaysOnTop on the panel behind the pillar.
    // H hides the chat control, health bar and tool slot. The game label stays.
    for (const [index, visible] of [true, false, true].entries()) {
      if (index) await press('h', 72, 'KeyH');
      let controls = await renderedControls(index ? 650 : 4200);
      if (!occlusion && !index) {
        // Character loading is frame-based. A software renderer can still
        // be waiting for spawn at the first screenshot.
        const deadline = Date.now() + 45000;
        while ((!controls.health || !controls.tool) && Date.now() < deadline) {
          controls = await renderedControls(800);
        }
      }
      const expected = occlusion ? {left: true, right: true, pillar: visible, overlay: !visible}
        : {label: true, chat: visible, health: visible, tool: visible};
      // A software renderer can show the key's effect many seconds later.
      for (const deadline = Date.now() + 45000; !isDeepStrictEqual(controls, expected) && Date.now() < deadline;) {
        controls = await renderedControls(300);
      }
      assert.deepEqual(controls, expected);
    }
    if (!occlusion) {
      // Ctrl+Shift+F7 (Performance Stats) draws the FPS pill in the top bar,
      // left of the health bar; Ctrl+F6 opens the MicroProfiler over the
      // lower part of the frame. A second press turns each off.
      const overlays = delay => measure(delay, `
        const dark = (r, g, b) => Math.max(r, g, b) < 48;
        return {
          stats: count(250, 18, 180, 32, dark) > 3000 && count(250, 18, 180, 32, (r, g, b) => Math.min(r, g, b) > 200) > 30,
          profiler: count(40, 160, 520, 200, dark) > 60000,
        };`);
      // Waits for a frame that shows it: a software renderer can need seconds for one.
      const expectOverlays = async expected => {
        const deadline = Date.now() + 45000;
        let actual = await overlays(0);
        while (!isDeepStrictEqual(actual, expected) && Date.now() < deadline) actual = await overlays(300);
        assert.deepEqual(actual, expected);
      };
      await expectOverlays({stats: false, profiler: false});
      await press('F7', 118, 'F7', 10);
      await expectOverlays({stats: true, profiler: false});
      await press('F6', 117, 'F6', 2);
      await expectOverlays({stats: true, profiler: true});
      await press('F6', 117, 'F6', 2);
      // (the open profiler has the keyboard)
      await expectOverlays({stats: true, profiler: false});
      await press('F7', 118, 'F7', 10);
      await expectOverlays({stats: false, profiler: false});
      console.log('Performance Stats and the MicroProfiler opened and closed.');
      async function expectQuality(level, aa) {
        const deadline = Date.now() + 45000;
        while (Date.now() < deadline) {
          const actual = await renderQuality();
          if (actual.level === level && actual.aa === aa) return;
          await pause(100);
        }
        assert.deepEqual(await renderQuality(), {level, aa});
      }
      await press('Escape', 27);
      await press('Tab', 9);
      await press('ArrowLeft', 37);
      await expectQuality('20', aa);
      // Tap the middle of the Settings slider on the 600 × 400 fixture. The menu takes
      // no tap before it has slid in, so tap until one is taken.
      for (const deadline = Date.now() + 45000; (await renderQuality()).level === '20' && Date.now() < deadline;) {
        for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
          await call('Input.dispatchMouseEvent', {
            type, x: 416, y: 212, button: 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1
          });
          await pause(90);
        }
        // Another tap only when this one has had its frame.
        for (let i = 0; i < 80 && (await renderQuality()).level === '20'; i++) await pause(100);
      }
      await expectQuality('11', 'edge-filter');
      await press('Home', 36);
      await expectQuality('1', 'edge-filter');
      await command('restart', 'playing');
      await expectQuality('1', 'edge-filter');
      await press('Escape', 27);
      await press('Tab', 9);
      await press('End', 35);
      await expectQuality('21', aa);
      console.log('HUD quality controls, anti-aliasing and Restart checked.');
    }
    await command('stop', 'stopped');
    await neverHeldThePage();
    console.log(occlusion ? 'The pillar occluded only the panel center when AlwaysOnTop was off.'
      : 'Game HUD persisted while H hid and restored chat, health and tool controls.');
    return;
  }
  const playing = await playingFrame();
  assert.ok(!await hasPart(original) && await hasPart(playing), snapshot ? 'Play must display the supplied asset' : 'Luau must create the red part during Play');
  assert.ok(await screenshot() !== playing, 'Animated scene must progress');
  if (!model && !snapshot && !process.argv[2]) {
    // A quarter turn, at the default camera's half degree per pixel, moves the red part out of
    // the center third. A longer drag brings it round to the camera's side of the character.
    // The part spins on its own, so a frame difference alone proves little.
    assert.ok(await hasPart(playing, false, true), 'The red part must start at screen center');
    await turnCamera();
    // Software can take longer than a second for the picture that shows it.
    await waitFor('the right drag to rotate the running default camera',
      async () => !await hasPart(await screenshot(), false, true));
  }
  await command('restart', 'playing');
  assert.ok(await hasPart(await playingFrame()), 'Restart must run the place again');
  await command('stop', 'stopped');
  if (snapshot) assert.deepEqual(await evaluate('window.misses'), []);
  else if (!process.argv[2]) assert.deepEqual(await evaluate('window.misses'), ['999999999999']);
  assert.ok(await screenshot() === original, 'Stop must restore the original scene');
  await turnCamera();
  assert.ok(await screenshot() !== original, 'The stopped scene must orbit with the mouse');
  await neverHeldThePage();
  assert.deepEqual(new Set(requests), new Set([host + '/', ...Array.from(assets.keys(), name => origin + '/preview/' + name)]));
  console.log(extension, 'cross-origin load, animation, restart, restore and offline checks passed.');
}

async function checkLayout(layout, size) {
  const profile = await mkdtemp(join(tmpdir(), 'nexa-preview-'));
  let browser;
  let watchdog;
  let pulse;
  try {
    const player = layout === 'apart' ? scriptApart : script;
    const origin = await listen((request, response) => {
      const name = request.url.slice('/preview/'.length).split('?')[0];
      if (!assets.has(name)) return response.writeHead(404).end();
      response.setHeader('Content-Type', assets.get(name));
      // Substitute just the test chat origin. Keep the real desktop GPU check,
      // WASM and message protocol running inside the cross-origin sandbox.
      // Headless Chrome can return null on the first adapter request while Dawn starts.
      if (name === 'preview.js' && lossBackend === 'webgpu') {
        return response.end('await navigator.gpu?.requestAdapter();\n' + player);
      }
      if (name === 'preview.js' && desktop) {
        return response.end(player.replace('nervachat://localhost', host));
      }
      if (name === 'preview.js') return response.end(player);
      createReadStream(new URL(name, base)).pipe(response);
    });
    const host = await listen((request, response) => {
      if (record && request.url === '/record') return response.end(record);
      response.setHeader('Content-Type', 'text/html');
      response.end(`<!doctype html><link rel="icon" href="data:,"><body tabindex="-1" style="margin:0"><script>
        window.messages = [];
        window.reopenings = 0;
        window.output = [];
        window.framesRendered = 0;
        window.misses = [];
        const channel = 'nexa.roblox.preview.v1';
        window.addEventListener('message', event => {
          if (event.source === frames[0] && event.origin === '${origin}' && event.data?.channel === channel) {
            // Output lines arrive at any point in Play; the checks wait only for replies.
            if (event.data.type === 'frame') framesRendered++;
            // The player asks for its own open fonts by reserved IDs. They are no files of the game.
            else if (event.data.type === 'missingAsset') { if (!/^87\\d{14}$/.test(event.data.id)) misses.push(event.data.id); }
            else if (event.data.type === 'output') output.push(...event.data.lines);
            // control.mjs matches these to its own questions.
            else if (event.data.type === 'reopening') window.reopenings++;
            else if (!['observation', 'acted', 'pointing', 'takeover'].includes(event.data.type)) messages.push(event.data);
          }
        });
        window.sendCommand = (type, more) => {
          const command = {channel, type, ...more};
          if (type === 'load') {
            // These pictures are compared: the player must not lower them on a slow software device.
            frames[0].postMessage({channel, type: 'quality', level: 21}, '${origin}');
            command.frames = ${loseContext};
            command.name = 'play.${extension}';
            command.bytes = Uint8Array.from(atob('${(keeps(layout) ? kept.snapshot() : place).toString('base64')}'), c => c.charCodeAt(0)).buffer;
          }
          if (type === 'addAssets') {
            command.count = 1;
            command.bytes = Uint8Array.from(atob('${fixtureAssets.assetSnapshot.subarray(16 + fixtureAssets.dynamicDocument.length).toString('base64')}'), c => c.charCodeAt(0)).buffer;
          }
          frames[0].postMessage(command, '${origin}', command.bytes ? [command.bytes] : []);
          // Like the Chat host, hand the keyboard to the sandbox for Play
          // and Restart. A host Stop button takes it back, restoring the
          // same browser focus state as the initial screenshot.
          if (type === 'play' || type === 'restart') {
            const player = document.querySelector('iframe');
            if (document.activeElement !== player) player.focus({preventScroll: true});
          } else if (type === 'stop') {
            document.body.focus({preventScroll: true});
          }
        };
      </script><iframe width="${size.width}" height="${size.height}" style="border:0" referrerpolicy="origin"
        sandbox="allow-same-origin allow-scripts allow-pointer-lock" src="${origin}/preview/index.html${desktop ? '#desktop' : lossBackend === 'webgpu' ? '?webgpu=1' : ''}"></iframe>`);
    });
    const flags = graphicsFlags(softwareWebGpu || lossBackend === 'webgpu' || hardware && lossBackend !== 'webgl2');
    if (hearing) flags.push('--autoplay-policy=document-user-activation-required');
    browser = spawn(process.env.CHROME ?? 'google-chrome', [
      '--headless', '--disable-background-networking', ...flags,
      '--remote-debugging-pipe', '--user-data-dir=' + profile, 'about:blank'
    ], {env: graphicsEnvironment(), stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
    // However long a slow machine takes over a check, its browser answers. Every wait in a
    // check has its own limit; this one is for a browser that fell silent.
    watchdog = setTimeout(() => {
      console.error('The browser said nothing for two minutes.');
      browser.kill();
    }, 120_000);
    browser.stdio[4].on('data', () => watchdog.refresh());
    pulse = setInterval(() => browser.stdio[3].write(JSON.stringify({id: 0, method: 'Browser.getVersion'}) + '\0'), 20_000);
    await verify(browser, host, origin, layout, size);
  } finally {
    clearTimeout(watchdog);
    clearInterval(pulse);
    for (const server of servers.splice(0)) server.close();
    if (browser?.kill()) await once(browser, 'close');
    await rm(profile, {recursive: true, force: true, maxRetries: 5});
  }
}

for (const layout of layouts) {
  console.log(layout === 'apart' ? 'Scripts in a worker of their own:' : 'Scripts and drawing together:');
  for (const size of sizes) await checkLayout(layout, size);
  if (links) {
    slow = true;
    await checkLayout(layout, sizes[0]);
    slow = false;
  }
}
