// Exercise the same one-document pipe and fresh profile as the desktop shell.
// Use a local GPU display or a Vulkan ICD restricted to software for rejection.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {access, mkdtemp, readFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {setTimeout as pause} from 'node:timers/promises';

const executable = process.platform === 'win32' ? 'nexa-player.exe' : 'nexa-player';
const player = resolve(process.env.CARGO_TARGET_DIR || 'target', 'release', executable);
await access(player);
const place = await readFile(new URL('./play.rbxlx', import.meta.url));
assert.ok(place.length > 0 && place.length < 64 * 1024);
const header = Buffer.alloc(4);
header.writeUInt32LE(place.length);
const reject = process.env.PREVIEW_GPU === 'reject-software';
const profile = await mkdtemp(join(tmpdir(), 'nexa-native-'));
try {
  const child = spawn(player, [], {
    cwd: profile,
    env: {...process.env, HOME: profile, USERPROFILE: profile, XDG_CACHE_HOME: profile},
    stdio: ['pipe', 'pipe', 'inherit'],
    timeout: 45000,
    killSignal: 'SIGKILL',
  });
  const closed = once(child, 'close');
  try {
    child.stdin.end(Buffer.concat([header, place]));
    let output = '';
    child.stdout.setEncoding('utf8');
    for await (const chunk of child.stdout) {
      output += chunk;
      assert.ok(output.length <= 128, 'Unexpected native player output');
      if (output.includes('\n')) break;
    }
    if (reject) {
      assert.equal(output.trim(), 'NEXA_PLAYER_NO_GPU');
      assert.deepEqual(await closed, [1, null]);
    } else {
      assert.equal(output.trim(), 'NEXA_PLAYER_READY');
      // Compiling the first frame's optional shaders can fail after READY.
      await pause(2000);
      assert.equal(child.exitCode, null, 'Player exited during pipeline compilation');
      assert.equal(child.signalCode, null, 'Player crashed during pipeline compilation');
    }
    console.log(output.trim());
  } finally {
    child.kill('SIGKILL');
    await closed;
  }
} finally {
  await rm(profile, {recursive: true, force: true});
}
