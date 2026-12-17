// Concatenated with the pinned wasm-bindgen module and preview.js by the
// offline packer. A sandboxed document has an opaque security origin, while
// the blob URL records the origin of the page that created it.

function connectIsolatedPlayer() {
  if (self.origin !== 'null' || window.parent === window || location.protocol !== 'blob:') return;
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
    const bytes = data.stream().pipeThrough(new DecompressionStream('gzip'));
    const module = new Response(bytes, {headers: {'Content-Type': 'application/wasm'}});
    // The glue is the start of this module's own text, up to the line the offline
    // packer puts after it. Decode workers run it with the same module.
    const text = document.querySelector('script[type="module"]')?.textContent ?? '';
    const end = text.indexOf('\n//# rustudio-glue-end\n');
    const glue = end > 0 ? text.slice(0, end) : null;
    void boot(creator, {port: port1, bindings: {default: __wbg_init, Preview}, module, glue});
  };
  window.parent.postMessage({channel, type: 'connect', key}, creator, [port2]);
}
connectIsolatedPlayer();
