//! Experimental Rust DSP reference chain: source-rate-aware FIR interpolation,
//! independent ternary modulators, and FIR reconstruction/decimation.
//!
//! This is a deterministic port of the Python research reference. It is not
//! production-qualified; coefficient families and measured audio quality remain
//! experimental. No file/container format is defined here.

use crate::modulator::{
    ModulatorConfig, ModulatorError, ModulatorStats, TernaryModulator,
    BDS4_EF2_REFERENCE, BDS8_EF2_REFERENCE,
};
use crate::Profile;

#[derive(Debug, Clone, PartialEq)]
pub enum DspError {
    InvalidRate,
    InvalidProfileRate,
    InvalidCutoff,
    InvalidTransition,
    InvalidAttenuation,
    InvalidFirEdges,
    NonFiniteInput,
    PcmOutOfRange,
    InvalidTernaryInput,
    Modulator(ModulatorError),
    StateOverflow,
    ProcessAfterFlush,
    StereoLengthMismatch,
    OutputFrameMismatch,
}
impl std::fmt::Display for DspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRate => write!(f, "sample rate must be a positive integer"),
            Self::InvalidProfileRate => write!(f, "sample rate is not supported by the selected profile"),
            Self::InvalidCutoff => write!(f, "source cutoff must be finite and below Nyquist"),
            Self::InvalidTransition => write!(f, "transition width must be finite and positive and end at or below Nyquist"),
            Self::InvalidAttenuation => write!(f, "FIR attenuation target must be in [21, 140] dB"),
            Self::InvalidFirEdges => write!(f, "FIR normalized edges must satisfy 0 < passband < stopband < 2"),
            Self::NonFiniteInput => write!(f, "PCM input contains a non-finite sample"),
            Self::PcmOutOfRange => write!(f, "normalized PCM input must be within [-1, 1]"),
            Self::InvalidTernaryInput => write!(f, "reconstruction input must contain only -1, 0, +1"),
            Self::Modulator(e) => write!(f, "modulator error: {e}"),
            Self::StateOverflow => write!(f, "DSP sample/frame counter overflow"),
            Self::ProcessAfterFlush => write!(f, "cannot process after flush; reset first"),
            Self::StereoLengthMismatch => write!(f, "stereo channels must have equal frame counts"),
            Self::OutputFrameMismatch => write!(f, "reconstruction output frame count mismatch"),
        }
    }
}
impl std::error::Error for DspError {}
impl From<ModulatorError> for DspError {
    fn from(value: ModulatorError) -> Self { Self::Modulator(value) }
}

#[derive(Debug, Clone)]
pub struct FirDesign {
    pub osr: usize,
    pub input_sample_rate: u32,
    pub source_cutoff_hz: f64,
    pub transition_hz: f64,
    pub attenuation_target_db: f64,
    pub taps: Vec<f64>,
    pub group_delay_output_samples: f64,
}

fn bessel_i0(x: f64) -> f64 {
    let mut total = 1.0;
    let mut term = 1.0;
    let y = x * x / 4.0;
    for k in 1..256 {
        let kf = k as f64;
        term *= y / (kf * kf);
        total += term;
        if term <= total * 1e-16 { break; }
    }
    total
}

fn kaiser_beta(attenuation_db: f64) -> f64 {
    if attenuation_db > 50.0 {
        0.1102 * (attenuation_db - 8.7)
    } else if attenuation_db >= 21.0 {
        0.5842 * (attenuation_db - 21.0).powf(0.4)
            + 0.07886 * (attenuation_db - 21.0)
    } else { 0.0 }
}

fn design_interpolator(
    osr: usize,
    attenuation_db: f64,
    passband_edge_input_nyquist: f64,
    stopband_edge_input_nyquist: f64,
) -> Result<(Vec<f64>, f64), DspError> {
    if !matches!(osr, 32 | 64) { return Err(DspError::InvalidProfileRate); }
    if !attenuation_db.is_finite() || !(21.0..=140.0).contains(&attenuation_db) {
        return Err(DspError::InvalidAttenuation);
    }
    if !(0.0 < passband_edge_input_nyquist
        && passband_edge_input_nyquist < stopband_edge_input_nyquist
        && stopband_edge_input_nyquist < 2.0) {
        return Err(DspError::InvalidFirEdges);
    }

    let fp = passband_edge_input_nyquist / (2.0 * osr as f64);
    let fs = stopband_edge_input_nyquist / (2.0 * osr as f64);
    let dw = 2.0 * std::f64::consts::PI * (fs - fp);
    let order_f = ((attenuation_db - 8.0) / (2.285 * dw)).ceil();
    if !order_f.is_finite() || order_f > (usize::MAX - 1) as f64 {
        return Err(DspError::InvalidFirEdges);
    }
    let mut order = order_f as usize;
    // Align linear-phase delay to whole PCM frames for finite-file trimming.
    let quantum = osr.checked_mul(2).ok_or(DspError::StateOverflow)?;
    let remainder = order % quantum;
    if remainder != 0 {
        order = order.checked_add(quantum - remainder).ok_or(DspError::StateOverflow)?;
    }
    let count = order.checked_add(1).ok_or(DspError::StateOverflow)?;
    let mid = order as f64 / 2.0;
    let beta = kaiser_beta(attenuation_db);
    let denom = bessel_i0(beta);
    let cutoff = (fp + fs) / 2.0;
    let mut taps = Vec::with_capacity(count);
    for n in 0..count {
        let m = n as f64 - mid;
        let sinc = if m == 0.0 {
            2.0 * cutoff
        } else {
            (2.0 * std::f64::consts::PI * cutoff * m).sin()
                / (std::f64::consts::PI * m)
        };
        let normalized = if mid == 0.0 { 0.0 } else { (n as f64 - mid) / mid };
        let window = bessel_i0(beta * (1.0 - normalized * normalized).max(0.0).sqrt()) / denom;
        taps.push(sinc * window);
    }
    let sum: f64 = taps.iter().sum();
    if !sum.is_finite() || sum.abs() < 1e-300 { return Err(DspError::InvalidFirEdges); }
    let scale = osr as f64 / sum;
    for tap in &mut taps { *tap *= scale; }
    Ok((taps, mid))
}

/// Design the same source-rate-aware Kaiser-windowed-sinc prototype as the
/// Python reference. Default policy retains a 20 kHz passband at 44.1 kHz.
pub fn design_interpolator_for_rate(
    osr: usize,
    input_sample_rate: u32,
    source_cutoff_hz: Option<f64>,
    transition_hz: Option<f64>,
    attenuation_db: f64,
) -> Result<FirDesign, DspError> {
    if input_sample_rate == 0 { return Err(DspError::InvalidRate); }
    if !matches!(osr, 32 | 64) { return Err(DspError::InvalidProfileRate); }
    let nyquist = input_sample_rate as f64 / 2.0;
    let (cutoff, transition) = if let Some(cutoff) = source_cutoff_hz {
        let available = nyquist - cutoff;
        let transition = transition_hz.unwrap_or((nyquist * 0.10).min(available));
        (cutoff, transition)
    } else {
        let transition = transition_hz.unwrap_or_else(|| {
            if input_sample_rate >= 44_100 {
                (nyquist * 0.10).min(nyquist - 20_000.0)
            } else { nyquist * 0.10 }
        });
        (nyquist - transition, transition)
    };
    if !cutoff.is_finite() || cutoff <= 0.0 || cutoff >= nyquist {
        return Err(DspError::InvalidCutoff);
    }
    if !transition.is_finite() || transition <= 0.0 || cutoff + transition > nyquist + 1e-9 {
        return Err(DspError::InvalidTransition);
    }
    let (taps, delay) = design_interpolator(
        osr, attenuation_db, cutoff / nyquist, (cutoff + transition) / nyquist,
    )?;
    Ok(FirDesign {
        osr, input_sample_rate, source_cutoff_hz: cutoff,
        transition_hz: transition, attenuation_target_db: attenuation_db,
        taps, group_delay_output_samples: delay,
    })
}

fn validate_profile_rate(profile: Profile, rate: u32) -> Result<(), DspError> {
    if rate == 0 { return Err(DspError::InvalidRate); }
    if profile == Profile::Bds4 && rate >= 192_000 {
        return Err(DspError::InvalidProfileRate);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PolyphaseInterpolator {
    osr: usize,
    phase_taps: Vec<Vec<f64>>,
    history: Vec<f64>,
    history_len: usize,
    write_index: usize,
    frames_processed: u64,
}
impl PolyphaseInterpolator {
    pub fn new(taps: &[f64], osr: usize) -> Result<Self, DspError> {
        if !matches!(osr, 32 | 64) || taps.is_empty() || taps.len() % 2 == 0
            || taps.iter().any(|v| !v.is_finite()) {
            return Err(DspError::InvalidFirEdges);
        }
        let phase_taps: Vec<Vec<f64>> = (0..osr)
            .map(|phase| taps.iter().skip(phase).step_by(osr).copied().collect())
            .collect();
        let history_len = phase_taps.iter().map(Vec::len).max().unwrap_or(0);
        let history = vec![0.0; history_len.saturating_mul(2)];
        Ok(Self {
            osr, phase_taps, history, history_len, write_index: 0, frames_processed: 0,
        })
    }
    pub fn history_len(&self) -> usize { self.history_len.saturating_sub(1) }
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.write_index = 0;
        self.frames_processed = 0;
    }
    pub fn process(&mut self, input: &[f64]) -> Result<Vec<f64>, DspError> {
        if input.iter().any(|v| !v.is_finite()) { return Err(DspError::NonFiniteInput); }
        let out_len = input.len().checked_mul(self.osr).ok_or(DspError::StateOverflow)?;
        self.frames_processed.checked_add(input.len() as u64).ok_or(DspError::StateOverflow)?;
        let mut output = Vec::with_capacity(out_len);
        for &sample in input {
            self.write_index = if self.write_index == 0 {
                self.history_len - 1
            } else {
                self.write_index - 1
            };
            self.history[self.write_index] = sample;
            self.history[self.write_index + self.history_len] = sample;
            let history = &self.history[self.write_index..self.write_index + self.history_len];
            for phase in &self.phase_taps {
                output.push(crate::simd::dot_product_ordered(
                    phase,
                    &history[..phase.len()],
                ));
            }
            self.frames_processed += 1;
        }
        Ok(output)
    }
}

#[derive(Debug, Clone)]
pub struct ReconstructionResult {
    pub samples: Vec<f64>,
    pub high_rate_symbols_processed: u64,
    pub output_frames_emitted: u64,
}
#[derive(Debug, Clone)]
pub struct TernaryReconstructor {
    osr: usize,
    taps: Vec<f64>,
    history: Vec<f64>,
    write_index: usize,
    input_count: u64,
    output_count: u64,
    decimation_phase: usize,
    flushed: bool,
}
impl TernaryReconstructor {
    pub fn new(design: &FirDesign) -> Result<Self, DspError> {
        let osr = design.osr;
        let taps: Vec<f64> = design.taps.iter().map(|v| *v / osr as f64).collect();
        let group_delay = (taps.len() - 1) as f64 / 2.0;
        let decimation_phase = (group_delay.round() as usize) % osr;
        let group_delay_input = (group_delay - decimation_phase as f64) / osr as f64;
        if !group_delay_input.is_finite() { return Err(DspError::InvalidFirEdges); }
        let len = taps.len();
        Ok(Self {
            osr, taps, history: vec![0.0; len.saturating_mul(2)], write_index: 0,
            input_count: 0, output_count: 0, decimation_phase, flushed: false,
        })
    }
    pub fn reset(&mut self) {
        self.history.fill(0.0); self.write_index = 0;
        self.input_count = 0; self.output_count = 0; self.flushed = false;
    }
    pub fn process(&mut self, symbols: &[i8]) -> Result<ReconstructionResult, DspError> {
        if self.flushed { return Err(DspError::ProcessAfterFlush); }
        if symbols.iter().any(|v| !(-1..=1).contains(v)) {
            return Err(DspError::InvalidTernaryInput);
        }
        self.input_count.checked_add(symbols.len() as u64).ok_or(DspError::StateOverflow)?;
        let mut output = Vec::with_capacity(symbols.len() / self.osr + 2);
        let tap_len = self.taps.len();
        for &symbol in symbols {
            self.write_index = if self.write_index == 0 {
                tap_len - 1
            } else {
                self.write_index - 1
            };
            self.history[self.write_index] = symbol as f64;
            self.history[self.write_index + tap_len] = symbol as f64;
            if (self.input_count % self.osr as u64) as usize == self.decimation_phase {
                let history = &self.history[self.write_index..self.write_index + tap_len];
                output.push(crate::simd::dot_product(&self.taps, history));
                self.output_count += 1;
            }
            self.input_count += 1;
        }
        Ok(ReconstructionResult {
            samples: output, high_rate_symbols_processed: self.input_count,
            output_frames_emitted: self.output_count,
        })
    }
    pub fn flush(&mut self) -> Result<ReconstructionResult, DspError> {
        if self.flushed {
            return Ok(ReconstructionResult {
                samples: Vec::new(), high_rate_symbols_processed: self.input_count,
                output_frames_emitted: self.output_count,
            });
        }
        let tail_len = self.taps.len().saturating_sub(1);
        let tail = self.process(&vec![0; tail_len])?;
        self.flushed = true;
        Ok(tail)
    }
}

#[derive(Debug, Clone)]
pub struct ChannelEncoder {
    interpolator: PolyphaseInterpolator,
    modulator: TernaryModulator,
    pub design: FirDesign,
}
impl ChannelEncoder {
    pub fn new(profile: Profile, rate: u32, cutoff: Option<f64>, transition: Option<f64>) -> Result<Self, DspError> {
        validate_profile_rate(profile, rate)?;
        let osr = profile.osr() as usize;
        let design = design_interpolator_for_rate(osr, rate, cutoff, transition, 80.0)?;
        let interpolator = PolyphaseInterpolator::new(&design.taps, osr)?;
        let config: ModulatorConfig = match profile {
            Profile::Bds4 => BDS4_EF2_REFERENCE,
            Profile::Bds8 => BDS8_EF2_REFERENCE,
        };
        let modulator = TernaryModulator::new(config)?;
        Ok(Self { interpolator, modulator, design })
    }
    pub fn reset(&mut self) { self.interpolator.reset(); self.modulator.reset(); }
    pub fn history_len(&self) -> usize { self.interpolator.history_len() }
    pub fn stats(&self) -> &ModulatorStats { self.modulator.stats() }
    pub fn process(&mut self, pcm: &[f64]) -> Result<Vec<i8>, DspError> {
        let high_rate = self.interpolator.process(pcm)?;
        Ok(self.modulator.process(&high_rate)?)
    }
}

#[derive(Debug, Clone)]
pub struct StereoBlock {
    pub left_symbols: Vec<i8>,
    pub right_symbols: Vec<i8>,
    /// BDS1 symbol order: frame, left phases, right phases.
    pub interleaved_symbols: Vec<i8>,
    pub left_pcm: Vec<f64>,
    pub right_pcm: Vec<f64>,
    pub input_frames_processed: u64,
}
#[derive(Debug, Clone)]
pub struct StereoFlush {
    pub left_pcm: Vec<f64>,
    pub right_pcm: Vec<f64>,
    pub interpolation_drain_frames: usize,
    pub reconstruction_tail_frames: usize,
}

/// Symbol-only stereo encoder used by the file writer. It shares the exact
/// interpolation and modulator state with StereoDsp but skips diagnostic PCM
/// reconstruction, which the BDS container writer does not need.
#[derive(Debug, Clone)]
pub struct StereoEncoder {
    profile: Profile,
    osr: usize,
    left_encoder: ChannelEncoder,
    right_encoder: ChannelEncoder,
    input_frames_processed: u64,
    delay_symbols: usize,
    delay_remaining: usize,
    pre_roll_left: Vec<i8>,
    pre_roll_right: Vec<i8>,
    post_roll_left: Vec<i8>,
    post_roll_right: Vec<i8>,
    flushed: bool,
}
impl StereoEncoder {
    pub fn new(profile: Profile, rate: u32, cutoff: Option<f64>, transition: Option<f64>) -> Result<Self, DspError> {
        let left_encoder = ChannelEncoder::new(profile, rate, cutoff, transition)?;
        let right_encoder = ChannelEncoder::new(profile, rate, cutoff, transition)?;
        let osr = profile.osr() as usize;
        let delay = left_encoder.design.group_delay_output_samples;
        if !delay.is_finite() || delay < 0.0 || delay.fract() != 0.0
            || !(delay as usize).is_multiple_of(osr)
            || right_encoder.design.group_delay_output_samples != delay {
            return Err(DspError::InvalidFirEdges);
        }
        let delay_symbols = delay as usize;
        Ok(Self {
            profile, osr, left_encoder, right_encoder,
            input_frames_processed: 0, delay_symbols, delay_remaining: delay_symbols,
            pre_roll_left: Vec::with_capacity(delay_symbols),
            pre_roll_right: Vec::with_capacity(delay_symbols),
            post_roll_left: Vec::with_capacity(delay_symbols),
            post_roll_right: Vec::with_capacity(delay_symbols),
            flushed: false,
        })
    }
    pub fn reset(&mut self) {
        self.left_encoder.reset();
        self.right_encoder.reset();
        self.input_frames_processed = 0;
        self.delay_remaining = self.delay_symbols;
        self.pre_roll_left.clear();
        self.pre_roll_right.clear();
        self.post_roll_left.clear();
        self.post_roll_right.clear();
        self.flushed = false;
    }
    pub fn profile(&self) -> Profile { self.profile }
    pub fn osr(&self) -> usize { self.osr }
    pub fn left_stats(&self) -> &ModulatorStats { self.left_encoder.stats() }
    pub fn right_stats(&self) -> &ModulatorStats { self.right_encoder.stats() }
    pub fn input_frames_processed(&self) -> u64 { self.input_frames_processed }
    pub fn interpolator_design(&self) -> &FirDesign { &self.left_encoder.design }
    pub fn interpolation_delay_output_symbols(&self) -> usize { self.delay_symbols }
    pub fn pre_roll_symbols(&self) -> (&[i8], &[i8]) {
        (&self.pre_roll_left, &self.pre_roll_right)
    }
    pub fn post_roll_symbols(&self) -> (&[i8], &[i8]) {
        (&self.post_roll_left, &self.post_roll_right)
    }

    /// Causal interpolation FIR group delay, expressed in source PCM frames.
    pub fn interpolation_delay_input_samples(&self) -> f64 {
        self.left_encoder.design.group_delay_output_samples / self.osr as f64
    }

    /// Whole source frames advanced out of the causal interpolator by the file writer.
    pub fn interpolation_drop_frames(&self) -> usize {
        self.interpolation_delay_input_samples().round() as usize
    }

    /// Residual fractional interpolation delay after whole-frame advance.
    pub fn interpolation_residual_delay_samples(&self) -> f64 {
        self.interpolation_delay_input_samples() - self.interpolation_drop_frames() as f64
    }

    /// Number of zero-input source frames required to drain the interpolator state.
    pub fn interpolation_drain_frames(&self) -> usize {
        self.left_encoder.history_len()
    }

    /// Process bounded stereo PCM and return BDS1 frame/channel/phase symbol order.
    pub fn process(&mut self, left: &[f64], right: &[f64]) -> Result<Vec<i8>, DspError> {
        if self.flushed { return Err(DspError::ProcessAfterFlush); }
        if left.len() != right.len() { return Err(DspError::StereoLengthMismatch); }
        if left.iter().chain(right).any(|sample| !sample.is_finite()) {
            return Err(DspError::NonFiniteInput);
        }
        if left.iter().chain(right).any(|sample| sample.abs() > 1.0) {
            return Err(DspError::PcmOutOfRange);
        }
        let next_frames = self.input_frames_processed.checked_add(left.len() as u64)
            .ok_or(DspError::StateOverflow)?;
        let left_all = self.left_encoder.process(left)?;
        let right_all = self.right_encoder.process(right)?;
        let expected = left.len().checked_mul(self.osr).ok_or(DspError::StateOverflow)?;
        if left_all.len() != expected || right_all.len() != expected {
            return Err(DspError::OutputFrameMismatch);
        }
        let discard = self.delay_remaining.min(expected);
        if discard % self.osr != 0 { return Err(DspError::OutputFrameMismatch); }
        let capture = self.delay_symbols.saturating_sub(self.pre_roll_left.len()).min(discard);
        self.pre_roll_left.extend_from_slice(&left_all[..capture]);
        self.pre_roll_right.extend_from_slice(&right_all[..capture]);
        self.delay_remaining -= discard;
        let left_symbols = &left_all[discard..];
        let right_symbols = &right_all[discard..];
        if left_symbols.len() != right_symbols.len() || left_symbols.len() % self.osr != 0 {
            return Err(DspError::OutputFrameMismatch);
        }
        let output_frames = left_symbols.len() / self.osr;
        let mut interleaved = Vec::with_capacity(left_symbols.len().checked_mul(2).ok_or(DspError::StateOverflow)?);
        for frame in 0..output_frames {
            let start = frame * self.osr;
            let end = start + self.osr;
            interleaved.extend_from_slice(&left_symbols[start..end]);
            interleaved.extend_from_slice(&right_symbols[start..end]);
        }
        self.input_frames_processed = next_frames;
        Ok(interleaved)
    }

    /// Discard startup interpolation latency and append the matching FIR tail.
    /// The resulting symbol count is exactly input_frames × OSR × 2.
    pub fn flush(&mut self) -> Result<Vec<i8>, DspError> {
        if self.flushed { return Ok(Vec::new()); }
        let drain_frames = self.left_encoder.history_len();
        let zeros = vec![0.0; drain_frames];
        let left_all = self.left_encoder.process(&zeros)?;
        let right_all = self.right_encoder.process(&zeros)?;
        let drain_symbols = drain_frames.checked_mul(self.osr).ok_or(DspError::StateOverflow)?;
        if left_all.len() != drain_symbols || right_all.len() != drain_symbols {
            return Err(DspError::OutputFrameMismatch);
        }
        let tail_symbols = self.delay_symbols - self.delay_remaining;
        let tail_start = self.delay_remaining;
        let tail_end = tail_start.checked_add(tail_symbols).ok_or(DspError::StateOverflow)?;
        if self.pre_roll_left.len().checked_add(tail_start) != Some(self.delay_symbols)
            || self.pre_roll_right.len().checked_add(tail_start) != Some(self.delay_symbols) {
            return Err(DspError::OutputFrameMismatch);
        }
        self.pre_roll_left.extend_from_slice(&left_all[..tail_start]);
        self.pre_roll_right.extend_from_slice(&right_all[..tail_start]);
        if tail_end != self.delay_symbols
            || tail_end.checked_add(self.delay_symbols).is_none_or(|end| end > drain_symbols) {
            return Err(DspError::OutputFrameMismatch);
        }
        self.post_roll_left.extend_from_slice(&left_all[tail_end..tail_end + self.delay_symbols]);
        self.post_roll_right.extend_from_slice(&right_all[tail_end..tail_end + self.delay_symbols]);
        let tail_frames = tail_symbols / self.osr;
        let mut interleaved = Vec::with_capacity(tail_symbols.checked_mul(2).ok_or(DspError::StateOverflow)?);
        for frame in 0..tail_frames {
            let start = tail_start + frame * self.osr;
            let end = start + self.osr;
            interleaved.extend_from_slice(&left_all[start..end]);
            interleaved.extend_from_slice(&right_all[start..end]);
        }
        self.flushed = true;
        Ok(interleaved)
    }
}

#[derive(Debug, Clone)]
pub struct StereoDsp {
    profile: Profile,
    osr: usize,
    left_encoder: ChannelEncoder,
    right_encoder: ChannelEncoder,
    left_reconstructor: TernaryReconstructor,
    right_reconstructor: TernaryReconstructor,
    input_frames_processed: u64,
    flushed: bool,
}
impl StereoDsp {
    pub fn new(profile: Profile, rate: u32, cutoff: Option<f64>, transition: Option<f64>) -> Result<Self, DspError> {
        let left_encoder = ChannelEncoder::new(profile, rate, cutoff, transition)?;
        let right_encoder = ChannelEncoder::new(profile, rate, cutoff, transition)?;
        let left_reconstructor = TernaryReconstructor::new(&left_encoder.design)?;
        let right_reconstructor = TernaryReconstructor::new(&right_encoder.design)?;
        Ok(Self {
            profile, osr: profile.osr() as usize,
            left_encoder, right_encoder, left_reconstructor, right_reconstructor,
            input_frames_processed: 0, flushed: false,
        })
    }
    pub fn reset(&mut self) {
        self.left_encoder.reset(); self.right_encoder.reset();
        self.left_reconstructor.reset(); self.right_reconstructor.reset();
        self.input_frames_processed = 0; self.flushed = false;
    }
    pub fn profile(&self) -> Profile { self.profile }
    pub fn osr(&self) -> usize { self.osr }
    pub fn left_stats(&self) -> &ModulatorStats { self.left_encoder.stats() }
    pub fn right_stats(&self) -> &ModulatorStats { self.right_encoder.stats() }
    pub fn process(&mut self, left: &[f64], right: &[f64]) -> Result<StereoBlock, DspError> {
        if self.flushed { return Err(DspError::ProcessAfterFlush); }
        if left.len() != right.len() { return Err(DspError::StereoLengthMismatch); }
        if left.iter().chain(right).any(|sample| !sample.is_finite()) {
            return Err(DspError::NonFiniteInput);
        }
        if left.iter().chain(right).any(|sample| sample.abs() > 1.0) {
            return Err(DspError::PcmOutOfRange);
        }
        self.input_frames_processed.checked_add(left.len() as u64).ok_or(DspError::StateOverflow)?;
        let left_symbols = self.left_encoder.process(left)?;
        let right_symbols = self.right_encoder.process(right)?;
        let expected = left.len().checked_mul(self.osr).ok_or(DspError::StateOverflow)?;
        if left_symbols.len() != expected || right_symbols.len() != expected {
            return Err(DspError::OutputFrameMismatch);
        }
        let mut interleaved_symbols = Vec::with_capacity(expected.checked_mul(2).ok_or(DspError::StateOverflow)?);
        for frame in 0..left.len() {
            let start = frame * self.osr;
            let end = start + self.osr;
            interleaved_symbols.extend_from_slice(&left_symbols[start..end]);
            interleaved_symbols.extend_from_slice(&right_symbols[start..end]);
        }
        let left_pcm = self.left_reconstructor.process(&left_symbols)?.samples;
        let right_pcm = self.right_reconstructor.process(&right_symbols)?.samples;
        if left_pcm.len() != left.len() || right_pcm.len() != right.len() {
            return Err(DspError::OutputFrameMismatch);
        }
        if left_pcm.iter().chain(&right_pcm).any(|v| !v.is_finite()) {
            return Err(DspError::NonFiniteInput);
        }
        self.input_frames_processed += left.len() as u64;
        Ok(StereoBlock {
            left_symbols, right_symbols, interleaved_symbols, left_pcm, right_pcm,
            input_frames_processed: self.input_frames_processed,
        })
    }
    pub fn flush(&mut self) -> Result<StereoFlush, DspError> {
        if self.flushed {
            return Ok(StereoFlush { left_pcm: Vec::new(), right_pcm: Vec::new(),
                interpolation_drain_frames: 0, reconstruction_tail_frames: 0 });
        }
        let drain = self.left_encoder.history_len();
        if drain != self.right_encoder.history_len() { return Err(DspError::OutputFrameMismatch); }
        let zeros = vec![0.0; drain];
        let left_symbols = self.left_encoder.process(&zeros)?;
        let right_symbols = self.right_encoder.process(&zeros)?;
        let left_body = self.left_reconstructor.process(&left_symbols)?.samples;
        let right_body = self.right_reconstructor.process(&right_symbols)?.samples;
        let left_tail = self.left_reconstructor.flush()?.samples;
        let right_tail = self.right_reconstructor.flush()?.samples;
        if left_body.len() != right_body.len() || left_tail.len() != right_tail.len() {
            return Err(DspError::OutputFrameMismatch);
        }
        if left_body.iter().chain(&left_tail).chain(&right_body).chain(&right_tail).any(|v| !v.is_finite()) {
            return Err(DspError::NonFiniteInput);
        }
        let reconstruction_tail_frames = left_tail.len();
        let mut left_pcm = left_body; left_pcm.extend(left_tail);
        let mut right_pcm = right_body; right_pcm.extend(right_tail);
        self.flushed = true;
        Ok(StereoFlush {
            left_pcm, right_pcm, interpolation_drain_frames: drain,
            reconstruction_tail_frames,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, amplitude: f64, bin: usize) -> Vec<f64> {
        (0..frames).map(|n| amplitude * (2.0 * std::f64::consts::PI * bin as f64 * n as f64 / frames as f64).sin()).collect()
    }

    #[test]
    fn filter_design_matches_profile_bandwidth_policy() {
        let d = design_interpolator_for_rate(32, 44_100, None, None, 80.0).unwrap();
        assert!((d.source_cutoff_hz - 20_000.0).abs() < 1e-9);
        assert_eq!(d.taps.len(), 3457);
        assert!((d.taps[0] - (-1.574598013566829e-5)).abs() < 1e-14);
        assert!((d.taps[1728] - 0.9535129289673627).abs() < 1e-12);
        assert!((d.taps.iter().sum::<f64>() - 32.0).abs() < 1e-10);
        assert!(d.taps.iter().zip(d.taps.iter().rev()).all(|(a,b)| (a-b).abs() < 1e-14));
    }

    #[test]
    fn fir_design_matches_python_reference_rate_and_cutoff_matrix() {
        // Values are shared golden fixtures with tools/fir_design.py.
        let fixtures = [
            (32, 44_100, None, None, 3457usize, 20_000.0, 2_050.0,
             -1.574598013566829e-5, 0.9535129289673627),
            (32, 96_000, None, None, 3265usize, 43_200.0, 4_800.0,
             1.6475505247940857e-5, 0.9500033172246896),
            (64, 48_000, None, None, 6529usize, 21_600.0, 2_400.0,
             1.64755094841768e-5, 0.9500035614926582),
            (64, 192_000, None, None, 6529usize, 86_400.0, 9_600.0,
             1.64755094841768e-5, 0.9500035614926582),
            (64, 384_000, None, None, 6529usize, 172_800.0, 19_200.0,
             1.64755094841768e-5, 0.9500035614926582),
            (64, 768_000, None, None, 6529usize, 345_600.0, 38_400.0,
             1.64755094841768e-5, 0.9500035614926582),
            (64, 1_536_000, None, None, 6529usize, 691_200.0, 76_800.0,
             1.64755094841768e-5, 0.9500035614926582),
            (64, 192_000, Some(30_000.0), None, 6529usize, 30_000.0, 9_600.0,
             1.6668223254140415e-5, 0.36250581358620976),
        ];
        for (osr, rate, cutoff, transition, count, expected_cutoff, expected_transition,
             first_tap, center_tap) in fixtures {
            let design = design_interpolator_for_rate(
                osr, rate, cutoff, transition, 80.0,
            ).unwrap();
            assert_eq!(design.taps.len(), count, "OSR={osr}, rate={rate}");
            assert!((design.source_cutoff_hz - expected_cutoff).abs() < 1e-9);
            assert!((design.transition_hz - expected_transition).abs() < 1e-9);
            assert!((design.taps[0] - first_tap).abs() < 1e-13);
            assert!((design.taps[count / 2] - center_tap).abs() < 1e-12);
            assert!((design.taps.iter().sum::<f64>() - osr as f64).abs() < 1e-9);
            assert!(design.taps.iter().zip(design.taps.iter().rev())
                .all(|(left, right)| (left - right).abs() < 1e-13));
        }
    }

    #[test]
    fn bds4_accepts_low_rate_pcm_and_rejects_rates_at_192khz() {
        assert!(ChannelEncoder::new(Profile::Bds4, 32_000, None, None).is_ok());
        assert!(ChannelEncoder::new(Profile::Bds4, 176_400, None, None).is_ok());
        assert!(matches!(ChannelEncoder::new(Profile::Bds4, 192_000, None, None), Err(DspError::InvalidProfileRate)));
        assert!(ChannelEncoder::new(Profile::Bds8, 192_000, None, None).is_ok());
    }

    #[test]
    fn polyphase_chunking_is_exact() {
        let design = design_interpolator_for_rate(32, 44_100, None, None, 80.0).unwrap();
        let input = tone(40, 0.2, 7);
        let mut whole = PolyphaseInterpolator::new(&design.taps, 32).unwrap();
        let expected = whole.process(&input).unwrap();
        let mut chunked = PolyphaseInterpolator::new(&design.taps, 32).unwrap();
        let mut actual = Vec::new();
        actual.extend(chunked.process(&input[..3]).unwrap());
        actual.extend(chunked.process(&input[3..19]).unwrap());
        actual.extend(chunked.process(&input[19..]).unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn polyphase_interpolator_matches_direct_zero_stuff_convolution() {
        let design = design_interpolator_for_rate(32, 44_100, None, None, 80.0).unwrap();
        let input = tone(9, 0.17, 2);
        let mut interpolator = PolyphaseInterpolator::new(&design.taps, 32).unwrap();
        let actual = interpolator.process(&input).unwrap();
        let mut expected = Vec::new();
        for frame in 0..input.len() {
            for phase in 0..32 {
                let mut sum = 0.0;
                for (source_frame, &sample) in input.iter().enumerate().take(frame + 1) {
                    let tap_index = (frame - source_frame) * 32 + phase;
                    if tap_index < design.taps.len() {
                        sum += design.taps[tap_index] * sample;
                    }
                }
                expected.push(sum);
            }
        }
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert!((a - e).abs() < 1e-12, "polyphase/direct mismatch: {a} vs {e}");
        }
    }

    #[test]
    fn reconstructor_chunking_and_flush_are_deterministic() {
        let design = design_interpolator_for_rate(64, 48_000, None, None, 80.0).unwrap();
        let symbols: Vec<i8> = (0..64*24).map(|i| if i%3==0 {1} else if i%3==1 {-1} else {0}).collect();
        let mut whole = TernaryReconstructor::new(&design).unwrap();
        let a = whole.process(&symbols).unwrap().samples;
        let tail_a = whole.flush().unwrap().samples;
        let mut chunked = TernaryReconstructor::new(&design).unwrap();
        let mut b = Vec::new();
        b.extend(chunked.process(&symbols[..64*7]).unwrap().samples);
        b.extend(chunked.process(&symbols[64*7..]).unwrap().samples);
        let tail_b = chunked.flush().unwrap().samples;
        assert_eq!(a, b);
        assert_eq!(tail_a, tail_b);
        assert!(chunked.flush().unwrap().samples.is_empty());
        assert!(matches!(chunked.process(&[0]), Err(DspError::ProcessAfterFlush)));
    }

    #[test]
    fn reconstruction_matches_direct_causal_fir_and_decimation() {
        let design = design_interpolator_for_rate(32, 44_100, None, None, 80.0).unwrap();
        let mut recon = TernaryReconstructor::new(&design).unwrap();
        let symbols: Vec<i8> = (0..32*6).map(|i| match i % 4 { 0 => 1, 1 => -1, _ => 0 }).collect();
        let actual = recon.process(&symbols).unwrap().samples;
        let phase = recon.decimation_phase;
        let taps: Vec<f64> = design.taps.iter().map(|v| *v / 32.0).collect();
        let mut expected = Vec::new();
        for frame in 0..6 {
            let index = frame * 32 + phase;
            let mut sum = 0.0;
            for k in 0..=index.min(taps.len() - 1) {
                sum += taps[k] * symbols[index - k] as f64;
            }
            expected.push(sum);
        }
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert!((a - e).abs() < 1e-12);
        }
    }

    #[test]
    fn invalid_stereo_pcm_block_does_not_advance_either_channel() {
        let mut tested = StereoDsp::new(Profile::Bds4, 44_100, None, None).unwrap();
        let mut control = StereoDsp::new(Profile::Bds4, 44_100, None, None).unwrap();
        tested.process(&[0.1], &[0.2]).unwrap();
        control.process(&[0.1], &[0.2]).unwrap();
        assert!(matches!(
            tested.process(&[0.3, f64::NAN], &[0.4, 0.5]),
            Err(DspError::NonFiniteInput),
        ));
        let actual = tested.process(&[0.25], &[-0.15]).unwrap();
        let expected = control.process(&[0.25], &[-0.15]).unwrap();
        assert_eq!(actual.interleaved_symbols, expected.interleaved_symbols);
        assert_eq!(actual.left_pcm, expected.left_pcm);
        assert_eq!(actual.right_pcm, expected.right_pcm);
    }

    #[test]
    fn near_full_scale_pcm_step_is_handled_without_nonfinite_output() {
        let mut dsp = StereoDsp::new(Profile::Bds4, 44_100, None, None).unwrap();
        let left = vec![0.999; 256];
        let right = vec![-0.999; 256];
        let block = dsp.process(&left, &right).unwrap();
        let tail = dsp.flush().unwrap();
        assert!(block.left_pcm.iter().chain(&block.right_pcm)
            .chain(&tail.left_pcm).chain(&tail.right_pcm)
            .all(|v| v.is_finite()));
    }

    #[test]
    fn stereo_full_chain_has_independent_channels_and_contiguous_symbols() {
        // The source-rate-aware FIR has roughly 54 input-frame group delay
        // at 44.1 kHz; use a record long enough to pass startup latency.
        let left = tone(256, 0.15, 7);
        let right = vec![0.0; 256];
        let mut dsp = StereoDsp::new(Profile::Bds4, 44_100, None, None).unwrap();
        let block = dsp.process(&left, &right).unwrap();
        assert_eq!(block.left_symbols.len(), 256*32);
        assert_eq!(block.interleaved_symbols.len(), 256*64);
        assert_eq!(block.left_pcm.len(), 256);
        assert_eq!(block.right_pcm.len(), 256);
        assert_ne!(block.left_symbols, block.right_symbols);
        assert!(block.right_symbols.iter().all(|v| *v == 0));
        assert!(block.left_pcm.iter().all(|v| v.is_finite()));
        let flush = dsp.flush().unwrap();
        assert_eq!(flush.left_pcm.len(), flush.right_pcm.len());
        assert!(dsp.flush().unwrap().left_pcm.is_empty());
    }

    #[test]
    fn stereo_pipeline_chunking_matches_contiguous() {
        let left = tone(24, 0.1, 5);
        let right = tone(24, 0.08, 3);
        let mut whole = StereoDsp::new(Profile::Bds8, 48_000, None, None).unwrap();
        let a = whole.process(&left, &right).unwrap();
        let mut chunked = StereoDsp::new(Profile::Bds8, 48_000, None, None).unwrap();
        let mut symbols = Vec::new();
        let mut pcm_l = Vec::new(); let mut pcm_r = Vec::new();
        for (l,r) in [(0,1),(1,8),(8,24)] {
            let block = chunked.process(&left[l..r], &right[l..r]).unwrap();
            symbols.extend(block.interleaved_symbols);
            pcm_l.extend(block.left_pcm); pcm_r.extend(block.right_pcm);
        }
        assert_eq!(symbols, a.interleaved_symbols);
        assert_eq!(pcm_l, a.left_pcm);
        assert_eq!(pcm_r, a.right_pcm);
        let whole_tail = whole.flush().unwrap();
        let chunked_tail = chunked.flush().unwrap();
        assert_eq!(chunked_tail.left_pcm, whole_tail.left_pcm);
        assert_eq!(chunked_tail.right_pcm, whole_tail.right_pcm);
    }

    #[test]
    fn interpolation_delay_advance_is_integer_and_fully_drainable() {
        for (profile, rate) in [(Profile::Bds4, 44_100), (Profile::Bds8, 48_000)] {
            let encoder = StereoEncoder::new(profile, rate, None, None).unwrap();
            let delay = encoder.interpolation_delay_input_samples();
            let advance = encoder.interpolation_drop_frames();
            assert!(delay.is_finite() && delay > 0.0);
            assert!(advance > 0);
            assert!(advance <= encoder.interpolation_drain_frames());
            assert!(encoder.interpolation_residual_delay_samples().abs() < 1e-12);
        }
    }

    #[test]
    fn symbol_only_encoder_matches_delay_aligned_channel_reference() {
        let left: Vec<f64> = (0..257).map(|i| 0.1 * (i as f64 * 0.017).sin()).collect();
        let right: Vec<f64> = (0..257).map(|i| 0.08 * (i as f64 * 0.021 + 0.4).sin()).collect();
        let mut left_ref = ChannelEncoder::new(Profile::Bds8, 48_000, None, None).unwrap();
        let mut right_ref = ChannelEncoder::new(Profile::Bds8, 48_000, None, None).unwrap();
        let delay = left_ref.design.group_delay_output_samples as usize;
        let osr = Profile::Bds8.osr() as usize;
        let expected_symbols = left.len() * osr;
        let mut left_all = left_ref.process(&left).unwrap();
        let mut right_all = right_ref.process(&right).unwrap();
        let drain_frames = left_ref.history_len();
        let zeros = vec![0.0; drain_frames];
        left_all.extend(left_ref.process(&zeros).unwrap());
        right_all.extend(right_ref.process(&zeros).unwrap());
        let mut expected = Vec::with_capacity(expected_symbols * 2);
        for frame in 0..left.len() {
            let start = delay + frame * osr;
            expected.extend_from_slice(&left_all[start..start + osr]);
            expected.extend_from_slice(&right_all[start..start + osr]);
        }
        let mut encoder = StereoEncoder::new(Profile::Bds8, 48_000, None, None).unwrap();
        let mut actual = encoder.process(&left, &right).unwrap();
        actual.extend(encoder.flush().unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn symbol_only_encoder_is_chunk_invariant_and_flushes_once() {
        let left: Vec<f64> = (0..513).map(|i| 0.12 * (i as f64 * 0.011).sin()).collect();
        let right: Vec<f64> = (0..513).map(|i| 0.09 * (i as f64 * 0.019 + 0.2).sin()).collect();
        let mut whole = StereoEncoder::new(Profile::Bds4, 44_100, None, None).unwrap();
        let mut expected = whole.process(&left, &right).unwrap();
        expected.extend(whole.flush().unwrap());
        let mut chunked = StereoEncoder::new(Profile::Bds4, 44_100, None, None).unwrap();
        let mut actual = Vec::new();
        for (start, end) in [(0, 1), (1, 73), (73, 257), (257, 513)] {
            actual.extend(chunked.process(&left[start..end], &right[start..end]).unwrap());
        }
        actual.extend(chunked.flush().unwrap());
        assert_eq!(actual, expected);
        assert!(chunked.flush().unwrap().is_empty());
        assert_eq!(chunked.process(&[], &[]), Err(DspError::ProcessAfterFlush));
    }

    #[test]
    fn rejects_mismatched_stereo_and_nonfinite_input() {
        let mut dsp = StereoDsp::new(Profile::Bds4, 44_100, None, None).unwrap();
        assert!(matches!(dsp.process(&[0.0], &[]), Err(DspError::StereoLengthMismatch)));
        assert!(matches!(dsp.process(&[f64::NAN], &[0.0]), Err(DspError::NonFiniteInput)));
    }
    #[test]
    fn finite_stereo_encoder_compensates_delay_and_is_chunk_invariant() {
        for (profile, rate) in [(Profile::Bds4, 44_100), (Profile::Bds8, 48_000)] {
            for frames in [3usize, 257] {
                let osr = profile.osr() as usize;
                let left: Vec<f64> = (0..frames).map(|i| 0.2 * (2.0 * std::f64::consts::PI * 13.0 * i as f64 / frames as f64).sin()).collect();
                let right: Vec<f64> = (0..frames).map(|i| 0.15 * (2.0 * std::f64::consts::PI * 7.0 * i as f64 / frames as f64 + 0.31).sin()).collect();
                let mut whole = StereoEncoder::new(profile, rate, None, None).unwrap();
                assert_eq!(whole.delay_symbols % osr, 0);
                let mut expected = whole.process(&left, &right).unwrap();
                expected.extend(whole.flush().unwrap());
                assert_eq!(expected.len(), frames * osr * 2);
                assert!(whole.flush().unwrap().is_empty());
                let mut chunked = StereoEncoder::new(profile, rate, None, None).unwrap();
                let mut actual = Vec::new();
                for start in 0..frames {
                    actual.extend(chunked.process(&left[start..start + 1], &right[start..start + 1]).unwrap());
                }
                actual.extend(chunked.flush().unwrap());
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn stereo_encoder_captures_exact_interpolation_guards_for_short_and_long_files() {
        for (profile, rate) in [(Profile::Bds4, 44_100), (Profile::Bds8, 48_000)] {
            for frames in [3usize, 257] {
                let left: Vec<f64> = (0..frames).map(|i| 0.2 * (i as f64 * 0.07).sin()).collect();
                let right: Vec<f64> = (0..frames).map(|i| 0.15 * (i as f64 * 0.11).cos()).collect();
                let mut encoder = StereoEncoder::new(profile, rate, None, None).unwrap();
                encoder.process(&left, &right).unwrap();
                encoder.flush().unwrap();
                let (pre_left, pre_right) = encoder.pre_roll_symbols();
                assert_eq!(pre_left.len(), encoder.interpolation_delay_output_symbols());
                assert_eq!(pre_right.len(), encoder.interpolation_delay_output_symbols());
                let (post_left, post_right) = encoder.post_roll_symbols();
                assert_eq!(post_left.len(), encoder.interpolation_delay_output_symbols());
                assert_eq!(post_right.len(), encoder.interpolation_delay_output_symbols());
                assert!(pre_left.iter().chain(pre_right).chain(post_left).chain(post_right)
                    .all(|symbol| (-1..=1).contains(symbol)));
            }
        }
    }

}
