// Run beside preview/, riot.rbxl and nexa-player. Use a private working directory.
import { createInterface } from 'node:readline';
import { createServer } from 'node:http';
import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { graphicsEnvironment, graphicsFlags } from '../browser.mjs';
const cap = process.argv.includes('60');
const native = process.argv.includes('native');
const place = readFileSync('riot.rbxl');
const temp = mkdtempSync('./profile-');
// Headless Chrome throttles an unchanged host page even with the frame
// limiter disabled. Only in uncapped runs, a one-pixel paint keeps the host
// presenting. Both modes still use real browser animation timestamps.
const html = `<iframe width="960" height="600" src="http://127.0.0.1:17893/index.html"></iframe><div id="clock" style="width:1px;height:1px"></div><script>
const clockPixel=document.getElementById("clock")
let phase=false
function repaint(){
  phase=!phase
  clockPixel.style.backgroundColor=phase?"black":"white"
}
${cap ? '' : 'setInterval(repaint,4)'}
onmessage=async ({source,data:d})=>{
 const send = (type,more={})=>source.postMessage({channel:d.channel,type,...more},'http://127.0.0.1:17893');
 if(d.type==='ready') {send('quality',{level:7});send('load',{name:'riot.rbxl',bytes:await (await fetch('/place')).arrayBuffer()})}
 if(d.type==='loaded')send('play');
 if(d.type==='output') {for(const l of d.lines)if(/PROBE|MEASURE|DRIVE|TIMING/.test(JSON.stringify(l)))fetch('/log',{method:'POST',body:JSON.stringify(l)})}
 if(['ready','loaded','playing','error'].includes(d.type))fetch('/log',{method:'POST',body:JSON.stringify(d)})
}</script>`;
let child,
  stopping = false;
for (const signal of ['SIGTERM', 'SIGINT']) process.once(signal, stop);
function stop() {
  if (stopping) return;
  stopping = true;
  child?.kill('SIGTERM');
  setTimeout(() => {
    rmSync(temp, { recursive: true, force: true });
    process.exit(process.exitCode ?? 0);
  }, 900);
}
const env = {
  ...process.env,
  XDG_CACHE_HOME: process.cwd() + '/' + temp,
  NEXA_PLAYER_QUALITY: '21',
  NEXA_PREVIEW_CAP: cap ? '60' : '0',
};
if (native) {
  child = spawn('./nexa-player', [], { env, stdio: ['pipe', 'pipe', 'pipe'] });
  child.stdout.resume();
  createInterface({ input: child.stderr }).on('line', (b) => {
    if (/PROBE|MEASURE|DRIVE|TIMING|panic|error/i.test(b)) console.log(b.slice(0, 512));
  });
  const size = Buffer.alloc(4);
  size.writeUInt32LE(place.length);
  child.stdin.write(size);
  child.stdin.write(place);
} else {
  for (const port of [17892, 17893])
    createServer((req, res) => {
      const name = req.url.slice(1);
      if (name === 'log') req.on('data', (b) => console.log(b.toString().slice(0, 512)));
      if (port === 17892) return res.end(name === 'place' ? place : name ? '' : html);
      if (!['player.js', 'preview.js', 'index.html', 'preview.css', 'player_bg.wasm'].includes(name))
        return res.end();
      res.setHeader(
        'Content-Type',
        { js: 'application/javascript', css: 'text/css', html: 'text/html', wasm: 'application/wasm' }[
          name.split('.')[1]
        ],
      );
      const file = readFileSync('preview/' + name);
      // Surface the selected renderer in the benchmark's ready message.
      res.end(
        name === 'preview.js'
          ? file
              .toString()
              .replace('renderer: desktop ? player.renderer : undefined', 'renderer: player.renderer')
          : file,
      );
    })
      .on('error', fail)
      .listen(port, '127.0.0.1');
  child = spawn(
    'google-chrome',
    [
      '--no-sandbox',
      '--headless',
      ...graphicsFlags(true),
      '--ignore-gpu-blocklist',
      '--window-size=1100,800',
      '--disable-background-timer-throttling',
      ...(cap ? [] : ['--disable-frame-rate-limit', '--disable-gpu-vsync']),
      '--user-data-dir=' + process.cwd() + '/' + temp,
      'http://127.0.0.1:17892',
    ],
    { env: graphicsEnvironment(env), stdio: 'ignore' },
  );
}
child.once('exit', stop);
function fail(error) {
  console.error(error.message);
  process.exitCode = 1;
  stop();
}
child.once('error', fail);
setTimeout(stop, 26000);
