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

## Completed engineering steps
1. Restored worker codec modules `wav.js`, `dsf.js`, `wav-output.js`, and `output.js`. Commit `c358b3b`.
2. CI run 52416942865 passed: Node tests, Rust-to-WASM compilation, and Vite production build.
3. Reviewed playback architecture: ordered sequential decode, four bounded parallel reads, two-second prebuffer, ten-second target queue.
4. Added AudioWorklet tests for stereo/partial blocks, pause/resume, underruns/end, and malformed blocks. Commit `5391d5f`.
5. Expanded ScriptProcessor fallback tests for partial blocks, underruns, end notification idempotence, and malformed blocks. Commit `8d51981`.
6. Extracted playback payload coverage/CRC/padding checks into `BdsPlaybackIntegrity`, used by the worker, and added integrity unit tests. Commit `e8dbe3d`.
7. Added lifecycle tests for stale worker messages and resource cleanup on stop. Commit `58cd928`.
8. Added prefetch backpressure regression test for the ten-second buffer target. Commit `67845da`.
9. Investigated CI failure run 52417459598. Root cause was test harness setup: the VM's AudioWorklet realm used a different Float32Array constructor, and one fallback assertion compared float32 values with strict decimal equality. Fixed both test issues in commit `812ee7c073563e331d63a69fe78d82310dbf94fa`.

## Validation status
- Production build passed at commit `c358b3b` (run 52416942865).
- Run 52417459598 failed with 3 test assertions; two AudioWorklet failures were due to cross-realm typed-array validation in the test harness, and one fallback failure was float precision in the assertion.
- Corrected test suite is queued for CI (run 52417711940 at last check).
- Real browser/device playback, long-duration stress, and cross-browser behavior: NOT YET VERIFIED.

## Next steps
10. Confirm corrected test suite and production build pass in CI; repair any remaining genuine failures.
11. Add longer-run bounded-memory simulation and repeated prefetch/drain coverage.
12. Perform real-browser/device validation before calling the player release-ready.

## Caveats
- Corrupt late-file data may already have been heard before final CRC verification.
- Direct browser playback currently supports 8–192 kHz only when AudioContext can run at the exact file rate; this is a browser player limit, not a BDS container/source-rate change.
- CI success does not establish audio transparency or bit-perfect device output.
