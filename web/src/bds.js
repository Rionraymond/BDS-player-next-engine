const HEADER_SIZE = 44;
const MAX_METADATA_SIZE = 1024 * 1024;

function fourCC(view, offset) {
  return String.fromCharCode(view.getUint8(offset), view.getUint8(offset + 1),
    view.getUint8(offset + 2), view.getUint8(offset + 3));
}

function validateBoundaryGuards(metadata) {
  const hasPre = metadata.pre_roll !== undefined;
  const hasPost = metadata.post_roll !== undefined;
  if (hasPre !== hasPost) throw new Error("BDS1 pre-roll and post-roll metadata must be present together.");
  if (!hasPre) return;

  const expectedSymbols = metadata.interpolator_filter?.group_delay_output_samples;
  if (!Number.isSafeInteger(expectedSymbols) || expectedSymbols < 1) {
    throw new Error("BDS1 boundary guards require a valid interpolator group delay.");
  }
  const expectedHexLength = Math.ceil(expectedSymbols / 5) * 2;
  const paddingCount = (5 - (expectedSymbols % 5)) % 5;
  for (const [name, guard] of [["pre_roll", metadata.pre_roll], ["post_roll", metadata.post_roll]]) {
    if (!guard || typeof guard !== "object" || Array.isArray(guard)
        || guard.encoding !== "radix3-5-trits-per-byte-hex"
        || guard.symbols_per_channel !== expectedSymbols) {
      throw new Error(`BDS1 ${name} descriptor is invalid.`);
    }
    for (const channel of ["left", "right"]) {
      const hex = guard[channel];
      if (typeof hex !== "string" || hex.length !== expectedHexLength || !/^[0-9a-f]+$/i.test(hex)) {
        throw new Error(`BDS1 ${name} ${channel} channel has invalid packed hex data.`);
      }
      for (let offset = 0; offset < hex.length; offset += 2) {
        const byte = Number.parseInt(hex.slice(offset, offset + 2), 16);
        if (byte > 242) throw new Error(`BDS1 ${name} contains an invalid radix-3 byte.`);
      }
      if (paddingCount > 0) {
        const finalByte = Number.parseInt(hex.slice(-2), 16);
        for (let digitIndex = 5 - paddingCount; digitIndex < 5; digitIndex++) {
          const power = 3 ** (4 - digitIndex);
          if (Math.floor(finalByte / power) % 3 !== 1) {
            throw new Error(`BDS1 ${name} has non-neutral radix-3 padding.`);
          }
        }
      }
    }
  }
}

/** Validate BDS1 v1 header and its JSON metadata before a worker streams payload bytes. */
export function parseBdsHeader(headerInput, metadataInput, fileSize) {
  const headerBytes = headerInput instanceof Uint8Array ? headerInput : new Uint8Array(headerInput);
  const metadataBytes = metadataInput instanceof Uint8Array ? metadataInput : new Uint8Array(metadataInput);
  if (headerBytes.byteLength !== HEADER_SIZE || !Number.isSafeInteger(fileSize) || fileSize < HEADER_SIZE) {
    throw new Error("Invalid or truncated BDS1 header.");
  }
  const view = new DataView(headerBytes.buffer, headerBytes.byteOffset, headerBytes.byteLength);
  if (fourCC(view, 0) !== "BDS1" || view.getUint16(4, true) !== 1
      || view.getUint16(6, true) !== HEADER_SIZE) {
    throw new Error("Unsupported BDS container; expected BDS1 version 1.");
  }
  const sampleRate = view.getUint32(8, true);
  const bitDepth = view.getUint8(12);
  const channels = view.getUint8(13);
  const osr = view.getUint16(14, true);
  const reserved = view.getUint32(16, true);
  const frameCountBig = view.getBigUint64(20, true);
  const payloadSizeBig = view.getBigUint64(28, true);
  const payloadCrc32 = view.getUint32(36, true);
  const metadataSize = view.getUint32(40, true);
  if (sampleRate === 0 || ![16, 24].includes(bitDepth) || channels !== 2
      || ![32, 64].includes(osr) || reserved !== 0 || frameCountBig === 0n
      || metadataSize === 0 || metadataSize > MAX_METADATA_SIZE) {
    throw new Error("Unsupported BDS1 header fields.");
  }
  if (osr === 32 && (sampleRate < 44_100 || sampleRate > 96_000)) {
    throw new Error("BDS4 / OSR32 requires PCM rates from 44.1 kHz through 96 kHz.");
  }
  const symbolCount = frameCountBig * BigInt(channels) * BigInt(osr);
  const expectedPayloadSize = (symbolCount + 4n) / 5n;
  if (payloadSizeBig !== expectedPayloadSize) {
    throw new Error("BDS1 payload size does not match frame/channel/OSR geometry.");
  }
  const totalSize = BigInt(HEADER_SIZE) + BigInt(metadataSize) + payloadSizeBig;
  if (totalSize !== BigInt(fileSize)
      || frameCountBig > BigInt(Number.MAX_SAFE_INTEGER)
      || payloadSizeBig > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new Error("BDS1 declared size does not match the selected file or exceeds browser indexing limits.");
  }
  if (metadataBytes.byteLength !== metadataSize) {
    throw new Error("BDS1 JSON metadata is truncated.");
  }
  let metadata;
  try {
    metadata = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(metadataBytes));
  } catch (_) {
    throw new Error("BDS1 JSON metadata is invalid UTF-8 or malformed JSON.");
  }
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) {
    throw new Error("BDS1 metadata must be a JSON object.");
  }
  const expectedProfile = osr === 32 ? "BDS4" : "BDS8";
  if ((metadata.profile !== undefined && metadata.profile !== expectedProfile)
      || (metadata.osr !== undefined && metadata.osr !== osr)) {
    throw new Error("BDS1 metadata profile conflicts with the fixed header.");
  }
  validateBoundaryGuards(metadata);
  return {
    sampleRate, bitDepth, channels, osr,
    frameCount: Number(frameCountBig),
    frameCountBig,
    payloadSize: Number(payloadSizeBig),
    payloadCrc32,
    metadataSize,
    payloadOffset: HEADER_SIZE + metadataSize,
    metadata,
    headerBytes,
    metadataBytes,
  };
}
