# bds-core

Rust implementation of the established BDS1 v1 .bds container.

## On-disk compatibility

- 44-byte little-endian BDS1 v1 header.
- UTF-8 JSON object metadata, maximum 1 MiB.
- Radix-3 payload, five ternary symbols per byte.
- CRC-32/ISO-HDLC covers the payload only, matching the existing BDS1 v1 implementation.
- No BDSN magic, 160-byte header, BDCH chunks, or BDIX index.
- OSR32 maps to BDS4 and OSR64 maps to BDS8 while retaining the same BDS1 v1 file layout.

## Implemented

The BDS1 reader/writer keeps the legacy file layout unchanged; profile selection is carried by the existing OSR header field.

- Full-slice parser with strict header/size/metadata/payload/CRC/padding validation.
- Streaming writer using Write + Seek; payload is written incrementally and the 44-byte header is patched at finalization.
- Streaming reader using caller-owned buffers and incremental payload CRC validation.
- Existing JSON metadata remains extensible for source provenance, profile name, encoder details, conversion data, artwork references, and lyrics fields.

## Important limits

BDS1 v1 has one contiguous payload and no chunk headers or seek index. Streaming processing is supported at the I/O/API level; random access to arbitrary encoded chunks is not part of this legacy container. The reader validates payload CRC and final Radix-3 padding when finish() is called.

This crate validates container structure only. It does not certify encoder/decoder audio fidelity.
