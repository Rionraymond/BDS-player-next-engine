function fourCC(view, offset) {
  return String.fromCharCode(
    view.getUint8(offset), view.getUint8(offset + 1),
    view.getUint8(offset + 2), view.getUint8(offset + 3),
  );
}

const SUPPORTED_DSD_RATES = new Set([2_822_400, 5_644_800, 11_289_600, 22_579_200]);

/** Parse and validate the fixed DSF DSD/fmt/data prefix without reading audio blocks. */
export function parseDsfHeader(headerBuffer, fileSize) {
  const view = new DataView(headerBuffer);
  if (!Number.isSafeInteger(fileSize) || fileSize < 92 || view.byteLength < 92
      || fourCC(view, 0) !== "DSD " || view.getBigUint64(4, true) !== 28n) {
    throw new Error("Invalid or truncated DSF header.");
  }
  const declaredFileSize = view.getBigUint64(12, true);
  const metadataPointer = view.getBigUint64(20, true);
  if (declaredFileSize < 92n || declaredFileSize > BigInt(fileSize)
      || fourCC(view, 28) !== "fmt " || view.getBigUint64(32, true) !== 52n) {
    throw new Error("Invalid DSF file size or fmt chunk.");
  }

  const version = view.getUint32(40, true);
  const formatId = view.getUint32(44, true);
  const channelType = view.getUint32(48, true);
  const channels = view.getUint32(52, true);
  const sampleRate = view.getUint32(56, true);
  const bitsPerSample = view.getUint32(60, true);
  const sampleCountBig = view.getBigUint64(64, true);
  const blockSize = view.getUint32(72, true);
  const reserved = view.getUint32(76, true);
  if (version === 0 || formatId !== 0 || channelType !== 2 || channels !== 2
      || bitsPerSample !== 1 || sampleCountBig === 0n || blockSize < 1
      || blockSize > 1_048_576 || reserved !== 0
      || !SUPPORTED_DSD_RATES.has(sampleRate)) {
    throw new Error("Unsupported DSF format; expected stereo DSD64/128/256/512.");
  }
  if (fourCC(view, 80) !== "data") throw new Error("DSF data chunk was not found.");

  const dataChunkSize = view.getBigUint64(84, true);
  if (dataChunkSize < 12n) throw new Error("Invalid DSF data chunk size.");
  const bytesPerChannel = (sampleCountBig + 7n) / 8n;
  const blockSizeBig = BigInt(blockSize);
  const blockCountBig = (bytesPerChannel + blockSizeBig - 1n) / blockSizeBig;
  const expectedDataBytes = blockCountBig * blockSizeBig * 2n;
  if (dataChunkSize - 12n !== expectedDataBytes) {
    throw new Error("DSF channel-block geometry does not match its sample count.");
  }
  const dataEnd = 80n + dataChunkSize;
  if (declaredFileSize < dataEnd
      || (metadataPointer !== 0n
          && (metadataPointer < dataEnd || metadataPointer >= declaredFileSize))) {
    throw new Error("DSF data or metadata pointer is outside the declared file.");
  }
  const nominalPcmFramesBig = (sampleCountBig * 10n + 146n) / 147n;
  if (sampleCountBig > BigInt(Number.MAX_SAFE_INTEGER)
      || blockCountBig > BigInt(Number.MAX_SAFE_INTEGER)
      || expectedDataBytes > BigInt(Number.MAX_SAFE_INTEGER)
      || nominalPcmFramesBig > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new Error("DSF stream is too large for this browser's indexed file API.");
  }
  return {
    sampleRate,
    sampleCount: Number(sampleCountBig),
    sampleCountBig,
    blockSize,
    blockCount: Number(blockCountBig),
    nominalPcmFrames: Number(nominalPcmFramesBig),
    dataOffset: 92,
    dataBytes: Number(expectedDataBytes),
  };
}

/** Read one interleaved DSF left/right channel-block pair from a File-like object. */
export async function readDsfChannelBlockPair(file, info, blockIndex) {
  if (!Number.isInteger(blockIndex) || blockIndex < 0 || blockIndex >= info.blockCount) {
    throw new RangeError("DSF block index is out of range.");
  }
  const start = info.dataOffset + blockIndex * info.blockSize * 2;
  const end = start + info.blockSize * 2;
  const bytes = new Uint8Array(await file.slice(start, end).arrayBuffer());
  if (bytes.byteLength !== info.blockSize * 2) {
    throw new Error("DSF channel block is truncated.");
  }
  const validBits = Math.min(
    info.sampleCount - blockIndex * info.blockSize * 8,
    info.blockSize * 8,
  );
  if (validBits <= 0) throw new Error("DSF block contains no source bits.");
  return {
    left: bytes.subarray(0, info.blockSize),
    right: bytes.subarray(info.blockSize),
    validBits,
  };
}
