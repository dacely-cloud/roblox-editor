// The Parallel Luau workloads in Chrome, in the packed player as Chat opens it.
// node checks/actors/browser.mjs [--runs 3] [--kinds light,messages,heavy] [--actors 64,256,1000]
//   [--seconds 10] NAME=DIR...
// DIR holds preview.bin, preview.json (what package-nexa-offline.mjs printed)
// and, for a build that shares memory, crew.bin: that one opens at an address
// with Document-Isolation-Policy, the others from a blob URL. NAME ending in
// "-blob" opens a build with crew.bin from a blob URL too. PLAYWRIGHT names a
// package.json that finds playwright-core. CHROME is the browser.
// Times are the server's steps in the simulation worker, measured there.
import {createHash} from 'node:crypto';
import {existsSync, readFileSync, readdirSync} from 'node:fs';
import http from 'node:http';
import {createRequire} from 'node:module';
import {unpack} from '../../scripts/website-file.mjs';
import {graphicsEnvironment, graphicsFlags} from '../browser.mjs';

const options = {runs: '3', kinds: 'light,messages,heavy', actors: '64,256,1000', seconds: '10'};
const builds = [];
for (let i = 2; i < process.argv.length; i++) {
  const arg = process.argv[i];
  if (arg.startsWith('--')) options[arg.slice(2)] = process.argv[++i];
  else builds.push(arg.split('='));
}
const {chromium} = createRequire(process.env.PLAYWRIGHT ?? import.meta.url)('playwright-core');
const bench = readFileSync(new URL('../../crates/roblox-editor-engine/examples/actor_bench.rs', import.meta.url), 'utf8');
const sources = Object.fromEntries([...bench.matchAll(/const (\w+): &str = r#"([\s\S]*?)"#;/g)].map(([, name, text]) => [name.toLowerCase(), text]));

function place(kind, actors) {
  let next = 0;
  const item = (type, name, properties = '', children = '') =>
    `<Item class="${type}" referent="r${next++}"><Properties><string name="Name">${name}</string>${properties}</Properties>${children}</Item>`;
  const script = source => `<ProtectedString name="Source"><![CDATA[${source}]]></ProtectedString>`;
  const block = (name, [sx, sy, sz], [x, y, z]) => item('Part', name, `<bool name="Anchored">true</bool>` +
    `<Vector3 name="size"><X>${sx}</X><Y>${sy}</Y><Z>${sz}</Z></Vector3><CoordinateFrame name="CFrame"><X>${x}</X><Y>${y}</Y><Z>${z}</Z>` +
    '<R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>');
  let world = block('Ground', [1024, 4, 1024], [0, -2, 0]);
  if (kind === 'heavy') {
    for (let i = 0; i < 400; ++i) world += block(`Wall${i}`, [2 + i % 5, 12, 2 + i % 3], [i % 20 * 24 - 228, 6, Math.floor(i / 20) * 24 - 228]);
    const side = Math.ceil(Math.sqrt(actors));
    let npcs = '';
    for (let i = 0; i < actors; ++i) npcs += block(`Npc${i + 1}`, [2, 5, 1], [i % side * 9 - side * 4.5 + 5, 3, Math.floor(i / side) * 9 - side * 4.5 + 5]);
    world += item('Folder', 'Npcs', '', npcs);
  }
  let scripts = item('Script', 'Board', script(`
local registry = game:GetService("SharedTableRegistry")
registry:SetSharedTable("Board", SharedTable.new({}))
${kind === 'messages' ? `
local actors, tick = {}, 0
for i = 1, ${actors} do actors[i] = script.Parent:WaitForChild("Actor" .. i) end
task.wait(1)
game:GetService("RunService").Heartbeat:Connect(function()
  tick += 1
  for i, a in actors do a:SendMessage("work", {amount = tick, list = {i, tick, "x"}}) end
end)` : ''}`));
  for (let i = 1; i <= actors; ++i) {
    const source = sources[kind].replace(/script:GetAttribute\("Index"\)/, i).replace('script:GetAttribute("Slow")', 'nil')
      .replace('game:GetService("SharedTableRegistry"):GetSharedTable("Board")', '(function() repeat task.wait() until game:GetService("SharedTableRegistry"):GetSharedTable("Board") return game:GetService("SharedTableRegistry"):GetSharedTable("Board") end)()');
    scripts += item('Actor', `Actor${i}`, '', item('Script', 'Work', script(source)));
  }
  return Buffer.from(`<roblox version="4">${item('Workspace', 'Workspace', '', world)}${item('ServerScriptService', 'ServerScriptService', '', scripts)}</roblox>`);
}

// Times each server step where it runs, and reports it as an Output line.
function measured(html) {
  const step = `(() => { const due = simulation.delay() <= 0, at = performance.now(); simulation.tick();
    if (!due) return; (self.steps ??= []).push(performance.now() - at);
    if (self.steps.length === 30) { postMessage({type: 'output', lines: [['info', 'STEPS ' + JSON.stringify([self.steps, wasm.memory.buffer.byteLength])]], cleared: false}); self.steps = []; } })();`;
  // (Software WebGL shares the simulation with the renderer; here it must not.)
  const own = 'function sharedSimulation(backend, name, cpu) {';
  if (!html.includes(own)) throw new Error('The player no longer has sharedSimulation');
  const text = html.replaceAll(/simulation\.tick\(\);/g, () => step).replace(own, () => `${own} return false;`);
  const script = /<script type="module">([\s\S]*)<\/script>/.exec(text)[1];
  return text.replace(/'sha256-[^']+'/, `'sha256-${createHash('sha256').update(script).digest('base64')}'`);
}

const players = builds.map(([name, dir]) => {
  const {html} = JSON.parse(readFileSync(`${dir}/preview.json`, 'utf8'));
  const player = unpack(readFileSync(`${dir}/preview.bin`));
  const crew = existsSync(`${dir}/crew.bin`) ? unpack(readFileSync(`${dir}/crew.bin`)) : null;
  return {name, html: measured(player.toString('utf8', 0, html)), wasm: player.subarray(html), crew, own: crew && !name.endsWith('-blob')};
});
let given;
const server = http.createServer((request, response) => {
  const [, kind, index] = new URL(request.url, 'http://x').pathname.split('/');
  const player = players[index];
  const send = (type, body, headers = {}) => { response.writeHead(200, {'Content-Type': type, ...headers}); response.end(body); };
  if (kind === 'frame') return send('text/html', player.html, {
    'Document-Isolation-Policy': 'isolate-and-require-corp',
    'Content-Security-Policy': "sandbox allow-scripts allow-pointer-lock; frame-ancestors 'self'",
  });
  if (kind === 'html') return send('text/plain', player.html);
  if (kind === 'wasm') return send('application/octet-stream', player.wasm);
  if (kind === 'crew') return send('application/octet-stream', player.crew);
  if (kind === 'place') return send('application/octet-stream', given);
  send('text/html', '<!doctype html><title>host</title><style>iframe{width:640px;height:400px}</style>');
}).listen(0, '127.0.0.1');
await new Promise(done => server.once('listening', done));
const base = `http://127.0.0.1:${server.address().port}`;

// What Chat does (RobloxPreviewSandbox.ts), and the times of its messages.
async function playIn({index, own, seconds, channel, verbose}) {
  const blob = path => fetch(path).then(r => r.blob());
  const wasm = await blob(`/wasm/${index}`);
  const bytes = await (await blob('/place')).arrayBuffer();
  const url = own ? `/frame/${index}` : URL.createObjectURL(new Blob([await (await blob(`/html/${index}`)).text()], {type: 'text/html'}));
  const key = crypto.randomUUID();
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-scripts allow-pointer-lock');
  frame.allow = 'autoplay';
  const times = {}, steps = [], errors = [];
  let memory = 0, crew = 0;
  const begun = performance.now();
  const port = await new Promise(done => {
    addEventListener('message', ({data, source, origin, ports}) => {
      if (source === frame.contentWindow && origin === 'null' && data?.key === key) done(ports[0]);
    });
    frame.src = `${url}#${key}`;
    document.body.append(frame);
  });
  await new Promise((done, failed) => {
    let at = begun;
    const mark = name => { times[name] = performance.now() - at; at = performance.now(); };
    port.onmessage = async ({data}) => {
      if (verbose && data.type !== 'frame') console.log('player:', data.type, data.message ?? '', JSON.stringify(data.lines ?? '').slice(0, 300));
      if (data.type === 'error') failed(new Error(data.message));
      else if (data.type === 'crew') {
        const file = await blob(`/crew/${index}`);
        crew = file.size;
        port.postMessage({channel, type: 'crew', file});
      } else if (data.type === 'ready') { mark('ready'); port.postMessage({channel, type: 'load', name: 'a.rbxlx', bytes}, [bytes]); }
      else if (data.type === 'loaded') { mark('load'); port.postMessage({channel, type: 'play'}); }
      else if (data.type === 'playing') { mark('play'); setTimeout(done, seconds * 1000); }
      else if (data.type === 'output') for (const [level, text] of data.lines) {
        if (text.startsWith('STEPS ')) { const [list, size] = JSON.parse(text.slice(6)); steps.push(...list); memory = size; }
        else if (/err|warn/i.test(level)) errors.push(text);
      }
    };
    port.postMessage(wasm);
  });
  return {times, steps, memory, crew, errors: errors.slice(0, 3), isolated: crossOriginIsolated};
}

// Resident memory of the browser and what it started.
function resident(root) {
  const parents = new Map(), sizes = new Map();
  for (const pid of readdirSync('/proc').filter(name => /^\d+$/.test(name))) {
    try {
      const status = readFileSync(`/proc/${pid}/status`, 'utf8');
      parents.set(+pid, +/PPid:\s+(\d+)/.exec(status)[1]);
      sizes.set(+pid, +(/VmRSS:\s+(\d+)/.exec(status)?.[1] ?? 0) / 1024);
    } catch { /* The process ended while the table was read. */ }
  }
  let total = 0;
  for (const [pid, size] of sizes) {
    for (let at = pid; at; at = parents.get(at)) if (at === root) { total += size; break; }
  }
  return total;
}

console.log('| workload | Actors | build | run | ready ms | load ms | play ms | step p50 ms | p99 ms | steps/s | wasm MB | browser MB |\n|---|---|---|---|---|---|---|---|---|---|---|---|');
try {
  for (const kind of options.kinds.split(',')) for (const actors of options.actors.split(',')) {
    given = place(kind, +actors);
    for (let run = 1; run <= +options.runs; ++run) for (const [index, player] of players.entries()) {
      const host = await chromium.launchServer({
        executablePath: process.env.CHROME ?? '/usr/bin/google-chrome',
        env: graphicsEnvironment(),
        args: ['--no-sandbox', ...graphicsFlags(false), '--autoplay-policy=no-user-gesture-required'],
      });
      const browser = await chromium.connect(host.wsEndpoint());
      try {
        const page = await browser.newPage();
        if (process.env.VERBOSE) {
          page.on('console', message => console.error(message.text()));
          page.on('pageerror', error => console.error('page:', error.message));
          page.on('worker', worker => console.error('worker:', worker.url().slice(0, 40)));
        }
        await page.goto(base);
        const seen = await page.evaluate(playIn, {index, own: !!player.own, seconds: +options.seconds, channel: 'nexa.roblox.preview.v1', verbose: !!process.env.VERBOSE});
        if (seen.isolated) throw new Error('The host page must not be isolated');
        // (The first two seconds settle allocations and caches.)
        const steps = seen.steps.slice(Math.min(120, seen.steps.length >> 1));
        steps.sort((a, b) => a - b);
        const at = q => (steps[Math.round((steps.length - 1) * q)] ?? NaN).toFixed(2);
        console.log(`| ${kind} | ${actors} | ${player.name}${seen.crew ? ' (crew)' : ''} | ${run} | ${['ready', 'load', 'play'].map(name => Math.round(seen.times[name])).join(' | ')} | ${at(0.5)} | ${at(0.99)} | ${(seen.steps.length / options.seconds).toFixed(1)} | ${(seen.memory / 1048576).toFixed(0)} | ${resident(host.process().pid).toFixed(0)} |${seen.errors.length ? ' ' + JSON.stringify(seen.errors) : ''}`);
      } catch (error) {
        console.log(`| ${kind} | ${actors} | ${player.name} | ${run} | failed: ${String(error.message).split('\n')[0]} |`);
        process.exitCode = 1;
      } finally {
        await browser.close();
        await host.close();
      }
    }
  }
} finally {
  server.close();
}
