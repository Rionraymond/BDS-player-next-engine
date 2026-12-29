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
1. Restored required worker codec modules (`wav.js`, `dsf.js`, `wav-output.js`, `output.js`). Commit `c358b3b`.
2. CI run 52416942865 passed: Node tests, Rust-to-WASM compilation, and Vite production build.
3. Reviewed realtime player, worker, AudioWorklet, and fallback queue; confirmed ordered sequential decode, four bounded parallel reads, two-second prebuffer, and ten-second target.
4. Added AudioWorklet tests for stereo/partial-block behavior, pause/resume, underruns/end-of-stream, and malformed blocks. Commit `5391d5f9d1eb6fbf1850466f6127d894acc80a7b`.
5. Expanded ScriptProcessor fallback tests for partial block consumption, underrun accounting, exactly-once end notification, and malformed block rejection. Commit: pending (this progress entry is committed with the tests).

## Validation status
- CI before new tests: PASS (run 52416942865).
- AudioWorklet and expanded fallback tests: committed; pending CI.
- Real browser/device playback, long-duration stress, and cross-browser behavior: NOT YET VERIFIED.

## Next steps
6. Add worker-level tests for strict payload ordering, truncated chunks, CRC mismatch, invalid radix-3 bytes, neutral padding, and exact frame count.
7. Add lifecycle tests for stop/restart and stale worker messages.
8. Add bounded-memory/long-file simulations and prefetch backpressure tests.
9. Re-run CI after each meaningful change and update this log after each completed step.
10. Perform real-browser/device validation before calling the player release-ready.

## Caveats
- Corrupt late-file data may already have been heard before final CRC verification.
- Direct browser playback currently supports 8–192 kHz only when AudioContext can run at the exact file rate; this is a browser player limit, not a change to BDS source-rate/container rules.
- CI success does not establish audio transparency or bit-perfect device output.
