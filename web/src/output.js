function splitBdsFinalParts(finalParts) {
  if (!(finalParts instanceof Uint8Array) || finalParts.byteLength < 44) {
    throw new Error("BDS1 finalization must contain a 44-byte header.");
  }
  const header = finalParts.subarray(0, 44);
  const metadataSize = new DataView(header.buffer, header.byteOffset, 44).getUint32(40, true);
  const metadataEnd = 44 + metadataSize;
  if (finalParts.byteLength < metadataEnd) throw new Error("BDS1 metadata patch is truncated.");
  return {
    header,
    metadata: finalParts.subarray(44, metadataEnd),
    tail: finalParts.subarray(metadataEnd),
    metadataEnd,
  };
}

/** Patch the reserved in-memory BDS1 prefix and return the final payload tail. */
export function patchBdsPrefix(prefix, finalParts) {
  if (!(prefix instanceof Uint8Array)) throw new Error("BDS1 prefix must be a Uint8Array.");
  const parts = splitBdsFinalParts(finalParts);
  if (prefix.byteLength !== parts.metadataEnd) {
    throw new Error("BDS1 prefix length does not match its final metadata size.");
  }
  prefix.set(parts.header, 0);
  prefix.set(parts.metadata, 44);
  return parts.tail;
}

/** Patch the final BDS1 header and same-length metadata after payload streaming. */
export async function finalizeBdsFile(writable, finalParts) {
  const parts = splitBdsFinalParts(finalParts);
  if (parts.tail.byteLength) await writable.write(parts.tail);
  await writable.seek(0);
  await writable.write(parts.header);
  await writable.seek(44);
  await writable.write(parts.metadata);
  await writable.close();
}
