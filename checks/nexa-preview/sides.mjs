// node checks/nexa-preview/check.mjs checks/nexa-preview/sides.rbxlx
// What the scripts and the viewport tell each other outside the tree: it has
// to cross between two workers where the player has a GPU (gui_link.rs).
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkSides(call, evaluate, measure, press) {
  const printed = async () => (await evaluate('window.output.map(([, text]) => text)')).join('\n');
  const says = async line => {
    const until = Date.now() + 30000;
    while (!(await printed()).includes(`] ${line} `)) {
      assert.ok(Date.now() < until, `Expected "${line}" in:\n${await printed()}`);
      await pause(100);
    }
  };
  const mouse = async (type, x, y, buttons = 0) => {
    await call('Input.dispatchMouseEvent', {type, x, y, button: type === 'mouseMoved' && !buttons ? 'none' : 'left', buttons, clickCount: 1});
    await pause(120);
  };
  const click = async (x, y) => {
    await mouse('mouseMoved', x, y);
    await mouse('mousePressed', x, y, 1);
    await mouse('mouseReleased', x, y);
  };
  // Waits until the regions are as told: how much of each is green, in tenths.
  const green = async expected => {
    const until = Date.now() + 20000;
    let seen;
    do {
      seen = await measure(300, `
        const green = (r, g, b) => g > 200 && r < 90 && b < 90;
        const part = (x, y, w, h) => Math.round(10 * count(x, y, w, h, green) / (w * h));
        return {
          image: part(30, 206, 40, 20), style: part(100, 206, 40, 20), pages: part(170, 206, 40, 20),
          path: part(240, 206, 40, 20), order: part(310, 206, 40, 20), mesh: part(455, 190, 15, 20),
        };`);
      if (Object.entries(expected).every(([name, value]) => seen[name] === value)) return;
    } while (Date.now() < until);
    assert.deepEqual(seen, {...seen, ...expected});
  };
  await says('ready');
  await green({image: 10, style: 10, pages: 10, path: 10, order: 10, mesh: 10});
  await press('k', 75, 'KeyK');
  await says('edited');
  await green({image: 10, mesh: 0});
  console.log('Editable content, style sheets, pages, paths and custom order reached the viewport.');

  await mouse('mouseMoved', 50, 160);
  await says('state Hover');
  await mouse('mouseMoved', 130, 160);
  await says('state Idle');
  await mouse('mousePressed', 130, 160, 1);
  for (let y = 180; y <= 300; y += 20) await mouse('mouseMoved', 130, y, 1);
  await mouse('mouseReleased', 130, 300);
  await says('drag start');
  await says('drag end true');
  console.log('Hover and drags reached the scripts.');

  await click(38, 34);
  await says('menu opened');
  await press('Escape', 27);
  await says('menu closed');
  console.log('The menu button of the top bar opened the menu.');
}
