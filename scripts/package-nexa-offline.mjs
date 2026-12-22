// Run after build-nexa-preview.sh. The output is served as binary data, never
// as HTML by Chat. Its digest and exact sizes are pinned by the importing app.
import {createHash} from 'node:crypto';
import {readFileSync, writeFileSync} from 'node:fs';
import {gzipSync} from 'node:zlib';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const read = path => readFileSync(resolve(root, path), 'utf8');
// isolated.js finds the glue's end by this line and hands the glue to the player's workers.
const [glue, ...host] = ['dist/preview/player.js', 'dist/preview/preview.js', 'web/preview/isolated.js']
  .map(path => read(path).replaceAll('\r\n', '\n'));
const script = glue + '\n//# player-glue-end\n' + host.join('\n');
const css = read('dist/preview/preview.css');
if (/<\/script/i.test(script) || /<\/style/i.test(css) ||
    !glue.includes('async function __wbg_init(') || !glue.includes('export function decode_asset(') ||
    !glue.includes('export class Preview {') || !glue.includes('export class WorkerPreview {') || glue.includes('//# player-glue-end') ||
    /^import\b/m.test(glue)) {
  throw new Error('Review the generated player module before embedding it.');
}
const hash = createHash('sha256').update(script).digest('base64');
const policy = "default-src 'none'; base-uri 'none'; form-action 'none'; connect-src 'none'; " +
  "style-src 'unsafe-inline'; script-src 'wasm-unsafe-eval' 'sha256-" + hash + "'; worker-src blob: data:";
const html = Buffer.from(`<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy}">
<meta name="referrer" content="no-referrer"><title>Roblox preview</title>
<style>${css}</style></head><body>
<canvas id="preview_canvas" aria-label="Roblox playtest" tabindex="0"></canvas>
<output role="status">Starting preview…</output>
<script type="module">${script}</script></body></html>`);
const wasm = readFileSync(resolve(root, 'dist/preview/player_bg.wasm'));
if (html.length > 2 * 1024 * 1024 || wasm.length > 128 * 1024 * 1024 || wasm.readUInt32LE() !== 0x6d736100)
  throw new Error('Invalid preview payload');
const documentBytes = gzipSync(html);
const payload = Buffer.concat([documentBytes, gzipSync(wasm, {level: 6})]);
if (payload.length > 64 * 1024 * 1024) throw new Error('Player exceeds the offline budget');
const sha256 = createHash('sha256').update(payload).digest('hex');
writeFileSync(resolve(root, 'dist/preview.bin'), payload);
// Chat fetches the build for Actors by itself, and serves the same document at
// an address of its own where the browser can isolate it.
const crew = readFileSync(resolve(root, 'dist/crew.bin'));
console.log(JSON.stringify({sha256, bytes: payload.length, html: documentBytes.length,
  crew: {sha256: createHash('sha256').update(crew).digest('hex'), bytes: crew.length}}));
