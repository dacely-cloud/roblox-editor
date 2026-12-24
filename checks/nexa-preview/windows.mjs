// node checks/nexa-preview/check.mjs checks/nexa-preview/windows.rbxlx
// While Roblox itself asks the player something, the host must say so and press nothing;
// the person can still answer, with the mouse or, with PREVIEW_TOUCH=1, a finger on a phone.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';
import {openHost} from './control.mjs';

// The window stands in the middle of the 600x400 screen, as large as it asks or the screen
// allows. The person closes it with the mark in its corner or the button along its bottom.
const corner = (width, height) => [300 + width / 2 - 30, 200 - height / 2 + 30];
const bottom = height => [300, 200 + height / 2 - 40];
const CANCEL = [195, 292], BUY = [405, 292];
const WINDOWS = [
  ['purchase', corner(440, 264)], ['inventory', [200, 262]], ['subscription', bottom(232)], ['invite', corner(480, 376)],
  ['notification', [200, 262]], ['feedback', bottom(232)], ['shop', corner(560, 376)],
];

export async function checkWindows(call, evaluate, command, origin, finger) {
  const {observe, act, entered} = await openHost(evaluate, origin);
  const click = async ([x, y]) => {
    if (finger) {
      await call('Input.dispatchTouchEvent', {type: 'touchStart', touchPoints: [{id: 1, x, y}]});
      await pause(120);
      await call('Input.dispatchTouchEvent', {type: 'touchEnd', touchPoints: []});
      return;
    }
    for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
      await call('Input.dispatchMouseEvent', {type, x, y, button: type === 'mouseMoved' ? 'none' : 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1});
      await pause(200);
    }
  };
  const until = async (open, name, words = '') => {
    const end = Date.now() + 40000;
    let state;
    do {
      state = (await observe()).state;
      if (/window is open/.test(state) === open && state.includes(words)) return;
      await pause(200);
    } while (Date.now() < end);
    assert.fail(`${name}: the state must tell that Roblox's window is ${open ? 'open' : 'closed'}${words && ` and says "${words}"`}: ${state}`);
  };
  const untouched = async name => assert.equal(
    await evaluate(`window.output.filter(([, text]) => text.includes('floor pressed')).length`), 0, `${name}: a press went through the window`);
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
      await untouched(name);
    } catch (fault) {
      if (fault.code !== 'ERR_ASSERTION') throw fault;
      faults.push(fault.message);
      // The next window needs an empty screen, whatever became of this one.
      await click(close);
      await pause(1500);
    }
  }
  assert.deepEqual(faults, []);
  // The person's own answer counts, also while the host keeps trying its hand.
  const answers = async () => (await evaluate('window.output')).map(([, text]) => text).filter(text => text.includes('bought: ')).map(text => /bought: (\w+)/.exec(text)[1]);
  for (const [name, at, bought] of [['Cancel', CANCEL, 'false'], ['Buy', BUY, 'true']]) {
    const before = (await answers()).length;
    for (const type of ['keyDown', 'keyUp']) {
      await call('Input.dispatchKeyEvent', {type, key: '1', code: 'Digit1', windowsVirtualKeyCode: 49});
      await pause(150);
    }
    await until(true, name);
    // Buy takes no press in its first three seconds.
    await pause(5000);
    // (Not the button beneath: the hand may press that again as soon as the window is gone.)
    let trying = true;
    const hand = (async () => { while (trying) await act({act: 'jump'}); })();
    await click(at);
    // What was bought is told first, and the game hears of it with the person's OK.
    if (bought === 'true') {
      await until(true, name, 'succeeded');
      // (The words are told as the script writes them, a while before a busy machine has drawn OK.)
      await pause(3000);
      await click(bottom(264));
    }
    const end = Date.now() + 40000;
    while ((await answers()).length === before && Date.now() < end) await pause(200);
    trying = false;
    await hand;
    assert.deepEqual((await answers()).slice(before), [bought], `The person's ${finger ? 'finger' : 'click'} on ${name}`);
    await until(false, name);
    await untouched(name);
  }
  await command('stop', 'stopped');
  console.log(`The host told of ${WINDOWS.length} windows of Roblox, pressed nothing while they were open, the person closed each, and their Cancel and Buy counted.`);
}
