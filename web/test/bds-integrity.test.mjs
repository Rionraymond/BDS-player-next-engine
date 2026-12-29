import test from "node:test";
import assert from "node:assert/strict";
import { createCrc32State, updateCrc32, finalizeCrc32, crc32Bytes } from "../src/bds-integrity.js";

test("incremental CRC32 is identical across arbitrary chunk boundaries", () => {
  const bytes = Uint8Array.from({ length: 4097 }, (_, index) => (index * 37) % 243);
  const expected = crc32Bytes(bytes);
  const state = createCrc32State();
  for (let offset = 0; offset < bytes.length; offset += 113) {
    updateCrc32(state, bytes.subarray(offset, Math.min(bytes.length, offset + 113)));
  }
  assert.equal(finalizeCrc32(state), expected);
  assert.equal(state.bytesProcessed, bytes.length);
});

test("incremental CRC32 rejects invalid radix-3 payload bytes", () => {
  const state = createCrc32State();
  assert.throws(() => updateCrc32(state, Uint8Array.of(243)), /invalid radix-3 byte/);
});

test("CRC32 matches the standard IEEE 802.3 check vector", () => {
  assert.equal(crc32Bytes(new TextEncoder().encode("123456789")), 0xcbf43926);
});

test("incremental CRC32 state records exact byte coverage", () => {
  const state = createCrc32State();
  updateCrc32(state, Uint8Array.of(0, 1, 2));
  updateCrc32(state, Uint8Array.of(240, 241, 242));
  assert.equal(state.bytesProcessed, 6);
  assert.equal(state.lastByte, 242);
});
