import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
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
  for (const invalid of [null, new Uint8Array(bytes), new ArrayBuffer(0), new ArrayBuffer(32 * 1024 * 1024 + 1)]) {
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
  assert.ok(accepted(envelope(xml, Array.from({length:128}, (_, i) => BigInt(i+1)))));
  assert.ok(accepted(packet));
  for (let i = 0; i < packet.byteLength; i++) assert.ok(!accepted(packet.slice(0, i)));
  const extra = new Uint8Array(packet.byteLength + 1);
  extra.set(new Uint8Array(packet));
  assert.ok(!accepted(extra.buffer));
  for (const ids of [[], [0n], [1n, 1n], [1n << 63n], Array.from({length:129}, (_, i) => BigInt(i+1))]) {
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
  header.setUint32(40, 128 * 1024 * 1024 + 1, true);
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
test('the isolated player returns a private port only to its blob creator', () => {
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
});
