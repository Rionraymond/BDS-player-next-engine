/** Build a little-endian stereo integer PCM RIFF/WAVE header. */
/** Deterministic TPDF dither generator; one LSB peak per sample. */
export class TpdfDither {
  constructor(seed = 0x6d2b79f5) {
    this.state = seed >>> 0;
    if (this.state === 0) this.state = 0x6d2b79f5;
  }

  nextUniform() {
    let value = this.state;
    value ^= value << 13;
    value ^= value >>> 17;
    value ^= value << 5;
    this.state = value >>> 0;
    return this.state / 0x1_0000_0000;
  }

  nextTpdf() {
    return this.nextUniform() - this.nextUniform();
  }
}

export function makePcmWavHeader(sampleRate, bitDepth, frameCount) {
  if (!Number.isSafeInteger(sampleRate) || sampleRate <= 0
      || ![16, 24].includes(bitDepth)
      || !Number.isSafeInteger(frameCount) || frameCount < 0) {
    throw new Error("Invalid PCM WAV output geometry.");
  }
  const bytesPerSample = bitDepth / 8;
  const blockAlign = 2 * bytesPerSample;
  const dataSize = frameCount * blockAlign;
  if (!Number.isSafeInteger(dataSize) || dataSize > 0xffff_ffff - 36
      || sampleRate * blockAlign > 0xffff_ffff) {
    throw new Error("PCM WAV output exceeds the RIFF 32-bit size limit.");
  }
  const header = new Uint8Array(44);
  const view = new DataView(header.buffer);
  const write = (offset, value) => header.set(new TextEncoder().encode(value), offset);
  write(0, "RIFF");
  view.setUint32(4, 36 + dataSize, true);
  write(8, "WAVE");
  write(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 2, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * blockAlign, true);
  view.setUint16(32, blockAlign, true);
  view.setUint16(34, bitDepth, true);
  write(36, "data");
  view.setUint32(40, dataSize, true);
  return header;
}

/** Convert interleaved normalized f64 stereo samples to signed 16/24-bit PCM. */
export function encodePcmBlock(interleaved, bitDepth, dither = null) {
  if (![16, 24].includes(bitDepth) || interleaved.length % 2 !== 0) {
    throw new Error("Invalid interleaved stereo PCM block.");
  }
  const bytesPerSample = bitDepth / 8;
  const output = new Uint8Array(interleaved.length * bytesPerSample);
  const view = new DataView(output.buffer);
  const scale = 2 ** (bitDepth - 1);
  const maximum = scale - 1;
  const minimum = -scale;
  for (let i = 0; i < interleaved.length; i++) {
    const rawSample = Number(interleaved[i]);
    if (!Number.isFinite(rawSample)) throw new Error("Decoder produced a non-finite PCM sample.");
    const sample = Math.max(-1, Math.min(1, rawSample));
    const ditherLsb = dither ? dither.nextTpdf() : 0;
    const scaled = sample * scale + ditherLsb;
    let value = scaled < 0
      ? Math.ceil(scaled - 0.5)
      : Math.floor(scaled + 0.5);
    value = Math.max(minimum, Math.min(maximum, value));
    const offset = i * bytesPerSample;
    if (bitDepth === 16) {
      view.setInt16(offset, value, true);
    } else {
      const packed = value < 0 ? 0x1000000 + value : value;
      output[offset] = packed & 0xff;
      output[offset + 1] = (packed >>> 8) & 0xff;
      output[offset + 2] = (packed >>> 16) & 0xff;
    }
  }
  return output;
}

export async function finalizeWavFile(writable, header) {
  if (!(header instanceof Uint8Array) || header.byteLength !== 44) {
    throw new Error("PCM WAV finalization requires a 44-byte header.");
  }
  await writable.seek(0);
  await writable.write(header);
  await writable.close();
}
