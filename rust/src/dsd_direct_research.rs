//! Research-only baseline for the user's fixed-window DSD-to-ternary idea.
//!
//! This module is compiled only by Rust tests. It is deliberately NOT wired
//! into the encoder or WASM API: fixed-window averaging discards temporal
//! information and cannot yet be used as a production DSD-to-BDS converter.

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
    // Experimental dead-zone quantizer; thresholds are documented by tests.
    let trit = if mean > 0.25 { 1 } else if mean < -0.25 { -1 } else { 0 };
    let transitions = bits.windows(2).filter(|pair| pair[0] != pair[1]).count() as u32;
    Some(WindowResult { mean, trit, transitions })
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
        let output_trits = input_bits / 8;
        assert_eq!(output_trits, 1_000);
        assert_eq!(output_trits * 8, input_bits);
        // One trit per eight input bits is only a research simplification;
        // it is not the BDS1 payload symbol geometry (sample_rate * OSR).
    }
}
