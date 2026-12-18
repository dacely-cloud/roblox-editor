// Headless Chromium on Linux leaves WebGPU canvases out of its screenshots, even
// one that only clears to a color. These run beside the player and read back what
// it drew. Evaluate them where the canvas lives, the worker or the page.

// Keeps a copy of every frame the player finishes from now on.
export const keepFrames = `(() => {
  const getCurrentTexture = GPUCanvasContext.prototype.getCurrentTexture;
  const submit = GPUQueue.prototype.submit;
  const kept = self.keptFrame = {frames: 0};
  let drawing = null;
  GPUCanvasContext.prototype.getCurrentTexture = function () {
    const shape = this.getConfiguration();
    if (!(shape.usage & GPUTextureUsage.COPY_SRC)) this.configure({...shape, usage: shape.usage | GPUTextureUsage.COPY_SRC});
    drawing = getCurrentTexture.call(this);
    // A player that reopened after losing its GPU draws with another device.
    if (kept.device !== shape.device) kept.texture = undefined;
    kept.device = shape.device;
    queueMicrotask(() => { drawing = null; });
    return drawing;
  };
  GPUQueue.prototype.submit = function (commands) {
    submit.call(this, commands);
    if (!drawing || this !== kept.device.queue) return;
    const {width, height, format} = drawing;
    if (kept.texture?.width !== width || kept.texture.height !== height) {
      kept.texture?.destroy();
      kept.texture = kept.device.createTexture({
        size: [width, height], format, usage: GPUTextureUsage.COPY_SRC | GPUTextureUsage.COPY_DST,
      });
    }
    const encoder = kept.device.createCommandEncoder();
    encoder.copyTextureToTexture({texture: drawing}, {texture: kept.texture}, [width, height]);
    submit.call(this, [encoder.finish()]);
    kept.frames++;
  };
})()`;

// The last finished frame, or part of it, as a base64 PNG.
export const readFrame = ({x, y, width, height}) => `(async () => {
  const {device, texture} = self.keptFrame;
  if (!texture) throw new Error('The player has drawn nothing');
  const row = Math.ceil(${width} * 4 / 256) * 256;
  const buffer = device.createBuffer({size: row * ${height}, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ});
  const encoder = device.createCommandEncoder();
  encoder.copyTextureToBuffer({texture, origin: [${x}, ${y}]}, {buffer, bytesPerRow: row}, [${width}, ${height}]);
  device.queue.submit([encoder.finish()]);
  await buffer.mapAsync(GPUMapMode.READ);
  const from = new Uint8Array(buffer.getMappedRange());
  const image = new ImageData(${width}, ${height});
  const [red, blue] = texture.format.startsWith('bgra') ? [2, 0] : [0, 2];
  for (let line = 0; line < ${height}; line++) {
    for (let column = 0; column < ${width}; column++) {
      const at = line * row + column * 4;
      image.data.set([from[at + red], from[at + 1], from[at + blue], 255], (line * ${width} + column) * 4);
    }
  }
  buffer.destroy();
  const canvas = new OffscreenCanvas(${width}, ${height});
  canvas.getContext('2d').putImageData(image, 0, 0);
  const png = new Uint8Array(await (await canvas.convertToBlob()).arrayBuffer());
  let text = '';
  for (let i = 0; i < png.length; i += 32768) text += String.fromCharCode(...png.subarray(i, i + 32768));
  return btoa(text);
})()`;
