//! Stateful ternary error-feedback modulator primitives.
//!
//! This is a Rust port of the experimental Python reference, not a qualified
//! production encoder. Coefficients and stability limits remain experimental.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModulatorConfig {
    pub name: &'static str,
    pub osr: u16,
    pub feedback_1: f64,
    pub feedback_2: f64,
    pub state_limit: f64,
}

pub const BDS4_EF2_REFERENCE: ModulatorConfig = ModulatorConfig {
    name: "BDS4-EF2-A", osr: 32, feedback_1: 2.0, feedback_2: -1.0, state_limit: 16.0,
};
pub const BDS8_EF2_REFERENCE: ModulatorConfig = ModulatorConfig {
    name: "BDS8-EF2-B", osr: 64, feedback_1: 1.875, feedback_2: -0.875, state_limit: 16.0,
};

#[derive(Debug, Clone, PartialEq)]
pub enum ModulatorError {
    UnsupportedOsr,
    NonFiniteConfiguration,
    InvalidStateLimit,
    InvalidInput,
    PackerFinished,
    UnpackerFinished,
    InvalidPackedByte,
    NonNeutralPadding,
    IncompleteSymbolStream,
    TooManyPackedBytes,
    CounterOverflow,
}
impl std::fmt::Display for ModulatorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedOsr => write!(f, "OSR must be 32 or 64"),
            Self::NonFiniteConfiguration => write!(f, "modulator coefficients must be finite"),
            Self::InvalidStateLimit => write!(f, "state limit must be finite and positive"),
            Self::InvalidInput => write!(f, "input must be finite and within the transient-safe range [-2, 2]"),
            Self::PackerFinished => write!(f, "ternary packer has already been finalized"),
            Self::UnpackerFinished => write!(f, "ternary unpacker has already been finalized"),
            Self::InvalidPackedByte => write!(f, "BDS1 payload byte is outside the Radix-3 range 0..=242"),
            Self::NonNeutralPadding => write!(f, "BDS1 final Radix-3 padding must be neutral"),
            Self::IncompleteSymbolStream => write!(f, "BDS1 payload ended before the declared symbol count"),
            Self::TooManyPackedBytes => write!(f, "BDS1 payload exceeds the declared packed-byte count"),
            Self::CounterOverflow => write!(f, "ternary symbol counter overflow"),
        }
    }
}
impl std::error::Error for ModulatorError {}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModulatorStats {
    pub symbols_processed: u64,
    pub peak_state_1: f64,
    pub peak_state_2: f64,
    pub overload_count: u64,
    pub clipped_input_count: u64,
    pub symbol_minus: u64,
    pub symbol_zero: u64,
    pub symbol_plus: u64,
}
impl ModulatorStats {
    pub fn symbol_mean(&self) -> f64 {
        if self.symbols_processed == 0 { return 0.0; }
        (self.symbol_plus as f64 - self.symbol_minus as f64) / self.symbols_processed as f64
    }
}

#[derive(Debug, Clone)]
pub struct TernaryModulator {
    config: ModulatorConfig,
    state_1: f64,
    state_2: f64,
    stats: ModulatorStats,
}
impl TernaryModulator {
    pub fn new(config: ModulatorConfig) -> Result<Self, ModulatorError> {
        if !matches!(config.osr, 32 | 64) { return Err(ModulatorError::UnsupportedOsr); }
        if !config.feedback_1.is_finite() || !config.feedback_2.is_finite() {
            return Err(ModulatorError::NonFiniteConfiguration);
        }
        if !config.state_limit.is_finite() || config.state_limit <= 0.0 {
            return Err(ModulatorError::InvalidStateLimit);
        }
        Ok(Self { config, state_1: 0.0, state_2: 0.0, stats: ModulatorStats::default() })
    }

    pub fn reset(&mut self) {
        self.state_1 = 0.0;
        self.state_2 = 0.0;
        self.stats = ModulatorStats::default();
    }

    pub fn stats(&self) -> &ModulatorStats { &self.stats }
    pub fn states(&self) -> (f64, f64) { (self.state_1, self.state_2) }

    /// Process a bounded block while preserving both feedback states across calls.
    pub fn process(&mut self, input: &[f64]) -> Result<Vec<i8>, ModulatorError> {
        // Validate the whole block before changing state: a rejected block must
        // not leave a partially advanced modulator context.
        if input.iter().any(|x| !x.is_finite() || x.abs() > 2.0) {
            return Err(ModulatorError::InvalidInput);
        }
        let mut output = Vec::with_capacity(input.len());
        for &x in input {
            if x.abs() > 0.95 { self.stats.clipped_input_count += 1; }
            let value = x + self.config.feedback_1 * self.state_1
                + self.config.feedback_2 * self.state_2;
            let symbol = if value > 0.5 { 1 } else if value < -0.5 { -1 } else { 0 };
            let error = value - symbol as f64;
            self.state_2 = self.state_1;
            self.state_1 = error;
            self.stats.peak_state_1 = self.stats.peak_state_1.max(self.state_1.abs());
            self.stats.peak_state_2 = self.stats.peak_state_2.max(self.state_2.abs());
            if self.state_1.abs().max(self.state_2.abs()) > self.config.state_limit {
                self.stats.overload_count += 1;
            }
            match symbol { -1 => self.stats.symbol_minus += 1, 0 => self.stats.symbol_zero += 1, 1 => self.stats.symbol_plus += 1, _ => unreachable!() }
            self.stats.symbols_processed += 1;
            output.push(symbol);
        }
        Ok(output)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedTernary {
    pub bytes: Vec<u8>,
    pub symbol_count: u64,
    pub padding_symbols: u8,
}

/// Pack five symbols per byte using BDS1's established big-endian radix-3 map.
/// Missing final positions are padded with neutral symbols (0).
pub fn pack_symbols(symbols: &[i8]) -> Result<PackedTernary, ModulatorError> {
    let mut bytes = Vec::with_capacity(symbols.len().div_ceil(5));
    for chunk in symbols.chunks(5) {
        let mut value = 0u16;
        for index in 0..5 {
            let symbol = chunk.get(index).copied().unwrap_or(0);
            let trit = match symbol { -1 => 0, 0 => 1, 1 => 2, _ => return Err(ModulatorError::InvalidInput) };
            value += trit * [81, 27, 9, 3, 1][index];
        }
        bytes.push(value as u8);
    }
    Ok(PackedTernary {
        bytes,
        symbol_count: symbols.len() as u64,
        padding_symbols: ((5 - symbols.len() % 5) % 5) as u8,
    })
}


/// Incremental BDS1 radix-3 packer. Partial groups are retained between calls;
/// only finish() pads the final group with neutral symbols.
#[derive(Debug, Clone)]
pub struct TernaryPacker {
    pending: [i8; 5],
    pending_len: usize,
    symbol_count: u64,
    finished: bool,
}
impl Default for TernaryPacker {
    fn default() -> Self { Self::new() }
}
impl TernaryPacker {
    pub fn new() -> Self {
        Self { pending: [0; 5], pending_len: 0, symbol_count: 0, finished: false }
    }
    pub fn symbol_count(&self) -> u64 { self.symbol_count }
    pub fn pending_symbols(&self) -> usize { self.pending_len }

    /// Consume a block atomically and emit only complete five-symbol bytes.
    pub fn push(&mut self, symbols: &[i8]) -> Result<Vec<u8>, ModulatorError> {
        if self.finished { return Err(ModulatorError::PackerFinished); }
        if symbols.iter().any(|s| !(-1..=1).contains(s)) {
            return Err(ModulatorError::InvalidInput);
        }
        let next_count = self.symbol_count.checked_add(symbols.len() as u64)
            .ok_or(ModulatorError::CounterOverflow)?;
        let mut bytes = Vec::with_capacity((self.pending_len + symbols.len()) / 5);
        for &symbol in symbols {
            self.pending[self.pending_len] = symbol;
            self.pending_len += 1;
            if self.pending_len == 5 {
                bytes.push(pack_five(&self.pending));
                self.pending = [0; 5];
                self.pending_len = 0;
            }
        }
        self.symbol_count = next_count;
        Ok(bytes)
    }

    /// Finish the stream, padding at most four missing positions with neutral 0.
    pub fn finish(&mut self) -> Result<PackedTernary, ModulatorError> {
        if self.finished { return Err(ModulatorError::PackerFinished); }
        let padding = if self.pending_len == 0 { 0 } else { 5 - self.pending_len };
        let bytes = if self.pending_len == 0 {
            Vec::new()
        } else {
            let byte = pack_five(&self.pending);
            self.pending = [0; 5];
            self.pending_len = 0;
            vec![byte]
        };
        self.finished = true;
        Ok(PackedTernary {
            bytes, symbol_count: self.symbol_count, padding_symbols: padding as u8,
        })
    }
}

/// Incremental BDS1 Radix-3 unpacker. It validates byte range, declared
/// symbol geometry, and neutral final padding while preserving arbitrary chunk boundaries.
#[derive(Debug, Clone)]
pub struct TernaryUnpacker {
    expected_symbols: u64,
    expected_bytes: u64,
    symbols_emitted: u64,
    bytes_seen: u64,
    finished: bool,
}
impl TernaryUnpacker {
    pub fn new(expected_symbols: u64) -> Result<Self, ModulatorError> {
        let expected_bytes = expected_symbols.checked_add(4)
            .ok_or(ModulatorError::CounterOverflow)? / 5;
        Ok(Self {
            expected_symbols, expected_bytes, symbols_emitted: 0,
            bytes_seen: 0, finished: false,
        })
    }

    pub fn symbols_emitted(&self) -> u64 { self.symbols_emitted }
    pub fn bytes_seen(&self) -> u64 { self.bytes_seen }
    pub fn expected_symbols(&self) -> u64 { self.expected_symbols }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<i8>, ModulatorError> {
        if self.finished { return Err(ModulatorError::UnpackerFinished); }
        if bytes.iter().any(|byte| *byte > 242) {
            return Err(ModulatorError::InvalidPackedByte);
        }
        let next_bytes = self.bytes_seen.checked_add(bytes.len() as u64)
            .ok_or(ModulatorError::CounterOverflow)?;
        if next_bytes > self.expected_bytes {
            return Err(ModulatorError::TooManyPackedBytes);
        }
        let mut emitted = self.symbols_emitted;
        let mut output = Vec::with_capacity(
            usize::try_from((self.expected_symbols - emitted).min((bytes.len() as u64) * 5))
                .unwrap_or(0),
        );
        for &byte in bytes {
            let digits = [
                byte / 81,
                (byte / 27) % 3,
                (byte / 9) % 3,
                (byte / 3) % 3,
                byte % 3,
            ];
            for digit in digits {
                if emitted < self.expected_symbols {
                    output.push(digit as i8 - 1);
                    emitted += 1;
                } else if digit != 1 {
                    return Err(ModulatorError::NonNeutralPadding);
                }
            }
        }
        self.symbols_emitted = emitted;
        self.bytes_seen = next_bytes;
        Ok(output)
    }

    pub fn finish(&mut self) -> Result<(), ModulatorError> {
        if self.finished { return Err(ModulatorError::UnpackerFinished); }
        if self.bytes_seen != self.expected_bytes || self.symbols_emitted != self.expected_symbols {
            return Err(ModulatorError::IncompleteSymbolStream);
        }
        self.finished = true;
        Ok(())
    }
}

fn pack_five(symbols: &[i8; 5]) -> u8 {
    let weights = [81u16, 27, 9, 3, 1];
    let mut value = 0u16;
    for (index, symbol) in symbols.iter().enumerate() {
        let trit = match symbol { -1 => 0, 0 => 1, 1 => 2, _ => unreachable!() };
        value += trit * weights[index];
    }
    value as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_reference_constants_are_distinct() {
        assert_eq!(BDS4_EF2_REFERENCE.osr, 32);
        assert_eq!(BDS8_EF2_REFERENCE.osr, 64);
        assert_ne!(BDS4_EF2_REFERENCE.feedback_1, BDS8_EF2_REFERENCE.feedback_1);
    }

    #[test]
    fn chunked_processing_matches_contiguous_processing() {
        let input: Vec<f64> = (0..4096).map(|i| 0.2 * (i as f64 * 0.013).sin()).collect();
        let mut whole = TernaryModulator::new(BDS4_EF2_REFERENCE).unwrap();
        let expected = whole.process(&input).unwrap();
        let mut chunked = TernaryModulator::new(BDS4_EF2_REFERENCE).unwrap();
        let mut actual = Vec::new();
        for block in input.chunks(137) { actual.extend(chunked.process(block).unwrap()); }
        assert_eq!(actual, expected);
        assert_eq!(chunked.stats(), whole.stats());
        assert_eq!(chunked.states(), whole.states());
    }

    #[test]
    fn packing_uses_radix3_and_neutral_padding() {
        let packed = pack_symbols(&[-1, 0, 1, -1, 0, 1]).unwrap();
        assert_eq!(packed.bytes, vec![46, 202]);
        assert_eq!(packed.symbol_count, 6);
        assert_eq!(packed.padding_symbols, 4);
        assert_eq!(pack_symbols(&[0, 0, 0, 0, 0]).unwrap().bytes, vec![121]);
        assert_eq!(pack_symbols(&[1, 1, 1, 1, 1]).unwrap().bytes, vec![242]);
    }

    #[test]
    fn rejects_invalid_symbols_and_nonfinite_audio() {
        assert_eq!(pack_symbols(&[2]), Err(ModulatorError::InvalidInput));
        let mut modulator = TernaryModulator::new(BDS8_EF2_REFERENCE).unwrap();
        assert_eq!(modulator.process(&[f64::NAN]), Err(ModulatorError::InvalidInput));
        assert_eq!(modulator.process(&[2.01]), Err(ModulatorError::InvalidInput));
    }

    #[test]
    fn invalid_block_does_not_partially_advance_state() {
        let mut modulator = TernaryModulator::new(BDS4_EF2_REFERENCE).unwrap();
        modulator.process(&[0.01, -0.02]).unwrap();
        let before_states = modulator.states();
        let before_stats = modulator.stats().clone();
        assert_eq!(modulator.process(&[0.03, f64::INFINITY]), Err(ModulatorError::InvalidInput));
        assert_eq!(modulator.states(), before_states);
        assert_eq!(modulator.stats(), &before_stats);
    }

    #[test]
    fn incremental_packer_matches_single_shot_across_arbitrary_chunks() {
        let symbols: Vec<i8> = (0..103).map(|i| match i % 3 { 0 => -1, 1 => 0, _ => 1 }).collect();
        let expected = pack_symbols(&symbols).unwrap();
        let mut packer = TernaryPacker::new();
        let mut bytes = Vec::new();
        for block in [&symbols[..1], &symbols[1..7], &symbols[7..42], &symbols[42..99], &symbols[99..]] {
            bytes.extend(packer.push(block).unwrap());
        }
        let tail = packer.finish().unwrap();
        bytes.extend(tail.bytes);
        assert_eq!(bytes, expected.bytes);
        assert_eq!(tail.symbol_count, symbols.len() as u64);
        assert_eq!(tail.padding_symbols, expected.padding_symbols);
        assert_eq!(packer.finish(), Err(ModulatorError::PackerFinished));
    }

    #[test]
    fn incremental_packer_rejects_invalid_block_without_mutation() {
        let mut packer = TernaryPacker::new();
        let first = packer.push(&[-1, 0]).unwrap();
        assert!(first.is_empty());
        assert_eq!(packer.push(&[1, 2, 0]), Err(ModulatorError::InvalidInput));
        assert_eq!(packer.symbol_count(), 2);
        assert_eq!(packer.pending_symbols(), 2);
        let rest = packer.push(&[1, -1, 0]).unwrap();
        assert_eq!(rest, vec![46]);
    }

    #[test]
    fn incremental_unpacker_matches_original_symbols_across_chunks() {
        let symbols: Vec<i8> = (0..103).map(|i| match i % 3 { 0 => -1, 1 => 0, _ => 1 }).collect();
        let packed = pack_symbols(&symbols).unwrap();
        let mut unpacker = TernaryUnpacker::new(symbols.len() as u64).unwrap();
        let mut decoded = Vec::new();
        for block in [&packed.bytes[..1], &packed.bytes[1..7], &packed.bytes[7..]] {
            decoded.extend(unpacker.push(block).unwrap());
        }
        unpacker.finish().unwrap();
        assert_eq!(decoded, symbols);
        assert_eq!(unpacker.symbols_emitted(), symbols.len() as u64);
        assert_eq!(unpacker.finish(), Err(ModulatorError::UnpackerFinished));
    }

    #[test]
    fn unpacker_rejects_invalid_bytes_padding_and_incomplete_payload() {
        let mut invalid = TernaryUnpacker::new(5).unwrap();
        assert_eq!(invalid.push(&[243]), Err(ModulatorError::InvalidPackedByte));
        assert_eq!(invalid.bytes_seen(), 0);

        let mut bad_padding = TernaryUnpacker::new(4).unwrap();
        assert_eq!(bad_padding.push(&[120]), Err(ModulatorError::NonNeutralPadding));
        assert_eq!(bad_padding.symbols_emitted(), 0);

        let mut incomplete = TernaryUnpacker::new(6).unwrap();
        incomplete.push(&[121]).unwrap();
        assert_eq!(incomplete.finish(), Err(ModulatorError::IncompleteSymbolStream));
    }

    #[test]
    fn modulator_accepts_finite_interpolator_overshoot() {
        let mut modulator = TernaryModulator::new(BDS4_EF2_REFERENCE).unwrap();
        let output = modulator.process(&[1.05, -1.05, 0.1]).unwrap();
        assert_eq!(output.len(), 3);
        assert_eq!(modulator.stats().clipped_input_count, 2);
        assert_eq!(modulator.stats().symbols_processed, 3);
    }

    #[test]
    fn second_order_modulator_matches_python_reference_golden_symbols() {
        let input = [0.1; 20];
        let expected = [0, 0, 1, -1, 1, -1, 1, 0, -1, 1,
                        1, -1, 0, 1, -1, 1, -1, 1, 0, 0];
        let mut modulator = TernaryModulator::new(BDS4_EF2_REFERENCE).unwrap();
        assert_eq!(modulator.process(&input).unwrap(), expected);
    }

    #[test]
    fn reset_restarts_deterministic_state() {
        let input = [0.01, -0.02, 0.03, -0.04];
        let mut modulator = TernaryModulator::new(BDS4_EF2_REFERENCE).unwrap();
        let first = modulator.process(&input).unwrap();
        modulator.reset();
        assert_eq!(modulator.process(&input).unwrap(), first);
    }
}
