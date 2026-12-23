// node checks/nexa-preview/check.mjs checks/nexa-preview/mobile.rbxlx
// The fixture marks changes in actual character position and camera heading.
// CDP maintains the same touch IDs while other fingers start or move.
// With STUDIO_PLAY_RECORD (docs/NEXA-PREVIEW.md) it plays with Roblox's own scripts,
// as visitors do, on a phone held upright and sideways, and looks for the pictures
// of the controls: those worked while nobody could see them.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkMobile(call, evaluate, command, screenshot, {width, height}, stock) {
  const touch = (type, ...touchPoints) => call('Input.dispatchTouchEvent', {type, touchPoints});
  const expectHud = async expected => {
    const until = Date.now() + (stock ? 60000 : 25000);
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
          const [r, g] = context.getImageData(48 + 64*i, 100, 1, 1).data;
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
  // How much the middle of a control stands out from `aside` pixels beside it, 0 to 255.
  const contrast = async (x, y, aside) => {
    const png = await screenshot(700);
    return evaluate(`(async () => {
      const bytes = Uint8Array.from(atob('${png}'), c => c.charCodeAt(0));
      const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
      const context = new OffscreenCanvas(image.width, image.height).getContext('2d');
      context.drawImage(image, 0, 0);
      image.close();
      const light = x => context.getImageData(x - 3, ${y} - 3, 7, 7).data
        .reduce((sum, value, i) => i % 4 < 3 ? sum + value : sum, 0) / 147;
      return light(${x}) - (light(${x} - ${aside}) + light(${x} + ${aside})) / 2;
    })()`);
  };
  await expectHud('10000');
  const stick = {x: 84, y: height - 84, id: 1};
  const forward = {...stick, y: stick.y - 56};
  const look = {x: Math.round(width * 0.58), y: Math.round(height * 0.45), id: 2};
  const turned = {...look, x: look.x + 116};
  const jump = {x: width - 60, y: height - 70, id: 3};
  if (stock) {
    // The light arrow on the dark button, where TouchJump places it on a small screen.
    const arrow = await contrast(width - 60, height - 55, 25);
    assert.ok(arrow > 30, `The jump button must be drawn (its arrow stands out by ${arrow.toFixed()})`);
  }
  await touch('touchStart', stick);
  await touch('touchMove', forward);
  await expectHud('11000');
  if (stock) {
    // The dark knob follows the finger; the dots behind it fade.
    const knob = await contrast(stick.x, forward.y, 45);
    assert.ok(knob < -30, `The thumbstick must be drawn under the finger (it stands out by ${knob.toFixed()})`);
  }
  await touch('touchStart', forward, look);
  await touch('touchMove', forward, turned);
  await expectHud('11100');
  await touch('touchStart', forward, turned, jump);
  await expectHud('11110');
  await touch('touchCancel');
  await expectHud('11111');
  // A finger that lands in the very moment of Restart belongs to the game that ends.
  await Promise.all([touch('touchStart', forward), command('restart', 'playing')]);
  await pause(3000);
  await touch('touchEnd');
  await expectHud('10000');
  if (stock) {
    const lines = (await evaluate('window.output')).map(([, text]) => text);
    assert.ok(lines.some(line => /Default player scripts from Studio/.test(line)), "Roblox's own scripts must run");
    assert.deepEqual(lines.filter(line => line.includes('is a file of Roblox Studio')), []);
  }
  await command('stop', 'stopped');
  console.log(`${width}x${height}: mobile controls passed movement, simultaneous swipe and jump, cancellation, restart and stop.`);
}
