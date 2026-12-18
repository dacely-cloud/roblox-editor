// Check the web-specific physics budget without building or launching a game.
// Run with node checks/nexa-preview/gravity.mjs and the wasm32-unknown-unknown target.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';

const core = await readFile(new URL('../../crates/roblox-editor-core/src/mech.rs', import.meta.url), 'utf8');
const throttle = fileURLToPath(new URL('../../crates/roblox-editor-physics/src/throttle.rs', import.meta.url));
// Import the actual limits, avoiding the renderer and the rest of the application.
const limits = core.match(/^pub const (?:THROTTLED_)?MAX_PHYSICS_STEPS: usize = [0-9]+;/gm);
assert.equal(limits?.length, 2);
const source = `
extern crate self as roblox_editor_core;
pub mod mech { ${limits.join('\n')} }
#[path = ${JSON.stringify(throttle)}]
pub mod throttle;
#[no_mangle]
pub extern "C" fn budget(cost_ms: f32) -> u32 {
    let mut t = throttle::Throttle::default();
    for _ in 0..16 {
        t.record_full_frame(cost_ms);
        t.adapt(1000.0 / 60.0, 0);
    }
    t.max_world_steps() as u32
}
`;
const dir = await mkdtemp(join(tmpdir(), 'roblox-editor-gravity-'));
try {
  const binary = join(dir, 'budget.wasm');
  execFileSync('rustc', ['--edition=2021', '--target=wasm32-unknown-unknown',
    '--crate-type=cdylib', '-O', '-', '-o', binary], {input: source, cwd: dir});
  const {instance} = await WebAssembly.instantiate(await readFile(binary));
  const {budget} = instance.exports;
  // Both workloads fit the normal web physics budget, including the old
  // 5 ms transition where the browser dropped to four ticks per display frame.
  for (const ms of [2, 6]) {
    assert.equal(budget(ms), 12, `Normal world tick budget at ${ms} ms physics cost`);
  }
  assert.equal(budget(60), 4, 'Heavy adaptive throttle still bounds work');
  console.log('WASM catch-up budget supports 240 Hz at 20–240 FPS under normal load.');
} finally {
  await rm(dir, {recursive: true, force: true});
}
