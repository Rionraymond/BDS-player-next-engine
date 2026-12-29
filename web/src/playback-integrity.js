import { createCrc32State, updateCrc32, finalizeCrc32 } from "./bds-integrity.js";

/** Enforces exact sequential payload coverage while calculating the final BDS1 CRC32. */
export class BdsPlaybackIntegrity {
  constructor({ payloadSize, expectedCrc32, frameCount, channels, osr }) {
    if (!Number.isSafeInteger(payloadSize) || payloadSize < 1
        || !Number.isSafeInteger(frameCount) || frameCount < 1
        || channels !== 2 || ![32, 64].includes(osr)
        || !Number.isInteger(expectedCrc32) || expectedCrc32 < 0 || expectedCrc32 > 0xffffffff) {
      throw new Error("Invalid BDS1 playback integrity geometry.");
    }
    this.payloadSize = payloadSize;
    this.expectedCrc32 = expectedCrc32 >>> 0;
    this.frameCount = frameCount;
    this.channels = channels;
    this.osr = osr;
    this.nextOffset = 0;
    this.crcState = createCrc32State();
    this.finalized = false;
  }

  update(offset, bytes) {
    if (this.finalized) throw new Error("BDS1 playback integrity state is already finalized.");
    if (!Number.isSafeInteger(offset) || !(bytes instanceof Uint8Array)
        || bytes.byteLength < 1 || offset !== this.nextOffset
        || offset + bytes.byteLength > this.payloadSize) {
      throw new Error("BDS1 playback payload blocks are missing, duplicated, or out of order.");
    }
    updateCrc32(this.crcState, bytes);
    this.nextOffset += bytes.byteLength;
  }

  finalize() {
    if (this.finalized) throw new Error("BDS1 playback integrity state is already finalized.");
    if (this.nextOffset !== this.payloadSize
        || this.crcState.bytesProcessed !== this.payloadSize) {
      throw new Error("BDS1 payload CRC32 cannot be finalized because the complete payload was not processed.");
    }
    const actualCrc = finalizeCrc32(this.crcState);
    if (actualCrc !== this.expectedCrc32) {
      throw new Error("BDS1 payload CRC32 mismatch. Playback stopped; the file may be corrupted.");
    }
    const symbols = BigInt(this.frameCount) * BigInt(this.channels) * BigInt(this.osr);
    const paddingCount = Number(BigInt(this.payloadSize) * 5n - symbols);
    if (paddingCount < 0 || paddingCount > 4) {
      throw new Error("BDS1 payload size does not match its radix-3 frame geometry.");
    }
    if (paddingCount > 0) {
      const lastByte = this.crcState.lastByte;
      for (let digitIndex = 5 - paddingCount; digitIndex < 5; digitIndex += 1) {
        const power = 3 ** (4 - digitIndex);
        if (Math.floor(lastByte / power) % 3 !== 1) {
          throw new Error("BDS1 payload has non-neutral radix-3 padding.");
        }
      }
    }
    this.finalized = true;
    return actualCrc;
  }
}
