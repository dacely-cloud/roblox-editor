import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {setTimeout as pause} from 'node:timers/promises';
import vm from 'node:vm';

// The host is a module. Its import.meta.url only locates the files beside it at
// boot, which these tests never reach, so the page address stands in for it here.
const host = readFileSync(new URL('../web/preview/preview.js', import.meta.url), 'utf8');
const script = new vm.Script(host.replaceAll('import.meta.url', 'location.href'));
function preview() {
  const context = {
    location: {origin: 'https://studio.test', hash: ''},
    document: {getElementById: () => null, querySelector: () => ({}), referrer: ''},
    window: {parent: {}},
    ArrayBuffer, URL, TextDecoder,
  };
  script.runInNewContext(context);
  return context;
}

test('mobile preview uses native touch without taking over a mouse-first laptop', () => {
  const {touchPrimary} = preview();
  const laptop = {maxTouchPoints: 5, platform: 'Win32', userAgent: 'Windows'};
  assert.equal(touchPrimary(laptop, false), false);
  assert.equal(touchPrimary(laptop, true), true);
  assert.equal(touchPrimary({...laptop, maxTouchPoints: 0}, true), false);
  assert.equal(touchPrimary({...laptop, platform: 'MacIntel'}, false), true);
  assert.equal(touchPrimary({...laptop, userAgent: 'Android'}, false), true);
});

test('dedicated parents require HTTPS or loopback and desktop pins the chat origin', () => {
  const page = preview();
  assert.equal(page.embeddingOrigin(), null);
  page.document.referrer = 'http://insecure.test/game';
  assert.equal(page.embeddingOrigin(), null);
  page.document.referrer = 'https://studio.test/game';
  assert.equal(page.embeddingOrigin(), null);
  page.document.referrer = 'http://localhost:8080/game';
  assert.equal(page.embeddingOrigin(), 'http://localhost:8080');
  page.document.referrer = 'https://app.test/game';
  assert.equal(page.embeddingOrigin(), 'https://app.test');
  page.location.hash = '#windows';
  assert.equal(page.embeddingOrigin(), 'https://nervachat.localhost');
  page.location.hash = '#desktop';
  assert.equal(page.embeddingOrigin(), 'nervachat://localhost');
});

test('a mouse lock that the browser grants too late ends at once, and a wanted one stays', async () => {
  const page = preview();
  const {window, document} = page;
  const heard = new Map();
  const grants = [];
  const listen = (type, act) => heard.set(type, [...heard.get(type) ?? [], act]);
  const change = held => {
    document.pointerLockElement = held;
    for (const act of heard.get('pointerlockchange')) act();
  };
  const canvas = {
    addEventListener: listen,
    requestPointerLock: () => new Promise(done => grants.push(() => { change(canvas); done(); })),
  };
  Object.assign(document, {pointerLockElement: null, addEventListener: listen, exitPointerLock: () => change(null)});
  window.addEventListener = listen;
  page.installPointerLock(canvas, () => {}, new AbortController().signal);
  const grantAll = async () => {
    for (const grant of grants.splice(0)) grant();
    await pause(0);
  };
  // Granted while the button is down, and let go with it.
  window.__rswSetPointerLock(true);
  await grantAll();
  assert.equal(document.pointerLockElement, canvas);
  window.__rswSetPointerLock(false);
  assert.equal(document.pointerLockElement, null);
  // Let go before the browser has answered.
  window.__rswSetPointerLock(true);
  window.__rswSetPointerLock(false);
  await grantAll();
  assert.equal(document.pointerLockElement, null);
  // Two quick presses: the answers to both come during the second.
  for (const on of [true, false, true]) window.__rswSetPointerLock(on);
  await grantAll();
  assert.equal(document.pointerLockElement, canvas);
  window.__rswSetPointerLock(false);
  assert.equal(document.pointerLockElement, null);
  // The right button's own lock: granted after the button came up, while the
  // engine has not heard of that yet, it ends. One that lasts does not.
  const buttons = held => { for (const act of heard.get(held ? 'pointerdown' : 'pointerup')) act({buttons: held ? 2 : 0}); };
  for (const [byButton, letGo, kept] of [[true, true, null], [true, false, canvas], [false, true, canvas]]) {
    buttons(true);
    window.__rswSetPointerLock(true, byButton);
    if (letGo) buttons(false);
    await grantAll();
    assert.equal(document.pointerLockElement, kept);
    // It turned out to last: asked again without a click.
    window.__rswSetPointerLock(true, false);
    await grantAll();
    assert.equal(document.pointerLockElement, canvas);
    window.__rswSetPointerLock(false, false);
    buttons(false);
  }
  // Asked for only once the button is up again: the browser is not troubled.
  window.__rswSetPointerLock(true, true);
  assert.equal(grants.length, 0);
});

test('nobody waits for the engine to get the pointer back', async () => {
  const page = preview();
  const {window, document} = page;
  const heard = new Map();
  const listen = (type, act) => heard.set(type, [...heard.get(type) ?? [], act]);
  const tell = (type, event = {}) => { for (const act of heard.get(type)) act(event); };
  const change = held => {
    document.pointerLockElement = held;
    tell('pointerlockchange');
  };
  const canvas = {addEventListener: listen, requestPointerLock: async () => change(canvas)};
  Object.assign(document, {pointerLockElement: null, addEventListener: listen, exitPointerLock: () => change(null)});
  window.addEventListener = listen;
  page.installPointerLock(canvas, () => {}, new AbortController().signal);
  const locked = () => document.pointerLockElement === canvas;
  // From here on the engine says nothing, unless `__rswSetPointerLock` is called.
  const endings = {
    'the button comes up': () => tell('pointerup', {buttons: 0}),
    'the button comes up while the left one stays down': () => tell('pointermove', {buttons: 1}),
    'the press is taken away': () => tell('pointercancel', {buttons: 2}),
    'the window loses focus': () => tell('blur'),
  };
  for (const [how, end] of Object.entries(endings)) {
    tell('pointerdown', {buttons: 2});
    window.__rswSetPointerLock(true, true);
    assert.ok(locked(), how);
    end();
    assert.ok(!locked(), how);
    tell('focus');
    assert.ok(!locked(), how);
    // One that lasts needs no click after it.
    window.__rswSetPointerLock(true, false);
    assert.ok(locked(), how);
    window.__rswSetPointerLock(false, false);
  }
  // First person or shift lock: no button ends it, and it is there again with the window.
  window.__rswSetPointerLock(true, false);
  tell('pointerdown', {buttons: 2});
  tell('pointerup', {buttons: 0});
  assert.ok(locked());
  tell('blur');
  assert.ok(!locked());
  tell('focus');
  assert.ok(locked());
});

test('messages need the matching parent window, origin and channel together', () => {
  const page = preview();
  const origin = 'https://app.test';
  const valid = {origin, source: page.window.parent, data: {channel: 'nexa.roblox.preview.v1', type: 'play'}};
  assert.ok(page.fromParent(valid, origin));
  for (const change of [{source: {}}, {origin: 'https://other.test'}, {data: null}, {data: {channel: 'other'}}]) {
    assert.ok(!page.fromParent({...valid, ...change}, origin));
  }
});

test('rejects invalid names, non-Roblox data and excessive binary allocations before WASM', () => {
  const {boundedPlace} = preview();
  const bytes = new TextEncoder().encode('<roblox version="4"></roblox>').buffer;
  assert.ok(boundedPlace({name: 'example.RBXLX', bytes}));
  for (const name of ['prop.rbxm', 'effect.RBXMX', 'World.RbXl']) {
    assert.ok(boundedPlace({name, bytes}));
  }
  for (const name of ['name', 'name.rbx', 'model.rbxm.exe', '../game.rbxmx', '../game.rbxl', 'a'.repeat(256) + '.rbxl']) {
    assert.ok(!boundedPlace({name, bytes}));
  }
  const name = 'game.rbxl';
  for (const invalid of [null, new Uint8Array(bytes), new ArrayBuffer(0), new ArrayBuffer(1024 * 1024 * 1024 + 1)]) {
    assert.ok(!boundedPlace({name, bytes: invalid}));
  }
  const binary = new ArrayBuffer(48);
  const header = new DataView(binary);
  header.setUint32(0, 0x3c726f62);
  header.setUint32(4, 0x6c6f7821);
  header.setUint32(32, 0x454e4400);
  assert.ok(boundedPlace({name, bytes: binary}));
  assert.ok(boundedPlace({name: 'model.rbxm', bytes: binary}));
  for (const index of [16, 20, 36, 40]) {
    header.setUint32(index, 0xffffffff, true);
    assert.ok(!boundedPlace({name, bytes: binary}));
    assert.ok(!boundedPlace({name: 'model.rbxm', bytes: binary}));
    header.setUint32(index, 0, true);
  }
});

test('large places fit the package budget with a bound on decoded chunks that grows with the file', () => {
  const {boundedPlace, expansionLimit} = preview();
  for (const size of [54_784_046, 1024 * 1024 * 1024, 1024 * 1024 * 1024 + 1]) {
    const bytes = new ArrayBuffer(size);
    const header = new DataView(bytes);
    header.setUint32(0, 0x3c726f62);
    header.setUint32(4, 0x6c6f7821);
    header.setUint32(20, 196070, true);
    header.setUint32(32, 0x50524f50);
    header.setUint32(36, size - 64, true);
    header.setUint32(40, 256 * 1024 * 1024, true);
    header.setUint32(size - 16, 0x454e4400);
    const place = {name: 'large.rbxl', bytes};
    assert.equal(boundedPlace(place), size <= 1024 * 1024 * 1024);
    if (expansionLimit(size) < 0xffffffff) {
      header.setUint32(40, expansionLimit(size) + 1, true);
      assert.ok(!boundedPlace(place));
    }
  }
});

test('authorized asset frames check the nested document, exact lengths and IDs before WASM', () => {
  const {boundedPlace} = preview();
  function envelope(doc, ids = [1n, 0x7fffffffffffffffn]) {
    const bytes = new ArrayBuffer(16 + doc.byteLength + 13 * ids.length);
    const view = new DataView(bytes);
    new Uint8Array(bytes).set(new TextEncoder().encode('NEXAPAK1'));
    view.setUint32(8, doc.byteLength, true);
    view.setUint32(12, ids.length, true);
    new Uint8Array(bytes, 16).set(new Uint8Array(doc));
    let offset = 16 + doc.byteLength;
    for (const id of ids) {
      view.setBigUint64(offset, id, true);
      view.setUint32(offset + 8, 1, true);
      view.setUint8(offset + 12, 123);
      offset += 13;
    }
    return bytes;
  }
  const accepted = bytes => boundedPlace({name: 'place.rbxl', bytes});
  const xml = new TextEncoder().encode('<roblox version="4"></roblox>').buffer;
  const packet = envelope(xml);
  assert.ok(accepted(envelope(xml, Array.from({length:20000}, (_, i) => BigInt(i+1)))));
  assert.ok(accepted(packet));
  for (let i = 0; i < packet.byteLength; i++) assert.ok(!accepted(packet.slice(0, i)));
  const extra = new Uint8Array(packet.byteLength + 1);
  extra.set(new Uint8Array(packet));
  assert.ok(!accepted(extra.buffer));
  for (const ids of [[], [0n], [1n, 1n], [1n << 63n]]) {
    assert.ok(!accepted(envelope(xml, ids)));
  }
  for (const offset of [8, 12, 16 + xml.byteLength + 8]) {
    for (const length of [0, 0xffffffff]) {
      const broken = packet.slice(0);
      new DataView(broken).setUint32(offset, length, true);
      assert.ok(!accepted(broken));
    }
  }
  const binary = new ArrayBuffer(48);
  const header = new DataView(binary);
  header.setUint32(0, 0x3c726f62);
  header.setUint32(4, 0x6c6f7821);
  header.setUint32(32, 0x454e4400);
  assert.ok(accepted(envelope(binary)));
  header.setUint32(40, 512 * 1024 * 1024 + 1, true);
  assert.ok(!accepted(envelope(binary)));
  assert.ok(!accepted(envelope(packet)));
  assert.ok(!accepted(envelope(new ArrayBuffer(0))));
});

test('desktop refuses software devices and unverifiable GL renderers', () => {
  const {hardwareAdapter} = preview();
  for (const backend of ['webgpu', 'webgl2']) {
    for (const name of ['ANGLE (Google, Vulkan SwiftShader Device)', 'Microsoft Basic Render Driver',
      'Mesa llvmpipe (LLVM)', 'softpipe', 'Mesa lavapipe', 'WARP', 'Apple Software Renderer']) {
      assert.equal(hardwareAdapter(backend, name, false), false);
    }
    assert.equal(hardwareAdapter(backend, 'NVIDIA GeForce RTX', true), false);
    assert.equal(hardwareAdapter(backend, 'NVIDIA GeForce RTX', undefined), false);
    assert.equal(hardwareAdapter(backend, 'Apple GPU', false, 'Linux x86_64'), false);
    assert.equal(hardwareAdapter(backend, 'Apple GPU', false, 'Win32'), false);
    assert.equal(hardwareAdapter(backend, 'Apple GPU', false, 'MacIntel'), true);
    for (const name of ['ANGLE (NVIDIA GeForce RTX)', 'Intel Iris', 'AMD Radeon']) {
      assert.equal(hardwareAdapter(backend, name, false), true);
    }
  }
  // WebGPU may suppress the description but still reports its fallback bit.
  assert.equal(hardwareAdapter('webgpu', '', false), true);
  assert.equal(hardwareAdapter('webgl2', 'WebKit WebGL', false), false);
  assert.equal(hardwareAdapter('other', 'NVIDIA', false), false);
});

const isolated = new vm.Script(readFileSync(new URL('../web/preview/isolated.js', import.meta.url), 'utf8'));
test('the isolated player returns a private port only to the page that framed it', () => {
  const key = 'f30ca40b-4cfb-4472-8817-d68809e3507c';
  const messages = [];
  const context = {
    location: {protocol: 'blob:', href: 'blob:https://chat.example.org/asset', hash: '#' + key},
    window: {parent: {postMessage(...args) { messages.push(args); }}},
    channel: 'nexa.roblox.preview.v1',
    self: {origin: 'https://chat.example.org'},
    URL, MessageChannel,
  };
  isolated.runInNewContext(context);
  assert.equal(messages.length, 0);
  context.self.origin = 'null';
  context.location.hash = '#desktop';
  isolated.runInNewContext(context);
  assert.equal(messages.length, 0);
  context.location.hash = '#' + key;
  isolated.runInNewContext(context);
  assert.equal(messages.length, 1);
  const [message, target, ports] = messages[0];
  assert.equal(target, 'https://chat.example.org');
  assert.equal(message.key, key);
  assert.equal(message.type, 'connect');
  assert.equal(message.channel, context.channel);
  assert.equal(ports.length, 1);
  ports[0].close();
  // The same document at an address of the site's own, in an opaque frame.
  context.location = {href: 'https://chat.example.org/player.html?v=1#' + key, hash: '#' + key};
  isolated.runInNewContext(context);
  assert.equal(messages[1][1], 'https://chat.example.org');
  messages[1][2][0].close();
  // Opened on its own, it has no page to ask for a place.
  context.window.parent = context.window;
  isolated.runInNewContext(context);
  assert.equal(messages.length, 2);
});

const workerScript = new vm.Script(readFileSync(new URL('../web/preview/worker.js', import.meta.url), 'utf8'));
// The worker's side of sound, with the messages it sent the page and a clock to move.
async function relayed() {
  const sent = [];
  const clock = {now: 0};
  const context = {queueMicrotask, performance: {timeOrigin: 0, now: () => clock.now}};
  workerScript.runInNewContext(context);
  const audio = context.relayedAudio(message => sent.push(message));
  const flushed = () => new Promise(resolve => setImmediate(resolve));
  const play = key => audio.play(key, new Uint8Array(4), 'song', 1, 1, false, 0, -1, -1, -1, -1);
  const report = changes => audio.update({seq: 0, at: clock.now, running: true, durations: [], loops: [], finished: [], voices: [], decoded: [], graph: null, ...changes});
  return {audio, sent, clock, flushed, play, report};
}

test('sound changes reach the page in order and repeats are left out', async () => {
  const {audio, sent, flushed, play} = await relayed();
  audio.configure('1', 0.5, 0);
  play('1');
  for (let i = 0; i < 3; i++) {
    audio.configure('1', 0.5, 0);
    audio.setVolume('1', 1);
    audio.setSpeed('1', 2);
  }
  await flushed();
  assert.equal(sent.length, 1);
  // The page forgets a finished sound's level, so each play carries it again.
  assert.deepEqual(Array.from(sent[0].calls, ([method]) => method), ['configure', 'configure', 'play', 'setSpeed']);
  audio.stop('1');
  audio.stop('1');
  await flushed();
  assert.deepEqual(Array.from(sent[1].calls, ([method]) => method), ['stop']);
});

test('sound positions advance between reports and stop at the end of the sound', async () => {
  const {audio, clock, play, report} = await relayed();
  play('1');
  assert.equal(audio.isPlaying('1'), true);
  assert.equal(audio.durationForHash('song'), -1);
  report({seq: 9, durations: [['song', 3]], voices: [['1', true, 1]]});
  clock.now = 500;
  assert.equal(audio.position('1'), 1.5);
  assert.equal(audio.durationForHash('song'), 3);
  clock.now = 60_000;
  assert.equal(audio.position('1'), 3);
  audio.pause('1');
  assert.equal(audio.isPlaying('1'), false);
  assert.equal(audio.playingCount(), 0);
});

test('a late report never undoes a newer change or ends a newer sound', async () => {
  const {audio, play, report} = await relayed();
  play('1');
  const first = {seq: 1, voices: [['1', true, 2]]};
  audio.pause('1');
  report(first);
  assert.equal(audio.isPlaying('1'), false);
  // The same sound played again before the page reported the first one's end.
  audio.stop('1');
  play('1');
  report({seq: 2, finished: ['1'], loops: [['1', 4]]});
  assert.equal(audio.isPlaying('1'), true);
  assert.equal(audio.pollFinished().length, 0);
  assert.equal(audio.pollLooped().length, 0);
});

test('a sound that ended is reported once, even after its speed changed', async () => {
  const {audio, play, report} = await relayed();
  play('1');
  audio.setSpeed('1', 2);
  // The page had not received the new speed when the sound ended.
  report({seq: 1, finished: ['1']});
  assert.equal(audio.isPlaying('1'), false);
  assert.deepEqual(Array.from(audio.pollFinished()), ['1']);
  assert.equal(audio.pollFinished().length, 0);
});

const pageScript = new vm.Script(readFileSync(new URL('../web/preview/page.js', import.meta.url), 'utf8'));
// The hidden text field, with the calls it makes on the game.
function typingField() {
  const sent = [];
  const listeners = {};
  const field = {style: {}, value: '', addEventListener: (type, handler) => { listeners[type] = handler; }};
  const context = {document: {createElement: () => field, activeElement: field}};
  pageScript.runInNewContext(context);
  const typing = context.textField({after() {}}, (...call) => sent.push(call));
  const input = (value, inputType, isComposing = false) => {
    field.value = value;
    listeners.input({inputType, isComposing});
  };
  const taken = () => sent.splice(0).map(call => Array.from(call));
  return {field, input, typing, taken, end: () => listeners.compositionend()};
}

test('typed letters and a keyboard correction reach the game as edits', () => {
  const {input, typing, taken} = typingField();
  input('t', 'insertText');
  input('te', 'insertText');
  input('tex', 'insertText');
  assert.deepEqual(taken(), [['text', 't'], ['text', 'e'], ['text', 'x']]);
  // A phone keyboard replaces "tex" with "Texas".
  input('Texas', 'insertReplacementText');
  assert.deepEqual(taken(), [['erase', 3], ['text', 'Texas']]);
  // Its Backspace names no key and only shortens the field.
  assert.equal(typing.takes({type: 'keydown', keyCode: 229, key: 'Unidentified'}), true);
  input('Texa', 'deleteContentBackward');
  assert.deepEqual(taken(), [['erase', 1]]);
});

test('composed text arrives as a draft and is committed once', () => {
  const {input, end, taken} = typingField();
  input('a', 'insertText');
  input('a\u306b', 'insertCompositionText', true);
  input('a\u65e5\u672c', 'insertCompositionText', true);
  end();
  input('a\u65e5\u672c!', 'insertText');
  assert.deepEqual(taken(), [
    ['text', 'a'], ['compose', '\u306b'], ['compose', '\u65e5\u672c'], ['commit', '\u65e5\u672c'], ['text', '!'],
  ]);
});

test('named keys are left to the game and empty the field', () => {
  const {field, input, typing} = typingField();
  input('hello', 'insertText');
  assert.equal(typing.takes({type: 'keydown', keyCode: 13, key: 'Enter'}), false);
  assert.equal(field.value, '');
});

test('opening leaves the keyboard with the host and the first key reaching the body belongs to the game', () => {
  const sent = [];
  const part = localName => {
    const heard = new Map();
    return {
      localName, heard, style: {}, value: '',
      addEventListener: (type, act) => heard.set(type, [...heard.get(type) ?? [], act]),
      focus() { document.activeElement = this; },
      blur() { document.activeElement = document.body; },
    };
  };
  const body = part('body');
  const button = part('button');
  const canvas = Object.assign(part('canvas'), {after() {}});
  let focused = false;
  const document = Object.assign(part('document'), {
    body, hidden: false, activeElement: body, createElement: part, hasFocus: () => focused,
  });
  // From the element that has the keyboard up to the document.
  const press = (type, target = document.activeElement) => {
    let going = true;
    const event = {type, target, key: 'w', code: 'KeyW', preventDefault() {}, stopPropagation() { going = false; }};
    for (const at of [target, document]) if (going) for (const act of at.heard.get(type) ?? []) act(event);
    return sent.splice(0).map(call => call.slice(0, 4));
  };
  const context = {document, queueMicrotask: act => act()};
  pageScript.runInNewContext(context);
  const send = (...call) => sent.push(call);
  const typing = context.textField(canvas, send);
  context.forwardInput(canvas, typing, send, new AbortController().signal);
  assert.equal(document.activeElement, body);
  assert.deepEqual(sent, []);
  focused = true;
  assert.deepEqual(press('keydown'), [['focus', true], ['key', 'w', 'KeyW', true]]);
  assert.equal(document.activeElement, canvas);
  assert.deepEqual(press('keyup'), [['key', 'w', 'KeyW', false]]);
  canvas.blur();
  document.activeElement = body;
  const down = press('keydown');
  assert.deepEqual(down.at(-1), ['key', 'w', 'KeyW', true]);
  assert.equal(document.activeElement, canvas);
  assert.deepEqual(press('keyup'), [['key', 'w', 'KeyW', false]]);
  // A replacement canvas may use the frame's keyboard, but not take it from a TextBox.
  canvas.blur();
  context.focusPlayerCanvas(canvas);
  assert.equal(document.activeElement, canvas);
  typing.show([0, 0], true);
  context.focusPlayerCanvas(canvas);
  assert.equal(document.activeElement, typing.field);
  typing.show(null);
  assert.equal(document.activeElement, canvas);
  // An asynchronous change to a TextBox after switching to Chat must stay in the background.
  typing.show([0, 0], true);
  focused = false;
  typing.show(null);
  assert.equal(document.activeElement, body);
  // The page's own button keeps its keys.
  document.activeElement = button;
  assert.deepEqual(press('keydown').filter(([name]) => name === 'key'), []);
});

test('motors hold their level until the next call and rest while the page is hidden or the game has stopped', () => {
  const calls = [];
  let repeat;
  const listeners = {};
  const document = {hidden: false, addEventListener: (type, handler) => { listeners[type] = handler; }};
  const vibrationActuator = {
    effects: ['dual-rumble', 'trigger-rumble'],
    async playEffect(kind, {strongMagnitude, rightTrigger}) { calls.push([kind, strongMagnitude, rightTrigger]); },
    async reset() { calls.push(['reset']); },
  };
  const context = {
    document,
    navigator: {
      getGamepads: () => [null, {vibrationActuator}, {}],
      vibrate: pattern => calls.push(['device', pattern ? pattern.slice(0, 2).join() : 0]),
    },
    setInterval: handler => { repeat = handler; return 1; },
    clearInterval: () => { repeat = undefined; },
  };
  pageScript.runInNewContext(context);
  const ended = new AbortController();
  const haptics = context.playHaptics(ended.signal);
  const taken = () => calls.splice(0);
  haptics.turn(1, [1, 0, 0, 0]);
  assert.deepEqual(taken(), [], 'no game plays');
  haptics.start();
  haptics.turn(1, new Float32Array([0.5, 0, 0, 0]));
  haptics.turn(1, new Float32Array([0.501, 0, 0, 0]));
  haptics.turn(2, [1, 0, 0, 0]);
  assert.deepEqual(taken(), [['dual-rumble', 0.5, 0]]);
  repeat();
  haptics.turn(1, [0.5, 0, 0, 1]);
  assert.deepEqual(taken(), [['dual-rumble', 0.5, 0], ['trigger-rumble', 0.5, 1]]);
  document.hidden = true;
  listeners.visibilitychange();
  repeat();
  assert.deepEqual(taken(), [['reset']]);
  document.hidden = false;
  haptics.turn(null, [0.25, 0, 0, 0]);
  haptics.stop();
  assert.deepEqual(taken(), [['device', '10,30'], ['reset'], ['device', 0]]);
  assert.equal(repeat, undefined);
  haptics.turn(1, [1, 0, 0, 0]);
  assert.deepEqual(taken(), []);
});

test('WebKit keeps its canvas and never starts the player in a worker', () => {
  const start = vendor => {
    let workers = 0;
    let transfers = 0;
    const context = {
      navigator: {vendor}, Blob, AbortController, setTimeout: () => 0, clearTimeout() {},
      URL: {createObjectURL: () => 'blob:player', revokeObjectURL() {}},
      Worker: class { constructor() { workers++; } },
    };
    pageScript.runInNewContext(context);
    const canvas = {transferControlToOffscreen() { transfers++; }};
    const player = context.workerPlayer(canvas, {script: 'playerWorker();', audio: {}, on: {}});
    return {page: player === null, workers, transfers};
  };
  assert.deepEqual(start('Apple Computer, Inc.'), {page: true, workers: 0, transfers: 0});
  // The canvas moves only after the worker says it can draw.
  assert.deepEqual(start('Google Inc.'), {page: false, workers: 1, transfers: 0});
  assert.deepEqual(start(''), {page: false, workers: 1, transfers: 0});
});

test('a worker without the page\'s WebGPU hands the player back', async () => {
  const attempt = async (page, worker) => {
    const addresses = [];
    let transfers = 0;
    const context = {
      navigator: {vendor: 'Google Inc.', ...(page && {gpu: {}})}, Blob, AbortController, encodeURIComponent,
      setTimeout: () => 0, clearTimeout() {}, location: {search: ''}, origin: 'null',
      URL: {createObjectURL: () => 'blob:player', revokeObjectURL() {}},
      Worker: class {
        constructor(address) {
          addresses.push(address.slice(0, 5));
          const gpu = worker[addresses.length - 1];
          queueMicrotask(() => this.onmessage({data: {type: 'alive', supported: true, gpu}}));
        }
        postMessage() {}
        terminate() {}
      },
    };
    context.self = context;
    // The deployed page includes the worker's diagnostic formatter before page.js.
    workerScript.runInNewContext(context);
    pageScript.runInNewContext(context);
    // A refused transfer ends an attempt that got as far as drawing.
    const canvas = {transferControlToOffscreen() { transfers++; throw new Error('taken'); }};
    const notes = [];
    const on = {note(reason) { notes.push(reason.from); }};
    assert.equal(await context.backgroundPlayer(canvas, {script: 'playerWorker();', audio: {}, on}), null);
    assert.deepEqual(notes, ['start', 'start']);
    return {addresses, transfers};
  };
  assert.deepEqual(await attempt(true, [true, false]), {addresses: ['data:', 'blob:'], transfers: 1});
  assert.deepEqual(await attempt(true, [false, false]), {addresses: ['data:', 'blob:'], transfers: 0});
  assert.deepEqual(await attempt(false, [false, false]), {addresses: ['data:', 'blob:'], transfers: 2});
});

test('busy draws coalesce page callbacks and measure elapsed time at dispatch', async () => {
  const sent = [];
  let tick, now = 10;
  const context = { document: {}, performance: {now: () => now}, requestAnimationFrame(f) { tick = f; } };
  pageScript.runInNewContext(context);
  const ended = new AbortController();
  const first = Promise.withResolvers();
  context.scheduleFrames(time => {
    sent.push(time);
    return first.promise;
  }, ended.signal, assert.fail);
  tick(10);
  tick(14);
  tick(18);
  assert.deepEqual(sent, [10]);
  now = 25;
  first.resolve();
  await first.promise;
  assert.deepEqual(sent, [10, 25]);
  ended.abort();
  tick(26);
  assert.equal(sent.length, 2);
});

test('a graphics worker keeps one extra display request even across a burst of callbacks', async () => {
  const jobs = [];
  let frame, now = 10;
  const context = {document: {}, performance: {now: () => now}, requestAnimationFrame(f) { frame = f; }};
  pageScript.runInNewContext(context);
  const ended = new AbortController();
  context.scheduleFrames(time => {
    const job = Promise.withResolvers();
    jobs.push({time, ...job});
    return job.promise;
  }, ended.signal, assert.fail, true);
  for (now of [10, 14, 18, 22]) frame(now);
  assert.deepEqual(jobs.map(job => job.time), [10, 14]);
  now = 25;
  jobs[0].resolve();
  await settled();
  assert.deepEqual(jobs.map(job => job.time), [10, 14, 25]);
  ended.abort();
  jobs[1].resolve();
  jobs[2].resolve();
  await settled();
  assert.equal(jobs.length, 3);
});

test("a place is read once the pulse beats, since reading keeps the pulse from starting", async () => {
  const loads = [], pulses = [], late = [];
  const context = {
    self: {location: {protocol: 'blob:'}}, navigator: {}, Blob, URL, performance, queueMicrotask, clearTimeout() {},
    MessageChannel: class { port1 = {}; port2 = {postMessage() {}}; },
    Worker: class { constructor() { pulses.push(this); } postMessage() {} },
    setTimeout: (f, ms) => { late.push([f, ms]); },
    __wbg_init: async () => {}, SimulationWorker: {load: name => { loads.push(name); return {}; }, warm: () => { loads.push('warm'); }},
  };
  for (const answer of [pulse => pulse.onmessage({data: 0}), pulse => pulse.onerror({preventDefault() {}}), () => late.findLast(([, ms]) => ms === 2000)[0]()]) {
    loads.length = 0;
    context.navigator = {};
    workerScript.runInNewContext(context);
    const host = {postMessage() {}};
    context.simulationWorker(host);
    host.onmessage({data: {type: 'pulse', port: {postMessage() {}}}});
    host.onmessage({data: {type: 'load', bytes: new ArrayBuffer(1), name: 'city.rbxl'}});
    await settled();
    assert.deepEqual(loads, []);
    const waits = late.length;
    answer(pulses.at(-1));
    await settled();
    assert.deepEqual(loads, ['city.rbxl']);
    late[waits][0]();
    assert.deepEqual(loads, ['city.rbxl', 'warm'], 'the engine prepares for Play once the place is there');
  }
  assert.ok(late.some(([, ms]) => ms === 2000));
});

test('the script worker forwards both reflection flags on Play and canvas replacement', async () => {
  const calls = [];
  const simulation = {
    play(...args) { calls.push(['play', ...args]); return Uint8Array.of(1); },
    join(...args) { calls.push(['join', ...args]); return Uint8Array.of(2); },
    delay: () => 16,
  };
  const context = {
    self: {}, MessageChannel: class { port1 = {}; port2 = {}; },
    __wbg_init: async () => {}, SimulationWorker: {load: () => simulation},
    setTimeout() {}, clearTimeout() {},
  };
  workerScript.runInNewContext(context);
  const host = {postMessage() {}};
  context.simulationWorker(host);
  const tell = data => host.onmessage({data});
  tell({type: 'load', bytes: new ArrayBuffer(1), name: 'city.rbxl'});
  await settled();
  tell({type: 'play', epoch: 1, view: [600, 400], reflections: false, planar: true});
  tell({type: 'join', epoch: 2, reflections: true, planar: false});
  assert.deepEqual(calls, [['play', 600, 400, false, true], ['join', true, false]]);
});

test('shapes are made in turns until Play, and again once a mesh came', async () => {
  let turns = [], left = 3, made = 0, fresh = false;
  const simulation = {
    prepare: () => { made++; return --left > 0; }, assets: () => fresh,
    play: () => Uint8Array.of(1), stop() {}, delay: () => 16,
  };
  const context = {
    self: {location: {protocol: 'blob:'}, addEventListener() {}}, navigator: {}, performance, queueMicrotask,
    MessageChannel: class { port1 = {}; port2 = {postMessage() {}}; },
    setTimeout: (f, ms) => { if (ms === undefined) turns.push(f); return f; },
    clearTimeout: f => { turns = turns.filter(turn => turn !== f); },
    __wbg_init: async () => {}, SimulationWorker: {load: () => simulation, warm() {}},
  };
  workerScript.runInNewContext(context);
  const host = {postMessage() {}};
  context.simulationWorker(host);
  const tell = data => host.onmessage({data});
  const turn = () => { for (const f of turns.splice(0)) f(); };
  tell({type: 'load', bytes: new ArrayBuffer(1), name: 'city.rbxl'});
  await settled();
  assert.equal(made, 0);
  turn();
  assert.equal(made, 1, 'one slice a turn');
  for (let i = 0; i < 5; i++) turn();
  assert.equal(made, 3);
  const asset = () => tell({type: 'addAssets', count: 1, bytes: new ArrayBuffer(1)});
  asset();
  turn();
  assert.equal(made, 3, 'nothing new to make');
  (fresh = true, left = 9);
  asset();
  asset();
  turn();
  assert.equal(made, 4, 'two arrivals start one round');
  tell({type: 'play', epoch: 1, view: [600, 400]});
  turn();
  assert.equal(made, 4, 'Play ends it');
});

test('a recording is told once a second how many server steps were left out, and nothing if none were', async () => {
  let now = 0, step, made = 0, leftOut = 0, cleared = 0;
  const measures = [], sent = [];
  const simulation = {
    play: () => Uint8Array.of(1), stop() {}, resume() {}, delay: () => 16, missing() {}, tick() { made++; },
    steps_made: () => made, steps_left_out: () => leftOut,
  };
  const context = {
    self: {location: {protocol: 'blob:'}, addEventListener() {}}, navigator: {}, MessageChannel: class { port1 = {}; port2 = {postMessage() {}}; },
    __wbg_init: async () => {}, SimulationWorker: {load: () => simulation},
    setTimeout(f) { step = f; }, clearTimeout() {}, queueMicrotask,
    performance: {
      now: () => now,
      measure: (name, {start, end, detail}) => measures.push([name, start, end, {...detail}]),
      clearMeasures: () => { cleared++; },
    },
  };
  workerScript.runInNewContext(context);
  const host = {postMessage: message => sent.push(message.type)};
  context.simulationWorker(host);
  const tell = data => host.onmessage({data});
  tell({type: 'load', bytes: new ArrayBuffer(1), name: 'city.rbxl'});
  await settled();
  tell({type: 'play', epoch: 1, view: [600, 400]});
  const run = (steps, ms) => { for (let i = 0; i < steps; i++) { now += ms; step(); } };
  run(100, 20);
  assert.deepEqual(measures, []);
  leftOut += 30.2;
  run(10, 100);
  leftOut += 2;
  run(50, 20);
  assert.deepEqual(measures.map(([name]) => name), ['server steps: 30 left out, 50 made', 'server steps: 2 left out, 14 made']);
  assert.ok(measures.every(([, start, end]) => end - start >= 1000 && end - start <= 1100));
  // (the time a stopped game stood still is no second of it)
  tell({type: 'stop'});
  leftOut += 5;
  now += 60_000;
  tell({type: 'play', epoch: 2, view: [600, 400]});
  run(60, 20);
  assert.equal(measures.length, 2);
  assert.equal(cleared, 2);
  assert.deepEqual(sent.filter(type => type !== 'audio'), ['loaded', 'pose', 'pose']);
});

test('a scripts\' worker that was stopped before it heard so leaves out all the time since', async () => {
  let now = 1000, step;
  const stood = [];
  const simulation = {play: () => Uint8Array.of(1), resume() {}, delay: () => 16, missing() {}, tick() {}, steps_made: () => 0, steps_left_out: () => 0};
  const context = {
    self: {location: {protocol: 'blob:'}, addEventListener() {}}, navigator: {}, MessageChannel: class { port1 = {}; port2 = {postMessage() {}}; },
    __wbg_init: async () => {}, SimulationWorker: {load: () => simulation, stand_still: (on, already) => stood.push([on, already])},
    setTimeout(f) { step = f; }, clearTimeout() {}, queueMicrotask, performance: {timeOrigin: 0, now: () => now},
  };
  workerScript.runInNewContext(context);
  const host = {postMessage() {}};
  context.simulationWorker(host);
  const tell = data => host.onmessage({data});
  tell({type: 'load', bytes: new ArrayBuffer(1), name: 'city.rbxl'});
  await settled();
  tell({type: 'play', epoch: 1, view: [600, 400]});
  // The page says so at 2000, the worker makes a step until 2100 and hears of it at 152 s.
  now = 2100;
  step();
  now = 152_100;
  tell({type: 'still', on: true, at: 2000});
  assert.deepEqual(stood, [[true, 150]]);
});

/** What a bridge finds in its thread. `clock.tick()` is one second of it. */
function bridgeScope(Worker) {
  const clock = {tick() {}};
  class MessageChannel {
    port1 = {close() {}};
    port2 = {postMessage: data => this.port1.onmessage({data})};
  }
  const context = {
    Worker, Blob, URL, MessageChannel, self: {location: {protocol: 'blob:'}}, window: {}, setTimeout, queueMicrotask, performance,
    setInterval(f) { clock.tick = f; },
    clearInterval() { clock.tick = () => {}; },
  };
  workerScript.runInNewContext(context);
  return {context, clock};
}
/** The scripts' worker answers its first message, unless it is dead. */
const beat = message => { if (message.type === 'pulse') message.port.postMessage(0); };

test('preview ignores late poses after restart and draws once for each completed client frame', async () => {
  let worker;
  const sent = [], shown = [];
  class Worker {
    constructor() { worker = this; }
    postMessage(message) {
      beat(message);
      sent.push(message);
    }
    deliver(data) { this.onmessage({data}); }
  }
  const {context} = bridgeScope(Worker);
  const player = {
    load() {}, stop() {}, controls: () => new Uint8Array(1), view: () => [600, 400],
    surface_reflections: () => true, planar_reflections: () => true,
    present(bytes) { shown.push(bytes[0]); return true; },
  };
  const bridge = context.simulationBridge(player, {}, false, 'worker', {stopAll() {}}, ({type}) => assert.equal(type, 'frame'));
  const load = bridge.load({bytes: new ArrayBuffer(1), name: 'city.rbxl'});
  await settled();
  assert.deepEqual(sent.map(m => m.type), ['pulse', 'load']);
  worker.deliver({type: 'loaded'});
  await load;
  const pose = (epoch, id, initial = false) => worker.deliver({type: 'pose', epoch, initial, bytes: Uint8Array.of(id)});
  const first = bridge.play({});
  pose(1, 1, true);
  bridge.drawn();
  await first;
  const next = bridge.play({restart: true});
  pose(1, 2);
  pose(2, 3, true);
  bridge.drawn();
  await next;
  const draw = bridge.frame(104);
  assert.equal(bridge.frame(106), false);
  pose(2, 4);
  assert.equal(await draw, true);
  const interrupted = bridge.frame(109);
  bridge.stop();
  pose(2, 5);
  assert.deepEqual(shown, [1, 3, 4]);
  assert.equal(await interrupted, false);
  assert.deepEqual(sent.filter(m => m.type === 'frame').map(m => m.dt.toFixed(4)), ['0.0167', '0.0050']);
  assert.deepEqual(sent.filter(m => m.type === 'play').map(m => m.view), [[600, 400], [600, 400]]);
});

// A game in Play whose scripts run in a worker of their own, with all that is told to anybody.
async function playedBridge(clock) {
  let worker;
  const sent = [], told = [], held = [];
  class Worker {
    constructor() { worker = this; }
    postMessage(message) {
      beat(message);
      sent.push(message);
    }
    terminate() {}
  }
  const {context} = bridgeScope(Worker);
  if (clock) context.performance = clock;
  const canvas = name => {
    const calls = [];
    return {
      calls, name,
      load: (...of) => { calls.push(['load', of[0], of[1].length]); },
      add_assets: (count, bytes) => calls.push(['assets', count, bytes.length]),
      set_quality: level => calls.push(['quality', level]),
      rejoin: () => calls.push(['rejoin']),
      controls: () => Uint8Array.of(7),
      present: (bytes, initial) => { calls.push(['pose', bytes[0], initial]); return true; },
      release() {}, stop() {}, steer() {}, view: () => [600, 400],
      surface_reflections: () => true, planar_reflections: () => true,
    };
  };
  const first = canvas('first');
  const audio = {stopAll: () => held.push('stopAll'), hold: on => held.push(on)};
  const bridge = context.simulationBridge(first, {}, false, 'worker', audio, data => told.push(data));
  const load = bridge.load({bytes: new ArrayBuffer(1), name: 'city.rbxl'});
  await settled();
  const pose = (id, initial = false, epoch = sent.findLast(m => m.epoch).epoch) =>
    worker.onmessage({data: {type: 'pose', epoch, initial, bytes: Uint8Array.of(id)}});
  const ready = async () => {
    worker.onmessage({data: {type: 'loaded'}});
    await load;
  };
  const play = async () => {
    const playing = bridge.play({});
    pose(1, true);
    bridge.drawn();
    await playing;
    const step = bridge.frame(1000);
    pose(1);
    await step;
  };
  const types = () => sent.splice(0).map(({type, on}) => (type === 'still' ? [type, on] : type)).flat();
  const given = {place: {name: 'city.rbxl', bytes: new Blob(['ab'])}, assets: [{count: 3, bytes: new Blob(['cde'])}]};
  return {bridge, canvas, first, sent, told, held, pose, ready, play, types, given};
}

test('a page draw sends its own input once without calling back into the drawing player', async () => {
  const {bridge, ready, play, first, pose, sent} = await playedBridge();
  assert.equal(bridge.duringDraw(1000, assert.fail), undefined);
  await ready();
  await play();
  first.controls = assert.fail;
  sent.length = 0;
  assert.equal(bridge.duringDraw(1000, assert.fail), undefined);
  const send = bridge.duringDraw(1010, assert.fail);
  assert.equal(sent.length, 0);
  assert.equal(send(Uint8Array.of(37)), true);
  assert.equal(bridge.frame(1011), false);
  assert.equal(bridge.duringDraw(1012, assert.fail), undefined);
  pose(2);
  first.controls = () => Uint8Array.of(11);
  const next = bridge.frame(1024);
  pose(3);
  assert.equal(await next, true);
  assert.deepEqual(sent.map(m => [m.type, m.dt, m.bytes[0]]), [['frame', 0.01, 37], ['frame', 0.014, 11]]);
  assert.deepEqual(first.calls.filter(([name]) => name === 'pose').map(call => call[1]), [1, 1, 2, 3]);
  bridge.visible({on: false});
  assert.equal(bridge.duringDraw(1034, assert.fail), undefined);
  bridge.visible({on: true});
  bridge.stop();
  assert.equal(bridge.duringDraw(1044, assert.fail), undefined);
  bridge.destroy();
});

test('a failed input packet reports the error only after the page finishes drawing', async () => {
  const {bridge, ready, play, sent} = await playedBridge();
  await ready();
  await play();
  sent.length = 0;
  const errors = [];
  const send = bridge.duringDraw(1010, error => errors.push(error.message));
  assert.equal(send('input packing failed'), false);
  assert.deepEqual(errors, []);
  await Promise.resolve();
  assert.deepEqual(errors, ['input packing failed']);
  assert.deepEqual(sent, []);
  bridge.destroy();
});

test('the next pose starts on the previous answer, with fresh input and one elapsed interval', async () => {
  let now = 1, key = 0;
  const {bridge, ready, play, first, pose, sent} = await playedBridge({timeOrigin: 0, now: () => now});
  await ready();
  await play();
  first.controls = () => Uint8Array.of(key);
  sent.length = 0;
  const drawing = bridge.frame(1010, true);
  const waiting = bridge.frame(1014, true);
  assert.equal(bridge.frame(1018, true), false);
  assert.equal(sent.length, 1);
  key = 42;
  now = 7;
  pose(2);
  assert.equal(await drawing, true);
  assert.deepEqual(sent.map(m => [m.type, m.dt, m.bytes[0]]), [['frame', 0.01, 0], ['frame', 0.01, 42]]);
  pose(3);
  assert.equal(await waiting, true);
  assert.deepEqual(first.calls.filter(([name]) => name === 'pose').map(call => call[1]), [1, 1, 2, 3]);
  bridge.destroy();
});

test('a refresh held by the GPU resumes once with fresh input and the actual elapsed time', async () => {
  for (const overlap of [false, true]) {
    let now = 4, key = 0, full = !overlap;
    const {bridge, ready, play, first, sent, pose} = await playedBridge({timeOrigin: 0, now: () => now});
    await ready();
    await play();
    first.controls = () => full ? new Uint8Array() : Uint8Array.of(key);
    let retry;
    first.wait_for_queue = wake => {
      retry = wake;
      return full;
    };
    sent.length = 0;
    if (overlap) {
      const drawing = bridge.frame(1005, true);
      const next = bridge.frame(1010, true);
      full = true;
      now = 6;
      pose(2);
      assert.equal(await drawing, true);
      sent.length = 0;
      await resume(next, 0.013);
    } else {
      await resume(bridge.frame(1010, true), 0.018);
    }
    async function resume(waiting, elapsed) {
      retry();
      await Promise.resolve();
      assert.equal(sent.length, 0);
      key = 42;
      full = false;
      now = 12;
      retry();
      retry();
      assert.equal(sent.length, 0);
      await Promise.resolve();
      assert.deepEqual(sent.map(m => [m.type, m.dt, m.bytes[0]]), [['frame', elapsed, 42]]);
      pose(3);
      assert.equal(await waiting, true);
      assert.equal(await bridge.frame(1017, true), false);
      const follow = bridge.frame(1020, true);
      pose(4);
      assert.equal(await follow, true);
      assert.equal(sent.at(-1).dt, 0.002);
    }
    bridge.destroy();
  }
});

test('only the latest visible request for the current game can resume on GPU completion', async () => {
  for (const end of ['hide', 'loss', 'stop', 'destroy', 'refresh', 'error']) {
    const {bridge, ready, play, first, sent, pose} = await playedBridge();
    await ready();
    await play();
    first.controls = () => new Uint8Array();
    let retry;
    first.wait_for_queue = wake => {
      retry = wake;
      return true;
    };
    sent.length = 0;
    const blocked = bridge.frame(1010, true);
    assert.ok(blocked);
    first.controls = () => Uint8Array.of(8);
    if (end === 'hide') {
      bridge.visible({on: false});
      bridge.visible({on: true});
    }
    if (end === 'loss') bridge.leave(() => {});
    if (end === 'stop') bridge.stop();
    if (end === 'destroy') bridge.destroy();
    if (end === 'refresh') {
      const next = bridge.frame(1016, true);
      pose(3);
      assert.equal(await next, true);
      assert.equal(sent.at(-1).dt, 0.016);
    }
    if (end === 'error') first.controls = () => { throw new Error('cannot prepare input'); };
    retry();
    if (end === 'error') await assert.rejects(blocked, /cannot prepare input/);
    else assert.equal(await blocked, false);
    assert.equal(sent.filter(m => m.type === 'frame').length, end === 'refresh' ? 1 : 0);
    if (end !== 'destroy') bridge.destroy();
  }
});

test('no queued pose escapes a slow GPU, a hidden player, canvas loss, stop or shutdown', async () => {
  for (const end of ['gpu', 'hide', 'loss', 'stop', 'destroy']) {
    const {bridge, ready, play, first, sent, pose} = await playedBridge();
    await ready();
    await play();
    sent.length = 0;
    const drawing = bridge.frame(1010, true);
    const waiting = bridge.frame(1015, true);
    const epoch = sent.at(-1).epoch;
    if (end === 'gpu') first.controls = () => new Uint8Array();
    if (end === 'hide') {
      bridge.visible({on: false});
      bridge.visible({on: true});
    }
    if (end === 'loss') bridge.leave(() => {});
    if (end === 'stop') bridge.stop();
    if (end === 'destroy') bridge.destroy();
    pose(2, false, epoch);
    assert.equal(await drawing, end === 'hide' || end === 'gpu');
    assert.equal(await waiting, false);
    assert.equal(sent.filter(m => m.type === 'frame').length, 1);
    if (end !== 'destroy') bridge.destroy();
  }
});

test('a game whose canvas is lost stands still and is shown whole on the next one', async () => {
  const {bridge, canvas, first, sent, told, held, pose, ready, play, types, given} = await playedBridge();
  await ready();
  bridge.quality({level: 9});
  first.surface_reflections = () => false;
  await play();
  const start = sent.find(message => message.type === 'play');
  assert.deepEqual([start.reflections, start.planar], [false, true]);
  types();
  told.length = held.length = 0;
  const cut = bridge.frame(1016);
  const epoch = sent.at(-1).epoch;
  types();
  let ended = 0;
  assert.equal(bridge.leave(() => ended++), true);
  assert.equal(ended, 1);
  assert.equal(await cut, false);
  // A pose for the last canvas comes too late, and looking away and back starts nothing.
  pose(2, false, epoch);
  bridge.visible({on: false});
  bridge.visible({on: true});
  await bridge.addAssets({count: 1, bytes: new ArrayBuffer(1)});
  assert.deepEqual(types(), ['still', true, 'addAssets']);
  assert.deepEqual(held, [true]);
  const holds = () => told.filter(({type}) => type === 'hold').map(({on}) => on);
  assert.deepEqual(holds(), [true]);

  const next = canvas('next');
  next.planar_reflections = () => false;
  const shown = bridge.rejoin(next, given);
  await settled();
  await settled();
  assert.deepEqual([sent.at(-1).reflections, sent.at(-1).planar], [true, false]);
  assert.deepEqual(next.calls, [['load', 'city.rbxl', 2], ['assets', 3, 3], ['quality', 9], ['rejoin']]);
  const joined = sent.at(-1).epoch;
  assert.ok(joined > epoch);
  assert.deepEqual(types(), ['join']);
  pose(3, true, joined);
  // Until the picture is complete the game is only looked at. It takes no step and no input.
  const look = bridge.frame(5000);
  assert.equal(sent.at(-1).type, 'picture');
  pose(4);
  assert.equal(await look, true);
  assert.deepEqual(held, [true]);
  // Its first picture keeps the graphics side busy, and the game waits for that too.
  bridge.drawn();
  const {controls} = next;
  next.controls = () => new Uint8Array();
  types();
  assert.equal(bridge.frame(6000), false);
  assert.deepEqual(types(), []);
  assert.deepEqual(held, [true]);
  next.controls = controls;
  // The clocks go on with the first step, and that is as long as one picture, not as the wait.
  bridge.frame(9000);
  await shown;
  assert.deepEqual(held, [true, false]);
  assert.deepEqual(holds(), [true, false]);
  assert.equal(sent.at(-1).type, 'frame');
  assert.equal(sent.at(-1).dt.toFixed(4), '0.0167');
  assert.deepEqual(next.calls.slice(4), [['pose', 3, true], ['pose', 4, false]]);
  assert.deepEqual(first.calls.at(-1), ['pose', 1, false]);
  bridge.destroy();
});

test('a canvas that is lost while it takes over a waiting game leaves it waiting for another', async () => {
  const {bridge, canvas, held, sent, pose, ready, play, given} = await playedBridge();
  await ready();
  await play();
  held.length = 0;
  assert.equal(bridge.leave(() => {}), true);
  const second = canvas('second'), third = canvas('third');
  const lost = bridge.rejoin(second, given);
  await settled();
  await settled();
  const {epoch} = sent.at(-1);
  assert.equal(bridge.leave(() => {}), true);
  const shown = bridge.rejoin(third, given);
  await settled();
  await settled();
  pose(5, true, epoch);
  assert.ok(![...second.calls, ...third.calls].some(([call]) => call === 'pose'), 'the picture was for the lost canvas');
  pose(6, true);
  assert.deepEqual(third.calls.at(-1), ['pose', 6, true]);
  assert.deepEqual(held, [true]);
  bridge.drawn();
  bridge.frame(6016);
  await Promise.all([lost, shown]);
  assert.deepEqual(held, [true, false]);
  bridge.destroy();
});

test('a game cannot wait while it loads, nor after its player failed to end', async () => {
  const loading = await playedBridge();
  assert.equal(loading.bridge.leave(() => {}), false);
  loading.bridge.destroy();
  const broken = await playedBridge();
  await broken.ready();
  await broken.play();
  assert.equal(broken.bridge.leave(() => { throw new Error('no device'); }), false);
  broken.bridge.destroy();
});

// A bridge for a place with parallel Actors, and what its simulations were sent.
function parallelBridge(crew, alive = true, post = assert.fail, reads = () => true) {
  const workers = [];
  class Worker {
    sent = [];
    constructor() { workers.push(this); }
    postMessage(message, given) {
      if (alive) beat(message);
      this.sent.push(message);
      if (message.type === 'load') this.given = given;
    }
    terminate() { this.ended = true; }
  }
  const {context, clock} = bridgeScope(Worker);
  const player = {load: () => reads(workers), add_assets() {}, view: () => [600, 400], stop() {}, surface_reflections: () => true, planar_reflections: () => true};
  const bridge = context.simulationBridge(player, 'module', false, 'worker', {stopAll() {}}, post, undefined, crew);
  return {bridge, workers, clock};
}
const place = () => ({bytes: new ArrayBuffer(1), name: 'city.rbxl'});
const settled = () => new Promise(resolve => setImmediate(resolve));

test('crew startup and live worker failures reach the page through the worker error event', async () => {
  const reported = [], warned = [];
  const compiling = new Error('compile'), serving = new Error('serve'), joining = new Error('init');
  let closed = false;
  const context = {
    self: {reportError: error => reported.push(error), close() { closed = true; }},
    console: {warn: (_, error) => warned.push(error)},
    __wbg_init: async () => {},
    serve_actors() { throw serving; },
  };
  workerScript.runInNewContext(context);
  context.compilePlayer = async () => { throw compiling; };
  context.crewWorker();
  await context.self.onmessage({data: {wasm: {}}});
  await context.self.onmessage({data: {memory: {}}});
  assert.deepEqual(reported, [compiling, serving]);
  assert.equal(closed, false);
  // No jobs belong to a helper whose module never initialized.
  context.__wbg_init = async () => { throw joining; };
  await context.self.onmessage({data: {memory: {}}});
  assert.deepEqual(warned, [joining]);
  assert.deepEqual(reported, [compiling, serving]);
  assert.equal(closed, true);
});

test('the simulation owns its port before the first parallel phase asks for helpers', async () => {
  const workers = [], lost = [], shared = {module: {}, memory: {}};
  class Worker {
    constructor(url, {name}) { this.name = name; workers.push(this); }
    postMessage(data) {
      this.input = data;
      if (data.wasm) queueMicrotask(() => this.onmessage({data: shared}));
    }
    terminate() { this.ended = true; }
  }
  const channel = new MessageChannel();
  const context = {
    Worker, URL, Blob, navigator: {hardwareConcurrency: 4},
    MessageChannel: class { constructor() { return channel; } },
    classicGlue: () => 'glue', crewWorkerScript: () => 'script',
  };
  pageScript.runInNewContext(context);
  const crew = await context.openCrew(async () => new Blob([new Uint32Array([0])]), event => lost.push(event));
  assert.equal(crew.port, channel.port1);
  assert.deepEqual(workers.map(w => w.name), ['preview-simulation']);
  const simulation = workers[0];
  simulation.onmessage({data: 'parallel'});
  assert.equal(simulation.onmessage, null, 'later phases reuse the helpers');
  assert.equal(workers.length, simulation.input.hands + 1);
  assert.equal(workers[1].input, shared);
  const error = {preventDefault() {}};
  workers[1].onerror(error);
  assert.deepEqual(lost, [error], 'the page hears a crash even if the simulation is blocked');
  crew.stop();
  assert.ok(workers.every(w => w.ended));
  channel.port1.close();
  channel.port2.close();
});

test('a place with parallel Actors runs in the crew, with assets that came while it opened', async () => {
  const answer = Promise.withResolvers();
  const {bridge, workers} = parallelBridge(() => answer.promise);
  const load = bridge.load(place());
  const added = bridge.addAssets({count: 1, bytes: new ArrayBuffer(1)});
  await settled();
  const port = {sent: [], postMessage(message) {
    beat(message);
    this.sent.push(message);
  }};
  answer.resolve(port);
  await added;
  assert.deepEqual(port.sent.map(m => m.type), ['pulse', 'load', 'addAssets']);
  // The crew has a module of its own.
  assert.equal(port.sent[1].module, undefined);
  port.onmessage({data: {type: 'loaded'}});
  await load;
  assert.deepEqual(workers.map(({ended}) => ended), [true], 'the worker that began to read the place ends for the crew');
});

test('without a crew the same place runs in the one simulation worker', async () => {
  for (const crew of [null, async () => null]) {
    const {bridge, workers} = parallelBridge(crew);
    const load = bridge.load(place());
    await settled();
    const running = workers.filter(({ended}) => !ended);
    assert.equal(running.length, 1);
    assert.equal(running[0].sent[1].module, 'module');
    running[0].onmessage({data: {type: 'loaded'}});
    await load;
  }
});

test('runtime demand keeps the game live and transfers the same inputs only on a fresh Play', async () => {
  const told = [], sent = [];
  const port = {postMessage(message) { beat(message); sent.push(message); }};
  let available = false;
  const {bridge, workers} = parallelBridge(async () => available ? port : null, true, data => told.push(data), () => false);
  const loading = bridge.load(place());
  await settled();
  const worker = workers[0];
  worker.onmessage({data: {type: 'loaded'}});
  await loading;
  const play = async restart => {
    const done = bridge.play({restart});
    bridge.drawn();
    await done;
  };
  await play(false);
  worker.onmessage({data: {type: 'parallel'}});
  assert.equal(told.at(-1).type, 'parallel');
  assert.equal(worker.ended, undefined);
  const input = {place: {name: 'city.rbxl', bytes: new Blob(['city']), assetReplies: true}, assets: [{count: 1, bytes: new Blob(['mesh'])}]};
  assert.equal(await bridge.useCrew(input), false);
  assert.equal(worker.ended, undefined, 'a cache miss keeps the serial worker');
  await play(true);
  bridge.stop();
  available = true;
  const upgrade = bridge.useCrew(input);
  await settled();
  assert.equal(worker.ended, true);
  port.onmessage({data: {type: 'loaded'}});
  assert.equal(await upgrade, true);
  await play(false);
  assert.deepEqual(sent.map(m => m.type), ['pulse', 'load', 'still', 'addAssets', 'play']);
  assert.equal(sent[1].name, input.place.name);
  assert.equal(sent[1].assetReplies, true);
  assert.equal(new TextDecoder().decode(sent[1].bytes), 'city');
  assert.equal(new TextDecoder().decode(sent[3].bytes), 'mesh');
  bridge.destroy();
});

test("the scripts' worker comes up while the player reads the place, gets the same bytes, and ends if the player cannot read them", async () => {
  let during;
  const {bridge, workers} = parallelBridge(null, true, assert.fail, workers => {
    during = workers.map(({sent}) => sent.length);
    return false;
  });
  const file = place();
  const load = bridge.load(file);
  await settled();
  assert.deepEqual(during, [0], 'the worker starts first, and nothing is copied for it');
  assert.deepEqual(workers[0].sent.map(({type}) => type), ['pulse', 'load']);
  assert.deepEqual([...workers[0].given], [file.bytes], 'the bytes are handed over');
  workers[0].onmessage({data: {type: 'loaded'}});
  await load;
  const broken = parallelBridge(null, true, assert.fail, () => { throw 'This place cannot be read.'; });
  await assert.rejects(broken.bridge.load(place()), reason => reason === 'This place cannot be read.');
  assert.equal(broken.workers[0].ended, true);
});

test("a scripts' worker that ends while the place loads is noticed, and its player can be given up", async () => {
  const silent = new Promise(() => {});
  for (const [crew, alive, seconds] of [[null, true, 8], [null, false, 60], [() => silent, true, 60]]) {
    const said = [];
    const {bridge, clock} = parallelBridge(crew, alive, data => said.push(data));
    const load = bridge.load(place());
    await settled();
    for (let second = 1; second < seconds; second++) clock.tick();
    assert.ok(said.every(({type}) => type === 'frame'));
    assert.ok(said.length >= Math.floor((seconds - 1) / 2), 'the page hears that the place still loads');
    clock.tick();
    assert.equal(said.at(-1).type, 'fault');
    bridge.destroy();
    await load;
  }
});

test('the renderer accepts audio reports while its canvas is still opening', async () => {
  const self = {postMessage() {}, addEventListener() {}};
  const context = {self, navigator: {}, performance};
  workerScript.runInNewContext(context);
  context.playerWorker('');
  const report = {seq: 0, at: 0, running: true, durations: [], loops: [], finished: [], voices: [], decoded: [], graph: null};
  await self.onmessage({data: {type: 'audio', report}});
});

test('the graphics, not the next display refresh, start the picture that waits for them', async () => {
  const heard = [];
  let hooks;
  const self = {postMessage() {}, addEventListener() {}, location: {protocol: 'blob:'}};
  const context = {
    self, navigator: {}, performance, queueMicrotask, setInterval: () => 0, clearInterval() {},
    __wbg_init: async () => {}, SimulationWorker: {stand_still() {}},
    WorkerPreview: {async open(canvas, page) {
      hooks = page;
      return {apart_done() { heard.push('done'); }, refreshed(at) { heard.push(at); }};
    }},
  };
  workerScript.runInNewContext(context);
  Object.assign(context, {compilePlayer: async () => ({}), decodeWorkers() {}, pipelinesAhead() {}, installDepthFilters() {}, hearPanics() {}});
  context.playerWorker('');
  await self.onmessage({data: {type: 'start', id: 1, canvas: {addEventListener() {}}}});
  // Once for the scene and once for its canvas, with no word from the page.
  for (let i = 0; i < 2; i++) {
    hooks.apartDone();
    assert.equal(heard.length, i, 'the player is still inside its own call');
    await settled();
    assert.equal(heard.length, i + 1);
  }
  self.onmessage({data: {type: 'refresh', at: 16.7}});
  assert.deepEqual(heard, ['done', 'done', 16.7]);
  self.onmessage({data: {type: 'visible', on: false}});
  hooks.apartDone();
  await settled();
  assert.equal(heard.length, 3, 'a hidden page draws nothing');
});

test('software WebGL keeps simulation in the renderer while hardware can run separately', () => {
  const {sharedSimulation} = preview();
  assert.ok(sharedSimulation('webgl2', 'ANGLE (SwiftShader Device)', false));
  assert.ok(sharedSimulation('webgl2', '', true));
  assert.equal(sharedSimulation('webgl2', 'Adreno', false), false);
  assert.equal(sharedSimulation('webgpu', 'SwiftShader', true), false);
});

test('the shared player reuses the document on initial play and restart', async () => {
  class Worker { constructor() { assert.fail('Unexpected second simulation'); } }
  const context = {Worker, Blob, URL, self: {location: {protocol: 'blob:'}}};
  workerScript.runInNewContext(context);
  for (const [script, shared] of [[null, false], ['worker', true]]) {
    const calls = [];
    const player = {
      load(name) { calls.push(name); },
      play(restart) { calls.push(restart); },
      stop() { calls.push('stop'); },
    };
    const bridge = context.simulationBridge(player, {}, false, script, {stopAll() {}}, assert.fail);
    await bridge.load({bytes: new ArrayBuffer(1), name: 'harbor.rbxl', shared});
    for (const restart of [false, true]) {
      const playing = bridge.play({restart});
      bridge.drawn();
      await playing;
    }
    bridge.stop();
    assert.deepEqual(calls, ['harbor.rbxl', false, true, 'stop']);
  }
});

// Plays touches into the page's input and lists what the player is sent.
function touchInput() {
  const page = new EventTarget();
  const document = Object.assign(new EventTarget(), {hidden: false, activeElement: null});
  const window = Object.assign(page, {screen: {orientation: new EventTarget()}});
  // What passes the page's own listeners reaches the player as the mouse.
  const mouse = [];
  function point(event) {
    Object.defineProperty(event, 'target', {value: canvas});
    event.stopPropagation = () => { event.stopped = true; };
    window.dispatchEvent(event);
    if (!event.stopped) mouse.push(event.type);
  }
  const canvas = {focus() {}, getBoundingClientRect: () => ({left: 10, top: 20}), dispatchEvent: point};
  class PointerEvent extends Event {
    constructor(type, {pointerType, pointerId}) { super(type); Object.assign(this, {pointerType, pointerId}); }
  }
  const pen = (type, pointerId = 9) => point(new PointerEvent(type, {pointerType: 'pen', pointerId}));
  const context = {ArrayBuffer, URL, TextDecoder, PointerEvent, setTimeout, window, self: window, document, navigator: {}};
  pageScript.runInNewContext(context);
  const sent = [];
  context.forwardTouches(canvas, (...finger) => sent.push(finger), new AbortController().signal);
  const down = new Map();
  function take() {
    return JSON.parse(JSON.stringify(sent.splice(0)));
  }
  function act(type, id, x = 0, y = 0, target = canvas) {
    const finger = {identifier: id, clientX: x + 10, clientY: y + 20, force: 0, target};
    if (type === 'touchend' || type === 'touchcancel') down.delete(id);
    else down.set(id, finger);
    const event = Object.assign(new Event(type), {touches: [...down.values()], changedTouches: [finger]});
    Object.defineProperty(event, 'target', {value: target});
    window.dispatchEvent(event);
    return take();
  }
  return {act, take, down, window, document, pen, mouse};
}

test('each finger keeps to itself, and only the first is the mouse as well', () => {
  const {act} = touchInput();
  assert.deepEqual(act('touchstart', 1, 5, 6), [[1, 0, 5, 6, 0, true]]);
  assert.deepEqual(act('touchstart', 2, 50, 60), [[2, 0, 50, 60, 0, false]]);
  assert.deepEqual(act('touchmove', 2, 51, 60), [[2, 1, 51, 60, 0, false]]);
  assert.deepEqual(act('touchend', 2, 51, 60), [[2, 2, 51, 60, 0, false]]);
  assert.deepEqual(act('touchmove', 1, 5, 9), [[1, 1, 5, 9, 0, true]]);
  assert.deepEqual(act('touchend', 1, 5, 9), [[1, 2, 5, 9, 0, true]]);
  assert.deepEqual(act('touchend', 7, 1, 1), [], 'a finger that never touched the game');
  assert.deepEqual(act('touchstart', 8, 1, 1, {}), [], 'a finger on something else');
});

test('a touch the system takes over ends that finger alone, where it was', () => {
  const {act} = touchInput();
  act('touchstart', 1, 5, 60);
  act('touchstart', 2, 70, 60);
  assert.deepEqual(act('touchcancel', 1, 0, 0), [[1, 3, 5, 60, 0, true]]);
  assert.deepEqual(act('touchmove', 2, 71, 60), [[2, 1, 71, 60, 0, false]]);
  assert.deepEqual(act('touchstart', 3, 5, 6), [[3, 0, 5, 6, 0, true]]);
});

test('every finger is let go when the page loses the screen, until it lands again', () => {
  const ways = {
    'another window or a call': ({window}) => window.dispatchEvent(new Event('blur')),
    'a page that goes away': ({window}) => window.dispatchEvent(new Event('pagehide')),
    'a turned phone': ({window}) => window.dispatchEvent(new Event('orientationchange')),
    'a turned screen': ({window}) => window.screen.orientation.dispatchEvent(new Event('change')),
    'a hidden page': ({document}) => {
      document.hidden = true;
      document.dispatchEvent(new Event('visibilitychange'));
    },
  };
  for (const [name, happen] of Object.entries(ways)) {
    const page = touchInput();
    page.act('touchstart', 1, 5, 60);
    page.act('touchstart', 2, 70, 60);
    page.take();
    happen(page);
    assert.deepEqual(page.take(), [[1, 3, 5, 60, 0, true], [2, 3, 70, 60, 0, false]], name);
    assert.deepEqual(page.act('touchmove', 1, 6, 60), [], name);
    assert.deepEqual(page.act('touchend', 1, 6, 60), [], name);
    assert.deepEqual(page.act('touchstart', 1, 7, 60), [[1, 0, 7, 60, 0, true]], name);
  }
});

test('a finger whose end the browser lost is let go when the next one lands', () => {
  const {act, down} = touchInput();
  act('touchstart', 1, 5, 60);
  down.delete(1);
  assert.deepEqual(act('touchstart', 2, 8, 9), [[1, 3, 5, 60, 0, true], [2, 0, 8, 9, 0, true]]);
  assert.deepEqual(act('touchstart', 2, 1, 2), [[2, 3, 8, 9, 0, true], [2, 0, 1, 2, 0, true]], 'a used identifier');
});

test('a pen that touches like a finger is a finger alone', async () => {
  const {act, pen, mouse} = touchInput();
  pen('pointermove');
  for (const id of [1, 2]) {
    pen('pointerdown');
    assert.deepEqual(act('touchstart', id, 5, 6), [[id, 0, 5, 6, 0, true]]);
    await pause(5);
    pen('pointermove');
    assert.deepEqual(act('touchmove', id, 7, 6), [[id, 1, 7, 6, 0, true]]);
    pen('pointerup');
    assert.deepEqual(act('touchend', id, 7, 6), [[id, 2, 7, 6, 0, true]]);
  }
  assert.deepEqual(mouse, ['pointermove'], 'only its hover is the mouse');
});

test('a pen without touch events is the mouse', async () => {
  const {take, pen, mouse} = touchInput();
  pen('pointerdown');
  pen('pointerup');
  await pause(5);
  pen('pointerdown');
  await pause(5);
  pen('pointermove');
  pen('pointerup');
  assert.deepEqual(mouse, ['pointerdown', 'pointerup', 'pointerdown', 'pointermove', 'pointerup']);
  assert.deepEqual(take(), []);
});

test('every worker script brings along the functions it calls', () => {
  const pages = ['worker', 'page', 'preview'].map(name => readFileSync(new URL(`../web/preview/${name}.js`, import.meta.url), 'utf8'));
  const context = {location: {origin: 'https://studio.test', hash: '', href: 'https://studio.test/'}, document: {getElementById: () => null, querySelector: () => ({}), referrer: ''}, window: {parent: {}}, ArrayBuffer, URL, TextDecoder};
  new vm.Script(pages.join('\n').replaceAll('import.meta.url', 'location.href')).runInNewContext(context);
  const names = pages.flatMap(page => [...page.matchAll(/^(?:async )?function (\w+)/gm)].map(([, name]) => name));
  assert.ok(names.includes('relayedAudio'));
  for (const build of ['simulationWorkerScript', 'crewWorkerScript', 'playerWorkerScript']) {
    // The player's worker carries the simulation's script as text. That one is checked by itself.
    const code = context[build]('').replace(JSON.stringify(context.simulationWorkerScript('')), '').replace(/^\s*\/\/.*$/gm, '');
    const missing = names.filter(name => new RegExp(`(?<![.\\w'"])${name}\\(`).test(code) && !new RegExp(`^(?:async )?function ${name}\\(`, 'm').test(code));
    assert.deepEqual(missing, [], build);
    // A data: worker cannot read the page's device-memory estimate.
    // Both the drawing worker and a separate script host can run Play.
    for (const deviceMemory of [undefined, '8', 0, -1, NaN, Infinity, 0.5, 8]) {
      context.navigator = {deviceMemory};
      const worker = context[build]('');
      const relay = worker.split('\n').find(line => line.startsWith('self.__rswDeviceGiB'));
      const self = {};
      if (relay) new vm.Script(relay).runInNewContext({self});
      assert.equal(self.__rswDeviceGiB, Number.isFinite(deviceMemory) && deviceMemory > 0 ? deviceMemory : undefined, build);
    }
    delete context.navigator;
  }
  // A stack names the script by its last line, instead of by a data: URL that holds all of it.
  for (const [build, name] of [['simulationWorkerScript', 'simulation'], ['playerWorkerScript', 'player']]) {
    assert.equal(context[build]('').split('\n').at(-1), `//# sourceURL=preview-${name}.js`);
  }
});

test('a controller button pressed and let go between two frames is heard, on any thread', () => {
  const page = {};
  page.self = page;
  new vm.Script(readFileSync(new URL('../web/preview/worker.js', import.meta.url), 'utf8') + '\nstates = gamepadStates();').runInNewContext(page);
  const pad = (pressed, x = 0) => [{axes: [x], buttons: [{pressed}]}];
  const heard = () => { const [{axes, buttons}] = page.__rswGamepads(); return [buttons[0].pressed, axes[0]]; };
  assert.equal(page.__rswGamepads().length, 0);
  for (const state of [pad(false), pad(true), pad(false), pad(false, 0.5), pad(false, 1)]) page.states(state);
  assert.deepEqual([heard(), heard(), heard(), heard()], [[false, 0], [true, 0], [false, 1], [false, 1]]);
});

const ahead = globals => {
  const source = readFileSync(new URL('../web/preview/worker.js', import.meta.url), 'utf8');
  const page = {setTimeout, Error, ...globals};
  page.self = page;
  new vm.Script(source + '\npipelinesAhead();').runInNewContext(page);
  return Object.assign(page.__rswAhead, {nextCanvas: () => page.pipelinesAhead()});
};

test('a WebGPU pipeline compiles beside the picture and its draws wait or stay out', async () => {
  const calls = [];
  const waiting = [];
  class GPUDevice {
    createRenderPipeline(descriptor) { calls.push('blocking ' + descriptor.label); return {made: descriptor.label}; }
    createRenderPipelineAsync(descriptor) {
      const compiled = Promise.withResolvers();
      waiting.push(() => compiled.resolve({made: descriptor.label}));
      return compiled.promise;
    }
    createComputePipeline(descriptor) { calls.push('blocking ' + descriptor.label); return {made: descriptor.label}; }
    createComputePipelineAsync() { return Promise.withResolvers().promise; }
  }
  class GPUComputePassEncoder {
    setPipeline(pipeline) { calls.push('compute ' + pipeline.made); }
  }
  class GPURenderPassEncoder {
    setPipeline(pipeline) { calls.push('use ' + pipeline.made); }
    draw() { calls.push('draw'); }
    drawIndexed() { calls.push('draw'); }
  }
  const page = ahead({GPUDevice, GPURenderPassEncoder, GPUComputePassEncoder});
  const device = new GPUDevice();
  const make = (label, soft) => {
    assert.ok(page.begin(soft));
    assert.ok(!page.begin(!soft), 'one inside another belongs to the outer one');
    const pipeline = device.createRenderPipeline({label});
    page.end();
    return pipeline;
  };
  const draw = pipeline => {
    const pass = new GPURenderPassEncoder();
    pass.setPipeline(pipeline);
    pass.draw();
    pass.setPipeline({made: 'other'});
    pass.drawIndexed();
    return calls.splice(0);
  };
  const glass = make('glass', true);
  const early = page.asked();
  const shadow = make('shadow', false);
  assert.deepEqual(calls, []);
  assert.deepEqual(draw(glass), ['use other', 'draw']);
  assert.equal(page.skipped(), 1);
  assert.deepEqual(draw(shadow), ['blocking shadow', 'use shadow', 'draw', 'use other', 'draw']);
  assert.ok(!page.ready(early));
  waiting[0]();
  await pause(1);
  assert.ok(page.ready(early));
  assert.ok(!page.ready(page.asked()));
  waiting[1]();
  await pause(1);
  assert.ok(page.ready(page.asked()));
  assert.deepEqual(draw(glass), ['use glass', 'draw', 'use other', 'draw']);
  assert.equal(page.skipped(), 1);
  // What is computed is kept, so a compute pass waits even where draws would stay out.
  page.begin(true);
  const skinning = device.createComputePipeline({label: 'skinning'});
  page.end();
  assert.deepEqual(calls, []);
  new GPUComputePassEncoder().setPipeline(skinning);
  assert.deepEqual(calls.splice(0), ['blocking skinning', 'compute skinning']);
  assert.deepEqual([...page.blocking()], ['shadow', 'skinning']);
  assert.deepEqual(device.createRenderPipeline({label: 'plain'}), {made: 'plain'});
  assert.deepEqual([...page.blocking()], ['shadow', 'skinning', 'plain']);
  page.nextCanvas();
  assert.deepEqual([...page.blocking()], []);
});

function fakeWebGl2(calls, linked, extension) {
  return class WebGL2RenderingContext {
    LINK_STATUS = 0x8B82;
    getExtension() { return extension; }
    isProgram() { return true; }
    linkProgram() { calls.push('link'); }
    createProgram() { return {}; }
    createShader() { return {}; }
    getShaderParameter() { calls.push('ask'); return true; }
    getShaderInfoLog() { return ''; }
    getProgramInfoLog() { return 'bad shader'; }
    getProgramParameter(program, name) {
      if (name === 0x91B1) return linked.has(program);
      calls.push('ask');
      return program !== linked.failing;
    }
    isContextLost() { return false; }
    useProgram(program) { calls.push(['use', program]); }
    getUniformBlockIndex(_, name) { return 'block ' + name; }
    uniformBlockBinding(_, block, slot) { calls.push([block, slot]); }
    getUniformLocation(_, name) { return 'place ' + name; }
    uniform1i(place, value) { calls.push([place, value]); }
    uniform1ui(place, value) { calls.push([place, value]); }
    uniform4fv(place, ...values) { calls.push([place, ...values]); }
    drawArrays() { calls.push('draw'); }
    drawElements() { calls.push('draw'); }
    drawArraysInstanced() { calls.push('draw'); }
    drawElementsInstanced() { calls.push('draw'); }
  };
}

test('a WebGL2 program is asked about only once it has compiled', () => {
  const calls = [];
  const linked = new Set();
  const WebGL2RenderingContext = fakeWebGl2(calls, linked, {});
  const page = ahead({WebGL2RenderingContext});
  const gl = new WebGL2RenderingContext();
  // As the engine makes a program and draws with it.
  const make = soft => {
    page.begin(soft);
    const made = [0, 1].map(() => {
      const program = gl.createProgram();
      assert.equal(gl.getShaderParameter({}, 0), true);
      assert.equal(gl.getProgramParameter(program, gl.LINK_STATUS), true);
      gl.useProgram(program);
      gl.uniformBlockBinding(program, gl.getUniformBlockIndex(program, 'globals'), 3);
      const place = gl.getUniformLocation(program, 'first');
      gl.uniform1i(gl.getUniformLocation(program, 'map'), 2);
      return {program, place};
    });
    page.end();
    return made[0];
  };
  const draw = ({program, place}) => {
    gl.useProgram(program);
    gl.uniform1ui(place, 7);
    gl.drawArrays();
    return calls.splice(0);
  };
  const set = program => ['ask', ['use', program], ['block globals', 3], ['place map', 2]];
  const glass = make(true);
  assert.deepEqual(calls, []);
  assert.ok(!page.ready(page.asked()));
  assert.deepEqual(draw(glass), [[null, 7]]);
  assert.equal(page.skipped(), 1);
  const plain = {program: gl.createProgram(), place: 'place first'};
  assert.deepEqual(draw(plain), [['use', plain.program], ['place first', 7], 'draw']);
  linked.add(glass.program);
  assert.deepEqual(draw(glass), [...set(glass.program), ['use', glass.program], ['place first', 7], 'draw']);
  const shadow = make(false);
  assert.deepEqual(draw(shadow), [...set(shadow.program), ['use', shadow.program], ['place first', 7], 'draw']);
  assert.equal(page.skipped(), 1);
  gl.uniform4fv(shadow.place, [1], 0, 4);
  assert.deepEqual(calls.splice(0), [['place first', [1], 0, 4]]);
  const broken = make(false);
  linked.failing = broken.program;
  assert.equal(page.fault(), '');
  const owed = make(false);
  draw(broken);
  assert.match(page.fault(), /bad shader/);
  // The next canvas starts without the fault of this one, and waits for none of its programs.
  assert.ok(!page.ready(page.asked()));
  page.nextCanvas();
  assert.equal(page.fault(), '');
  assert.ok(page.ready(page.asked()));
  linked.add(linked.failing = owed.program);
  assert.ok(page.ready(page.asked()));
  assert.equal(page.fault(), '');
});

test('without a word on progress, WebGL2 programs are made as ever', () => {
  const calls = [];
  const WebGL2RenderingContext = fakeWebGl2(calls, new Set(), null);
  const page = ahead({WebGL2RenderingContext});
  const gl = new WebGL2RenderingContext();
  page.begin(true);
  const program = gl.createProgram();
  gl.linkProgram(program);
  assert.ok(gl.getProgramParameter(program, gl.LINK_STATUS));
  page.end();
  gl.useProgram(program);
  gl.drawArrays();
  assert.deepEqual(calls, ['link', 'ask', ['use', program], 'draw']);
  assert.ok(page.ready(page.asked()));
});

function decoding() {
  const page = preview();
  const started = [];
  const timers = new Set();
  page.setTimeout = callback => { timers.add(callback); return callback; };
  page.clearTimeout = callback => timers.delete(callback);
  function idle() {
    for (const callback of [...timers]) {
      timers.delete(callback);
      callback();
    }
  }
  page.WebAssembly = {Module: class {}};
  page.Blob = Blob;
  page.URL = {createObjectURL: () => 'blob:x', revokeObjectURL() {}};
  page.Worker = class {
    jobs = [];
    constructor() { started.push(this); }
    postMessage(data) { if (data.id) this.jobs.push(data.id); }
    terminate() { this.ended = true; }
    answer(reply) { this.onmessage({data: {id: this.jobs.shift(), ...reply}}); }
  };
  const open = (size = 1) => page.decodeWorkers(new page.WebAssembly.Module(), 'glue', size);
  const ask = () => page.window.__rswOffload(1, new page.Uint8Array(4), 0);
  page.Uint8Array = vm.runInContext('Uint8Array', page);
  return {page, started, open, ask, idle};
}

test('a decode worker that a job broke is replaced, and a pool where none works ends', async () => {
  const {page, started, open, ask} = decoding();
  const pool = open();
  const good = ask();
  started[0].answer({result: new page.Uint8Array(2)});
  assert.equal((await good).length, 2);
  const [deadly, behind] = [ask(), ask()];
  started[0].answer({error: null});
  await assert.rejects(deadly, /Decode worker failed/);
  await assert.rejects(behind, /Decode worker stopped/);
  assert.equal(started[0].ended, true);
  const next = ask();
  assert.equal(started.length, 2);
  started[1].answer({error: 'no picture'});
  assert.equal(await next, 'no picture');
  pool.stop();

  open();
  const first = ask();
  started[2].answer({error: null});
  await assert.rejects(first, /Decode worker failed/);
  assert.equal(page.window.__rswOffload, undefined);
});

test('posting a surface transfers only its owned frames and frees a failed slot', async () => {
  const {page, started, open, ask, idle} = decoding();
  const pool = open(2);
  const first = ask();
  const worker = started[0];
  worker.answer({result: new page.Uint8Array(1)});
  await first;
  const saved = new Uint8Array([1, 2, 3]);
  const shared = new Uint8Array(new SharedArrayBuffer(8));
  const copy = saved.slice();
  const command = new page.Uint8Array(4);
  worker.postMessage = (data, transfer) => {
    assert.equal(data.frames[0], copy);
    assert.equal(data.frames[1], shared);
    assert.equal(transfer.length, 2);
    assert.equal(transfer[0], command.buffer);
    assert.equal(transfer[1], copy.buffer);
    throw new Error('post failed');
  };
  await assert.rejects(page.window.__rswOffload(14, command, 256, [copy, shared]), /post failed/);
  assert.equal(saved.length, 3);
  idle();
  assert.equal(worker.ended, true);
  pool.stop();
});

test('decode workers rest only after all jobs finish and start again on demand', async () => {
  const {page, started, open, ask, idle} = decoding();
  const pool = open(2);
  const [first, last] = [ask(), ask()];
  const reply = {result: new page.Uint8Array(1)};
  started[0].answer(reply);
  await first;
  idle();
  assert.ok(started.every(worker => !worker.ended));
  started[1].answer(reply);
  await last;
  const more = ask();
  idle();
  assert.equal(started.length, 2);
  assert.ok(started.every(worker => !worker.ended));
  started.find(worker => worker.jobs.length).answer(reply);
  await more;
  idle();
  assert.ok(started.every(worker => worker.ended));
  const next = ask();
  assert.equal(started.length, 3);
  started[2].answer(reply);
  await next;
  pool.stop();
  assert.equal(started[2].ended, true);
  assert.equal(page.window.__rswOffload, undefined);
});

async function openingPlayer() {
  const context = preview();
  const replies = [], starts = [];
  const called = Promise.withResolvers(), first = Promise.withResolvers();
  let on, deliver;
  const port = {
    addEventListener(type, listener) { assert.equal(type, 'message'); deliver = listener; },
    postMessage(data) { replies.push(data); },
  };
  const initial = {
    load() {},
    play(restart) {
      starts.push(['original', restart]);
      called.resolve();
      return first.promise;
    },
    destroy() { first.resolve(); },
    stop() { first.resolve(); },
  };
  Object.assign(context, {
    Blob, performance, setInterval, clearInterval, crossOriginIsolated: false,
    navigator: {}, matchMedia: () => ({matches: false}), hearPanics() {},
    backgroundPlayer(_, options) { on = options.on; return initial; },
    framePlayer() {
      return {
        load() {},
        play(restart) { starts.push(['replacement', restart]); },
        stop() {}, destroy() {},
      };
    },
  });
  Object.assign(context.window, {
    addEventListener() {},
    __rswAudio: {setMuted() {}, close() {}, stopAll() {}},
  });
  Object.assign(context.document, {
    hasFocus: () => false, addEventListener() {}, removeEventListener() {},
  });
  vm.runInContext('canvas = {cloneNode() { return this; }, replaceWith() {}}', context);
  await context.boot(null, {port});
  assert.deepEqual(replies.map(r => r.type), ['ready']);
  const send = (type, data) => deliver({data: {channel: replies[0].channel, type, ...data}});
  await send('load', {name: 'entry.rbxlx', bytes: new TextEncoder().encode('<roblox />').buffer});
  assert.deepEqual(replies.map(r => r.type), ['ready', 'loaded']);
  return {replies, starts, send, called: called.promise, first, on};
}

test('reopening during Play starts the new game once and acknowledges it once', async () => {
  const {send, called, on, starts, replies} = await openingPlayer();
  const playing = send('play');
  await called;
  await Promise.all([on.gpuLost({}), playing]);
  assert.deepEqual(starts, [['original', false], ['replacement', false]]);
  assert.deepEqual(replies.map(r => r.type).filter(t => t !== 'output'),
    ['ready', 'loaded', 'reopening', 'playing']);
  await send('restart');
  assert.deepEqual(starts.at(-1), ['replacement', true]);
  assert.equal(replies.filter(r => r.type === 'playing').length, 2);
});

test('a stop while the first picture is pending supersedes its Play reply', async () => {
  const {send, called, replies} = await openingPlayer();
  const playing = send('play');
  await called;
  await Promise.all([send('stop'), playing]);
  assert.deepEqual(replies.map(r => r.type), ['ready', 'loaded', 'stopped']);
});

test('replacing only the canvas keeps an acknowledged game and its active start', async () => {
  const {send, called, first, on, starts, replies} = await openingPlayer();
  const playing = send('play');
  await called;
  await on.gpuLost({}, async () => { first.resolve(); });
  await playing;
  await on.gpuLost({}, async () => {});
  assert.deepEqual(starts, [['original', false]]);
  assert.deepEqual(replies.map(r => r.type).filter(t => t !== 'output'), ['ready', 'loaded', 'playing']);
});

test('recovery after Play has started announces the replacement even without a pending request', async () => {
  const {send, first, on, starts, replies} = await openingPlayer();
  first.resolve();
  await send('play');
  await on.gpuLost({});
  assert.deepEqual(starts, [['original', false], ['replacement', false]]);
  assert.deepEqual(replies.map(r => r.type).filter(t => t !== 'output'),
    ['ready', 'loaded', 'playing', 'reopening', 'playing']);
});

test('restarting while the first picture is pending only reports the replacement', async () => {
  const {send, called, first, starts, replies} = await openingPlayer();
  const playing = send('play');
  await called;
  const restart = send('restart');
  first.resolve();
  await Promise.all([playing, restart]);
  assert.deepEqual(starts, [['original', false], ['original', true]]);
  assert.deepEqual(replies.map(r => r.type), ['ready', 'loaded', 'playing']);
});
