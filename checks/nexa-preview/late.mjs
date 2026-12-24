// PREVIEW_GPU=webgpu node checks/nexa-preview/check.mjs checks/nexa-preview/late.rbxlx
// Everything drawn with a pipeline of its own appears for the first time while the game
// runs. Once the loading screen is gone no pipeline may be made the usual way: the browser
// compiles that in its graphics process, and the page and the game stand still meanwhile.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {setTimeout as pause} from 'node:timers/promises';

/**
 * Evaluated in a worker before its code. Notes every pipeline and shader. A worker has no
 * GPUDevice before its code runs, so this waits for pipelinesAhead (web/preview/worker.js) to
 * put its __rswAhead there, just before it wraps the device: what it asks of the browser is noted.
 */
export const watchPipelines = `Object.defineProperty(self, '__rswAhead', {configurable: true, set(ahead) {
  Object.defineProperty(self, '__rswAhead', {value: ahead, configurable: true, writable: true});
  const made = self.madePipelines = [];
  const clock = () => performance.timeOrigin + performance.now();
  const names = new WeakMap();
  const named = (pipeline, entry) => { names.set(pipeline, entry); return pipeline; };
  const device = GPUDevice.prototype;
  for (const kind of ['createRenderPipeline', 'createComputePipeline', 'createShaderModule']) {
    const make = device[kind];
    device[kind] = function (descriptor) {
      const entry = {kind, label: descriptor.label ?? '', at: clock(), size: descriptor.code?.length};
      made.push(entry);
      return named(make.call(this, descriptor), entry);
    };
    const later = device[kind + 'Async'];
    if (later) device[kind + 'Async'] = async function (descriptor) {
      const entry = {kind: kind + 'Async', label: descriptor.label ?? '', at: clock()};
      made.push(entry);
      const pipeline = await later.call(this, descriptor);
      entry.ready = clock();
      return named(pipeline, entry);
    };
  }
  // A slow software GPU falls behind until the page itself waits for it. So every frame
  // waits for the GPU here. Which pipelines are made, and how, stays the same.
  let queue;
  const {submit} = GPUQueue.prototype;
  GPUQueue.prototype.submit = function (commands) { queue = this; return submit.call(this, commands); };
  const frame = self.requestAnimationFrame;
  self.requestAnimationFrame = draw => frame.call(self, async () => {
    await queue?.onSubmittedWorkDone();
    draw(performance.now());
  });
  for (const pass of [GPURenderPassEncoder, GPUComputePassEncoder]) {
    const {setPipeline} = pass.prototype;
    pass.prototype.setPipeline = function (pipeline) {
      const entry = names.get(pipeline);
      if (entry && !entry.used) entry.used = clock();
      return setPipeline.call(this, pipeline);
    };
  }
}}); 0`;

// Still made for the first picture of another quality level (`ahead::wait` in render.rs).
const known = ['terrain-low', 'fs_decal_low_enc', 'fs_decal_low_shadowed_enc'];
const synchronous = ({kind, label}) => /Pipeline$/.test(kind) && !known.includes(label);

/** Shows everything step by step and prints what was made for it. LATE_OUT keeps the whole table in a file. */
export async function checkLate({evaluate, command, beside, resize}) {
  await evaluate("window.steps = []; window.addEventListener('message', ({data}) => { for (const [, text] of data?.lines ?? []) { const name = /LATE (.*?)(?:  |$)/.exec(text)?.[1]; if (name) steps.push([performance.timeOrigin + performance.now(), name]); } }); 1");
  await command('play', 'playing');
  const shown = await evaluate('performance.timeOrigin + performance.now()');
  const step = (name) => evaluate(`steps.push([performance.timeOrigin + performance.now(), ${JSON.stringify(name)}])`);
  let late;
  let row;
  // (a place that never finishes still says what it had made)
  try {
    for (const until = Date.now() + 600_000; !await evaluate("steps.some(([, name]) => name === 'done')"); await pause(500)) {
      assert.ok(Date.now() < until, 'The place must show everything');
    }
    for (const level of [1, 8, 14, 21]) {
      await step('quality ' + level);
      await evaluate(`window.setQuality(${level})`);
      await pause(8000);
    }
    await step('another size');
    await resize(300, 170);
    await pause(8000);
  } finally {
    const steps = await evaluate('steps');
    const made = await beside('self.madePipelines');
    assert.ok(made?.some(({kind}) => kind === 'createRenderPipelineAsync'), 'The pipelines must be watched');
    // (a script's line reaches the page a little after the picture it changed)
    const during = at => steps.findLast(([from]) => from <= at + 300)?.[1] ?? (at < shown ? 'loading' : 'playing');
    row = entry => [((entry.at - shown) / 1000).toFixed(2).padStart(8), during(entry.at).padEnd(22), entry.kind.padEnd(27),
      entry.label.padEnd(34), entry.ready ? 'ready ' + Math.round(entry.ready - entry.at) + ' ms' : '',
      entry.used ? 'first used ' + ((entry.used - shown) / 1000).toFixed(2) : entry.kind === 'createShaderModule' ? (entry.size >> 10) + ' KiB' : 'never used'].join(' ');
    late = made.filter(entry => entry.at > shown);
    if (process.env.LATE_OUT) await writeFile(process.env.LATE_OUT, made.map(row).join('\n') + '\n');
    const count = (list, kind) => list.filter(entry => entry.kind === kind).length;
    for (const kind of new Set(made.map(entry => entry.kind))) {
      console.log(kind + ':', count(made, kind) - count(late, kind), 'while loading,', count(late, kind), 'later');
    }
    console.log('Steps:', steps.map(([at, name]) => ((at - shown) / 1000).toFixed(1) + ' ' + name).join(', '));
  }
  const faults = await evaluate("window.output.filter(([level, text]) => level === 'error' || text.includes('NOT SHOWN')).map(([, text]) => text)");
  assert.deepEqual(faults, [], 'The place must run without an error');
  console.log('Known to hold the browser at another quality level:', late.filter(({kind, label}) => kind === 'createRenderPipeline' && known.includes(label)).map(({label}) => label).join(', ') || 'none');
  assert.deepEqual(late.filter(synchronous).map(row), [], 'No pipeline may be made the usual way while the game runs');
  console.log('Everything appeared without another pipeline that holds the browser.');
}
