// node checks/nexa-preview/check.mjs checks/nexa-preview/control.rbxlx
// The host reads the game and plays it through normal input. The person can take over.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkControl(call, evaluate, command, origin) {
  await evaluate(`(() => {
    const channel = 'nexa.roblox.preview.v1', answers = new Map();
    let next = 0;
    window.takeovers = 0;
    addEventListener('message', ({data, source}) => {
      if (source !== frames[0] || data?.channel !== channel) return;
      if (data.type === 'takeover') takeovers++;
      answers.get(data.id)?.({...data, at: performance.now()});
      answers.delete(data.id);
    });
    window.tell = message => frames[0].postMessage({channel, ...message}, '${origin}');
    window.ask = message => new Promise(resolve => { answers.set(++next, resolve); tell({...message, id: next}); });
  })()`);
  const observe = async () => (await evaluate(`ask({type: 'observe'})`)).value;
  const act = action => evaluate(`ask({type: 'act', action: ${JSON.stringify(action)}})`);
  const find = async name => {
    const until = Date.now() + 25000;
    let seen;
    while (Date.now() < until) {
      seen = await observe();
      const item = seen?.items.find(item => item.name.includes(name));
      if (item) return item.ref;
      await pause(100);
    }
    assert.fail(`${name} is missing from ${JSON.stringify(seen)}`);
  };
  const done = async (action, expected) => {
    const result = await act(action);
    assert.ok(result.ok && result.ended === 'done' && result.say.includes(expected), JSON.stringify(result));
  };
  const printed = async text => assert.ok(
    (await evaluate('window.output.map(([, text]) => text).join("|")')).includes(text), `The game never printed ${text}`);
  const place = async () => (await observe()).state.match(/at (-?\d+) (-?\d+) (-?\d+)/).slice(1).map(Number);

  // Asked before the character enters, a jump waits for it.
  while (!(await observe())) await pause(20);
  await done({act: 'jump'}, '');
  const chest = await find('Chest');
  assert.ok(!(await observe()).items.some(item => /password/i.test(item.name)), 'A password field must not be offered');
  // A ref stays good while the game runs on and collects its garbage.
  for (let i = 0; i < 20; i++) { await observe(); await pause(150); }
  await done({act: 'use', ref: chest}, 'Used');
  await printed('chest opened');
  await done({act: 'press', ref: await find('Start round')}, 'Round started');
  await done({act: 'type', ref: await find('Hero'), text: 'Bob'}, 'Bob');
  await printed('hero=Bob enter=true');
  const refused = await act({act: 'drive-away'});
  assert.equal(refused.ok, false);

  const walk = async () => {
    await evaluate(`(window.walk = ask({type: 'act', action: {act: 'move-to', ref: ${JSON.stringify(await find('Far Tower'))}}}), 0)`);
    await pause(900);
  };
  await walk();
  const halted = await evaluate(`(async () => { const at = performance.now(); tell({type: 'halt'}); const end = await walk; return {...end, ms: end.at - at}; })()`);
  assert.equal(halted.ended, 'halted');
  assert.ok(halted.ms < 200, `Halting took ${halted.ms} ms`);
  await pause(200);
  const rested = await place();
  await pause(500);
  assert.deepEqual(await place(), rested, 'The character kept walking after a halt');

  // The page takes the keyboard and gives it back, with no click in the game.
  await evaluate(`(() => { const button = document.body.appendChild(document.createElement('button')); button.focus(); document.querySelector('iframe').focus(); button.remove(); })()`);
  await walk();
  for (const type of ['keyDown', 'keyUp'])
    await call('Input.dispatchKeyEvent', {type, key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65});
  assert.equal((await evaluate('walk')).ended, 'takeover');
  assert.equal(await evaluate('takeovers'), 1);
  await command('stop', 'stopped');
  console.log('The host opened a chest, pressed a button, typed a name, halted a walk and gave way to a key press.');
}
