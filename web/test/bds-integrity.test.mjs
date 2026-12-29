import test from "node:test";
import assert from "node:assert/strict";
import { createCrc32State, updateCrc32, finalizeCrc32, crc32Bytes, validateBdsPayload } from "../src/bds-integrity.js";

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

function makeFixture(lastByte = 241) {
  const payload = new Uint8Array(13);
  payload[12] = lastByte;
  return {
    payload,
    bds: {
      payloadOffset: 44, payloadSize: payload.length,
      payloadCrc32: crc32Bytes(payload), frameCount: 1, channels: 2, osr: 32,
    },
    file: {
      size: 57,
      slice(start, end) {
        return { arrayBuffer: async () => payload.slice(start - 44, end - 44).buffer };
      },
    },
  };
}

test("streaming payload validation reads exact chunks and reports completion", async () => {
  const { bds, file } = makeFixture();
  const reads = [];
  const progress = [];
  const trackedFile = {
    slice(start, end) {
      reads.push([start, end]);
      return file.slice(start, end);
    },
  };
  const result = await validateBdsPayload(trackedFile, bds, {
    chunkSize: 5,
    onProgress: value => progress.push(value),
  });
  assert.deepEqual(reads, [[44, 49], [49, 54], [54, 57]]);
  assert.deepEqual(progress, [5 / 13, 10 / 13, 1]);
  assert.deepEqual(result, { crc32: bds.payloadCrc32, payloadBytes: 13 });
});

test("streaming payload validation rejects truncated reads and supports cancellation", async () => {
  const { bds, payload } = makeFixture();
  const truncatedFile = {
    size: 57,
    slice(start, end) {
      return { arrayBuffer: async () => payload.slice(0, Math.max(0, end - start - 1)).buffer };
    },
  };
  await assert.rejects(validateBdsPayload(truncatedFile, bds, { chunkSize: 8 }), /payload is truncated/);
  await assert.rejects(
    validateBdsPayload(truncatedFile, bds, { shouldCancel: () => true }),
    error => error.name === "AbortError",
  );
});

test("streaming payload validation rejects invalid chunk sizes and geometry", async () => {
  const { bds, file } = makeFixture();
  await assert.rejects(validateBdsPayload(file, bds, { chunkSize: 0 }), /chunk size/);
  for (const invalid of [
    { ...bds, payloadOffset: -1 },
    { ...bds, payloadOffset: Number.MAX_SAFE_INTEGER },
    { ...bds, payloadOffset: 45 },
    { ...bds, channels: 1 },
    { ...bds, osr: 16 },
    { ...bds, payloadCrc32: -1 },
    { ...bds, payloadSize: 12 },
  ]) {
    await assert.rejects(validateBdsPayload(file, invalid), /Invalid BDS1 integrity validation geometry|does not match its radix-3 frame geometry/);
  }
});

test("streaming payload validation rejects CRC mismatch and non-neutral padding", async () => {
  const { file, bds } = makeFixture();
  await assert.rejects(validateBdsPayload(file, { ...bds, payloadCrc32: (bds.payloadCrc32 ^ 1) >>> 0 }), /CRC32 mismatch/);
  const badPadding = makeFixture(242);
  await assert.rejects(validateBdsPayload(badPadding.file, badPadding.bds), /non-neutral radix-3 padding/);
});


test("streaming payload validation rejects invalid radix-3 bytes before reporting progress", async () => {
  const payload = new Uint8Array(13);
  payload[0] = 243;
  payload[12] = 241;
  const bds = {
    payloadOffset: 44, payloadSize: payload.length,
    payloadCrc32: crc32Bytes(payload), frameCount: 1, channels: 2, osr: 32,
  };
  const progress = [];
  const file = {
    size: 57,
    slice(start, end) {
      return { arrayBuffer: async () => payload.slice(start - 44, end - 44).buffer };
    },
  };
  await assert.rejects(
    validateBdsPayload(file, bds, { chunkSize: 5, onProgress: value => progress.push(value) }),
    /invalid radix-3 byte/,
  );
  assert.deepEqual(progress, []);
});
