// node checks/nexa-preview/check.mjs checks/nexa-preview/mobile.rbxlx
// The fixture marks changes in actual character position and camera heading.
// CDP maintains the same touch IDs while other fingers start or move.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkMobile(call, evaluate, command, screenshot) {
  const touch = (type, ...touchPoints) => call('Input.dispatchTouchEvent', {type, touchPoints});
  const expectHud = async expected => {
    const until = Date.now() + 25000;
    let observed;
    do {
      await pause(300);
      const png = await screenshot(0);
      observed = await evaluate(`(async () => {
        const bytes = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
        const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
        const context = new OffscreenCanvas(image.width, image.height).getContext('2d');
        context.drawImage(image, 0, 0);
        image.close();
        return Array.from({length: 5}, (_, i) => {
          const [r, g] = context.getImageData(164 + 64*i, 100, 1, 1).data;
          return g > 220 && r < 40 ? '1' : r > 220 && g < 40 ? '0' : '?';
        }).join('');
      })()`);
      if (observed === expected || Date.now() >= until) {
        if (process.env.MOBILE_SHOT) await writeFile(process.env.MOBILE_SHOT, Buffer.from(png, 'base64'));
        assert.equal(observed, expected, 'HUD flags for ready, walking, turning, jumping, released');
        return;
      }
    } while (true);
  };
  await expectHud('10000');
  const stick = {x: 84, y: 316, id: 1};
  const forward = {...stick, y: 260};
  const look = {x: 350, y: 232, id: 2};
  const turned = {...look, x: 466};
  const jump = {x: 540, y: 324, id: 3};
  await touch('touchStart', stick);
  await touch('touchMove', forward);
  await expectHud('11000');
  await touch('touchStart', forward, look);
  await touch('touchMove', forward, turned);
  await expectHud('11100');
  await touch('touchStart', forward, turned, jump);
  await expectHud('11110');
  await touch('touchCancel');
  await expectHud('11111');
  await touch('touchStart', forward);
  await command('restart', 'playing');
  await touch('touchEnd');
  await expectHud('10000');
  await command('stop', 'stopped');
  console.log('Mobile controls passed movement, simultaneous swipe and jump, cancellation, restart and stop.');
}
