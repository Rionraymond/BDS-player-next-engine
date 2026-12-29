//! Experimental DSD 1-bit to PCM rational resampler.
//!
//! The converter uses the required 10/147 ratio and a Kaiser-windowed low-pass
//! FIR at the upsampled intermediate rate. It accepts unpacked +/-1 symbols or
//! DSF-style bytes (least-significant bit first). DSF container parsing,
//! channel-block deinterleaving and quality qualification remain separate work.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::io::Read;
use serde_json::json;

pub const DSD_RATIO_UP: u64 = 10;
pub const DSD_RATIO_DOWN: u64 = 147;

#[derive(Debug, Clone, PartialEq)]
pub enum DsdError {
    UnsupportedNativeRate,
    InvalidFilterEdges,
    InvalidAttenuation,
    InvalidBits,
    CounterOverflow,
    ProcessAfterFlush,
    InvalidDsf,
    TruncatedDsf,
    Io,
    InsufficientTail,
    MixedPcmModes,
    InputNotExhausted,
}
impl std::fmt::Display for DsdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedNativeRate => write!(f, "unsupported DSD rate; expected DSD64/128/256/512"),
            Self::InvalidFilterEdges => write!(f, "DSD filter edges must satisfy 0 < passband < stopband <= PCM Nyquist"),
            Self::InvalidAttenuation => write!(f, "DSD filter attenuation must be in [21, 140] dB"),
            Self::InvalidBits => write!(f, "DSD input symbols must be -1 or +1"),
            Self::CounterOverflow => write!(f, "DSD resampler counter overflow"),
            Self::ProcessAfterFlush => write!(f, "cannot process DSD after flush; reset first"),
            Self::InvalidDsf => write!(f, "invalid or unsupported DSF container"),
            Self::TruncatedDsf => write!(f, "truncated DSF container data"),
            Self::Io => write!(f, "DSF input I/O error"),
            Self::InsufficientTail => write!(f, "DSD finite-stream output is too short for delay compensation"),
            Self::MixedPcmModes => write!(f, "raw and delay-aligned DSF block APIs cannot be mixed"),
            Self::InputNotExhausted => write!(f, "all DSF channel blocks must be read before flushing"),
        }
    }
}
impl std::error::Error for DsdError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsdRate {
    pub native_rate_hz: u32,
    pub pcm_rate_hz: u32,
}
pub fn dsd_rate_mapping(native_rate_hz: u32) -> Result<DsdRate, DsdError> {
    let pcm = match native_rate_hz {
        2_822_400 => 192_000,
        5_644_800 => 384_000,
        11_289_600 => 768_000,
        22_579_200 => 1_536_000,
        _ => return Err(DsdError::UnsupportedNativeRate),
    };
    Ok(DsdRate { native_rate_hz, pcm_rate_hz: pcm })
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
fn kaiser_beta(a: f64) -> f64 {
    if a > 50.0 { 0.1102 * (a - 8.7) }
    else if a >= 21.0 { 0.5842 * (a - 21.0).powf(0.4) + 0.07886 * (a - 21.0) }
    else { 0.0 }
}
fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-14 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

#[derive(Debug, Clone)]
pub struct DsdFir {
    pub intermediate_rate_hz: u64,
    pub passband_edge_hz: f64,
    pub stopband_edge_hz: f64,
    pub attenuation_target_db: f64,
    /// Symmetric low-pass taps with DC gain equal to the interpolation factor 10.
    pub taps: Vec<f64>,
    pub group_delay_intermediate_samples: f64,
}
impl DsdFir {
    pub fn design(
        native_rate_hz: u32,
        passband_edge_hz: f64,
        stopband_edge_hz: f64,
        attenuation_db: f64,
    ) -> Result<Self, DsdError> {
        let _mapping = dsd_rate_mapping(native_rate_hz)?;
        if !attenuation_db.is_finite() || !(21.0..=140.0).contains(&attenuation_db) {
            return Err(DsdError::InvalidAttenuation);
        }
        let pcm_rate = native_rate_hz as f64 * DSD_RATIO_UP as f64 / DSD_RATIO_DOWN as f64;
        if !passband_edge_hz.is_finite() || !stopband_edge_hz.is_finite()
            || passband_edge_hz <= 0.0 || passband_edge_hz >= stopband_edge_hz
            || stopband_edge_hz > pcm_rate / 2.0 {
            return Err(DsdError::InvalidFilterEdges);
        }
        let intermediate_rate = (native_rate_hz as u64)
            .checked_mul(DSD_RATIO_UP).ok_or(DsdError::CounterOverflow)?;
        let fp = passband_edge_hz / intermediate_rate as f64;
        let fs = stopband_edge_hz / intermediate_rate as f64;
        let dw = 2.0 * PI * (fs - fp);
        let order_f = ((attenuation_db - 8.0) / (2.285 * dw)).ceil();
        if !order_f.is_finite() || order_f > (usize::MAX - 1) as f64 {
            return Err(DsdError::InvalidFilterEdges);
        }
        let mut order = order_f as usize;
        if order % 2 != 0 { order += 1; }
        let count = order.checked_add(1).ok_or(DsdError::CounterOverflow)?;
        let mid = order as f64 / 2.0;
        let cutoff = (fp + fs) / 2.0;
        let beta = kaiser_beta(attenuation_db);
        let denom = bessel_i0(beta);
        let mut taps = Vec::with_capacity(count);
        for n in 0..count {
            let m = n as f64 - mid;
            let ideal = 2.0 * cutoff * sinc(2.0 * cutoff * m);
            let normalized = m / mid;
            let window = bessel_i0(beta * (1.0 - normalized * normalized).max(0.0).sqrt()) / denom;
            taps.push(ideal * window);
        }
        let sum: f64 = taps.iter().sum();
        if !sum.is_finite() || sum.abs() < 1e-300 { return Err(DsdError::InvalidFilterEdges); }
        let scale = DSD_RATIO_UP as f64 / sum;
        for tap in &mut taps { *tap *= scale; }
        Ok(Self {
            intermediate_rate_hz: intermediate_rate,
            passband_edge_hz, stopband_edge_hz, attenuation_target_db: attenuation_db,
            group_delay_intermediate_samples: mid, taps,
        })
    }

    /// Magnitude response normalized to unity DC gain, useful for filter QA.
    pub fn response_magnitude(&self, frequency_hz: f64) -> f64 {
        let mid = self.group_delay_intermediate_samples;
        let sum: f64 = self.taps.iter().enumerate().map(|(i, tap)| {
            tap * (2.0 * PI * frequency_hz * (i as f64 - mid)
                / self.intermediate_rate_hz as f64).cos()
        }).sum();
        sum.abs() / DSD_RATIO_UP as f64
    }
}

#[derive(Debug, Clone)]
pub struct DsdPcmBlock {
    pub samples: Vec<f64>,
    pub input_bits_processed: u64,
    pub output_samples_emitted: u64,
}

#[derive(Debug, Clone)]
pub struct DsdToPcm {
    pub rate: DsdRate,
    pub filter: DsdFir,
    history: Vec<i8>,
    history_len: usize,
    write_index: usize,
    input_count: u64,
    next_output_index: u64,
    flushed: bool,
}
impl DsdToPcm {
    pub fn new(
        native_rate_hz: u32,
        passband_edge_hz: f64,
        stopband_edge_hz: f64,
        attenuation_db: f64,
    ) -> Result<Self, DsdError> {
        let rate = dsd_rate_mapping(native_rate_hz)?;
        let filter = DsdFir::design(native_rate_hz, passband_edge_hz, stopband_edge_hz, attenuation_db)?;
        let history_len = filter.taps.len().div_ceil(DSD_RATIO_UP as usize) + 1;
        let mirrored_history_len = history_len.checked_mul(3).ok_or(DsdError::CounterOverflow)?;
        Ok(Self {
            rate, filter, history: vec![0; mirrored_history_len], history_len, write_index: 0,
            input_count: 0, next_output_index: 0, flushed: false,
        })
    }

    pub fn default_for_rate(native_rate_hz: u32) -> Result<Self, DsdError> {
        let rate = dsd_rate_mapping(native_rate_hz)?;
        let passband = rate.pcm_rate_hz as f64 * 0.40;
        let stopband = rate.pcm_rate_hz as f64 * 0.50;
        Self::new(native_rate_hz, passband, stopband, 80.0)
    }

    pub fn reset(&mut self) {
        self.history.fill(0);
        self.write_index = 0;
        self.input_count = 0;
        self.next_output_index = 0;
        self.flushed = false;
    }

    /// Causal FIR group delay expressed in output PCM frames. The current
    /// stream API reports this latency; it does not yet compensate it.
    pub fn group_delay_output_frames(&self) -> f64 {
        self.filter.group_delay_intermediate_samples / DSD_RATIO_DOWN as f64
    }

    /// Number of PCM samples emitted before finite-stream FIR tail flushing.
    pub fn output_samples_emitted(&self) -> u64 { self.next_output_index }


    pub fn process_bits(&mut self, bits: &[i8]) -> Result<DsdPcmBlock, DsdError> {
        if self.flushed { return Err(DsdError::ProcessAfterFlush); }
        if bits.iter().any(|v| !matches!(v, -1 | 1)) { return Err(DsdError::InvalidBits); }
        self.input_count.checked_add(bits.len() as u64).ok_or(DsdError::CounterOverflow)?;
        let mut output = Vec::new();
        for &bit in bits {
            let index = self.write_index;
            self.history[index] = bit;
            self.history[index + self.history_len] = bit;
            self.history[index + 2 * self.history_len] = bit;
            self.input_count += 1;
            let available = self.input_count.checked_mul(DSD_RATIO_UP)
                .ok_or(DsdError::CounterOverflow)?;
            self.emit_until(available, &mut output)?;
            self.write_index = (self.write_index + 1) % self.history_len;
        }
        Ok(DsdPcmBlock {
            samples: output, input_bits_processed: self.input_count,
            output_samples_emitted: self.next_output_index,
        })
    }

    /// Unpack DSF channel bytes in LSB-first order: bit 1 maps to +1, bit 0 to -1.
    pub fn process_dsf_bytes_lsb_first(&mut self, bytes: &[u8]) -> Result<DsdPcmBlock, DsdError> {
        let mut bits = Vec::with_capacity(bytes.len() * 8);
        for &byte in bytes {
            for shift in 0..8 { bits.push(if (byte >> shift) & 1 == 1 { 1 } else { -1 }); }
        }
        self.process_bits(&bits)
    }

    fn emit_until(&mut self, available_intermediate: u64, output: &mut Vec<f64>) -> Result<(), DsdError> {
        let last_input = self.input_count.saturating_sub(1);
        while self.next_output_index.checked_mul(DSD_RATIO_DOWN)
            .ok_or(DsdError::CounterOverflow)? < available_intermediate {
            let t = self.next_output_index * DSD_RATIO_DOWN;
            let max_n = (t / DSD_RATIO_UP).min(last_input);
            let oldest_intermediate = t.saturating_sub((self.filter.taps.len() - 1) as u64);
            let min_n = oldest_intermediate.div_ceil(DSD_RATIO_UP);
            let mut acc = 0.0;
            if self.input_count > 0 && min_n <= max_n {
                // Polyphase taps advance by the rational up-factor for each
                // adjacent input sample. A triple-mirrored ring lets the dot
                // product read contiguous history without a modulo per tap.
                let age = (last_input - min_n) as usize;
                let history_index = self.write_index + 2 * self.history_len - age;
                let tap_index = (t - min_n * DSD_RATIO_UP) as usize;
                let term_count = usize::try_from(max_n - min_n + 1)
                    .map_err(|_| DsdError::CounterOverflow)?;
                acc = crate::simd::dot_product_strided_ordered(
                    &self.filter.taps,
                    tap_index,
                    DSD_RATIO_UP as usize,
                    &self.history,
                    history_index,
                    1,
                    term_count,
                );
            }
            output.push(acc);
            self.next_output_index = self.next_output_index.checked_add(1)
                .ok_or(DsdError::CounterOverflow)?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> Result<DsdPcmBlock, DsdError> {
        if self.flushed {
            return Ok(DsdPcmBlock {
                samples: Vec::new(), input_bits_processed: self.input_count,
                output_samples_emitted: self.next_output_index,
            });
        }
        if self.input_count == 0 {
            self.flushed = true;
            return Ok(DsdPcmBlock {
                samples: Vec::new(), input_bits_processed: 0, output_samples_emitted: 0,
            });
        }
        let available = self.input_count.checked_mul(DSD_RATIO_UP)
            .and_then(|v| v.checked_add((self.filter.taps.len() - 1) as u64))
            .ok_or(DsdError::CounterOverflow)?;
        let mut output = Vec::new();
        // During process_bits(), write_index advances to the next free slot.
        // The convolution history accessor needs the last actual input as its
        // age-zero reference while draining the FIR tail.
        let next_write_index = self.write_index;
        self.write_index = (self.write_index + self.history_len - 1) % self.history_len;
        let result = self.emit_until(available, &mut output);
        self.write_index = next_write_index;
        result?;
        self.flushed = true;
        Ok(DsdPcmBlock {
            samples: output, input_bits_processed: self.input_count,
            output_samples_emitted: self.next_output_index,
        })
    }
}

#[derive(Debug, Clone)]
pub struct StereoDsdPcmBlock {
    pub left: Vec<f64>,
    pub right: Vec<f64>,
    pub input_bits_processed_per_channel: u64,
}

#[derive(Debug, Clone)]
pub struct StereoDsdToPcm {
    pub left: DsdToPcm,
    pub right: DsdToPcm,
}
impl StereoDsdToPcm {
    pub fn new(
        native_rate_hz: u32,
        passband_edge_hz: f64,
        stopband_edge_hz: f64,
        attenuation_db: f64,
    ) -> Result<Self, DsdError> {
        Ok(Self {
            left: DsdToPcm::new(native_rate_hz, passband_edge_hz, stopband_edge_hz, attenuation_db)?,
            right: DsdToPcm::new(native_rate_hz, passband_edge_hz, stopband_edge_hz, attenuation_db)?,
        })
    }
    pub fn default_for_rate(native_rate_hz: u32) -> Result<Self, DsdError> {
        let rate = dsd_rate_mapping(native_rate_hz)?;
        Self::new(native_rate_hz, rate.pcm_rate_hz as f64 * 0.40,
            rate.pcm_rate_hz as f64 * 0.50, 80.0)
    }
    pub fn process_bits(&mut self, left: &[i8], right: &[i8]) -> Result<StereoDsdPcmBlock, DsdError> {
        if left.len() != right.len() { return Err(DsdError::InvalidBits); }
        if left.iter().chain(right).any(|v| !matches!(v, -1 | 1)) {
            return Err(DsdError::InvalidBits);
        }
        let l = self.left.process_bits(left)?;
        let r = self.right.process_bits(right)?;
        if l.samples.len() != r.samples.len() { return Err(DsdError::CounterOverflow); }
        Ok(StereoDsdPcmBlock {
            left: l.samples, right: r.samples,
            input_bits_processed_per_channel: l.input_bits_processed,
        })
    }
    pub fn process_dsf_bytes_lsb_first(
        &mut self, left: &[u8], right: &[u8],
    ) -> Result<StereoDsdPcmBlock, DsdError> {
        if left.len() != right.len() { return Err(DsdError::InvalidBits); }
        let l = self.left.process_dsf_bytes_lsb_first(left)?;
        let r = self.right.process_dsf_bytes_lsb_first(right)?;
        if l.samples.len() != r.samples.len() { return Err(DsdError::CounterOverflow); }
        Ok(StereoDsdPcmBlock {
            left: l.samples, right: r.samples,
            input_bits_processed_per_channel: l.input_bits_processed,
        })
    }
    pub fn flush(&mut self) -> Result<StereoDsdPcmBlock, DsdError> {
        let l = self.left.flush()?;
        let r = self.right.flush()?;
        if l.samples.len() != r.samples.len() { return Err(DsdError::CounterOverflow); }
        Ok(StereoDsdPcmBlock {
            left: l.samples, right: r.samples,
            input_bits_processed_per_channel: l.input_bits_processed,
        })
    }
}

pub type StereoDsdBitsBlock = (Vec<i8>, Vec<i8>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsfInfo {
    pub sample_rate_hz: u32,
    pub sample_count_per_channel: u64,
    pub block_size_per_channel: u32,
    pub channels: u32,
    pub nominal_pcm_frames: u64,
}

pub struct DsfReader<R: Read> {
    input: R,
    pub info: DsfInfo,
    remaining_bits: u64,
    blocks_remaining: u64,
}
impl<R: Read> DsfReader<R> {
    pub fn new(mut input: R) -> Result<Self, DsdError> {
        let mut header = [0u8; 28];
        input.read_exact(&mut header).map_err(|_| DsdError::TruncatedDsf)?;
        if &header[0..4] != b"DSD " || u64le(&header, 4) != 28 {
            return Err(DsdError::InvalidDsf);
        }
        let declared_file_size = u64le(&header, 12);
        let metadata_pointer = u64le(&header, 20);

        let mut fmt_header = [0u8; 12];
        input.read_exact(&mut fmt_header).map_err(|_| DsdError::TruncatedDsf)?;
        if &fmt_header[0..4] != b"fmt " || u64le(&fmt_header, 4) != 52 {
            return Err(DsdError::InvalidDsf);
        }
        let mut fmt = [0u8; 40];
        input.read_exact(&mut fmt).map_err(|_| DsdError::TruncatedDsf)?;
        let version = u32le(&fmt, 0);
        let format_id = u32le(&fmt, 4);
        let channel_type = u32le(&fmt, 8);
        let channels = u32le(&fmt, 12);
        let sample_rate = u32le(&fmt, 16);
        let bits_per_sample = u32le(&fmt, 20);
        let sample_count = u64le(&fmt, 24);
        let block_size = u32le(&fmt, 32);
        let reserved = u32le(&fmt, 36);
        if version == 0 || format_id != 0 || channel_type != 2 || channels != 2
            || bits_per_sample != 1 || sample_count == 0 || block_size == 0
            || block_size > 1_048_576 || reserved != 0 {
            return Err(DsdError::InvalidDsf);
        }
        let _ = dsd_rate_mapping(sample_rate)?;

        let mut data_header = [0u8; 12];
        input.read_exact(&mut data_header).map_err(|_| DsdError::TruncatedDsf)?;
        if &data_header[0..4] != b"data" {
            return Err(DsdError::InvalidDsf);
        }
        let data_chunk_size = u64le(&data_header, 4);
        if data_chunk_size < 12 { return Err(DsdError::InvalidDsf); }
        let bytes_per_channel = sample_count.div_ceil(8);
        let blocks = bytes_per_channel.div_ceil(block_size as u64);
        let expected_data_bytes = blocks.checked_mul(block_size as u64)
            .and_then(|v| v.checked_mul(2)).ok_or(DsdError::CounterOverflow)?;
        if data_chunk_size - 12 != expected_data_bytes {
            return Err(DsdError::InvalidDsf);
        }
        let data_end = 28u64.checked_add(52)
            .and_then(|v| v.checked_add(data_chunk_size))
            .ok_or(DsdError::CounterOverflow)?;
        if declared_file_size < data_end
            || (metadata_pointer != 0 && (metadata_pointer < data_end || metadata_pointer >= declared_file_size)) {
            return Err(DsdError::InvalidDsf);
        }
        let nominal_pcm_frames = sample_count.checked_mul(DSD_RATIO_UP)
            .ok_or(DsdError::CounterOverflow)?.div_ceil(DSD_RATIO_DOWN);
        Ok(Self {
            input,
            info: DsfInfo {
                sample_rate_hz: sample_rate,
                sample_count_per_channel: sample_count,
                block_size_per_channel: block_size,
                channels,
                nominal_pcm_frames,
            },
            remaining_bits: sample_count,
            blocks_remaining: blocks,
        })
    }

    /// Read one DSF channel-block pair and return only the declared DSD bits.
    /// DSF padding bytes/bits in the final block are discarded.
    pub fn read_next_bits_block(&mut self) -> Result<Option<StereoDsdBitsBlock>, DsdError> {
        if self.remaining_bits == 0 { return Ok(None); }
        if self.blocks_remaining == 0 { return Err(DsdError::TruncatedDsf); }
        let block_size = self.info.block_size_per_channel as usize;
        let mut left_bytes = vec![0u8; block_size];
        let mut right_bytes = vec![0u8; block_size];
        self.input.read_exact(&mut left_bytes).map_err(|_| DsdError::TruncatedDsf)?;
        self.input.read_exact(&mut right_bytes).map_err(|_| DsdError::TruncatedDsf)?;
        let valid_bits = self.remaining_bits.min((block_size * 8) as u64) as usize;
        let mut left = Vec::with_capacity(valid_bits);
        let mut right = Vec::with_capacity(valid_bits);
        for bit in 0..valid_bits {
            let byte_index = bit / 8;
            let shift = bit % 8;
            left.push(if (left_bytes[byte_index] >> shift) & 1 == 1 { 1 } else { -1 });
            right.push(if (right_bytes[byte_index] >> shift) & 1 == 1 { 1 } else { -1 });
        }
        self.remaining_bits -= valid_bits as u64;
        self.blocks_remaining -= 1;
        Ok(Some((left, right)))
    }

    pub fn into_inner(self) -> R { self.input }
}

fn u32le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn u64le(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
fn advance_fractional_delay(
    samples: &[f64], delay_frames: f64, output_frames: usize,
) -> Result<Vec<f64>, DsdError> {
    const HALF: isize = 24;
    if !delay_frames.is_finite() || delay_frames < 0.0 {
        return Err(DsdError::InvalidFilterEdges);
    }
    let mut output = Vec::with_capacity(output_frames);
    for n in 0..output_frames {
        let position = n as f64 + delay_frames;
        let center = position.floor() as isize;
        let mut weighted = 0.0;
        let mut weight_sum = 0.0;
        for index in (center - HALF + 1)..=(center + HALF) {
            if index < 0 || index as usize >= samples.len() {
                return Err(DsdError::InsufficientTail);
            }
            let distance = position - index as f64;
            let normalized = distance / HALF as f64;
            if normalized.abs() >= 1.0 { continue; }
            let window = 0.42 + 0.5 * (PI * normalized).cos()
                + 0.08 * (2.0 * PI * normalized).cos();
            let weight = sinc(distance) * window;
            weighted += samples[index as usize] * weight;
            weight_sum += weight;
        }
        if weight_sum.abs() < 1e-15 { return Err(DsdError::InvalidFilterEdges); }
        output.push(weighted / weight_sum);
    }
    Ok(output)
}

/// Bounded-memory fractional-delay advance for a finite PCM stream. It uses
/// the same 48-tap Blackman-windowed sinc kernel as advance_fractional_delay().
#[derive(Debug, Clone)]
pub struct FractionalDelayStream {
    delay_frames: f64,
    output_frames: u64,
    input: VecDeque<f64>,
    input_start: u64,
    next_output: u64,
    finished: bool,
}
impl FractionalDelayStream {
    pub fn new(delay_frames: f64, output_frames: u64) -> Result<Self, DsdError> {
        if !delay_frames.is_finite() || delay_frames < 24.0 {
            return Err(DsdError::InvalidFilterEdges);
        }
        Ok(Self {
            delay_frames, output_frames, input: VecDeque::new(),
            input_start: 0, next_output: 0, finished: false,
        })
    }

    /// Feed a causal PCM block. Only the small interpolation look-ahead window
    /// is retained; older samples are discarded as soon as they are no longer used.
    pub fn process(&mut self, samples: &[f64]) -> Result<Vec<f64>, DsdError> {
        if self.finished { return Err(DsdError::ProcessAfterFlush); }
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err(DsdError::InvalidFilterEdges);
        }
        let mut output = Vec::new();
        for chunk in samples.chunks(256) {
            self.input.extend(chunk.iter().copied());
            output.extend(self.emit_ready(false)?);
        }
        Ok(output)
    }

    pub fn finish(&mut self) -> Result<Vec<f64>, DsdError> {
        if self.finished { return Ok(Vec::new()); }
        let output = self.emit_ready(true)?;
        self.finished = true;
        Ok(output)
    }

    pub fn buffered_samples(&self) -> usize { self.input.len() }
    pub fn output_samples_emitted(&self) -> u64 { self.next_output }

    fn emit_ready(&mut self, finalizing: bool) -> Result<Vec<f64>, DsdError> {
        const HALF: u64 = 24;
        let mut output = Vec::new();
        while self.next_output < self.output_frames {
            let position = self.next_output as f64 + self.delay_frames;
            let center = position.floor() as u64;
            let first = center.checked_sub(HALF - 1).ok_or(DsdError::InsufficientTail)?;
            let last = center.checked_add(HALF).ok_or(DsdError::CounterOverflow)?;
            let available_end = self.input_start.checked_add(self.input.len() as u64)
                .ok_or(DsdError::CounterOverflow)?;
            if last >= available_end {
                if finalizing { return Err(DsdError::InsufficientTail); }
                break;
            }
            if first < self.input_start { return Err(DsdError::InsufficientTail); }
            let mut weighted = 0.0;
            let mut weight_sum = 0.0;
            for index in first..=last {
                let sample_index = usize::try_from(index - self.input_start)
                    .map_err(|_| DsdError::CounterOverflow)?;
                let sample = *self.input.get(sample_index).ok_or(DsdError::InsufficientTail)?;
                let distance = position - index as f64;
                let normalized = distance / HALF as f64;
                if normalized.abs() >= 1.0 { continue; }
                let window = 0.42 + 0.5 * (PI * normalized).cos()
                    + 0.08 * (2.0 * PI * normalized).cos();
                let weight = sinc(distance) * window;
                weighted += sample * weight;
                weight_sum += weight;
            }
            if weight_sum.abs() < 1e-15 { return Err(DsdError::InvalidFilterEdges); }
            output.push(weighted / weight_sum);
            self.next_output = self.next_output.checked_add(1)
                .ok_or(DsdError::CounterOverflow)?;
            if self.next_output < self.output_frames {
                let next_position = self.next_output as f64 + self.delay_frames;
                let next_center = next_position.floor() as u64;
                let next_first = next_center.saturating_sub(HALF - 1);
                while self.input_start < next_first {
                    self.input.pop_front().ok_or(DsdError::InsufficientTail)?;
                    self.input_start = self.input_start.checked_add(1)
                        .ok_or(DsdError::CounterOverflow)?;
                }
            }
        }
        Ok(output)
    }
}

#[derive(Debug, Clone)]
pub struct StereoDsdPcmFile {
    pub sample_rate_hz: u32,
    pub source_dsd_rate_hz: u32,
    pub source_bits_per_channel: u64,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
    pub group_delay_compensated: bool,
    pub metadata: serde_json::Value,
}

/// Streaming DSF container reader connected to the independent stereo
/// 10/147 converter. Returned PCM is causal and still includes filter latency.
/// Build the DSF source and 10/147 conversion metadata shared by file and
/// browser block-streaming encoders.
pub fn dsd_conversion_metadata(
    native_rate_hz: u32, sample_count_per_channel: u64,
) -> Result<serde_json::Value, DsdError> {
    let mapping = dsd_rate_mapping(native_rate_hz)?;
    let filter = DsdFir::design(
        native_rate_hz, mapping.pcm_rate_hz as f64 * 0.40,
        mapping.pcm_rate_hz as f64 * 0.50, 80.0,
    )?;
    let delay = filter.group_delay_intermediate_samples / DSD_RATIO_DOWN as f64;
    let output_frames = sample_count_per_channel.checked_mul(DSD_RATIO_UP)
        .ok_or(DsdError::CounterOverflow)?.div_ceil(DSD_RATIO_DOWN);
    Ok(json!({
        "source": {
            "container": "DSF",
            "sample_rate_hz": native_rate_hz,
            "sample_count_per_channel": sample_count_per_channel,
            "channels": 2,
            "bit_depth": 1
        },
        "conversion": {
            "method": "rational_polyphase_10_over_147",
            "ratio_up": DSD_RATIO_UP,
            "ratio_down": DSD_RATIO_DOWN,
            "target_pcm_rate_hz": mapping.pcm_rate_hz,
            "passband_edge_hz": filter.passband_edge_hz,
            "stopband_edge_hz": filter.stopband_edge_hz,
            "attenuation_target_db": filter.attenuation_target_db,
            "group_delay_intermediate_samples": filter.group_delay_intermediate_samples,
            "group_delay_output_frames": delay,
            "group_delay_compensated": true,
            "output_frames": output_frames
        }
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DsfPcmMode { Unset, Raw, Aligned }

/// Streaming DSF reader and 10/147 converter. The aligned API adds a bounded
/// fractional-delay look-ahead queue and emits exactly the nominal PCM duration.
pub struct DsfToPcm<R: Read> {
    pub reader: DsfReader<R>,
    converter: StereoDsdToPcm,
    left_aligner: FractionalDelayStream,
    right_aligner: FractionalDelayStream,
    mode: DsfPcmMode,
    aligned_flushed: bool,
}
impl<R: Read> DsfToPcm<R> {
    pub fn new(input: R) -> Result<Self, DsdError> {
        let reader = DsfReader::new(input)?;
        let converter = StereoDsdToPcm::default_for_rate(reader.info.sample_rate_hz)?;
        let delay = converter.left.group_delay_output_frames();
        let frames = reader.info.nominal_pcm_frames;
        let left_aligner = FractionalDelayStream::new(delay, frames)?;
        let right_aligner = FractionalDelayStream::new(delay, frames)?;
        Ok(Self {
            reader, converter, left_aligner, right_aligner,
            mode: DsfPcmMode::Unset, aligned_flushed: false,
        })
    }

    /// Causal PCM block API. Do not mix this with the aligned block API.
    pub fn process_next_block(&mut self) -> Result<Option<StereoDsdPcmBlock>, DsdError> {
        if self.mode == DsfPcmMode::Aligned { return Err(DsdError::MixedPcmModes); }
        self.mode = DsfPcmMode::Raw;
        match self.reader.read_next_bits_block()? {
            Some((left, right)) => Ok(Some(self.converter.process_bits(&left, &right)?)),
            None => Ok(None),
        }
    }

    /// Delay-compensated PCM blocks with a fixed-size fractional-delay buffer.
    /// Empty output blocks are valid while the 24-sample look-ahead fills.
    pub fn process_next_aligned_block(&mut self) -> Result<Option<StereoDsdPcmBlock>, DsdError> {
        if self.aligned_flushed { return Err(DsdError::ProcessAfterFlush); }
        if self.mode == DsfPcmMode::Raw { return Err(DsdError::MixedPcmModes); }
        self.mode = DsfPcmMode::Aligned;
        match self.reader.read_next_bits_block()? {
            Some((left_bits, right_bits)) => {
                let causal = self.converter.process_bits(&left_bits, &right_bits)?;
                let left = self.left_aligner.process(&causal.left)?;
                let right = self.right_aligner.process(&causal.right)?;
                if left.len() != right.len() { return Err(DsdError::CounterOverflow); }
                Ok(Some(StereoDsdPcmBlock {
                    left, right, input_bits_processed_per_channel: causal.input_bits_processed_per_channel,
                }))
            }
            None => Ok(None),
        }
    }

    /// Flush the raw causal converter. All DSF blocks must be consumed first.
    pub fn flush(&mut self) -> Result<StereoDsdPcmBlock, DsdError> {
        if self.mode == DsfPcmMode::Aligned { return Err(DsdError::MixedPcmModes); }
        if self.reader.remaining_bits != 0 { return Err(DsdError::InputNotExhausted); }
        self.mode = DsfPcmMode::Raw;
        self.converter.flush()
    }

    /// Flush the DSF FIR tail through the bounded delay aligners. The returned
    /// block completes the exact nominal PCM frame count.
    pub fn flush_aligned(&mut self) -> Result<StereoDsdPcmBlock, DsdError> {
        if self.mode == DsfPcmMode::Raw { return Err(DsdError::MixedPcmModes); }
        if self.reader.remaining_bits != 0 { return Err(DsdError::InputNotExhausted); }
        if self.aligned_flushed {
            return Ok(StereoDsdPcmBlock {
                left: Vec::new(), right: Vec::new(),
                input_bits_processed_per_channel: self.reader.info.sample_count_per_channel,
            });
        }
        self.mode = DsfPcmMode::Aligned;
        let causal_tail = self.converter.flush()?;
        let mut left = self.left_aligner.process(&causal_tail.left)?;
        let mut right = self.right_aligner.process(&causal_tail.right)?;
        left.extend(self.left_aligner.finish()?);
        right.extend(self.right_aligner.finish()?);
        if left.len() != right.len() { return Err(DsdError::CounterOverflow); }
        self.aligned_flushed = true;
        Ok(StereoDsdPcmBlock {
            left, right, input_bits_processed_per_channel: causal_tail.input_bits_processed_per_channel,
        })
    }

    pub fn conversion_metadata(&self) -> Result<serde_json::Value, DsdError> {
        dsd_conversion_metadata(self.reader.info.sample_rate_hz, self.reader.info.sample_count_per_channel)
    }

    /// Convenience whole-file conversion built on the bounded aligned block API.
    pub fn convert_aligned(mut self) -> Result<StereoDsdPcmFile, DsdError> {
        let info = self.reader.info;
        let mapping = dsd_rate_mapping(info.sample_rate_hz)?;
        let conversion_metadata = self.conversion_metadata()?;
        let mut left = Vec::new();
        let mut right = Vec::new();
        while let Some(block) = self.process_next_aligned_block()? {
            left.extend(block.left);
            right.extend(block.right);
        }
        let tail = self.flush_aligned()?;
        left.extend(tail.left);
        right.extend(tail.right);
        if left.len() as u64 != info.nominal_pcm_frames || right.len() as u64 != info.nominal_pcm_frames {
            return Err(DsdError::InsufficientTail);
        }
        Ok(StereoDsdPcmFile {
            sample_rate_hz: mapping.pcm_rate_hz,
            source_dsd_rate_hz: info.sample_rate_hz,
            source_bits_per_channel: info.sample_count_per_channel,
            left, right,
            group_delay_compensated: true,
            metadata: conversion_metadata,
        })
    }
}

pub fn unpack_dsf_byte_lsb_first(byte: u8) -> [i8; 8] {
    let mut output = [0i8; 8];
    for (shift, value) in output.iter_mut().enumerate() {
        *value = if (byte >> shift) & 1 == 1 { 1 } else { -1 };
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)] // Test-only scalar reference keeps the oracle explicit.
    struct DirectDsdReference<'a> {
        taps: &'a [f64],
        history: Vec<i8>,
        history_len: usize,
        write_index: usize,
        input_count: u64,
        next_output: u64,
        output: Vec<f64>,
    }

    impl<'a> DirectDsdReference<'a> {
        fn new(taps: &'a [f64]) -> Self {
            let history_len = taps.len().div_ceil(DSD_RATIO_UP as usize) + 1;
            Self {
                taps,
                history: vec![0; history_len],
                history_len,
                write_index: 0,
                input_count: 0,
                next_output: 0,
                output: Vec::new(),
            }
        }

        fn emit_until(&mut self, available: u64) {
            while self.next_output * DSD_RATIO_DOWN < available {
                let t = self.next_output * DSD_RATIO_DOWN;
                let last_input = self.input_count.saturating_sub(1);
                let max_n = (t / DSD_RATIO_UP).min(last_input);
                let oldest_intermediate = t.saturating_sub(self.taps.len() as u64 - 1);
                let min_n = oldest_intermediate.div_ceil(DSD_RATIO_UP);
                let mut acc = 0.0;
                if self.input_count > 0 && min_n <= max_n {
                    for n in min_n..=max_n {
                        let tap_index = (t - n * DSD_RATIO_UP) as usize;
                        let age = (last_input - n) as usize;
                        let history_index = (self.write_index + self.history_len
                            - (age % self.history_len)) % self.history_len;
                        acc += self.taps[tap_index] * self.history[history_index] as f64;
                    }
                }
                self.output.push(acc);
                self.next_output += 1;
            }
        }

        fn process(&mut self, bits: &[i8]) {
            for &bit in bits {
                self.history[self.write_index] = bit;
                self.input_count += 1;
                self.emit_until(self.input_count * DSD_RATIO_UP);
                self.write_index = (self.write_index + 1) % self.history_len;
            }
        }

        fn flush(&mut self) {
            self.write_index = (self.write_index + self.history_len - 1) % self.history_len;
            let available = self.input_count * DSD_RATIO_UP + self.taps.len() as u64 - 1;
            self.emit_until(available);
        }

        fn into_output(self) -> Vec<f64> { self.output }
    }

    fn reference_resample(bits: &[i8], taps: &[f64]) -> Vec<f64> {
        let mut reference = DirectDsdReference::new(taps);
        reference.process(bits);
        reference.flush();
        reference.into_output()
    }

    #[test]
    fn mirrored_dsd_history_matches_direct_ring_reference() {
        let bits: Vec<i8> = (0..4096)
            .map(|index| if (index * 17 + index / 7) % 5 < 2 { -1 } else { 1 })
            .collect();
        let mut converter = DsdToPcm::default_for_rate(2_822_400).unwrap();
        let mut actual = converter.process_bits(&bits).unwrap().samples;
        actual.extend(converter.flush().unwrap().samples);
        let expected = reference_resample(&bits, &converter.filter.taps);
        assert_eq!(actual.len(), expected.len());
        let max_error = actual.iter().zip(&expected)
            .map(|(a, b)| (a - b).abs()).fold(0.0f64, f64::max);
        assert!(max_error < 1e-12, "mirrored DSD history differs from direct reference: {max_error}");
    }

    #[test]
    fn dsd_rates_follow_exact_10_over_147_mapping() {
        for (native, pcm) in [
            (2_822_400, 192_000), (5_644_800, 384_000),
            (11_289_600, 768_000), (22_579_200, 1_536_000),
        ] {
            let mapping = dsd_rate_mapping(native).unwrap();
            assert_eq!(mapping.pcm_rate_hz, pcm);
            assert_eq!(native as u64 * 10, pcm as u64 * 147);
        }
        assert_eq!(dsd_rate_mapping(2_400_000), Err(DsdError::UnsupportedNativeRate));
    }

    #[test]
    fn dsd_resampler_rate_matrix_preserves_duration_and_dc_after_alignment() {
        for native_rate in [2_822_400, 5_644_800, 11_289_600, 22_579_200] {
            let mut converter = DsdToPcm::default_for_rate(native_rate).unwrap();
            assert_eq!(converter.filter.taps.len(), 7373);
            let bits = vec![1; 20_000];
            let mut causal = converter.process_bits(&bits).unwrap().samples;
            causal.extend(converter.flush().unwrap().samples);
            let expected = (20_000u64 * DSD_RATIO_UP).div_ceil(DSD_RATIO_DOWN) as usize;
            let aligned = advance_fractional_delay(
                &causal, converter.group_delay_output_frames(), expected,
            ).unwrap();
            assert_eq!(aligned.len(), expected, "native DSD rate {native_rate}");
            assert!(aligned.iter().all(|sample| sample.is_finite()));
            for (index, sample) in aligned[100..aligned.len() - 100].iter().enumerate() {
                assert!((*sample - 1.0).abs() < 1e-5,
                    "native rate {native_rate}, settled sample {} = {sample}", index + 100);
            }
        }
    }

    #[test]
    fn dsf_byte_unpacking_is_lsb_first() {
        assert_eq!(unpack_dsf_byte_lsb_first(0b0000_0001), [1, -1, -1, -1, -1, -1, -1, -1]);
        assert_eq!(unpack_dsf_byte_lsb_first(0b1000_0000), [-1, -1, -1, -1, -1, -1, -1, 1]);
    }

    #[test]
    fn dsd_filter_is_symmetric_and_has_gain_ten() {
        let filter = DsdFir::design(2_822_400, 76_800.0, 96_000.0, 80.0).unwrap();
        assert_eq!(filter.taps.len() % 2, 1);
        assert!((filter.taps.iter().sum::<f64>() - 10.0).abs() < 1e-10);
        assert!(filter.taps.iter().zip(filter.taps.iter().rev())
            .all(|(a, b)| (a - b).abs() < 1e-14));
        assert!(filter.response_magnitude(0.0) > 0.999999);
        assert!(filter.response_magnitude(76_800.0) > 0.999);
        assert!(filter.response_magnitude(96_000.0) < 1e-4);
    }

    #[test]
    fn dsd_filter_rate_scaling_preserves_normalized_response_for_all_profiles() {
        for native_rate in [2_822_400, 5_644_800, 11_289_600, 22_579_200] {
            let pcm_rate = dsd_rate_mapping(native_rate).unwrap().pcm_rate_hz;
            let filter = DsdFir::design(
                native_rate, pcm_rate as f64 * 0.40, pcm_rate as f64 * 0.50, 80.0,
            ).unwrap();
            assert_eq!(filter.taps.len(), 7373);
            assert!((filter.taps.iter().sum::<f64>() - 10.0).abs() < 1e-10);
            assert!(filter.response_magnitude(pcm_rate as f64 * 0.40) > 0.999);
            assert!(filter.response_magnitude(pcm_rate as f64 * 0.50) < 1e-4);
        }
    }

    #[test]
    fn rational_resampler_is_chunk_invariant_and_flushes_once() {
        let bits: Vec<i8> = (0..6000).map(|i| if (i * 17 + i / 11) % 5 < 2 { 1 } else { -1 }).collect();
        let mut whole = DsdToPcm::default_for_rate(2_822_400).unwrap();
        let mut whole_output = whole.process_bits(&bits).unwrap().samples;
        whole_output.extend(whole.flush().unwrap().samples);

        let mut chunked = DsdToPcm::default_for_rate(2_822_400).unwrap();
        let mut chunked_output = Vec::new();
        for chunk in [&bits[..13], &bits[13..1024], &bits[1024..4097], &bits[4097..]] {
            chunked_output.extend(chunked.process_bits(chunk).unwrap().samples);
        }
        chunked_output.extend(chunked.flush().unwrap().samples);
        assert_eq!(chunked_output, whole_output);
        assert!(chunked.flush().unwrap().samples.is_empty());
        assert!(chunked_output.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn stereo_dsd_channels_have_independent_stream_state() {
        let mut stereo = StereoDsdToPcm::default_for_rate(2_822_400).unwrap();
        let left = vec![1; 4096];
        let right = vec![-1; 4096];
        let block = stereo.process_bits(&left, &right).unwrap();
        assert_eq!(block.left.len(), block.right.len());
        assert!(block.left.iter().all(|v| v.is_finite()));
        assert!(block.right.iter().all(|v| v.is_finite()));
        assert!(block.left.iter().zip(&block.right).any(|(l, r)| (l + r).abs() < 1e-12));
        let tail = stereo.flush().unwrap();
        assert_eq!(tail.left.len(), tail.right.len());
    }

    fn dsf_prefix(
        sample_rate: u32, channels: u32, block_size: u32,
        sample_count: u64, data_chunk_size: u64,
    ) -> Vec<u8> {
        let file_size = 28 + 52 + data_chunk_size;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"DSD ");
        bytes.extend_from_slice(&28u64.to_le_bytes());
        bytes.extend_from_slice(&file_size.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&52u64.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&sample_count.to_le_bytes());
        bytes.extend_from_slice(&block_size.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
        bytes
    }

    #[test]
    fn dsf_reader_rejects_malformed_headers_and_truncated_blocks() {
        assert!(matches!(
            DsfReader::new(std::io::Cursor::new(vec![0u8; 10])),
            Err(DsdError::TruncatedDsf)
        ));
        let bad_channels = dsf_prefix(2_822_400, 1, 4, 8, 20);
        assert!(matches!(
            DsfReader::new(std::io::Cursor::new(bad_channels)),
            Err(DsdError::InvalidDsf)
        ));
        let huge_block = dsf_prefix(2_822_400, 2, 1_048_577, 8, 2_097_166);
        assert!(matches!(
            DsfReader::new(std::io::Cursor::new(huge_block)),
            Err(DsdError::InvalidDsf)
        ));
        let unsupported_rate = dsf_prefix(2_400_000, 2, 4, 8, 20);
        assert!(matches!(
            DsfReader::new(std::io::Cursor::new(unsupported_rate)),
            Err(DsdError::UnsupportedNativeRate)
        ));
        let wrong_data_size = dsf_prefix(2_822_400, 2, 4, 8, 19);
        assert!(matches!(
            DsfReader::new(std::io::Cursor::new(wrong_data_size)),
            Err(DsdError::InvalidDsf)
        ));
        let truncated = dsf_prefix(2_822_400, 2, 4, 8, 20);
        let mut reader = DsfReader::new(std::io::Cursor::new(truncated)).unwrap();
        assert!(matches!(reader.read_next_bits_block(), Err(DsdError::TruncatedDsf)));
    }

    #[test]
    fn dsf_reader_parses_stereo_blocks_and_discards_padding() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"DSD ");
        bytes.extend_from_slice(&28u64.to_le_bytes());
        bytes.extend_from_slice(&116u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&52u64.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&2_822_400u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&65u64.to_le_bytes());
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&36u64.to_le_bytes());
        // DSF stores each channel's block consecutively. The final block has
        // one valid bit and three bytes of padding per channel.
        bytes.extend_from_slice(&[0x01, 0, 0, 0]); // left block 1
        bytes.extend_from_slice(&[0x02, 0, 0, 0]); // right block 1
        bytes.extend_from_slice(&[0, 0, 0, 0]);    // left block 2
        bytes.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]); // right block 2
        bytes.extend_from_slice(&[0x01, 0xff, 0xff, 0xff]); // left block 3
        bytes.extend_from_slice(&[0, 0, 0, 0]);    // right block 3
        assert_eq!(bytes.len(), 116);

        let mut reader = DsfReader::new(std::io::Cursor::new(bytes.clone())).unwrap();
        assert_eq!(reader.info.sample_rate_hz, 2_822_400);
        assert_eq!(reader.info.sample_count_per_channel, 65);
        assert_eq!(reader.info.nominal_pcm_frames, 5);
        let (left_1, right_1) = reader.read_next_bits_block().unwrap().unwrap();
        assert_eq!(left_1.len(), 32);
        assert_eq!(right_1.len(), 32);
        assert_eq!(&left_1[..8], &[1, -1, -1, -1, -1, -1, -1, -1]);
        assert_eq!(&right_1[..8], &[-1, 1, -1, -1, -1, -1, -1, -1]);
        let (left_2, right_2) = reader.read_next_bits_block().unwrap().unwrap();
        assert_eq!(left_2, vec![-1; 32]);
        assert_eq!(right_2, vec![1; 32]);
        let (left_3, right_3) = reader.read_next_bits_block().unwrap().unwrap();
        assert_eq!(left_3, vec![1]);
        assert_eq!(right_3, vec![-1]);
        assert!(reader.read_next_bits_block().unwrap().is_none());

        let mut converter = DsfToPcm::new(std::io::Cursor::new(bytes.clone())).unwrap();
        let pcm_1 = converter.process_next_block().unwrap().unwrap();
        let pcm_2 = converter.process_next_block().unwrap().unwrap();
        let pcm_3 = converter.process_next_block().unwrap().unwrap();
        assert_eq!(pcm_1.left.len(), pcm_1.right.len());
        assert_eq!(pcm_2.left.len(), pcm_2.right.len());
        assert_eq!(pcm_3.left.len(), pcm_3.right.len());
        assert!(converter.process_next_block().unwrap().is_none());
        let tail = converter.flush().unwrap();
        assert_eq!(tail.left.len(), tail.right.len());

        let aligned = DsfToPcm::new(std::io::Cursor::new(bytes))
            .unwrap().convert_aligned().unwrap();
        assert_eq!(aligned.sample_rate_hz, 192_000);
        assert_eq!(aligned.left.len(), 5);
        assert_eq!(aligned.right.len(), 5);
        assert!(aligned.group_delay_compensated);
        assert_eq!(aligned.metadata["source"]["container"], "DSF");
        assert_eq!(aligned.metadata["conversion"]["ratio_up"], 10);
        assert_eq!(aligned.metadata["conversion"]["ratio_down"], 147);
        assert_eq!(aligned.metadata["conversion"]["output_frames"], 5);
    }

    #[test]
    fn fractional_delay_advance_matches_known_delayed_sine() {
        let delay = 25.07482993197279;
        for (frequency, tolerance) in [(0.10, 2e-5), (0.40, 5e-5)] {
            let samples: Vec<f64> = (0..1200).map(|i| {
                (2.0 * PI * frequency * (i as f64 - delay)).sin()
            }).collect();
            let aligned = advance_fractional_delay(&samples, delay, 1024).unwrap();
            let error_rms = (aligned.iter().enumerate().map(|(i, value)| {
                let reference = (2.0 * PI * frequency * i as f64).sin();
                (value - reference).powi(2)
            }).sum::<f64>() / aligned.len() as f64).sqrt();
            assert!(error_rms < tolerance,
                "fractional delay RMS error {error_rms} at {frequency} cycles/frame");
        }
    }

    #[test]
    fn fractional_delay_compensation_returns_nominal_duration_for_constant_dsd() {
        let mut converter = DsdToPcm::default_for_rate(2_822_400).unwrap();
        let bits = vec![1; 20_000];
        let mut samples = converter.process_bits(&bits).unwrap().samples;
        samples.extend(converter.flush().unwrap().samples);
        let expected = (20_000u64 * 10).div_ceil(147) as usize;
        let aligned = advance_fractional_delay(
            &samples, converter.group_delay_output_frames(), expected,
        ).unwrap();
        assert_eq!(aligned.len(), expected);
        assert!(aligned.iter().all(|v| v.is_finite()));
        // A finite constant stream has legitimate start/end transients from
        // zero extension. Its interior must converge to unity after alignment.
        for (index, sample) in aligned[100..aligned.len() - 100].iter().enumerate() {
            assert!((*sample - 1.0).abs() < 1e-5,
                "settled sample {} is {}", index + 100, sample);
        }
    }

    #[test]
    fn constant_dsd_stream_converges_to_unity_pcm() {
        let mut converter = DsdToPcm::default_for_rate(2_822_400).unwrap();
        let result = converter.process_bits(&vec![1; 20_000]).unwrap();
        assert!(result.samples.len() > 1000);
        let tail = &result.samples[result.samples.len() - 16..];
        for sample in tail { assert!((*sample - 1.0).abs() < 1e-5); }
    }
    #[test]
    fn fractional_delay_stream_matches_whole_buffer_and_stays_bounded() {
        let delay = 25.07482993197279;
        let input: Vec<f64> = (0..5000).map(|i| {
            (2.0 * PI * 0.013 * i as f64).sin() + 0.2 * (2.0 * PI * 0.17 * i as f64).cos()
        }).collect();
        let expected = advance_fractional_delay(&input, delay, 4800).unwrap();
        let mut stream = FractionalDelayStream::new(delay, 4800).unwrap();
        let mut actual = Vec::new();
        let mut maximum_buffered = 0usize;
        let mut start = 0usize;
        for size in [1usize, 17, 256, 31, 512, 7, 1024, 3152] {
            if start >= input.len() { break; }
            let end = (start + size).min(input.len());
            actual.extend(stream.process(&input[start..end]).unwrap());
            maximum_buffered = maximum_buffered.max(stream.buffered_samples());
            start = end;
        }
        if start < input.len() {
            actual.extend(stream.process(&input[start..]).unwrap());
            maximum_buffered = maximum_buffered.max(stream.buffered_samples());
        }
        actual.extend(stream.finish().unwrap());
        assert_eq!(actual.len(), expected.len());
        assert!(actual.iter().zip(&expected).all(|(a,b)| (a-b).abs() < 1e-13));
        assert!(maximum_buffered <= 305, "delay queue grew to {maximum_buffered} samples");
        assert!(stream.finish().unwrap().is_empty());
        assert_eq!(stream.process(&[0.0]), Err(DsdError::ProcessAfterFlush));
    }

    #[test]
    fn dsf_aligned_stream_flush_is_idempotent() {
        let mut bytes = dsf_prefix(2_822_400, 2, 4, 65, 36);
        bytes.extend_from_slice(&[0x01, 0, 0, 0, 0x02, 0, 0, 0]);
        bytes.extend_from_slice(&[0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
        bytes.extend_from_slice(&[0x01, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
        let mut converter = DsfToPcm::new(std::io::Cursor::new(bytes)).unwrap();
        let mut aligned_frames = 0usize;
        while let Some(block) = converter.process_next_aligned_block().unwrap() {
            assert_eq!(block.left.len(), block.right.len());
            aligned_frames += block.left.len();
        }
        let tail = converter.flush_aligned().unwrap();
        aligned_frames += tail.left.len();
        assert_eq!(aligned_frames, 5);
        assert!(converter.flush_aligned().unwrap().left.is_empty());
        assert!(matches!(
            converter.process_next_aligned_block(),
            Err(DsdError::ProcessAfterFlush)
        ));
    }

}
