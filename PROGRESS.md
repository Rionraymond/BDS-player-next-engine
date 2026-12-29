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

## Completed steps
1. Restored `wav.js`, `dsf.js`, `wav-output.js`, and `output.js` required by the Vite production bundle. Commit `c358b3bdf018583ab09bda7b8e8d3d13e95712ea`.
2. Verified CI run 52416942865: `test-and-build` succeeded, including Node tests, Rust-to-WASM compilation, and Vite production build.
3. Reviewed realtime-player, AudioWorklet, fallback queue, and worker playback/integrity flow. Confirmed bounded four-read prefetch, ordered worker delivery, sequential decoding, two-second prebuffer, and ten-second target queue.
4. Added isolated AudioWorklet processor tests using a mocked worklet runtime:
   - Stereo order and partial block consumption.
   - Pause/resume retains queued frames.
   - Underrun accounting and end-of-stream completion.
   - Malformed stereo block rejection.
   - Commit: pending (this progress entry is committed with the test).

## Validation status
- CI production build: PASS at commit c358b3b (run 52416942865).
- Existing tests: PASS at that commit.
- New AudioWorklet tests: added; pending CI.
- Real browser/device playback, long-duration stress, and cross-browser behavior: NOT YET VERIFIED.

## Next steps
5. Expand ScriptProcessor fallback tests for partial blocks, underruns, malformed input, and end-of-stream idempotence.
6. Add worker-level tests for strict payload ordering, truncated chunks, CRC mismatch, invalid radix-3 bytes, neutral padding, and exact frame count.
7. Add lifecycle tests for stop/restart and stale worker messages.
8. Add bounded-memory/long-file simulations and prefetch backpressure tests.
9. Re-run CI after each meaningful change and update this log after each completed step.
10. Perform real-browser/device validation before calling the player release-ready.

## Caveats
- A corrupt late-file region may already have been heard before final CRC verification.
- Direct browser playback currently supports 8–192 kHz only when AudioContext can run at the exact file rate; this is a browser player limit, not a change to BDS source-rate/container rules.
- CI success does not establish audio transparency or bit-perfect device output.
