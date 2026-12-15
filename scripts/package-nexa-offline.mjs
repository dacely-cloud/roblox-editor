// Run after build-nexa-preview.sh. The output is served as binary data, never
// as HTML by Chat. Its digest and exact sizes are pinned by the importing app.
import {createHash} from 'node:crypto';
import {readFileSync, writeFileSync} from 'node:fs';
import {gzipSync} from 'node:zlib';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const read = path => readFileSync(resolve(root, path), 'utf8');
const script = ['dist/preview/player.js', 'dist/preview/preview.js', 'web/preview/isolated.js']
  .map(read).join('\n').replaceAll('\r\n', '\n');
const css = read('dist/preview/preview.css');
if (/<\/script/i.test(script) || /<\/style/i.test(css) ||
    !script.includes('async function __wbg_init(') || !script.includes('export class Preview {')) {
  throw new Error('Review the generated player module before embedding it.');
}
const hash = createHash('sha256').update(script).digest('base64');
const policy = "default-src 'none'; base-uri 'none'; form-action 'none'; connect-src 'none'; " +
  "style-src 'unsafe-inline'; script-src 'wasm-unsafe-eval' 'sha256-" + hash + "'";
const html = Buffer.from(`<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy}">
<meta name="referrer" content="no-referrer"><title>Rustudio · Playtest</title>
<style>${css}</style></head><body>
<canvas id="rustudio_canvas" aria-label="Roblox playtest" tabindex="0"></canvas>
<output role="status">Starting Rustudio…</output>
<script type="module">${script}</script></body></html>`);
const wasm = readFileSync(resolve(root, 'dist/preview/player_bg.wasm'));
if (html.length > 2 * 1024 * 1024 || wasm.length > 128 * 1024 * 1024 || wasm.readUInt32LE() !== 0x6d736100)
  throw new Error('Invalid preview payload');
const documentBytes = gzipSync(html);
const payload = Buffer.concat([documentBytes, gzipSync(wasm, {level: 6})]);
if (payload.length > 64 * 1024 * 1024) throw new Error('Player exceeds the offline budget');
const sha256 = createHash('sha256').update(payload).digest('hex');
writeFileSync(resolve(root, 'dist/preview.bin'), payload);
console.log(JSON.stringify({sha256, bytes: payload.length, html: documentBytes.length}));
