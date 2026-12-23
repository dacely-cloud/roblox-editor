// node checks/nexa-preview/check.mjs checks/nexa-preview/windows.rbxlx
// While Roblox itself asks the player something, the host must say so and press nothing;
// the person can still answer.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';
import {openHost} from './control.mjs';

// The window stands in the middle of the 600x400 screen, as large as it asks or the screen
// allows. The person closes it with the mark in its corner or the button along its bottom.
const corner = (width, height) => [300 + width / 2 - 30, 200 - height / 2 + 30];
const bottom = height => [300, 200 + height / 2 - 40];
const WINDOWS = [
  ['purchase', corner(440, 264)], ['inventory', [200, 262]], ['subscription', bottom(232)], ['invite', corner(480, 376)],
  ['notification', [200, 262]], ['feedback', bottom(232)], ['shop', corner(560, 376)],
];

export async function checkWindows(call, evaluate, command, origin) {
  const {observe, act, entered} = await openHost(evaluate, origin);
  const click = async ([x, y]) => {
    for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
      await call('Input.dispatchMouseEvent', {type, x, y, button: type === 'mouseMoved' ? 'none' : 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1});
      await pause(200);
    }
  };
  const until = async (open, name) => {
    const end = Date.now() + 40000;
    let state;
    do {
      state = (await observe()).state;
      if (/window is open/.test(state) === open) return;
      await pause(200);
    } while (Date.now() < end);
    assert.fail(`${name}: the state must tell that Roblox's window is ${open ? 'open' : 'closed'}: ${state}`);
  };
  await entered();
  const {ref} = (await observe()).items.find(item => item.name === 'Floor') ?? assert.fail('The host does not list the button of the game');
  await evaluate(`document.querySelector('iframe').focus()`);
  const faults = [];
  for (const [at, [name, close]] of WINDOWS.entries()) {
    try {
      const code = 'Digit' + (at + 1);
      for (const type of ['keyDown', 'keyUp']) {
        await call('Input.dispatchKeyEvent', {type, key: String(at + 1), code, windowsVirtualKeyCode: 49 + at});
        await pause(150);
      }
      await until(true, name);
      for (const action of [{act: 'press', ref}, {act: 'jump'}]) {
        assert.equal((await act(action)).ok, false, `${name}: the host could ${action.act} behind the window`);
      }
      // Some windows take no answer before they were on screen long enough to be read.
      await pause(2500);
      // A click of the person beside the window reaches nothing of the game either.
      await click([20, 390]);
      await until(true, name);
      await click(close);
      await until(false, name);
    } catch (fault) {
      if (fault.code !== 'ERR_ASSERTION') throw fault;
      faults.push(fault.message);
      // The next window needs an empty screen, whatever became of this one.
      await click(close);
      await pause(1500);
    }
  }
  assert.deepEqual(faults, []);
  assert.equal(await evaluate(`window.output.filter(([, text]) => text.includes('floor pressed')).length`), 0, 'A press went through a window');
  await command('stop', 'stopped');
  console.log(`The host told of ${WINDOWS.length} windows of Roblox, pressed nothing while they were open, and the person closed each.`);
}
