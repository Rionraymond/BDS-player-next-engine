function fourCC(view, offset) {
  return String.fromCharCode(
    view.getUint8(offset), view.getUint8(offset + 1),
    view.getUint8(offset + 2), view.getUint8(offset + 3),
  );
}

export function parseWavHeader(headerBuffer, fileSize) {
  const view = new DataView(headerBuffer);
  if (fileSize < 44 || view.byteLength < 44
      || fourCC(view, 0) !== "RIFF" || fourCC(view, 8) !== "WAVE") {
    throw new Error("Only standard RIFF/WAVE files are supported (RF64 is not supported).");
  }
  let offset = 12;
  let format = null;
  let data = null;
  while (offset + 8 <= view.byteLength) {
    const id = fourCC(view, offset);
    const size = view.getUint32(offset + 4, true);
    const body = offset + 8;
    if (body + size > fileSize) throw new Error("WAV chunk extends beyond file size.");
    if (id === "fmt ") {
      if (size < 16 || body + 16 > view.byteLength) {
        throw new Error("Invalid or unusually large WAV fmt chunk.");
      }
      format = {
        tag: view.getUint16(body, true),
        channels: view.getUint16(body + 2, true),
        sampleRate: view.getUint32(body + 4, true),
        blockAlign: view.getUint16(body + 12, true),
        bitDepth: view.getUint16(body + 14, true),
      };
    } else if (id === "data") {
      data = { offset: body, size };
      break;
    }
    offset = body + size + (size & 1);
  }
  if (!format || !data) throw new Error("WAV fmt or data chunk was not found in the first 1 MiB.");
  if (format.tag !== 1) throw new Error("Only integer PCM WAV (format tag 1) is supported.");
  if (format.channels !== 2) throw new Error("Input must be stereo (2 channels).");
  if (![16, 24].includes(format.bitDepth)) throw new Error("Only 16-bit and 24-bit PCM are supported.");
  if (format.sampleRate < 1) throw new Error("Invalid WAV sample rate.");
  const bytesPerSample = format.bitDepth / 8;
  if (format.blockAlign !== bytesPerSample * 2) throw new Error("Unexpected WAV block alignment.");
  if (data.size % format.blockAlign !== 0) throw new Error("WAV data size is not frame-aligned.");
  const frameCount = data.size / format.blockAlign;
  if (frameCount < 1) throw new Error("WAV data chunk is empty.");
  return { ...format, ...data, frameCount };
}

export function decodePcmChunk(buffer, bitDepth, frames) {
  const view = new DataView(buffer);
  const expectedBytes = frames * 2 * (bitDepth / 8);
  if (![16, 24].includes(bitDepth) || view.byteLength !== expectedBytes) {
    throw new Error("PCM block size or bit depth is invalid.");
  }
  const left = new Float32Array(frames);
  const right = new Float32Array(frames);
  if (bitDepth === 16) {
    for (let i = 0; i < frames; i++) {
      left[i] = view.getInt16(i * 4, true) / 32768;
      right[i] = view.getInt16(i * 4 + 2, true) / 32768;
    }
  } else {
    for (let i = 0; i < frames; i++) {
      const p = i * 6;
      let l = view.getUint8(p) | (view.getUint8(p + 1) << 8) | (view.getUint8(p + 2) << 16);
      let r = view.getUint8(p + 3) | (view.getUint8(p + 4) << 8) | (view.getUint8(p + 5) << 16);
      if (l & 0x800000) l -= 0x1000000;
      if (r & 0x800000) r -= 0x1000000;
      left[i] = l / 8388608;
      right[i] = r / 8388608;
    }
  }
  return { left, right };
}
