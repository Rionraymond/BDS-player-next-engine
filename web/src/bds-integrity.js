const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let index = 0; index < 256; index += 1) {
    let value = index;
    for (let bit = 0; bit < 8; bit += 1) {
      value = (value & 1) ? (0xedb88320 ^ (value >>> 1)) : (value >>> 1);
    }
    table[index] = value >>> 0;
  }
  return table;
})();

export function createCrc32State() {
  return { value: 0xffffffff, lastByte: -1, bytesProcessed: 0 };
}

export function updateCrc32(state, bytes) {
  for (const byte of bytes) {
    if (byte > 242) throw new Error("BDS1 payload contains an invalid radix-3 byte.");
    state.value = CRC_TABLE[(state.value ^ byte) & 0xff] ^ (state.value >>> 8);
    state.lastByte = byte;
    state.bytesProcessed += 1;
  }
  return state;
}

export function finalizeCrc32(state) {
  return (state.value ^ 0xffffffff) >>> 0;
}

export function crc32Bytes(bytes) {
  return finalizeCrc32(updateCrc32(createCrc32State(), bytes));
}

function checkNeutralPadding(lastByte, paddingCount) {
  for (let digitIndex = 5 - paddingCount; digitIndex < 5; digitIndex += 1) {
    const power = 3 ** (4 - digitIndex);
    if (Math.floor(lastByte / power) % 3 !== 1) {
      throw new Error("BDS1 payload has non-neutral radix-3 padding.");
    }
  }
}

export async function validateBdsPayload(file, bds, {
  chunkSize = 1024 * 1024,
  onProgress = () => {},
  shouldCancel = () => false,
} = {}) {
  if (!Number.isSafeInteger(chunkSize) || chunkSize < 1) {
    throw new Error("BDS1 integrity chunk size must be a positive safe integer.");
  }
  const crcState = createCrc32State();
  for (let offset = 0; offset < bds.payloadSize; offset += chunkSize) {
    if (shouldCancel()) {
      const error = new Error("BDS1 integrity validation cancelled.");
      error.name = "AbortError";
      throw error;
    }
    const count = Math.min(chunkSize, bds.payloadSize - offset);
    const bytes = new Uint8Array(await file.slice(
      bds.payloadOffset + offset,
      bds.payloadOffset + offset + count,
    ).arrayBuffer());
    if (bytes.length !== count) throw new Error("BDS1 payload is truncated.");
    updateCrc32(crcState, bytes);
    onProgress((offset + count) / bds.payloadSize);
  }
  const actualCrc = finalizeCrc32(crcState);
  if (actualCrc !== bds.payloadCrc32) {
    throw new Error("BDS1 payload CRC32 mismatch.");
  }
  const symbolCount = BigInt(bds.frameCount) * BigInt(bds.channels) * BigInt(bds.osr);
  const paddingCount = Number(BigInt(bds.payloadSize) * 5n - symbolCount);
  if (paddingCount > 0) checkNeutralPadding(crcState.lastByte, paddingCount);
  return { crc32: actualCrc, payloadBytes: bds.payloadSize };
}
