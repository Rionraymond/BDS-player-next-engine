# BDS Player Next Engine

Standalone browser-based BDS1 player extracted from BDS-Next.

## Included engine
- Dedicated player UI and local queue.
- Bounded streaming payload reads.
- Full BDS1 payload CRC32 validation before playback.
- Stateful decoding remains sequential for FIR/radix-3 continuity.
- Four concurrent prefetch reads, each up to 512 KiB, committed to the decoder in file order.
- 10-second playback buffer target and 2-second startup prebuffer.
- AudioWorklet playback with ScriptProcessor compatibility fallback.
- Volume is applied after decoding and does not modify the BDS payload.

## Development
The web application lives in `web/`. From that directory run `npm install`, `npm test`, then `npm run dev`.

## Engineering notes
Seeking is intentionally deferred until decoder reset/replay parity is validated. Browser sample-rate support depends on Web Audio. ScriptProcessor mode is a compatibility fallback and is less isolated from the main thread than AudioWorklet. This is a development engine, not yet a production-certified player; real-device, long-file, browser-compatibility and audio-fidelity testing remain necessary.
