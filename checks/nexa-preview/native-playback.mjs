// Linux integration check. Use an isolated X display and a private audio sink.
import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdtemp, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as pause} from 'node:timers/promises';
import {crowdedScene} from './asset-snapshot.mjs';
import {playback} from './playback-snapshot.mjs';

const player = resolve(process.env.CARGO_TARGET_DIR ?? 'target', 'release', 'nexa-player');
function frame(bytes) {
  const size = Buffer.alloc(4);
  size.writeUInt32LE(bytes.length);
  return Buffer.concat([size, bytes]);
}

function input(...args) {
  return execFileSync('xdotool', args, {timeout: 6000, encoding: 'utf8'}).trim();
}

function marker(window) {
  const pixels = execFileSync('import', ['-silent', '-window', window, '-depth', '8', 'rgb:-'],
    {maxBuffer: 16 * 1024 * 1024, timeout: 5000});
  let red = 0;
  let green = 0;
  for (let i = 0; i < pixels.length; i += 3) {
    if (pixels[i] > 200 && pixels[i + 1] < 55 && pixels[i + 2] < 55) ++red;
    if (pixels[i] < 55 && pixels[i + 1] > 200 && pixels[i + 2] < 55) ++green;
  }
  return red > 300 && green > 300;
}

// The player asks for its own open fonts by reserved IDs. They are no files of the game.
async function* answers(lines) {
  for await (const line of lines) if (!/^NEXA_ASSET_MISS 87\d{14}$/.test(line)) yield line;
}

async function check(kind) {
  const {dynamicDocument, assetSnapshot, id, expected} = kind === 'crowded' ? crowdedScene() : playback(kind);
  const profile = await mkdtemp(join(tmpdir(), 'nexa-native-media-'));
  const child = spawn(player, [], {
    cwd: profile, env: {...process.env, HOME: profile, XDG_CACHE_HOME: profile},
    stdio: ['pipe', 'pipe', 'inherit'], timeout: 45000, killSignal: 'SIGKILL',
  });
  const closed = once(child, 'close');
  const replies = answers(createInterface({input: child.stdout}));
  try {
    child.stdin.write(frame(dynamicDocument));
    assert.equal((await replies.next()).value, 'NEXA_PLAYER_READY');
    const window = input('search', '--sync', '--onlyvisible', '--pid', String(child.pid), '--name', '^Nexa Playtest$');
    input('windowfocus', '--sync', window);
    input('key', '--delay', '80', 'F5');
    const ids = expected ?? [id.toString()];
    const reports = [];
    for (let i = 0; i < ids.length; ++i) {
      const line = (await replies.next()).value;
      assert.ok(line, 'Player stopped after ' + i + ' missing assets');
      reports.push(line);
    }
    assert.deepEqual(reports.sort(), ids.map(value => 'NEXA_ASSET_MISS ' + value).sort());
    await pause(650);
    assert.ok(!marker(window), 'A missing asset cannot start playback');
    const count = Buffer.alloc(4);
    count.writeUInt32LE(1);
    child.stdin.write(frame(Buffer.concat([count, assetSnapshot.subarray(16 + dynamicDocument.length)])));
    assert.equal((await replies.next()).value, 'NEXA_ASSETS_ADDED');
    for (let i = 0; i < 20; i++) {
      await pause(250);
      if (marker(window)) {
        console.log('Native', kind, 'started during Play');
        return;
      }
    }
    assert.fail('Original track never started after delivery of ' + kind);
  } finally {
    child.kill('SIGKILL');
    await closed;
    await rm(profile, {recursive: true, force: true});
  }
}

await check('animation');
await check('sound');
await check('crowded');
