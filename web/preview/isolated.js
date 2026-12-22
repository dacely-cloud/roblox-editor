// Concatenated with the pinned wasm-bindgen module and preview.js by the
// offline packer. A sandboxed document has an opaque security origin, while
// its URL, a blob's or an address of Chat's own, names the origin of the page.

// The build for Actors, which the page fetches only when a place has them.
function requestCrew(port) {
  const {promise, resolve} = Promise.withResolvers();
  port.addEventListener('message', function answer({data}) {
    if (data?.channel !== channel || data.type !== 'crew') return;
    port.removeEventListener('message', answer);
    resolve(data.file instanceof Blob && data.file.size <= 64 * 1024 * 1024 ? data.file : null);
  });
  port.postMessage({channel, type: 'crew'});
  return promise;
}

function connectIsolatedPlayer() {
  if (self.origin !== 'null' || window.parent === window) return;
  const creator = new URL(location.href).origin;
  const key = location.hash.slice(1);
  if (!/^https?:\/\//.test(creator) || !/^[0-9a-f-]{36}$/.test(key)) return;
  const {port1, port2} = new MessageChannel();
  port1.onmessage = ({data}) => {
    port1.onmessage = null;
    if (!(data instanceof Blob) || !data.size || data.size > 64 * 1024 * 1024) {
      port1.close();
      return;
    }
    // Only the authenticated release asset reaches the decompressor. Never
    // compile or instantiate a module in the embedding Chat document.
    // The glue is the start of this module's own text, up to the line the offline
    // packer puts after it. The player's workers run it with the same module.
    const text = document.querySelector('script[type="module"]')?.textContent ?? '';
    const end = text.indexOf('\n//# player-glue-end\n');
    const glue = end > 0 ? text.slice(0, end) : null;
    void boot(creator, {port: port1, bindings: () => ({default: __wbg_init, Preview, SimulationWorker}), wasm: data, glue, crew: () => requestCrew(port1)});
  };
  window.parent.postMessage({channel, type: 'connect', key}, creator, [port2]);
}
connectIsolatedPlayer();
