export function assetFrame(document, id, bytes) {
  const header = Buffer.alloc(16);
  header.write('NEXAPAK1');
  header.writeUInt32LE(document.length, 8);
  header.writeUInt32LE(1, 12);
  const entry = Buffer.alloc(12);
  entry.writeBigUInt64LE(id);
  entry.writeUInt32LE(bytes.length, 8);
  return Buffer.concat([header, document, entry, bytes]);
}
