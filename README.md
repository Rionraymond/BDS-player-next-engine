# BDS Player Next Engine

A standalone browser-based player for BDS1 v1 `.bds` files. This repository separates playback from the broader BDS Studio application while retaining the Rust/WASM decoder and the original container implementation.

## Features
- Local multi-file queue with search, per-track removal, clear queue, drag-and-drop, shuffle, repeat, keyboard shortcuts, and pause/resume controls.
- Streaming BDS1 playback with incremental CRC32 accumulation during sequential decode; final payload verification completes after the final block.
- Stateful Rust/WASM decoding in a dedicated Worker.
- Current supported player input: BDS1 v1 `.bds`; WAV/DSF conversion is handled by the separate encoder worker. Other codecs are not yet available in the player.
- Up to four concurrent 512 KiB payload prefetch reads, delivered to the decoder in file order.
- Ten-second playback buffer target and two-second startup prebuffer.
- AudioWorklet output with a ScriptProcessor compatibility fallback.
- Volume applied after decoding; BDS payload bytes are not modified.

## Build
Requirements: Node.js 20+, Rust stable, the `wasm32-unknown-unknown` target, and `wasm-pack`.

```sh
cd web
npm install
npm run dev
```

Open `/player.html`. For production, run `npm run build` and `npm run preview`.

## Validation status
This is an experimental development player. CI covers automated tests, Rust/WASM compilation, and the production web build. Real-device playback, long-duration browser stress, cross-browser compatibility, and audio-fidelity qualification remain outstanding. Because CRC32 is finalized after the final payload block, corrupted data late in a file may already have reached playback before the final integrity result is known. It is not advertised as bit-perfect device output.
