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
- Run 52417711940 completed with 22/23 tests passing. Remaining failure was another strict equality check against Float32Array output in the AudioWorklet partial-block test; this was a test precision issue, not a playback-order failure. Replaced those comparisons with 1e-6 tolerances in commit `7b9f2fb`.
10. Run 52418103454 passed: all Node tests, Rust-to-WASM compilation, and Vite production build succeeded.
- Real browser/device playback, long-duration stress, and cross-browser behavior: NOT YET VERIFIED.

## Next steps
11. Add longer-run bounded-memory simulation and repeated prefetch/drain coverage; this regression test is now added locally to the test suite.
12. Validate the long-file simulation in CI and fix any genuine defects.
13. Perform real-browser/device validation before calling the player release-ready.

## Caveats
- Corrupt late-file data may already have been heard before final CRC verification.
- Direct browser playback currently supports 8–192 kHz only when AudioContext can run at the exact file rate; this is a browser player limit, not a BDS container/source-rate change.
- CI success does not establish audio transparency or bit-perfect device output.


## Latest follow-up
- Run 52417711940 failed only the first AudioWorklet partial-block assertion: strict decimal equality was inappropriate for Float32 output (`0.1` is represented approximately). All other 22 tests passed. The assertion is now changed to epsilon comparisons; awaiting validation in the next CI run.


## Long-file simulation added
- Added a synthetic 16 MiB payload test that resolves each four-read batch in reverse completion order, verifies sequential transfer offsets, checks each read is at most 512 KiB, and measures peak outstanding read bytes (maximum 2 MiB). The test simulates queue drain between batches; it does not claim a real-time browser memory benchmark.
- CI run 52418629052 exposed a test-harness accounting error: completed file reads remained counted as outstanding until after worker-message handling, even though the read promises had already resolved. This made the synthetic peak-memory assertion overcount buffers during the simulated decode handoff. The test now decrements outstanding bytes at read resolution and tracks active read count independently from the pending queue. This corrects the measurement model; it does not change player runtime code.
- Corrected regression test and updated validation status; awaiting CI rerun.


## Prefetch cancellation and failure-path coverage
- Added regression coverage for stopping while a bounded parallel file-read batch is still pending. Late completions must be discarded and must not be transferred to the worker after the playback generation is invalidated.
- Added regression coverage for a rejected read in a batch. The player must stop cleanly and must not dispatch partial batch data to the sequential decoder.
- These tests cover cancellation/error lifecycle behavior in the browser-side scheduler; they do not replace real browser/device stress testing.
- CI validation for these additional tests is pending.


## Long-file test harness follow-up
- CI run 52419098512 showed the first accounting correction was insufficient: the synthetic test allowed its mocked worker replies to trigger a new prefetch batch while it was still iterating the current batch's job snapshot. This introduced a race in the simulation and omitted the final four transferred offsets from the assertion.
- The test now holds the scheduler during the simulated worker-reply phase and explicitly advances to the next batch only after the current batch has been fully acknowledged. This is a test-harness synchronization correction, not a runtime scheduler change.
- CI run 52419357557 validates the cancellation/failure-path additions; validation remains pending.


## Deterministic long-file simulation correction
- CI run 52419357557 failed because the long-file test allowed the player's automatic refill callback to race its manually simulated worker acknowledgements. The test could advance its completion counter while the next batch had not yet been observed, so the final payload offsets were absent from the assertion.
- The test now gates automatic refill during the simulation and explicitly requests each batch after the prior batch has been acknowledged. This isolates the scheduler's bounded batch behavior without changing production playback logic.
- CI run 52419431219 (commit 5b245a1) was still running when this correction was prepared; this follow-up commit will be validated by its own CI run.


## File-switch race hardening
- CI run 52419771917 passed for commit fccf110; the long-file prefetch simulation and all prior test/build steps are green.
- The next lifecycle review identified a real race in overlapping `setFile()` calls: a slower metadata read for an earlier selection could finish after a newer selection and overwrite the player's current file information.
- Added a monotonically increasing file-selection generation and stale-result checks after each asynchronous file read and in error handling. Added a regression test that deliberately delays the earlier file's header read and verifies the later selection remains authoritative.
- This change is isolated to file selection; playback format and decoder behavior are unchanged. CI validation for this commit is pending.


## Asynchronous start/stop race hardening
- Lifecycle review found that stopping during a pending `AudioContext.resume()` or `audioWorklet.addModule()` could allow the old `start()` continuation to create a worker after teardown.
- Added playback-generation and context-identity checks after asynchronous startup boundaries. Stale startup failures are prevented from stopping a newer playback generation.
- Added a deferred-resume regression test: stop is completed before the resume promise resolves, and the stale continuation must not create a worker.
- CI run 52421048578 passed for commit `f0e876e`: all Node tests, Rust-to-WASM compilation, and the Vite production build succeeded.


## Pause/resume and stale output callback hardening
- A follow-up lifecycle pass found that a pending `AudioContext.resume()` in pause/resume could complete after stop and issue a stale play command. Added generation/context/node identity checks before applying the resume result.
- Output-node message handlers now capture their playback generation and node identity so queued callbacks from a previous session cannot mutate a later session.
- Added regression tests for stop during resume and stale output-node notifications. CI validation for this follow-up is pending.


## CI failure diagnosis and correction
- CI runs 52421773803 (lifecycle hardening) and 52421807219 (README clarification) both reached the Node test stage and failed the same new pause/resume regression assertion; 29 of 30 tests passed.
- The runtime correctly posts a `stop` message to the active output node during teardown. The test incorrectly expected no message at all, conflating the expected teardown command with a stale `play` resume command.
- Corrected the assertion to require exactly the teardown `stop` message. The key regression condition remains: no stale `play` command is emitted after resume resolves. Both failed runs are recorded as failed; this correction requires a fresh CI run.


## Deeper output-callback regression validation
- Code review found the earlier stale-output test manually recreated the generation/node guard instead of exercising the actual handler installed by `start()`. That test could pass even if production handler wiring regressed.
- Replaced it with an integration-style unit test using fake AudioContext, AudioWorkletNode, and Worker instances. The test captures the real handler from the first session, stops it, starts a second session, then delivers a stale `ended` event and verifies the second session remains active and its worker/node remain untouched.
- This is a test-quality improvement only; no runtime behavior changed. CI validation is pending.

## Manual code-review findings (not device-qualified)
- Sequential worker decode is preserved: parallel file reads are transferred in offset order, and worker decode/finish tasks are chained.
- CRC32 coverage is checked against exact contiguous payload offsets; final comparison and neutral padding validation occur before playback is reported complete, not before early audio is heard.
- Stop invalidates playback generations and discards late prefetch completions; worker/output callbacks are generation-scoped.
- Remaining qualification gaps: real browser audio output, long-duration playback under memory pressure, browser-specific AudioContext rate behavior, and audio-fidelity measurements. These cannot be established by Node CI alone.


## Verified build and next integrity-hardening step
- Confirmed CI run 52422576474 for commit 0394237 completed successfully.
- Confirmed CI run 52422841675 for HEAD commit 412462a completed successfully. Its Node player tests and production build steps both passed; Rust/WASM setup and build pipeline completed successfully.
- The stale output callback regression now exercises the actual handler installed by the player, not a re-created guard in the test.
- Next engineering step: tighten integrity-state lifecycle tests so finalized CRC state cannot be reused and invalid payload geometry is rejected. This is test hardening; it does not change the BDS1 wire format or decoder algorithm.
- Device/browser qualification remains separate and is not implied by CI success.


## Streaming integrity validation coverage
- CI run 52423195931 passed for commit f3d9793: all player tests and the production build succeeded, including Rust/WASM setup.
- Added focused regression tests for the separate full-file streaming validator: exact chunk boundaries and progress reporting, truncated reads, cancellation, and invalid chunk sizes.
- This validator is distinct from playback-time incremental CRC accumulation; these tests verify its pre-validation path without changing the playback timing contract.
- Awaiting CI for this test-only addition before proceeding.


## Streaming validator geometry and corruption hardening
- CI run 52423759741 passed for commit 7a4c186: Node tests and the production build completed successfully.
- Code review found the standalone streaming validator relied on callers to supply internally consistent BDS geometry. Unlike the playback integrity state, it did not reject impossible payload/frame geometry before reading the file.
- Added upfront validation for file slicing support, safe payload offsets and sizes, frame count, stereo channel count, supported OSR, CRC32 range, and radix-3 payload geometry.
- Added regression tests for invalid geometry, CRC mismatch, and non-neutral radix-3 padding. This does not change the BDS1 format or playback-time CRC timing contract.
- CI validation for this runtime hardening is pending.


## CI failure diagnosis: CRC mismatch test fixture
- CI run 52424151645 failed 35/36 tests; the new streaming geometry tests passed, while the CRC-mismatch regression test failed before reaching CRC verification.
- Root cause: JavaScript bitwise XOR returns a signed 32-bit integer. Flipping the low CRC bit could produce a negative number, correctly rejected by the new CRC field range validation. The test fixture, not runtime validation, was wrong.
- Corrected the fixture to normalize the flipped CRC with unsigned conversion (>>> 0). No production code or BDS behavior changed. Re-running CI is required before accepting this correction.


## Streaming validator file-boundary hardening
- CI run 52424637577 passed after correcting the CRC mismatch test fixture to use an unsigned 32-bit value.
- Continued review of the standalone validator found it checked safe offsets but did not independently confirm the requested payload range fit inside the supplied file object.
- Added file-size and payload-end boundary validation, plus regression coverage for a payload range extending beyond the file and for invalid radix-3 bytes encountered during streaming.
- This prevents invalid file ranges from reaching the read loop. The parser already checks exact BDS1 container size; this adds defensive validation at the exported streaming-validator boundary.
- CI validation for this follow-up is pending.

- Follow-up review caught one test fixture not updated with the newly required File.size property (the shared makeFixture helper). Added the missing size before relying on the queued CI result; this is a test-fixture correction only.


## Streaming validator CI follow-up — 2026-12-29
- CI run 52425092172 for commit 7933091 failed: 35/37 Node tests passed. The tracked-file test double omitted the newly required `size` property. The malformed-byte test also computed its expected CRC through the strict radix-3 validator, so it failed before reaching the streaming code under test.
- Fixed the tracked-file double to preserve the underlying file size. The malformed-byte fixture now computes a valid CRC before injecting the invalid byte, ensuring the streaming validator itself rejects it.
- Test-fixture corrections only; production runtime behavior is unchanged. Fresh CI validation is required.


## PCM profile boundary alignment — 2026-12-29
- Confirmed the active container implementation is the 44-byte BDS1 v1 layout in `rust/src/lib.rs`; the separate `rust/src/header.rs` file was not declared as a module and was unused. It contains an unrelated BDSN header layout and is scheduled for removal from the active source tree.
- Updated active Rust header parsing, in-memory writer, and streaming writer validation: BDS4/OSR32 is accepted below 192 kHz and rejected at 192 kHz or above. BDS8/OSR64 remains valid at high PCM rates.
- Updated the Rust DSP profile guard so BDS4 can process rates below 192 kHz; low-rate FIR design already uses a Nyquist-relative cutoff/transition policy.
- Updated browser BDS1 header validation and automatic WAV profile selection to use BDS4 below 192 kHz and BDS8 at 192 kHz or above. Explicit BDS4 selection is rejected at or above 192 kHz.
- Added Rust and browser regression coverage for the 176.4 kHz BDS4 boundary and mandatory BDS8 at 192 kHz. CI validation is pending; no claim of passing tests or audio quality is made yet.


## DSD direct-to-ternary investigation — 2026-12-29
- Confirmed the current browser DSF route is not a direct PDM-to-ternary encoder: `DsdBdsBlockEncoder` unpacks DSF bits to bipolar samples, runs `StereoDsdToPcm` plus delay alignment, and then feeds the PCM samples into the existing BDS modulator. The name “DSD block encoder” describes its input API, not a PCM-free signal path.
- Confirmed the proposed polarity convention is internally consistent when defined explicitly as DSD bit 0 → -1 and bit 1 → +1. A balanced alternating sequence such as 0101 has zero arithmetic mean over that window, but is not a constant zero-voltage waveform; its temporal pattern and spectral content remain meaningful.
- Added a design note separating a simple block-average experiment from a viable direct PDM-to-ternary modulator. A fixed-window average must not be treated as a production mapping because it discards bit ordering/temporal information and may alter the DSD noise-shaping spectrum.
- No production encoder behavior or BDS1 wire format was changed in this investigation step. The next step is to build a separately named research prototype and compare it against the current DSD→PCM→BDS baseline using deterministic patterns, tones, silence, and spectral/noise measurements before considering integration.
- CI run 52524208504 passed for HEAD `dacc7c1` (Node tests, Rust/WASM build, and Vite production build).


## Direct DSD-to-ternary prototype baseline tests — 2026-12-29
- Added a test-only research prototype for the proposed DSD polarity convention (0→-1, 1→+1) and fixed 8-bit window mean quantization. It is deliberately excluded from the production encoder and WASM API.
- Added deterministic tests for constant-zero/constant-one runs, alternating 01/10 sequences, symmetric threshold behavior, invalid bit rejection, and the reduced output-rate geometry.
- Added an explicit information-loss test: 00001111 and 01010101 have the same window mean and both quantize to neutral, but have 1 versus 7 transitions. This demonstrates why a mean-only trit cannot preserve DSD temporal/spectral information.
- Enabled `cargo test --manifest-path rust/Cargo.toml` in GitHub Actions so the Rust research prototype tests are actually executed in CI. These are algorithm-baseline tests, not audio-quality certification or a production direct DSD encoder.
- Next validation: run CI, inspect all Rust/Node/WASM/Vite results, fix failures, then expand the prototype with spectral and audio-fixture measurements before considering any production integration.


## Direct DSD research expansion and CI repair — 2026-12-29

- Run 52527060457 failed in the Rust test stage: 73 tests passed and one pre-existing encoder test failed. The failing test still expected BDS4 to reject 32 kHz, contradicting the updated policy that BDS4 is valid below 192 kHz. Updated the test to check rejection at 192 kHz; production encoder/profile code was not changed.
- Expanded the research-only fixed-window prototype with deterministic DFT-bin energy checks. The balanced clustered pattern `00001111` and alternating pattern `01010101` have the same mean but energy at different tested spectral bins, showing that mean-only quantization discards spectral information.
- Added a stateful eight-bit window reducer and tests for arbitrary chunk boundaries, retained partial windows, and rejection of invalid input without mutating pending state.
- These additions remain test-only and are not connected to the production encoder or WASM API. They do not establish audio fidelity, noise-shaping stability, or BDS1 payload compliance.
- Next: rerun full CI; if green, add longer synthetic DSD pattern fixtures and compare the research reduction against the existing DSD→PCM→BDS baseline at matched duration and declared sample-rate geometry.


## Direct DSD research: long-stream checks — 2026-12-29
- The prior CI run 52527560466 completed successfully for commit `eaa5eb5`; Rust tests, browser tests, and the production build were green.
- Extended the test-only research module with a 256-bit counterexample: clustered and alternating balanced streams both reduce to 32 neutral trits, while DFT measurements distinguish their dominant periodic/Nyquist bins.
- Added a deterministic 16,389-bit stream test across chunk sizes 1, 7, 13, 64, 257, and 1,024 bits. All complete-window outputs must match, and the final five bits must remain buffered.
- These tests cover information loss and streaming determinism only. They do not validate audio fidelity, noise shaping, BDS1 payload geometry, or a PCM-free direct DSD encoder.
- Next: design and measure a stateful rate-conversion/ternary modulation research chain against the existing DSD→PCM→BDS path at matched durations and valid BDS1 symbol counts. Do not integrate the current window reducer into production.


## Direct DSD research test correction — 2026-12-29
- CI run 52528218660 failed during Rust test compilation, before any test executed. The new long-stream chunk test compared the streaming reducer's `Vec<WindowResult>` with the helper's `Vec<i8>`, producing compiler error E0277.
- Corrected the reference fixture to retain full `WindowResult` values, matching the streaming reducer output type. This changes only research-test expectations; no encoder, decoder, DSP, or BDS1 production code changed.
- Rerun the CI pipeline and verify Rust tests, browser tests, and production build before advancing.


## Direct DSD research: rate and frame geometry — 2026-12-29
- Confirmed the current DSD input mappings use a PCM frame ratio of 10/147 and the DSD encoder selects BDS8/OSR64. The nominal direct DSD-bit-to-BDS-symbol ratio is therefore 640/147 per channel.
- Added test-only geometry helpers and tests for DSD64/128/256/512 one-second symbol rates, BDS1 frame-aligned output counts, and checked-integer overflow.
- Added a finite-file counterexample: for 65 DSD bits, the current BDS1 mapping declares 5 PCM frames and 320 symbols/channel; naïve ceil(65×640/147) produces only 283 symbols. A direct path must explicitly preserve BDS1 frame geometry and define its final-frame/tail behavior.
- This stage specifies output counts only; it does not implement a direct filter/modulator or prove signal fidelity. The next step is to design the stateful fused rate-conversion and ternary-quantization model, including delay, stereo ordering, and tail handling, before implementation.


## Parallel DSD→BDS and player development — 2026-12-29
- Strengthened DSD→BDS block streaming with a deterministic 8,193-bit stereo fixture. The regression compares one large input block against irregular 1/7/13/64/255-byte blocks and requires byte-identical completed BDS1 output and correct BDS8 frame/payload geometry.
- Expanded the browser player UI with queue search, per-track removal, clear queue, file drag-and-drop, shuffle order, repeat off/all/one, and keyboard shortcuts. These controls only manage the local in-memory queue; browser reload persistence is not claimed.
- Added isolated queue-order helpers and deterministic unit tests. Playback still uses the existing ordered worker decoder, incremental CRC32, and AudioWorklet/ScriptProcessor output.
- The player remains a BDS1 playback app, not yet a general multi-format music player. WAV/DSF source conversion lives in the worker; FLAC/MP3/AAC/OGG/Opus/AIFF import is not claimed.
- Direct DSD-to-BDS remains a research item: the current stream encoder filters/resamples DSD through PCM blocks before BDS modulation. This commit improves and validates block-stream determinism; it does not introduce a PCM-free direct PDM modulator.


## Follow-up validation for player modes and DSD rate coverage — 2026-12-29
- Refined shuffle/repeat navigation availability so Next/Previous buttons reflect the actual shuffle cursor and repeat mode, including single-track queues.
- Updated the progress element's accessible percentage as audio advances.
- Corrected the shuffle-boundary unit test to assert the real contract (current track first, all queue indexes included exactly once) instead of assuming a particular Fisher–Yates permutation.
- Added DSD→BDS stream tests for DSD64/128/256/512 input rate mappings. Each fixture checks the expected PCM sample-rate metadata, BDS8/OSR64 selection, finite 65-bit frame count, and exact payload geometry.
- These tests validate the existing DSD block-stream implementation; they do not claim a PCM-free fused modulator or full-band audio fidelity.


## Player queue behavior correction — 2026-12-29
- Corrected display-name parsing so the literal `.bds` extension is removed correctly.
- Shuffle Previous now follows the actual shuffle order and disables when no previous shuffle item exists; repeat-all wraps to the end of the shuffled order.
- No decoder, CRC32, audio output, or BDS1 format behavior changed.


## DSD multi-rate test fixture correction — 2026-12-29
- CI showed the new four-rate DSD→BDS test reached final BDS parsing and geometry assertions, then failed because it read `source.sample_rate`.
- The actual documented DSF metadata field is `source.sample_rate_hz`; corrected the test to match the existing metadata schema. No encoder implementation or container output was changed.
- Re-run the Rust, browser, and production build pipeline.


## CI efficiency improvement — 2026-12-29
- Added GitHub Actions cache for Cargo registry/git dependencies, Rust target artifacts, and the `wasm-pack` binary.
- The complete validation sequence remains unchanged: Rust tests, browser tests, and production build still run on every push/PR. Cache only avoids repeated downloads/compilation; it does not skip tests.
