// What a player hands to the graphics card while a place loads, frame by frame.
// web.mjs runs `record` where the player draws (UPLOADS=1), and prints `report`.
// Counts and order hold on any computer; the time a software GPU takes does not.

/** Runs in the drawing worker before the player's own code. `still` leaves every draw out, so that a software GPU keeps up. */
export function record(still) {
  if (!self.GPUQueue || self.graphicsLog) return;
  const at = () => performance.timeOrigin + performance.now();
  const fresh = () => ({writes: 0, bytes: 0, largest: 0, buffers: 0, bufferBytes: 0, textures: 0, textureBytes: 0, destroyed: 0, destroyedBytes: 0,
    copies: 0, copyBytes: 0, compute: 0, passes: 0, pipelines: 0, ahead: 0, what: {}});
  const log = self.graphicsLog = [];
  let frame = fresh();
  const count = (kind, label, bytes) => {
    const entry = frame.what[`${kind} ${label || '(no label)'}`] ??= [0, 0];
    entry[0]++;
    entry[1] += bytes;
  };
  const wrap = (type, name, before) => {
    const own = type?.prototype[name];
    if (own) type.prototype[name] = function (...given) {
      const made = own.apply(this, given);
      before.call(this, given, made);
      return made;
    };
  };
  // Bytes of a block of 4 x 4 texels, or of one texel.
  const compressed = format => /^(bc|etc|eac|astc)/.test(format);
  const texel = format => compressed(format) ? (/^bc[14]|^etc2-rgb8|^eac-r11/.test(format) ? 0.5 : 1)
    : (/^(rgba|bgra|rgb|rg|r|depth)/.exec(format)?.[0].replace('depth', 'r').length ?? 1) * (/32/.test(format) ? 4 : /16/.test(format) ? 2 : 1);
  const extent = size => Array.isArray(size) || size[Symbol.iterator] ? [...size, 1, 1].slice(0, 3) : [size.width, size.height ?? 1, size.depthOrArrayLayers ?? 1];
  const size = texture => {
    let bytes = 0;
    for (let level = 0; level < texture.mipLevelCount; level++) bytes += Math.max(1, texture.width >> level) * Math.max(1, texture.height >> level);
    return bytes * texture.depthOrArrayLayers * texture.sampleCount * (/^rgb10|^rg11|^rgb9/.test(texture.format) ? 4 : texel(texture.format));
  };
  const wrote = (kind, label, bytes) => {
    frame.writes++;
    frame.bytes += bytes;
    frame.largest = Math.max(frame.largest, bytes);
    count(kind, label, bytes);
  };
  wrap(self.GPUQueue, 'writeTexture', ([{texture}, data]) => wrote('write texture', texture.label, data.byteLength));
  wrap(self.GPUQueue, 'writeBuffer', ([buffer, , data, , length]) => wrote('write buffer', buffer.label, length ?? data.byteLength));
  wrap(self.GPUDevice, 'createTexture', ([{label}], texture) => {
    const bytes = size(texture);
    frame.textures++;
    frame.textureBytes += bytes;
    count('new texture', label, bytes);
  });
  wrap(self.GPUDevice, 'createBuffer', ([{label, size, mappedAtCreation}]) => {
    frame.buffers++;
    frame.bufferBytes += size;
    count(mappedAtCreation ? 'new filled buffer' : 'new buffer', label, size);
  });
  wrap(self.GPUTexture, 'destroy', function () { frame.destroyed++; frame.destroyedBytes += size(this); count('destroy texture', this.label, size(this)); });
  wrap(self.GPUBuffer, 'destroy', function () { frame.destroyed++; frame.destroyedBytes += this.size; count('destroy buffer', this.label, this.size); });
  const copied = (label, bytes) => { frame.copies++; frame.copyBytes += bytes; count('copy to', label, bytes); };
  wrap(self.GPUCommandEncoder, 'copyTextureToTexture', ([, {texture}, given]) => {
    const [width, height, layers] = extent(given);
    copied(texture.label, width * height * layers * texel(texture.format));
  });
  wrap(self.GPUCommandEncoder, 'copyBufferToTexture', ([, {texture}, given]) => {
    const [width, height, layers] = extent(given);
    copied(texture.label, width * height * layers * texel(texture.format));
  });
  wrap(self.GPUCommandEncoder, 'copyBufferToBuffer', given => {
    const [target, bytes] = typeof given[1] === 'number' ? [given[2], given[4]] : [given[1], given[2]];
    copied(target.label, bytes ?? target.size);
  });
  wrap(self.GPUComputePassEncoder, 'dispatchWorkgroups', () => { frame.compute++; });
  wrap(self.GPUCommandEncoder, 'beginRenderPass', ([{label}]) => { frame.passes++; count('pass', label, 0); });
  for (const name of ['createRenderPipeline', 'createComputePipeline']) {
    wrap(self.GPUDevice, name, ([{label}]) => { frame.pipelines++; count('PIPELINE', label, 0); });
    wrap(self.GPUDevice, name + 'Async', () => { frame.ahead++; });
  }
  wrap(self.GPUCanvasContext, 'getCurrentTexture', () => queueMicrotask(() => {
    frame.at = at();
    log.push(frame);
    frame = fresh();
  }));
  if (still) for (const name of ['draw', 'drawIndexed', 'drawIndirect', 'drawIndexedIndirect']) GPURenderPassEncoder.prototype[name] = () => {};
}

const mib = bytes => (bytes / 2 ** 20).toFixed(2);

/** Lines about the frames `record` kept. `played` is when the game began. */
export function report(frames, played) {
  const total = name => frames.reduce((sum, frame) => sum + frame[name], 0);
  const lines = [];
  const uploads = frames.map((frame, index) => ({index, bytes: frame.bytes + filled(frame)})).filter(({bytes}) => bytes > 256 << 10);
  const last = uploads.at(-1);
  lines.push(`${frames.length} frames, ${mib(total('bytes'))} MiB in ${total('writes')} writes, ${total('textures')} textures of ${mib(total('textureBytes'))} MiB, ${total('buffers')} buffers of ${mib(total('bufferBytes'))} MiB, ${total('destroyed')} destroyed of ${mib(total('destroyedBytes'))} MiB, ${total('copies')} copies of ${mib(total('copyBytes'))} MiB, ${total('compute')} compute dispatches, ${total('pipelines')} pipelines that the browser waits for, ${total('ahead')} beside the picture`);
  if (last) lines.push(`the last frame with more than 256 KiB: number ${last.index}, ${((frames[last.index].at - played) / 1000).toFixed(1)} s after the start`);
  const most = (name, read) => {
    const worst = frames.map((frame, index) => [read(frame), index]).sort((a, b) => b[0] - a[0]).slice(0, 5);
    lines.push(`most ${name} in a frame: ${worst.map(([value, index]) => `${value} (${index})`).join(', ')}`);
  };
  most('MiB written', frame => +mib(frame.bytes + filled(frame)));
  most('writes', frame => frame.writes);
  most('MiB of new textures', frame => +mib(frame.textureBytes));
  most('MiB of new buffers', frame => +mib(frame.bufferBytes));
  most('MiB copied', frame => +mib(frame.copyBytes));
  most('pipelines waited for', frame => frame.pipelines);
  const cost = frame => frame.bytes + filled(frame) + frame.textureBytes + frame.bufferBytes + frame.copyBytes;
  for (const frame of frames.toSorted((a, b) => cost(b) - cost(a)).slice(0, 14).sort((a, b) => a.at - b.at)) {
    const what = Object.entries(frame.what).sort((a, b) => b[1][1] - a[1][1]).filter(([kind, [, bytes]]) => bytes > 128 << 10 || kind.startsWith('PIPELINE')).slice(0, 9);
    lines.push(`frame ${frames.indexOf(frame)} at ${((frame.at - played) / 1000).toFixed(2)} s: ${frame.writes} writes of ${mib(frame.bytes)}, new ${frame.textures} textures ${mib(frame.textureBytes)}, ${frame.buffers} buffers ${mib(frame.bufferBytes)}, copied ${mib(frame.copyBytes)}, destroyed ${frame.destroyed}, compute ${frame.compute}, passes ${frame.passes}`);
    for (const [kind, [times, bytes]] of what) lines.push(`    ${kind}: ${times} x, ${mib(bytes)} MiB`);
  }
  return lines;
}

const filled = frame => Object.entries(frame.what).reduce((sum, [kind, [, bytes]]) => sum + (kind.startsWith('new filled buffer') ? bytes : 0), 0);
