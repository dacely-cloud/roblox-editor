// node checks/nexa-preview/check.mjs checks/nexa-preview/fingers.rbxlx
// Several fingers at once, and fingers the browser takes away, with and without
// a GUI over the game. The place prints what it feels.
// PREVIEW_THREAD=frame checks the player as an iPhone runs it.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkFingers({call, evaluate, command, contexts, origin, size: {width, height}}) {
  const down = new Map();
  const dispatch = (type, touchPoints) => call('Input.dispatchTouchEvent', {type, touchPoints});
  async function touch(id, x, y) {
    const type = down.has(id) ? 'touchMove' : 'touchStart';
    down.set(id, {id, x, y});
    await dispatch(type, [...down.values()]);
  }
  async function lift(id) {
    const finger = down.get(id);
    down.delete(id);
    await dispatch('touchEnd', [finger]);
  }
  async function drag(id, dx) {
    const {x, y} = down.get(id);
    for (let step = 1; step <= 6; step++) {
      await touch(id, x + dx * step / 6, y);
      await pause(60);
    }
  }
  // Chromium's emulation cancels only every finger at once.
  const player = contexts.findLast(context => context.origin === origin && context.auxData.isDefault);
  async function cancel(id) {
    const {x, y} = down.get(id);
    down.delete(id);
    const {exceptionDetails} = await call('Runtime.evaluate', {contextId: player.id, expression: `{
      const target = document.querySelector('canvas');
      const finger = (identifier, clientX, clientY) => new Touch({identifier, clientX, clientY, target});
      target.dispatchEvent(new TouchEvent('touchcancel', {bubbles: true, cancelable: true,
        touches: ${JSON.stringify([...down.values()])}.map(({id, x, y}) => finger(id, x, y)),
        changedTouches: [finger(${id}, ${x}, ${y})]}));
    }`});
    assert.equal(exceptionDetails, undefined);
  }
  let read = 0;
  const said = async () => (await evaluate('window.output')).map(([, text]) => text)
    .filter(text => text.includes('fingers: ')).map(text => text.split('fingers: ')[1].split('  —  ')[0].trim());
  // Waits for all of `wanted`, and allows nothing of `never` meanwhile.
  async function feels(step, wanted, never = []) {
    const until = Date.now() + 40_000;
    let news;
    do {
      await pause(250);
      news = (await said()).slice(read);
    } while (!wanted.every(line => news.includes(line)) && Date.now() < until);
    await pause(wanted.length ? 600 : 2000);
    const all = await said();
    news = all.slice(read);
    read = all.length;
    console.log(`  ${step}: ${news.join(', ') || 'nothing'}`);
    for (const line of wanted) assert.ok(news.includes(line), `${step}: ${line} is missing`);
    for (const line of never) assert.ok(!news.includes(line), `${step}: ${line} must not happen`);
    return news;
  }
  // A pen's events are synthetic: Chromium's emulation has none that touches.
  // `kinds` are the events one browser sends for a touch, in its order. Returns
  // those the player's own mouse listeners on the canvas get to see.
  async function pen(kinds, x, y) {
    const {exceptionDetails, result} = await call('Runtime.evaluate', {contextId: player.id, awaitPromise: true, returnByValue: true, expression: `(async () => {
      const target = document.querySelector('canvas');
      const at = {clientX: ${x}, clientY: ${y}};
      const seen = [];
      const see = event => seen.push([event.type, event.pointerType, event.buttons, event.clientX, event.clientY].join(' '));
      for (const type of ['pointerdown', 'pointerup']) target.addEventListener(type, see);
      for (const type of ${JSON.stringify(kinds)}) {
        const down = /down|start/.test(type);
        const finger = new Touch({identifier: 77, target, ...at});
        target.dispatchEvent(type.startsWith('pointer')
          ? new PointerEvent(type, {bubbles: true, cancelable: true, pointerType: 'pen', pointerId: 77, isPrimary: true, button: 0, buttons: down ? 1 : 0, ...at})
          : new TouchEvent(type, {bubbles: true, cancelable: true, touches: down ? [finger] : [], changedTouches: [finger]}));
      }
      await new Promise(done => setTimeout(done, 200));
      for (const type of ['pointerdown', 'pointerup']) target.removeEventListener(type, see);
      return seen;
    })()`});
    assert.equal(exceptionDetails, undefined);
    return result.value;
  }
  const stick = async id => {
    await touch(id, 84, height - 84);
    await pause(200);
    await touch(id, 84, height - 140);
  };
  const side = [width * 0.62, height * 0.45];
  const jump = [width - 60, height - 70];
  // Down and up at once: between two of a slow machine's frames a tap would be a long press.
  const tap = (id, x, y) => Promise.all([touch(id, x, y), lift(id)]);
  const start = await feels('start', ['ready']);
  const [block, other] = ['Block', 'Other'].map(name => start.find(line => line.startsWith(name)).split(' ').slice(1).map(Number));
  await touch(20, ...block);
  await feels('a finger on a DragDetector grabs it', ['grab'], ['turn', 'tap']);
  await drag(20, 110);
  await feels('and drags it, not the camera', [], ['turn', 'drop']);
  await touch(21, ...other);
  await feels('a second one grabs another', ['grab other'], ['turn', 'tap', 'drop', 'grab']);
  await lift(20);
  await feels('until it is lifted', ['drop'], ['turn', 'grab', 'tap', 'gone']);
  await drag(21, 60);
  await feels('the other drags on, and its block goes', ['gone'], ['turn', 'grab', 'tap', 'drop']);
  await lift(21);
  await feels('and it is lifted', [], ['turn', 'grab', 'tap', 'drop']);
  await stick(1);
  await feels('the left thumb walks', ['walk'], ['stand']);
  await touch(2, ...side);
  await drag(2, 110);
  await feels('the right one looks round', ['turn'], ['stand', 'tap']);
  await touch(3, ...jump);
  await feels('a third jumps', ['jump'], ['stand']);
  await lift(3);
  await drag(2, -110);
  await feels('looking goes on', ['turn'], ['stand']);
  await tap(4, width * 0.8, height * 0.4);
  await feels('a tap beside them', ['tap'], ['stand']);
  await cancel(2);
  await feels('the look is taken away', [], ['stand', 'tap', 'turn']);
  await touch(5, 240, 60);
  await feels('a finger on the button', ['press open'], ['stand']);
  await cancel(5);
  await feels('it is taken away', [], ['stand', 'click open']);
  await cancel(1);
  await feels('the stick is taken away', ['stand'], ['jump', 'tap']);
  down.clear();
  await dispatch('touchCancel', []);

  await stick(6);
  await feels('the left thumb walks again', ['walk'], ['stand']);
  await tap(7, 240, 60);
  await feels('and a button opens a panel', ['click open', 'covered'], ['stand']);
  await touch(8, width / 2 + 40, height * 0.45);
  await drag(8, 110);
  await feels('a finger on the panel', [], ['stand', 'turn', 'tap']);
  await tap(9, width / 2 + 140, 60);
  await feels('a button on the panel', ['press inside', 'click inside'], ['stand', 'tap']);
  await touch(10, width / 2 + 140, 60);
  await feels('pressed once more', ['press inside'], ['stand']);
  down.clear();
  await dispatch('touchCancel', []);
  await feels('everything is taken away', ['stand'], ['click inside', 'tap']);

  await stick(11);
  await feels('walking', ['walk'], ['stand']);
  await evaluate("{ const other = document.createElement('input'); document.body.append(other); other.focus(); }");
  await feels('another window takes over', ['stand']);
  await touch(11, 84, height - 130);
  await feels('the old finger moves', [], ['walk']);
  await lift(11);
  await stick(12);
  await feels('it lands again', ['walk'], ['stand']);
  const view = `innerWidth + 'x' + innerHeight + ' ' + document.querySelector('canvas').clientWidth + 'x' + document.querySelector('canvas').clientHeight`;
  const inPlayer = async expression => (await call('Runtime.evaluate', {contextId: player.id, awaitPromise: true, returnByValue: true, expression})).result.value;
  const sized = await inPlayer(view);
  await call('Emulation.setDeviceMetricsOverride', {width: height, height: width, deviceScaleFactor: 0, mobile: true,
    screenOrientation: {type: 'portraitPrimary', angle: 0}});
  await call('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 0, mobile: true,
    screenOrientation: {type: 'landscapePrimary', angle: 90}});
  await feels('the phone turns', ['stand']);
  // The next touches are meant for the turned view, which a busy browser lays out late.
  for (let tries = 0; await inPlayer(view) !== sized; ++tries) {
    assert.ok(tries < 300, `The view never got its size back: ${await inPlayer(view)}, not ${sized}`);
    await pause(100);
  }
  await inPlayer('new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done())))');
  down.clear();
  await dispatch('touchCancel', []);

  let shown = false;
  const loading = call('Runtime.evaluate', {contextId: player.id, awaitPromise: true, expression: `new Promise(done => {
    const heard = ({data}) => { if (data?.type === 'restart') { removeEventListener('message', heard); setTimeout(done); } };
    addEventListener('message', heard);
  })`});
  const restarted = command('restart', 'playing').then(() => { shown = true; });
  // The player has the order, and the game has not begun: however slow the machine is.
  await loading;
  await touch(13, 84, height - 84);
  assert.ok(!shown, 'The finger must land while the game still loads');
  await touch(13, 84, height - 140);
  await restarted;
  await feels('a finger put down on the loading screen', ['ready'], ['walk']);
  await touch(13, 84, height - 130);
  await feels('it moves', [], ['walk', 'turn', 'tap']);
  await lift(13);
  await stick(14);
  await feels('it lands again', ['walk'], ['stand']);
  await lift(14);
  await feels('and is lifted', ['stand']);
  assert.deepEqual(await pen(['pointerdown', 'touchstart', 'pointerup', 'touchend'], 240, 60), []);
  const news = await feels('a pen that touches', ['press open', 'click open'], ['tap']);
  assert.equal(news.filter(line => /open$/.test(line)).length, 2, 'It presses once');
  // This page is a phone, whose game takes no mouse: look at what arrives.
  assert.deepEqual(await pen(['pointerdown', 'pointerup'], 240, 60), ['pointerdown pen 1 240 60', 'pointerup pen 0 240 60']);
  await command('stop', 'stopped');
  console.log('Every finger kept to itself.');
}
