# Direct DSD-to-BDS research note

Status: research design only; not a production encoding specification.

## 1. Bipolar interpretation

For the polarity convention used in this project:

- DSD bit 0 maps to bipolar sample -1.
- DSD bit 1 maps to bipolar sample +1.

This is a useful mathematical interpretation of a 1-bit stream. It does not mean that each individual bit is a literal, directly measurable analog voltage at the decoder output; the reconstructed analog signal depends on the complete pulse sequence and its filtering.

## 2. What an alternating sequence means

For a finite window of N bits, define the arithmetic mean:

`m = (number_of_ones - number_of_zeros) / N`

An even-length alternating sequence such as 01010101 has mean zero. However, it is not equivalent to a constant zero signal: the alternating pattern has a non-zero high-frequency component and its temporal structure is significant.

Likewise, two windows with the same count of zeros and ones can have different spectral content because their bit ordering differs.

## 3. Why fixed-window replacement is unsafe

A naïve mapping that replaces every group of DSD bits with one BDS trit based only on its average (negative, neutral, or positive) loses within-window ordering. It also changes the symbol rate and may alter the source's noise-shaping spectrum. Therefore, the example mapping

- all/mostly zeros → -1,
- all/mostly ones → +1,
- balanced alternating bits → 0,

is a useful intuition or baseline experiment, but it is not yet a validated DSD-to-BDS encoder.

BDS already has a stateful ternary error-feedback modulator. A proper direct path needs a defined signal-transfer function, noise-transfer behavior, state/stability bounds, and a rate relationship between DSD input bits and BDS output symbols. Merely translating each bit or averaging arbitrary windows does not establish those properties.

## 4. Existing implementation finding

The current browser DSF route calls `WasmDsdBdsBlockEncoder`. Despite the API name, the Rust implementation currently:
1. unpacks DSF bits LSB-first into bipolar -1/+1 samples;
2. runs `StereoDsdToPcm` (FIR filtering and rational rate conversion);
3. aligns the resulting PCM stream for delay;
4. sends the PCM frames to the existing BDS encoder/modulator.

So the current route is DSD-input streaming with an internal PCM conversion stage, not a PCM-free direct PDM-to-ternary path.

## 5. Proposed validation sequence

1. Keep the existing DSD→PCM→BDS implementation as the reference baseline.
2. Build a separate research-only direct PDM-to-ternary prototype; do not replace the current route yet.
3. Verify deterministic input patterns: constant zeros, constant ones, alternating 01/10, periodic runs, and seeded pseudo-random streams.
4. Test representative audio: silence, low/high-level tones, sweeps, and multitone signals.
5. Measure output symbol rate, DC bias, overload/state bounds, passband response, stopband/noise spectrum, in-band noise, and CPU/memory cost.
6. Compare the decoded BDS output with the reference path and original source using documented alignment and identical measurement settings.
7. Only promote the direct path if it preserves required audio-band behavior and is demonstrably stable. Record any trade-offs and keep a fallback if it is materially useful.

## 6. Important format constraint

Do not silently change BDS1 v1, its 44-byte header, Radix-3 payload, or `.bds` extension to accommodate this experiment. If the experiment needs different internal symbol geometry, first prove it can be represented by the existing BDS1 sample-rate/OSR/frame-count contract. Otherwise, stop and document the incompatibility rather than introducing an undocumented variant.


## 7. First prototype baseline (test-only)

A deliberately simple 8-bit window-mean prototype has been added under Rust unit tests. It interprets DSD 0 as -1 and DSD 1 as +1, computes the mean of each eight-bit window, and quantizes means above +0.25 to +1, below -0.25 to -1, and the central region to 0. It is not linked into the production encoder.

The tests verify constant runs and alternating sequences. Most importantly, they compare 00001111 with 01010101: both have equal numbers of zeroes and ones and therefore collapse to the same neutral trit, while their transition counts differ (1 versus 7). This is a concrete counterexample showing that window mean alone discards temporal structure.

The prototype emits one trit per eight input bits in this baseline experiment. That rate is not the BDS1 payload geometry of sample_rate × OSR, so it cannot be written as a compliant BDS1 stream without a separately designed rate-conversion/modulation stage. Treat this as a hypothesis test only.


## 8. Expanded deterministic signal checks

The research-only Rust module now includes a small real-DFT-bin measurement for two balanced eight-bit windows. The clustered sequence `00001111` concentrates its tested energy at the low non-DC bin, while `01010101` concentrates it at the Nyquist bin. Both have the same arithmetic mean and map to the same neutral trit in the fixed-window experiment. This is a concrete spectral counterexample to mean-only mapping, not a full-bandwidth audio measurement.

A stateful eight-bit reducer was also added to test arbitrary input chunk boundaries. It retains incomplete windows between calls and must produce the same window results as contiguous processing. Invalid chunks are rejected without mutating pending state. This checks streaming determinism only; it does not make the reducer a valid BDS1 encoder.

The CI failure from run 52527060457 was traced to a stale encoder test expectation: BDS4 is now allowed below 192 kHz, so testing rejection at 32 kHz contradicted the current profile policy. The test now checks rejection at the actual 192 kHz boundary. This is a test correction, not a change to profile behavior.


## 9. Longer synthetic-stream counterexample and streaming determinism

A 256-bit deterministic fixture now repeats the balanced clustered pattern `00001111` and compares it with a balanced alternating stream. Both produce the same 32 neutral trits under the fixed eight-bit mean reducer. The DFT checks nevertheless distinguish the period-eight component (bin 32) from the alternating/Nyquist component (bin 128). This demonstrates that the reducer can collapse distinct long-stream spectral structures into identical output; it is an intentionally adversarial research fixture, not a quality score for real DSD recordings.

A second test feeds a deterministic 16,389-bit stream through chunk sizes 1, 7, 13, 64, 257, and 1,024 bits. Complete-window outputs must be identical for every chunk size, and the final five incomplete bits must remain buffered. This validates chunk-boundary determinism and partial-tail retention without performing redundant full-suite runs for each chunk size.

The prototype remains test-only. The next design step is not to tune the eight-bit threshold: it is to define a stateful rate-conversion/modulation model whose symbol count matches BDS1 geometry, then compare its reconstructed output against the existing DSD→PCM→BDS reference chain on matched synthetic fixtures. No production integration is justified by these tests alone.


## 10. Direct-rate and BDS1 frame geometry

For the supported DSD rate mappings, the existing converter maps DSD input to PCM at a 10/147 rate ratio, and the DSD path selects BDS8 with OSR64. The nominal DSD-bit-to-BDS-symbol ratio is therefore 640/147 per channel. At exact one-second durations, the four supported DSD rates map to the expected BDS symbol rates without fractional count error.

Finite files must still follow the BDS1 header's frame geometry: `frame_count = ceil(input_bits × 10 / 147)`, then `symbol_count_per_channel = frame_count × 64`. For a deliberately short 65-bit fixture, that means 5 frames and 320 symbols per channel; a naïve single-ratio `ceil(65 × 640 / 147)` calculation produces only 283 symbols. A direct converter therefore needs a defined frame-aligned flush/tail policy, not just a rational sample-rate conversion.

Tests now cover all four supported rate mappings, exact one-second symbol counts, the 65-bit finite-file counterexample, and checked-integer overflow. This establishes count geometry only. It does not specify the filter, noise-transfer function, symbol ordering, stereo phase alignment, or finite-stream delay treatment needed for an actual fused direct DSD→BDS modulator.


## 11. DSD-to-BDS block-stream regression coverage

The existing `DsdBdsBlockEncoder` already accepts stereo DSF bit blocks and returns bounded BDS payload chunks without creating a complete intermediate PCM file. Internally it still filters/resamples into PCM working blocks before the BDS modulator. This distinction is important: a DSD-input streaming API is not proof of a PCM-free fused PDM-to-ternary algorithm.

A new deterministic 8,193-bit stereo test compares the byte-identical BDS1 result generated from one large input block with the result generated from irregular block sizes. It also checks the expected BDS8 frame count and Radix-3 payload size. This makes streaming boundaries a validated part of the current DSD→BDS reference path while the separate fused/direct algorithm remains under research.
