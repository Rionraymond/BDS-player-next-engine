# BDS Player Next Engine — Progress Log

Last updated: 2026-12-29 (UTC)
Repository: https://github.com/Rionraymond/BDS-player-next-engine
Branch: main

## Working rules
- Keep the existing BDS1 v1 container and `.bds` extension.
- Do not claim bit-perfect output or production readiness without device-level and real-audio validation.
- CRC32 is accumulated from payload bytes consumed by the sequential decoder; the final comparison can only happen after the last payload block.
- Keep the stateful decoder sequential. Parallelize bounded file reads only.
- Record every completed engineering step here, then commit this file with the code change.

## Confirmed completed steps
1. Restored the four worker codec modules required by the Vite production bundle: `wav.js`, `dsf.js`, `wav-output.js`, and `output.js`.
   - Commit: `c358b3bdf018583ab09bda7b8e8d3d13e95712ea`.
2. Verified GitHub Actions for that commit.
   - Run: https://github.com/Rionraymond/BDS-player-next-engine/actions/runs/52416942865
   - Job `test-and-build`: completed successfully.
   - This confirms the current automated Node tests, Rust-to-WASM build, and Vite production build pass in CI.
3. Reviewed the current realtime player and AudioWorklet implementation.
   - Playback uses a two-second prebuffer and a ten-second target queue.
   - Payload reads are prefetched concurrently (up to four 512 KiB ranges) and posted to the worker in file order.
   - The worker remains the single sequential decoder and performs incremental CRC32.
   - Seeking remains intentionally disabled pending decoder reset/replay parity tests.

## Current validation status
- Automated CI build: PASS (run 52416942865).
- Existing Node tests: PASS as part of that CI run.
- Rust/WASM compilation: PASS as part of that CI run.
- Vite production bundle: PASS as part of that CI run.
- Real browser playback, long-duration stress, underrun behavior under load, and physical audio-device behavior: NOT YET VERIFIED.
- Cross-browser compatibility: NOT YET VERIFIED.

## Next engineering steps
4. Add focused tests for AudioWorklet queue behavior: stereo interleaving, partial block consumption, pause/resume, end-of-stream, malformed blocks, and underrun accounting.
5. Add equivalent tests for the ScriptProcessor fallback queue.
6. Add worker-level playback integrity tests for exact sequential offset coverage, truncated/missing chunks, CRC mismatch, invalid radix-3 bytes, padding, and frame-count completion.
7. Add player lifecycle tests for stop/restart and stale worker messages/generation isolation.
8. Add bounded-memory/long-file simulations and prefetch backpressure tests.
9. Re-run CI after each meaningful code change; update this log after each completed step.
10. Only after automated tests pass, perform actual browser/device validation and document browser-specific limits.

## Important caveats
- Incremental CRC does not guarantee that a corrupt late-file region is detected before it is heard; final CRC verification occurs at end of payload processing.
- Browser playback currently supports 8–192 kHz only when the browser creates an AudioContext at the exact file rate. This is a player/browser limit, not a change to the BDS container's broader source-rate specification.
- The current successful CI run is not proof of transparent audio quality or bit-perfect device output.
