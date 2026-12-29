import test from "node:test";
import assert from "node:assert/strict";
import { BdsPlaybackIntegrity } from "../src/playback-integrity.js";
import { crc32Bytes } from "../src/bds-integrity.js";

function fixture() {
  const payload = new Uint8Array(13);
  payload[12] = 241; // Base-3 least-significant padding digit is neutral (1).
  return {
    payload,
    integrity: new BdsPlaybackIntegrity({
      payloadSize: payload.length,
      expectedCrc32: crc32Bytes(payload),
      frameCount: 1,
      channels: 2,
      osr: 32,
    }),
  };
}

test("playback integrity accepts exact ordered payload coverage across chunks", () => {
  const { payload, integrity } = fixture();
  integrity.update(0, payload.subarray(0, 4));
  integrity.update(4, payload.subarray(4, 9));
  integrity.update(9, payload.subarray(9));
  assert.equal(integrity.finalize(), crc32Bytes(payload));
});

test("playback integrity rejects gaps, duplicates, and out-of-order offsets", () => {
  const { payload, integrity } = fixture();
  assert.throws(() => integrity.update(1, payload.subarray(0, 2)), /missing, duplicated, or out of order/);
  integrity.update(0, payload.subarray(0, 4));
  assert.throws(() => integrity.update(0, payload.subarray(4, 8)), /missing, duplicated, or out of order/);
  assert.throws(() => integrity.update(5, payload.subarray(4, 8)), /missing, duplicated, or out of order/);
});

test("playback integrity refuses incomplete payload and truncated block coverage", () => {
  const { payload, integrity } = fixture();
  integrity.update(0, payload.subarray(0, 12));
  assert.throws(() => integrity.finalize(), /complete payload was not processed/);
});

test("playback integrity rejects CRC mismatch and invalid radix-3 symbols", () => {
  const { payload } = fixture();
  const badCrc = new BdsPlaybackIntegrity({
    payloadSize: payload.length, expectedCrc32: 0, frameCount: 1, channels: 2, osr: 32,
  });
  badCrc.update(0, payload);
  assert.throws(() => badCrc.finalize(), /CRC32 mismatch/);
  const invalid = new BdsPlaybackIntegrity({
    payloadSize: 13, expectedCrc32: 0, frameCount: 1, channels: 2, osr: 32,
  });
  const invalidBytes = new Uint8Array(13);
  invalidBytes[2] = 243;
  assert.throws(() => invalid.update(0, invalidBytes), /invalid radix-3 byte/);
});

test("playback integrity rejects non-neutral padding", () => {
  const payload = new Uint8Array(13);
  payload[12] = 242; // final base-3 digit is 2, not the required neutral digit 1.
  const integrity = new BdsPlaybackIntegrity({
    payloadSize: payload.length,
    expectedCrc32: crc32Bytes(payload),
    frameCount: 1,
    channels: 2,
    osr: 32,
  });
  integrity.update(0, payload);
  assert.throws(() => integrity.finalize(), /non-neutral radix-3 padding/);
});


test("playback integrity state is single-use after successful finalization", () => {
  const { payload, integrity } = fixture();
  integrity.update(0, payload);
  const expected = crc32Bytes(payload);
  assert.equal(integrity.finalize(), expected);
  assert.throws(() => integrity.finalize(), /already finalized/);
  assert.throws(() => integrity.update(0, payload), /already finalized/);
});

test("playback integrity rejects invalid payload geometry at construction", () => {
  const invalidCases = [
    { payloadSize: 0, expectedCrc32: 0, frameCount: 1, channels: 2, osr: 32 },
    { payloadSize: 13, expectedCrc32: 0, frameCount: 0, channels: 2, osr: 32 },
    { payloadSize: 13, expectedCrc32: 0, frameCount: 1, channels: 1, osr: 32 },
    { payloadSize: 13, expectedCrc32: 0, frameCount: 1, channels: 2, osr: 16 },
    { payloadSize: 13, expectedCrc32: -1, frameCount: 1, channels: 2, osr: 32 },
    { payloadSize: 13, expectedCrc32: 0x1_0000_0000, frameCount: 1, channels: 2, osr: 32 },
  ];
  for (const options of invalidCases) {
    assert.throws(() => new BdsPlaybackIntegrity(options), /Invalid BDS1 playback integrity geometry/);
  }
});
