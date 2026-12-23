// node checks/nexa-preview/check.mjs checks/nexa-preview/control.rbxlx
// The host reads the game and plays it through normal input. The person can take over.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

// `ask` and `tell` in the host page speak to the player as Nexa's host does.
export async function openHost(evaluate, origin) {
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
  const observe = async () => (await evaluate(`Promise.race([ask({type: 'observe'}), new Promise(resolve => setTimeout(resolve, 60000))])`)
    ?? assert.fail('The player told nothing for a minute')).value;
  // Five minutes are long for any act even at one frame a second.
  const act = async action => (await evaluate(`Promise.race([ask({type: 'act', action: ${JSON.stringify(action)}}),
    new Promise(resolve => setTimeout(resolve, 300000))])`)) ?? assert.fail(`${JSON.stringify(action)} never ended: ${JSON.stringify(await observe())}`);
  // The game is ready for the host once the character has entered.
  const entered = async () => {
    const until = Date.now() + 90000;
    while (!(await observe())) {
      assert.ok(Date.now() < until, 'The host sees no game');
      await pause(20);
    }
  };
  return {observe, act, entered};
}

export async function checkControl(call, evaluate, command, origin) {
  const {observe, act, entered} = await openHost(evaluate, origin);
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
    return result;
  };
  const printed = async text => assert.ok(
    (await evaluate('window.output.map(([, text]) => text).join("|")')).includes(text), `The game never printed ${text}`);
  const place = async () => (await observe()).state.match(/at (-?\d+) (-?\d+) (-?\d+)/).slice(1).map(Number);

  // Asked before the character enters, a jump waits for it.
  await entered();
  await done({act: 'jump'}, 'Jumped and landed');
  assert.doesNotMatch((await observe()).state, /in the air/, 'A jump is over only on the ground');
  const guess = await act({act: 'look'});
  assert.ok(!guess.ok && /degrees/.test(guess.say), 'A turn without an angle must ask for one');
  const chest = await find('Chest');
  assert.ok(!(await observe()).items.some(item => /password/i.test(item.name)), 'A password field must not be offered');
  // A ref stays good while the game runs on and collects its garbage.
  for (let i = 0; i < 20; i++) { await observe(); await pause(150); }
  const opened = await done({act: 'use', ref: chest}, 'Used');
  assert.match(opened.say, /Lamp started to glow/, 'An act must say what it changed in the world');
  assert.doesNotMatch(opened.say, /Lift/, 'What moves by itself is not the result of an act');
  assert.match(opened.say, /the health of Guard went from 100 to 60/i, 'Hurting somebody must be told');
  assert.doesNotMatch(opened.say, /Paw/, 'The limbs of others are not told one by one');
  await done({act: 'move-to', ref: chest, to: [0, 0, 0]}, 'Already next to Chest');
  // What lies wholly under the bubble of a prompt cannot be pressed, and that is not told as done.
  const under = await act({act: 'press', ref: await find('Under bubble')});
  assert.ok(!under.ok && /is in front of it/.test(under.say), JSON.stringify(under));
  // Next to a hut is not inside of it, and standing under a tree is not being in it.
  const hut = await find('Hut');
  assert.match((await act({act: 'move-to', ref: hut})).say, /^Now next to Hut\. It has room inside/);
  assert.doesNotMatch((await observe()).state, /inside/);
  await done({act: 'use', ref: hut}, 'Went inside Hut');
  assert.match((await observe()).state, /inside Hut/);
  assert.equal((await act({act: 'move-to', ref: await find('Oak')})).say, 'Now next to Oak.');
  assert.doesNotMatch((await observe()).state, /inside/);
  await printed('chest opened');
  // One sits down in what has a seat, and what a sign beside a thing says is known before it is used.
  const near = async name => (await observe()).items.find(item => item.name.includes(name));
  await find('Swing');
  assert.match((await near('Swing')).state, /to sit in/);
  assert.match((await near('Cart')).state, /to drive or ride/);
  assert.match((await near('Pie')).near, /beside it reads "Pie: 5 Shells"/);
  const menu = await near('Menu Post');
  assert.equal(menu.value, 'Soup: 9 Shells', 'A sign is listed with its words, however far away it stands');
  assert.match(menu.state, /^\d+ studs [a-z]+, bright yellow, wood planks$/, 'A thing is told with how it looks');
  await done({act: 'use', ref: await find('Swing')}, 'Now sitting on Swing');
  assert.match((await observe()).state, /sitting on the Seat of Swing/, 'A seat is told by what it belongs to');
  assert.match((await near('Swing')).state, /they sit in it now/);
  await done({act: 'use', ref: await find('Cart')}, 'Now sitting on Cart');
  await done({act: 'press', ref: await find('Pie')}, 'Pie');
  await printed('pie taken');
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
  // Nothing the host sends may answer a purchase window, not even the click that opened it.
  const offer = await find('Gems');
  await act({act: 'press', ref: offer});
  await pause(300);
  const waiting = await observe();
  assert.match(waiting.state, /window is open and waits for the person: "[^"]*(Would you like to buy|Your purchase failed)/, 'The host must be told what the window asks');
  assert.ok(!waiting.items.some(item => item.name === 'Buy'), 'The purchase button must not be offered');
  for (const action of [{act: 'press', ref: offer}, {act: 'jump'}, {act: 'use', ref: chest}])
    assert.equal((await act(action)).ok, false);
  await pause(300);
  assert.equal(await evaluate(`window.output.filter(([, text]) => text.includes('purchase answered')).length`), 0, 'The host answered the purchase window');
  await command('stop', 'stopped');
  console.log('The host opened a chest, went into a hut, pressed a button, typed a name, halted a walk, gave way to a key press and left a purchase to the person.');
}
