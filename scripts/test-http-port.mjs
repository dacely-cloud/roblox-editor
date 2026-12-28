import { once } from "node:events";

/**
 * Bind a test server on loopback and return its port. Some hosts assign
 * ephemeral ports as low as 1024. Stay above the Fetch bad-port table
 * (https://fetch.spec.whatwg.org/#port-blocking) before starting a test.
 * The caller owns the listening server on success.
 * @param {import("node:net").Server} server
 * @returns {Promise<number>}
 */
export async function listenForFetch(server) {
  for (let attempt = 0; attempt < 16; attempt++) {
    await once(server.listen(0, "127.0.0.1"), "listening");
    const { port } = server.address();
    if (port > 10080) return port;
    await once(server.close(), "close");
  }
  throw new Error("Could not allocate a loopback test port above 10080");
}
