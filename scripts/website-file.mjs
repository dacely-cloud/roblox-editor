// The website serves the player's two files with `Content-Encoding: br`, so the
// browser unpacks them while they arrive. Pins are over the unpacked bytes.
import {createHash} from 'node:crypto';
import {brotliCompressSync, brotliDecompressSync, constants} from 'node:zlib';

/** The most a file may unpack to. web/preview/isolated.js refuses more. */
const MOST = 128 * 1024 * 1024;

/** Packs once, slowly (minutes): a visitor's download is what counts. */
export function pack(bytes) {
  if (bytes.length > MOST) throw new Error('The player exceeds the offline budget');
  return brotliCompressSync(bytes, {params: {
    [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY,
    [constants.BROTLI_PARAM_LGWIN]: constants.BROTLI_MAX_WINDOW_BITS,
    [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
  }});
}

export const unpack = packed => brotliDecompressSync(packed, {maxOutputLength: MOST});

/** What the embedding page pins. */
export const pin = bytes => ({sha256: createHash('sha256').update(bytes).digest('hex'), bytes: bytes.length});
