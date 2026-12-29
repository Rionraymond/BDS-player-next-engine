import test from "node:test";
import assert from "node:assert/strict";
import { parseBdsHeader } from "../src/bds.js";

function makeHeader(sampleRate, osr) {
  const metadata = new TextEncoder().encode(JSON.stringify({
    codec: "BDS", profile: osr === 32 ? "BDS4" : "BDS8", osr,
  }));
  const payloadSize = Math.ceil((2 * osr) / 5);
  const header = new Uint8Array(44);
  const view = new DataView(header.buffer);
  header.set(new TextEncoder().encode("BDS1"), 0);
  view.setUint16(4, 1, true);
  view.setUint16(6, 44, true);
  view.setUint32(8, sampleRate, true);
  view.setUint8(12, 24);
  view.setUint8(13, 2);
  view.setUint16(14, osr, true);
  view.setBigUint64(20, 1n, true);
  view.setBigUint64(28, BigInt(payloadSize), true);
  view.setUint32(40, metadata.length, true);
  return { header, metadata, fileSize: 44 + metadata.length + payloadSize };
}

test("BDS1 parser accepts BDS4 rates below 192 kHz", () => {
  const fixture = makeHeader(176_400, 32);
  const parsed = parseBdsHeader(fixture.header, fixture.metadata, fixture.fileSize);
  assert.equal(parsed.sampleRate, 176_400);
  assert.equal(parsed.osr, 32);
});

test("BDS1 parser rejects BDS4 at 192 kHz and accepts BDS8", () => {
  const bds4 = makeHeader(192_000, 32);
  assert.throws(
    () => parseBdsHeader(bds4.header, bds4.metadata, bds4.fileSize),
    /BDS4 \/ OSR32 is not valid at 192 kHz or above/,
  );
  const bds8 = makeHeader(192_000, 64);
  const parsed = parseBdsHeader(bds8.header, bds8.metadata, bds8.fileSize);
  assert.equal(parsed.sampleRate, 192_000);
  assert.equal(parsed.osr, 64);
});
