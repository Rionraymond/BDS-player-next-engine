# BDS Player Next Engine

Standalone browser player for the existing BDS1 v1 `.bds` container.

## Current input support

- RIFF/WAVE, integer PCM only: stereo, 16-bit or 24-bit. Native WAV sample rate and source bit depth are preserved in the BDS1 header.
- BDS1 v1 .bds input can be decoded to stereo PCM WAV at the stored sample rate and 16/24-bit depth. CRC32, Radix-3 padding, metadata, and frame geometry are checked by the Rust decoder. Newly encoded files carry per-channel pre-roll and post-roll guards for finite-file boundary reconstruction; legacy files without guards retain the older edge behavior. WAV quantization uses deterministic TPDF dither seeded from the BDS payload CRC and sample format.
- DSF, stereo 1-bit DSD64/DSD128/DSD256/DSD512. The worker reads DSF channel-block pairs incrementally, unpacks LSB-first DSD bits, applies the rational 10/147 conversion with bounded fractional-delay alignment, then encodes as BDS8 / OSR64.
- PCM profile selection: BDS4 / OSR32 for 44.1–96 kHz; BDS8 / OSR64 outside that range. DSF-derived PCM always uses BDS8.
- WAV processing uses 2,048-frame worker blocks. DSF processing uses the DSF per-channel block geometry and does not buffer the full source or converted PCM file.
- Left/right modulator overload and near-full-scale counters are reported after encoding. An overload warning does not automatically discard the file.
- Output remains one contiguous BDS1 v1 payload with CRC32. No .bdsn, file-level chunks, or index is introduced.

Direct BDS playback is available through AudioWorklet for files whose stored PCM rate is 8–192 kHz and only when the browser can create an AudioContext at that exact rate. The BDS1 payload CRC32 is accumulated incrementally from the exact payload blocks consumed by the stateful decoder, so checksum I/O overlaps decoding and playback rather than delaying startup. The final CRC comparison is possible only after the last payload block has been processed; if it fails, playback is stopped and an integrity error is reported. Playback uses bounded decode chunks and a prebuffered stereo AudioWorklet queue. Other rates use the decode-to-WAV preview/save path. This is ordinary browser audio output, not bit-perfect device output.

Not supported: DFF/DSDIFF, FLAC, ALAC, mono/multichannel WAV, IEEE-float WAV, WAVE_FORMAT_EXTENSIBLE, RF64, and device-level verification.

## Dedicated BDS Player

Open `player.html` for the dedicated playback interface. It accepts multiple local `.bds` files, maintains a session queue, displays the current BDS profile/sample rate/bit depth and duration, and provides previous/next, pause/resume, and volume controls. The queue and selected files remain local to the browser session.

Playback reuses the streaming decoder path rather than decoding the complete track to a temporary WAV:

1. Read the 44-byte BDS1 header and bounded JSON metadata using `Blob.slice()`.
2. Validate file geometry and metadata before playback.
3. Accumulate CRC32 as each payload block is decoded, using the same bytes delivered to the stateful decoder. This avoids a separate full-file scan before playback; final checksum comparison occurs when the last payload block is processed.
4. Keep one stateful Rust/WASM block decoder in a dedicated Worker; decode payload chunks in order so FIR and radix-3 state continue across chunk boundaries.
5. Transfer decoded stereo Float32 PCM blocks to the playback queue. The default queue target is ten seconds and playback starts after a two-second prebuffer (or earlier only when a shorter file has fully decoded).
6. AudioWorklet drains the queue on the audio rendering thread. If a browser origin prevents loading the worklet module (for example, some local `file://` contexts), the player falls back to a ScriptProcessor queue while keeping BDS validation and decoding in the dedicated Worker. The fallback is a compatibility path and is less isolated from the main thread than AudioWorklet. The main thread prefetches up to four 512 KiB payload ranges concurrently with `Blob.slice().arrayBuffer()`, then transfers them to the worker in original file order. This overlaps file reads without parallelizing the stateful decoder: the Rust decoder still processes each block sequentially so FIR and radix-3 state are preserved. The worker continues decoding only while the queued plus in-flight frames are below the ten-second target; memory usage is bounded independently of track duration.

The player reports buffer depth and underrun count. Volume is applied after decoding in the browser output chain; it does not modify the BDS data. The progress display is playback telemetry, not a seek control. Seeking is intentionally not exposed until a validated decoder reset/replay path can preserve stateful FIR boundary behavior and pass parity tests.

## Build

Install Rust, the wasm32-unknown-unknown target, wasm-pack, and Node.js 20+.

From this directory:

```sh
npm install
npm run dev
```

For a production bundle:

```sh
npm run build
npm run preview
```

The build script runs wasm-pack against ../rust and writes generated bindings into web/pkg. The generated package is intentionally not committed.

## Memory and quality limitations

The browser uses the streaming Rust BDS writer and block decoder. BDS input can be decoded to PCM WAV or played directly through an AudioWorklet at supported sample rates during incremental CRC32 validation; this is not a direct bit-perfect audio-device path. In Chrome/Edge, a user-selected File System Access API destination receives the prefix and bounded payload blocks directly. Where that picker is unavailable, the worker uses a temporary Origin Private File System (OPFS) file and exposes the completed file as a download Blob. Only browsers without both storage APIs use the 256 MiB in-memory fallback. All paths patch the existing 44-byte header at finalization and preserve the same contiguous BDS1 v1 payload.

The DSF worker validates stereo channel-block geometry before processing, and it sends each left/right block pair to a stateful WebAssembly converter. A bounded 48-tap fractional-delay queue compensates the DSD-to-PCM FIR delay; the converter emits exactly the nominal 10/147 PCM duration. The DSF source rate, bit count, FIR edges, attenuation target, and delay are recorded in JSON metadata.

The decoder returns the exact declared PCM frame count. New BDS files include paired pre-roll/post-roll metadata and deterministic full-boundary parity tests pass for BDS4/BDS8; broader real-audio transparency qualification remains open. It applies deterministic TPDF dither during conversion from normalized f64 samples to integer WAV; identical BDS inputs produce repeatable output. The DSP coefficients remain experimental. Measured low-level tracking and reconstructed-PCM transparency are not approved for a high-resolution release. Successful encoding does not imply lossless, transparent, or bit-perfect output.
