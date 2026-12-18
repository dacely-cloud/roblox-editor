// ROBLOX_EDITOR_CACHE_DIR=<host snapshot> PREVIEW_ASSETS=avatar node checks/nexa-preview/check.mjs
// Keep the original Studio content outside the checkout. The synthetic place
// fixes the camera and removes the spawn shield so we can inspect real pixels.
import assert from 'node:assert/strict';
import {readFile, stat} from 'node:fs/promises';
import {join} from 'node:path';
import {setTimeout as pause} from 'node:timers/promises';

const body = [
  '7430070991', '7430070997', '7430071005', '7430071013', '7430071044',
  '7430071041', '7430071039', '7430071049', '7430071038', '7430071065',
  '7430071082', '7430071105', '7430071109', '7430071119', '11445807850',
];
const face = '11445807951';

async function record(id) {
  const root = process.env.ROBLOX_EDITOR_CACHE_DIR;
  assert.ok(root, 'Set ROBLOX_EDITOR_CACHE_DIR to the prepared player cache');
  const path = id ? join(root, 'assets', id + '_vlatest.bin') : join(root, 'nexa-avatar.bin');
  const metadata = await stat(path);
  assert.ok(metadata.isFile() && metadata.size > 0 && metadata.size <= 256 * 1024);
  const bytes = await readFile(path);
  const entry = Buffer.alloc(12);
  if (id) entry.writeBigUInt64LE(BigInt(id));
  else entry.write('NEXAAVT1');
  entry.writeUInt32LE(bytes.length, 8);
  return Buffer.concat([entry, bytes]);
}

export async function checkAvatar({command, evaluate, expect, origin, screenshot}) {
  async function deliver(data, count, reply = 'assetsAdded') {
    await evaluate(`(() => {
      const bytes = Uint8Array.from(atob('${data.toString('base64')}'), c => c.charCodeAt(0)).buffer;
      frames[0].postMessage({channel, type:'addAssets', bytes, count:${count}}, '${origin}', [bytes]);
    })()`);
    await expect(reply);
  }
  const templates = await record();
  const altered = Buffer.from(templates);
  altered[16] ^= 1;
  await deliver(altered, 1, 'assetsRejected');
  await deliver(templates, 1);
  await command('play', 'playing');

  const expected = [...body, face];
  for (let attempt = 0; attempt < 60; ++attempt) {
    if (await evaluate(`${JSON.stringify(expected)}.every(id => window.misses.includes(id))`)) break;
    await pause(250);
  }
  const requested = await evaluate('window.misses');
  for (const id of expected) assert.ok(requested.includes(id), 'Missing default character request ' + id);

  // An unreachable asset host must not make the player's body disappear.
  assert.ok(await visible(false), 'A pending default avatar needs visible fallback geometry');
  // Supply geometry and face in separate frames. Both are initial misses,
  // and each delivery must wake its draw without a restart or camera change.
  await deliver(Buffer.concat(await Promise.all(body.map(record))), body.length);
  await pause(650);
  await deliver(await record(face), 1);
  async function visible(withFace = true) {
    for (let attempt = 0; attempt < 16; ++attempt) {
      const png = await screenshot(400);
      if (await evaluate(`(async () => {
        const data = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
        const image = await createImageBitmap(new Blob([data], {type:'image/png'}));
        const ctx = new OffscreenCanvas(image.width, image.height).getContext('2d');
        ctx.drawImage(image, 0, 0);
        image.close();
        function count(y, match) {
          const pixels = ctx.getImageData(260, y, 80, 60).data;
          let n = 0;
          for (let i = 0; i < pixels.length; i += 4)
            if (match(pixels[i], pixels[i+1], pixels[i+2])) n++;
          return n;
        }
        const yellow = count(70, (r,g,b) => r > 75 && g > 55 && g > b * 1.5);
        const ink = count(70, (r,g,b) => r < 45 && g < 45 && b < 55);
        const blue = count(155, (r,g,b) => b > 60 && b > g * 1.2 && g > r * 1.5);
        return yellow > 1200 && (!${withFace} || ink > 24) && blue > 1800;
      })()`)) return true;
    }
    return false;
  }
  assert.ok(await visible(), 'The first Play must render the body and face after delivery');
  await command('restart', 'playing');
  assert.ok(await visible(), 'Restart must preserve the original character and face');
  await command('stop', 'stopped');
  console.log('Studio avatar templates, late geometry and face, and Restart passed.');
}
