// node scripts/package-nexa-crew.mjs BINDINGS OUTPUT
// One file for page.js openCrew: the length of the glue, the glue, the module.
import {readFileSync, writeFileSync} from 'node:fs';
import {pack} from './website-file.mjs';

const [bindings, output] = process.argv.slice(2);
const glue = readFileSync(`${bindings}/crew.js`, 'utf8');
const wasm = readFileSync(`${bindings}/crew_bg.wasm`);
if (!glue.includes('async function __wbg_init(') || !glue.includes('export class SimulationWorker {') ||
    !glue.includes('export function serve_actors(') || !glue.includes('export function expect_actor_workers(') ||
    !glue.includes('shared:true') || /^import\b/m.test(glue)) {
  throw new Error('Review the generated crew module before packing it.');
}
const text = Buffer.from(glue);
const length = Buffer.alloc(4);
length.writeUInt32LE(text.length);
writeFileSync(output, pack(Buffer.concat([length, text, wasm])));
