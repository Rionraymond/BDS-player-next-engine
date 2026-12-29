//! Research-only baseline and expanded measurements for fixed-window DSD-to-ternary mapping.
//!
//! This module is compiled only by Rust tests. It is deliberately NOT wired
//! into the encoder or WASM API: averaging windows discards temporal/spectral
//! information and cannot yet be used as a production DSD-to-BDS converter.

const WINDOW: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowResult {
    mean: f64,
    trit: i8,
    transitions: u32,
}

fn evaluate_window(bits: &[u8]) -> Option<WindowResult> {
    if bits.is_empty() || bits.iter().any(|bit| *bit > 1) {
        return None;
    }
    let bipolar_sum: i32 = bits.iter().map(|bit| if *bit == 1 { 1 } else { -1 }).sum();
    let mean = bipolar_sum as f64 / bits.len() as f64;
    let trit = if mean > 0.25 { 1 } else if mean < -0.25 { -1 } else { 0 };
    let transitions = bits.windows(2).filter(|pair| pair[0] != pair[1]).count() as u32;
    Some(WindowResult { mean, trit, transitions })
}

/// Stateful fixed-window reducer used to test arbitrary input chunk boundaries.
#[derive(Debug, Default)]
struct WindowReducer {
    pending: Vec<u8>,
}

impl WindowReducer {
    fn push(&mut self, bits: &[u8]) -> Option<Vec<WindowResult>> {
        if bits.iter().any(|bit| *bit > 1) {
            return None;
        }
        self.pending.extend_from_slice(bits);
        let complete = self.pending.len() / WINDOW;
        let mut output = Vec::with_capacity(complete);
        for index in 0..complete {
            let start = index * WINDOW;
            output.push(evaluate_window(&self.pending[start..start + WINDOW])?);
        }
        self.pending.drain(..complete * WINDOW);
        Some(output)
    }

    fn pending_bits(&self) -> usize { self.pending.len() }
}

/// Unnormalised real DFT bin energy for a bipolar DSD window.
fn dft_bin_energy(bits: &[u8], bin: usize) -> Option<f64> {
    if bits.is_empty() || bits.iter().any(|bit| *bit > 1) || bin >= bits.len() {
        return None;
    }
    let n = bits.len() as f64;
    let mut real = 0.0;
    let mut imag = 0.0;
    for (index, bit) in bits.iter().enumerate() {
        let sample = if *bit == 1 { 1.0 } else { -1.0 };
        let phase = std::f64::consts::TAU * bin as f64 * index as f64 / n;
        real += sample * phase.cos();
        imag -= sample * phase.sin();
    }
    Some(real * real + imag * imag)
}


/// Repeat a finite binary pattern without introducing random test state.
fn repeated_pattern(pattern: &[u8], repetitions: usize) -> Vec<u8> {
    assert!(!pattern.is_empty());
    (0..repetitions).flat_map(|_| pattern.iter().copied()).collect()
}

/// Reduce only complete windows, matching the streaming reducer's output rule.
fn reduce_complete_windows(bits: &[u8]) -> Vec<i8> {
    bits.chunks_exact(WINDOW)
        .map(|window| evaluate_window(window).expect("valid test fixture").trit)
        .collect()
}

/// Small deterministic xorshift fixture generator; no external RNG dependency.
fn deterministic_bits(count: usize) -> Vec<u8> {
    let mut state = 0x6d2b_79f5u32;
    (0..count)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 1) as u8
        })
        .collect()
}


/// Calculate the frame-aligned BDS1 symbol geometry for the current DSD64+
/// mapping policy. This mirrors the production encoder's 10/147 PCM frame
/// conversion followed by OSR symbols per frame.
fn expected_bds1_geometry(input_bits_per_channel: u64, osr: u64) -> Option<(u64, u64)> {
    let frames = input_bits_per_channel.checked_mul(10)?.div_ceil(147);
    let symbols = frames.checked_mul(osr)?;
    Some((frames, symbols))
}

/// Nominal direct PDM-to-symbol count before BDS1 frame-boundary alignment.
fn nominal_direct_symbol_count(input_bits_per_channel: u64) -> Option<u64> {
    input_bits_per_channel.checked_mul(640)?.checked_add(146).map(|v| v / 147)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bipolar_polarity_and_constant_runs_map_to_expected_trits() {
        assert_eq!(evaluate_window(&[0; 8]).unwrap().mean, -1.0);
        assert_eq!(evaluate_window(&[0; 8]).unwrap().trit, -1);
        assert_eq!(evaluate_window(&[1; 8]).unwrap().mean, 1.0);
        assert_eq!(evaluate_window(&[1; 8]).unwrap().trit, 1);
    }

    #[test]
    fn alternating_sequences_have_zero_window_mean() {
        let up = evaluate_window(&[0, 1, 0, 1, 0, 1, 0, 1]).unwrap();
        let down = evaluate_window(&[1, 0, 1, 0, 1, 0, 1, 0]).unwrap();
        assert_eq!(up.mean, 0.0);
        assert_eq!(down.mean, 0.0);
        assert_eq!(up.trit, 0);
        assert_eq!(down.trit, 0);
        assert_eq!(up.transitions, 7);
        assert_eq!(down.transitions, 7);
    }

    #[test]
    fn same_mean_different_order_is_detected_as_information_loss() {
        let clustered = evaluate_window(&[0, 0, 0, 0, 1, 1, 1, 1]).unwrap();
        let alternating = evaluate_window(&[0, 1, 0, 1, 0, 1, 0, 1]).unwrap();
        assert_eq!(clustered.mean, alternating.mean);
        assert_eq!(clustered.trit, 0);
        assert_eq!(alternating.trit, 0);
        assert_eq!(clustered.transitions, 1);
        assert_eq!(alternating.transitions, 7);
        assert_ne!(clustered.transitions, alternating.transitions);
    }

    #[test]
    fn threshold_behavior_is_symmetric_and_invalid_bits_are_rejected() {
        assert_eq!(evaluate_window(&[0, 0, 1, 1, 1, 1, 1, 1]).unwrap().trit, 1);
        assert_eq!(evaluate_window(&[0, 0, 0, 0, 0, 0, 1, 1]).unwrap().trit, -1);
        assert!(evaluate_window(&[]).is_none());
        assert!(evaluate_window(&[0, 1, 2, 1]).is_none());
    }

    #[test]
    fn window_reduction_is_explicitly_lower_rate_than_dsd() {
        let input_bits = 8_000usize;
        let output_trits = input_bits / WINDOW;
        assert_eq!(output_trits, 1_000);
        assert_eq!(output_trits * WINDOW, input_bits);
        // This is not BDS1 payload geometry (sample_rate * OSR).
    }

    #[test]
    fn dft_separates_clustered_and_alternating_patterns() {
        let clustered = [0, 0, 0, 0, 1, 1, 1, 1];
        let alternating = [0, 1, 0, 1, 0, 1, 0, 1];
        let clustered_low = dft_bin_energy(&clustered, 1).unwrap();
        let clustered_nyquist = dft_bin_energy(&clustered, 4).unwrap();
        let alternating_low = dft_bin_energy(&alternating, 1).unwrap();
        let alternating_nyquist = dft_bin_energy(&alternating, 4).unwrap();
        assert!(clustered_low > clustered_nyquist + 1.0);
        assert!(alternating_nyquist > alternating_low + 1.0);
        assert!(dft_bin_energy(&[0, 1], 2).is_none());
    }

    #[test]
    fn streaming_reducer_is_invariant_to_input_chunk_boundaries() {
        let bits = [
            0, 0, 0, 0, 1, 1, 1, 1,
            0, 1, 0, 1, 0, 1, 0, 1,
            1, 1, 1, 1, 1, 1, 1, 1,
        ];
        let expected: Vec<_> = bits.chunks(WINDOW)
            .map(|window| evaluate_window(window).unwrap())
            .collect();

        let mut reducer = WindowReducer::default();
        let mut actual = Vec::new();
        for chunk in [&bits[..3], &bits[3..11], &bits[11..16], &bits[16..]] {
            actual.extend(reducer.push(chunk).unwrap());
        }
        assert_eq!(actual, expected);
        assert_eq!(reducer.pending_bits(), 0);
    }

    #[test]
    fn reducer_rejects_invalid_chunk_without_accepting_it() {
        let mut reducer = WindowReducer::default();
        assert!(reducer.push(&[0, 1, 0]).unwrap().is_empty());
        assert_eq!(reducer.pending_bits(), 3);
        assert!(reducer.push(&[1, 2, 0]).is_none());
        assert_eq!(reducer.pending_bits(), 3);
    }
    #[test]
    fn long_balanced_streams_can_collapse_to_identical_trits_despite_different_spectra() {
        // Both 256-bit streams contain exactly 128 zeroes and 128 ones.
        // Fixed eight-bit averaging emits neutral trits for every window.
        let clustered = repeated_pattern(&[0, 0, 0, 0, 1, 1, 1, 1], 32);
        let alternating = repeated_pattern(&[0, 1], 128);
        assert_eq!(clustered.len(), 256);
        assert_eq!(alternating.len(), 256);
        assert_eq!(reduce_complete_windows(&clustered), vec![0; 32]);
        assert_eq!(reduce_complete_windows(&alternating), vec![0; 32]);

        // Their dominant tested bins are different: bin 32 is the
        // period-eight component; bin 128 is the alternating/Nyquist component.
        let clustered_periodic = dft_bin_energy(&clustered, 32).unwrap();
        let clustered_nyquist = dft_bin_energy(&clustered, 128).unwrap();
        let alternating_periodic = dft_bin_energy(&alternating, 32).unwrap();
        let alternating_nyquist = dft_bin_energy(&alternating, 128).unwrap();
        assert!(clustered_periodic > clustered_nyquist + 1.0);
        assert!(alternating_nyquist > alternating_periodic + 1.0);
    }

    #[test]
    fn long_deterministic_stream_is_chunk_boundary_invariant_and_retains_tail() {
        const TAIL_BITS: usize = 5;
        let bits = deterministic_bits(16_384 + TAIL_BITS);
        let expected: Vec<_> = bits.chunks_exact(WINDOW)
            .map(|window| evaluate_window(window).unwrap())
            .collect();
        let expected_tail = bits.len() % WINDOW;
        assert_eq!(expected_tail, TAIL_BITS);

        // Different chunk sizes model byte-sized reads, odd-sized network/file
        // blocks, and larger worker transfers without changing signal results.
        for chunk_size in [1usize, 7, 13, 64, 257, 1024] {
            let mut reducer = WindowReducer::default();
            let mut actual = Vec::new();
            for chunk in bits.chunks(chunk_size) {
                actual.extend(reducer.push(chunk).unwrap());
            }
            assert_eq!(actual, expected, "chunk size {chunk_size}");
            assert_eq!(reducer.pending_bits(), expected_tail, "chunk size {chunk_size}");
        }
    }

    #[test]
    fn supported_dsd_rates_have_the_same_nominal_640_over_147_symbol_ratio() {
        let mappings = [
            (2_822_400u64, 192_000u64),
            (5_644_800, 384_000),
            (11_289_600, 768_000),
            (22_579_200, 1_536_000),
        ];
        for (dsd_rate, pcm_rate) in mappings {
            assert_eq!(dsd_rate * 10, pcm_rate * 147);
            assert_eq!(dsd_rate * 640, pcm_rate * 64 * 147);
            let (frames, symbols) = expected_bds1_geometry(dsd_rate, 64).unwrap();
            assert_eq!(frames, pcm_rate);
            assert_eq!(symbols, pcm_rate * 64);
            assert_eq!(nominal_direct_symbol_count(dsd_rate), Some(symbols));
        }
    }

    #[test]
    fn finite_stream_symbol_count_must_follow_bds1_frame_geometry() {
        // The existing mapping declares ceil(65 * 10 / 147) = 5 PCM frames.
        // BDS8 therefore requires 5 * 64 = 320 symbols per channel.
        let (frames, bds_symbols) = expected_bds1_geometry(65, 64).unwrap();
        assert_eq!(frames, 5);
        assert_eq!(bds_symbols, 320);

        // A naïve ceil(65 * 640 / 147) direct resampler emits only 283 symbols.
        // The research path must define frame-boundary/tail handling explicitly.
        let naïve_symbols = nominal_direct_symbol_count(65).unwrap();
        assert_eq!(naïve_symbols, 283);
        assert_eq!(bds_symbols - naïve_symbols, 37);
        assert_ne!(bds_symbols, naïve_symbols);
    }

    #[test]
    fn direct_symbol_geometry_rejects_integer_overflow() {
        assert_eq!(expected_bds1_geometry(u64::MAX, 64), None);
        assert_eq!(nominal_direct_symbol_count(u64::MAX), None);
    }

}
