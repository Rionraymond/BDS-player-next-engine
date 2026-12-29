# BDS Player Next Engine — Progress Log

Last updated: 2026-12-29 (UTC)
Repository: https://github.com/Rionraymond/BDS-player-next-engine
Branch: main

## Working rules
- Preserve BDS1 v1 and the `.bds` extension.
- Do not claim bit-perfect output or production readiness without device-level and real-audio validation.
- CRC32 is accumulated from payload bytes consumed by the sequential decoder; final comparison occurs after the last payload block.
- Keep the stateful decoder sequential; parallelize bounded file reads only.
- Update this log after every completed engineering step.

## Completed steps
1. Restored worker codec modules `wav.js`, `dsf.js`, `wav-output.js`, and `output.js`. Commit `c358b3b`.
2. CI run 52416942865 passed: Node tests, Rust-to-WASM compilation, and Vite production build.
3. Reviewed playback architecture: ordered sequential decode, four bounded parallel reads, two-second prebuffer, ten-second target queue.
4. Added AudioWorklet tests for stereo/partial blocks, pause/resume, underruns/end, and malformed blocks. Commit `5391d5f9d1eb6fbf1850466f6127d894acc80a7b`.
5. Expanded ScriptProcessor fallback tests for partial blocks, underruns, end notification idempotence, and malformed blocks. Commit `8d51981ed6c2c364f69c7b690ef6964015b24d6a`.
6. Extracted playback payload coverage/CRC/padding checks into `BdsPlaybackIntegrity`, used by the worker, and added unit tests for exact ordered coverage, gaps/duplicates/out-of-order chunks, incomplete payload, CRC mismatch, invalid radix-3 bytes, and non-neutral padding. Corrected the incomplete-payload test to validate failure at finalization rather than at an otherwise valid partial update. Commit: `e8dbe3da982677672e07b93e9cd86409c6481db6`; CI pending.

## Validation status
- CI passed before the latest test additions (run 52416942865).
- New AudioWorklet/fallback/integrity tests: pending CI.
- Real browser/device playback, long-duration stress, and cross-browser behavior: NOT YET VERIFIED.

## Next steps
7. Added lifecycle tests confirming stale-generation worker messages are ignored and stop tears down worker/audio resources and resets counters. Commit: `e8dbe3da982677672e07b93e9cd86409c6481db6`; CI pending.
8. Add bounded-memory/long-file simulations and prefetch backpressure tests.
9. Re-run CI after each meaningful change; update this log after each completed step.
10. Perform real-browser/device validation before calling the player release-ready.

## Caveats
- Corrupt late-file data may already have been heard before final CRC verification.
- Direct browser playback currently supports 8–192 kHz only when AudioContext can run at the exact file rate; this is a browser player limit, not a BDS container/source-rate change.
- CI success does not establish audio transparency or bit-perfect device output.
