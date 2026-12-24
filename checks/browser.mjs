// How every browser check here starts Chrome: drawing in software, on any computer.
// PREVIEW_GPU=hardware is the explicit wish for the real graphics card.

export const hardware = process.env.PREVIEW_GPU === 'hardware';

/** Chrome's flags for its graphics. `webgpu`: the check needs WebGPU beside WebGL. */
export function graphicsFlags(webgpu) {
  const flags = webgpu ? ['--enable-unsafe-webgpu', '--enable-features=Vulkan'] : ['--disable-webgpu'];
  if (hardware) return [...flags, '--use-gl=angle', '--use-angle=vulkan'];
  if (webgpu) flags.push('--use-webgpu-adapter=swiftshader', '--use-vulkan=swiftshader');
  return [...flags, '--enable-unsafe-swiftshader', '--use-angle=swiftshader'];
}

/**
 * Chrome's environment. Its flags only choose what it draws with: to list the
 * adapters it still loads the driver of every graphics card, which opens the
 * cards and stays on them. The Vulkan loader leaves them all out here.
 */
export function graphicsEnvironment(own = process.env) {
  const env = {...own};
  if (hardware || process.platform !== 'linux') return env;
  // A driver forced from outside overrides --use-angle=swiftshader, and a forwarded X
  // display can cause EGL_NOT_INITIALIZED before WebGL starts.
  for (const name of ['VK_DRIVER_FILES', 'VK_ICD_FILENAMES', 'VK_ADD_DRIVER_FILES', 'DISPLAY']) delete env[name];
  env.VK_LOADER_DRIVERS_SELECT = '*swiftshader*';
  return env;
}
