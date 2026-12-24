// PREVIEW_SIMULATION=apart node checks/nexa-preview/check.mjs checks/nexa-preview/links.rbxlx
// WebGL2 programs that link beside the picture against programs made the usual way: the
// same picture, to the last bit. Chrome's software WebGL has no KHR_parallel_shader_compile,
// so the second run is given one that says "not yet" a different number of times each.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

/** Runs before the player's code, where it draws. */
export const slowLinks = `if (self.WebGL2RenderingContext) {
  const gl = WebGL2RenderingContext.prototype;
  const {getExtension, linkProgram, getProgramParameter, uniformBlockBinding, uniform1i} = gl;
  const left = new WeakMap();
  const seen = self.slowLinks = {linked: 0, notYet: 0, ready: 0, early: 0, blocks: 0, samplers: 0};
  gl.getExtension = function (name) { return name === 'KHR_parallel_shader_compile' ? {} : getExtension.call(this, name); };
  gl.linkProgram = function (program) {
    left.set(program, 1 + seen.linked++ * 7 % 23);
    return linkProgram.call(this, program);
  };
  gl.getProgramParameter = function (program, name) {
    if (name === 0x91B1) {
      const count = left.get(program) - 1;
      left.set(program, count);
      if (count === 0) seen.ready++;
      if (count > 0) seen.notYet++;
      return count <= 0;
    }
    if (name === this.LINK_STATUS && left.get(program) > 0) seen.early++;
    return getProgramParameter.call(this, program, name);
  };
  gl.uniformBlockBinding = function (...args) { seen.blocks++; return uniformBlockBinding.apply(this, args); };
  gl.uniform1i = function (...args) { seen.samplers++; return uniform1i.apply(this, args); };
}`;

let ordinary;

/** @param compare counts the pixels that differ between two pictures */
export async function checkLinks({expect, evaluate, beside, screenshot, compare}) {
  // Each program answers once per picture, and a busy machine may draw one a second.
  await evaluate("window.sendCommand('play')");
  for (let tries = 0; ; tries++) {
    try {
      await expect('playing');
      break;
    } catch (error) {
      const seen = JSON.stringify(await beside('self.slowLinks ?? null'));
      if (tries === 5) throw new Error('The game must begin. Programs: ' + seen, {cause: error});
      console.log('Not playing yet. Programs:', seen);
    }
  }
  for (const until = Date.now() + 60_000; !await evaluate("window.output.some(([, text]) => text.includes('BUILT'))"); await pause(200)) {
    assert.ok(Date.now() < until, 'The place must build its scene: ' + JSON.stringify(await evaluate('window.output')));
  }
  // Ten seconds without a change: textures, text and shadows are there.
  let picture = await screenshot(2000);
  for (let same = 0, tries = 0; same < 4; tries++) {
    assert.ok(tries < 40, 'The picture must come to rest');
    const next = await screenshot(2500);
    same = await compare(picture, next) ? 0 : same + 1;
    picture = next;
  }
  if (!ordinary) {
    ordinary = picture;
    return console.log('Programs made the usual way: the picture is at rest.');
  }
  const seen = await beside('self.slowLinks');
  console.log('Programs that link beside the picture:', JSON.stringify(seen));
  assert.ok(seen.ready > 20 && seen.notYet > seen.ready, 'The player must wait for its programs');
  assert.ok(seen.blocks > 20 && seen.samplers > 20, 'Uniform blocks and samplers must be bound late');
  const differs = await compare(ordinary, picture);
  if (process.env.LINKS_OUT) {
    const {writeFile} = await import('node:fs/promises');
    await writeFile(process.env.LINKS_OUT + '-usual.png', Buffer.from(ordinary, 'base64'));
    await writeFile(process.env.LINKS_OUT + '-beside.png', Buffer.from(picture, 'base64'));
  }
  assert.equal(differs, 0, 'Both ways must draw the same picture');
  console.log('Both ways drew the same picture, pixel for pixel.');
}
