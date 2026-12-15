import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import vm from 'node:vm';

const script = new vm.Script(readFileSync(new URL('../web/preview/preview.js', import.meta.url), 'utf8'));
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
