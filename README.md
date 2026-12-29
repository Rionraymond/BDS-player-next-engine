# BDS Player Next Engine

A standalone browser-based player for BDS1 v1 `.bds` files. This repository separates playback from the broader BDS Studio application while retaining the Rust/WASM decoder and the original container implementation.

## Features
- Local multi-file queue with previous/next and pause/resume controls.
- Streaming BDS1 playback with full payload CRC32 verification before audio starts.
- Stateful Rust/WASM decoding in a dedicated Worker.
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
This is an experimental development player. The browser build and tests must pass in CI before considering a release. Real-device playback, long-file stress, cross-browser compatibility, and audio-fidelity qualification remain necessary. It is not advertised as bit-perfect device output.
