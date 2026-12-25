// What ends a playtest and what does not, with the player in its worker and in its page.
// Run from the checkout after scripts/build-nexa-preview.sh: node checks/nexa-preview/faults.mjs
// It runs in Playwright's Chromium 153: headless Chrome 156 hides the page after some
// seconds, and a hidden page draws nothing. BROWSER_BIN names another browser, FAULT_LAYOUT (worker or page) and FAULT_CASE one case.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {createReadStream} from 'node:fs';
import {access, mkdtemp, readFile, rm} from 'node:fs/promises';
import {createServer} from 'node:http';
import {homedir, tmpdir} from 'node:os';
import {join} from 'node:path';
import {setTimeout as pause} from 'node:timers/promises';
import {graphicsEnvironment, graphicsFlags} from '../browser.mjs';

const browserPath = process.env.BROWSER_BIN ?? join(homedir(), '.cache/ms-playwright/chromium-1243/chrome-linux64/chrome');
if (!process.env.BROWSER_BIN) await access(browserPath).catch(() => { throw new Error(`Chromium 153 is not at ${browserPath}. Install it with Playwright, or name a browser in BROWSER_BIN.`); });

const base = new URL('../../dist/preview/', import.meta.url);
const types = {'index.html': 'text/html', 'preview.css': 'text/css', 'preview.js': 'text/javascript', 'player.js': 'text/javascript', 'player_bg.wasm': 'application/wasm'};
for (const name of Object.keys(types)) await access(new URL(name, base));
const place = await readFile(new URL('./play.rbxlx', import.meta.url));

// Reads from an address that no memory of the engine reaches, as a broken pointer would.
const trap = name => `${name}.prototype.tick ? ${name}.prototype.tick.call({__wbg_ptr: 0x7ffffff0}) : ${name}.prototype.destroy.call({__wbg_ptr: 0x7ffffff0})`;
const cases = {
  // As an extension or the browser itself does it, with and without a source.
  'a foreign script that throws keeps the game running': {
    page: `setTimeout(() => { throw new Error('not the game'); });
      Promise.reject(new Error('not the game either'));
      window.dispatchEvent(new ErrorEvent('error', {message: 'Script error.'}));`,
    keeps: ['Error: not the game', 'Error: not the game either', 'Script error.'],
  },
  'a trap in the engine ends the game with its message': {trap: true, ends: /^The player stopped: RuntimeError: .+ Retry to start it again\.$/},
};

const servers = [];
async function listen(handler) {
  const server = createServer(handler).listen(0, '127.0.0.1');
  servers.push(server);
  await once(server, 'listening');
  return 'http://127.0.0.1:' + server.address().port;
}
const player = await listen((request, response) => {
  const name = new URL(request.url, 'http://x').pathname.slice(1);
  if (!Object.hasOwn(types, name)) return response.writeHead(404).end();
  response.writeHead(200, {'Content-Type': types[name]});
  createReadStream(new URL(name, base)).pipe(response);
});
const host = await listen((request, response) => {
  if (request.url === '/place') return response.end(place);
  response.writeHead(200, {'Content-Type': 'text/html'}).end(`<!doctype html><iframe width="600" height="400" src="${player}/index.html"></iframe><script>
    const heard = window.heard = [], frame = document.querySelector('iframe'), channel = 'nexa.roblox.preview.v1';
    window.pictures = 0;
    const send = (data, transfer) => frame.contentWindow.postMessage({channel, ...data}, '${player}', transfer);
    addEventListener('message', async ({data}) => {
      if (data.type === 'frame') return void window.pictures++;
      heard.push(data);
      if (data.type === 'ready') {
        const bytes = await (await fetch('/place')).arrayBuffer();
        send({type: 'load', name: 'play.rbxlx', bytes, frames: true}, [bytes]);
      }
      if (data.type === 'loaded') send({type: 'play'});
    });</script>`);
});

async function run(layout, {page, trap: traps, keeps, ends}) {
  const profile = await mkdtemp(join(tmpdir(), 'preview-faults-'));
  const browser = spawn(browserPath, ['--headless=new', '--no-sandbox', '--no-first-run', '--remote-debugging-pipe',
    '--user-data-dir=' + profile, ...graphicsFlags(false), 'about:blank'], {env: graphicsEnvironment(), stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
  try {
    const waiting = new Map(), contexts = [], workers = [];
    let id = 0, input = '';
    const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
      waiting.set(++id, {resolve, reject});
      browser.stdio[3].write(JSON.stringify({id, method, params, sessionId}) + '\0');
    });
    browser.stdio[4].setEncoding('utf8').on('data', chunk => {
      input += chunk;
      for (let end; (end = input.indexOf('\0')) !== -1; input = input.slice(end + 1)) {
        const {id: answered, method, params, result, error} = JSON.parse(input.slice(0, end));
        if (method === 'Runtime.executionContextCreated') contexts.push(params.context);
        if (method === 'Target.attachedToTarget' && params.targetInfo.type === 'worker') workers.push(params);
        const {resolve, reject} = waiting.get(answered) ?? {};
        waiting.delete(answered);
        if (error) reject?.(new Error(error.message));
        else resolve?.(result);
      }
    });
    const {targetId} = await send('Target.createTarget', {url: 'about:blank'});
    const {sessionId} = await send('Target.attachToTarget', {targetId, flatten: true});
    const evaluate = async (expression, more = {}, session = sessionId) => {
      const {result, exceptionDetails} = await send('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true, ...more}, session);
      assert.ok(!exceptionDetails, exceptionDetails?.exception?.description ?? exceptionDetails?.text);
      return result.value;
    };
    await send('Runtime.enable', {}, sessionId);
    await send('Page.enable', {}, sessionId);
    await send('Target.setAutoAttach', {autoAttach: true, waitForDebuggerOnStart: false, flatten: true}, sessionId);
    if (layout === 'page') {
      await send('Page.addScriptToEvaluateOnNewDocument', {source: 'delete HTMLCanvasElement.prototype.transferControlToOffscreen;'}, sessionId);
    }
    await send('Page.navigate', {url: host + '/'}, sessionId);
    // Waits for what `find` finds among the player's messages, unless the player ends first.
    async function hear(find, seconds, mayEnd = false) {
      for (const until = Date.now() + seconds * 1000; Date.now() < until; await pause(200)) {
        const heard = await evaluate('window.heard ?? []');
        const found = heard.find(find);
        if (found) return found;
        const end = heard.find(({type}) => type === 'error');
        if (end && !mayEnd) assert.fail(`The player ended: ${JSON.stringify(end)}`);
      }
      return undefined;
    }
    assert.ok(await hear(({type}) => type === 'playing', 90), 'The game did not start');
    const within = contexts.findLast(({origin}) => origin === player);
    const drawing = workers.find(({targetInfo}) => targetInfo.title === 'preview-player' || targetInfo.url.startsWith('blob:'));
    assert.equal(!!drawing && layout === 'worker', layout === 'worker', 'The player is not where this case wants it');
    if (page) await evaluate(page + '0', {contextId: within.id});
    // (the worker may end before it answers)
    if (traps && layout === 'worker') void evaluate(`setTimeout(() => { ${trap('WorkerPreview')} }); 0`, {}, drawing.sessionId).catch(() => {});
    else if (traps) await evaluate(`import('./player.js').then(({Preview}) => { setTimeout(() => { ${trap('Preview')} }); }); 0`, {contextId: within.id});
    if (ends) {
      const end = await hear(({type}) => type === 'error', 15, true);
      assert.match(end?.message ?? 'nothing', ends);
      assert.ok(end.reason.stack || end.reason.file, 'The page hears nothing of the place to log');
      assert.match(`${end.drawing?.graphics} ${end.drawing?.layout}`, new RegExp(`^web(gpu|gl2) ${layout}-(apart|together)$`));
      return end.message;
    }
    // Longer than the player looks for pictures after such an error.
    const before = await evaluate('window.pictures');
    assert.equal(await hear(({type}) => type === 'error', 12), undefined);
    assert.equal(await evaluate('document.visibilityState'), 'visible', 'The browser hid the page');
    assert.ok(await evaluate('window.pictures') > before, 'The game shows no more pictures');
    const notes = (await evaluate('window.heard')).filter(({type}) => type === 'note').map(({reason}) => reason.text);
    for (const text of keeps) assert.ok(notes.some(note => note.endsWith(text)), `${text} was not told: ${JSON.stringify(notes)}`);
    return 'told and went on';
  } finally {
    browser.kill();
    if (browser.exitCode === null && browser.signalCode === null) await once(browser, 'exit');
    await rm(profile, {recursive: true, force: true, maxRetries: 5});
  }
}

try {
  for (const layout of ['worker', 'page']) {
    if (process.env.FAULT_LAYOUT && process.env.FAULT_LAYOUT !== layout) continue;
    for (const [name, wanted] of Object.entries(cases)) {
      if (process.env.FAULT_CASE && !name.includes(process.env.FAULT_CASE)) continue;
      console.log(`${layout}: ${name}: ${await run(layout, wanted)}`);
    }
  }
} finally {
  for (const server of servers) {
    server.close();
    server.closeAllConnections();
  }
}
