// The Parallel Luau table: frame p50/p99, start time and memory per workload
// and Actor count. Build the example first, natively and/or for wasm:
//   cargo build --release -p roblox-editor-engine --example actor_bench
//   cargo rustc --profile release-web --target wasm32-unknown-unknown \
//     -p roblox-editor-engine --example actor_bench -- -Clink-arg=--max-memory=4294967296
//   wasm-bindgen --target nodejs --out-dir DIR --out-name bench …/actor_bench.wasm
// node checks/actors/run.mjs [--frames 200] [--kinds heavy,idle] [--actors 1,64] BUILD...
// A BUILD is the native program or DIR. Several builds of one workload must
// print the same digest: they ran the same simulation (exit status 1 if not).
import { execFileSync } from 'node:child_process';
import { statSync } from 'node:fs';
import { resolve } from 'node:path';

const options = { frames: '200', kinds: 'idle,light,timers,messages,heavy,skewed', actors: '1,16,64,256,1000' };
const builds = [];
for (let i = 2; i < process.argv.length; i++) {
  const name = process.argv[i].replace(/^--/, '');
  if (name !== process.argv[i]) {
    if (!(name in options)) throw new Error(`unknown option --${name}`);
    options[name] = process.argv[++i];
  } else builds.push(resolve(name));
}
if (!builds.length) throw new Error('no build given');

// Each run has its own process, so its memory is its own.
const inNode = `const m = await import(process.argv[1]);
console.log((m.default ?? m).bench(process.argv[2], +process.argv[3], +process.argv[4]));`;
function run(build, kind, actors) {
  const args = [kind, actors, options.frames];
  const text = statSync(build).isDirectory()
    ? execFileSync(process.execPath, ['--input-type=module', '-e', inNode, `${build}/bench.js`, ...args])
    : execFileSync(build, args);
  return JSON.parse(text.toString().trim().split('\n').at(-1));
}

console.log('| workload | Actors | build | start ms | p50 ms | p99 ms | memory MB | digest |\n|---|---|---|---|---|---|---|---|');
for (const kind of options.kinds.split(',')) {
  for (const actors of options.actors.split(',')) {
    const digests = new Set();
    for (const build of builds) {
      const r = run(build, kind, actors);
      digests.add(r.digest);
      console.log(`| ${kind} | ${actors} | ${build.split('/').at(-1)} | ${r.start_ms} | ${r.p50_ms} | ${r.p99_ms} | ${r.mem_mb} | ${r.digest} |`);
    }
    if (digests.size > 1) {
      console.log(`${kind} ${actors}: the builds' digests differ`);
      process.exitCode = 1;
    }
  }
}
