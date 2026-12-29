//! Stateful end-to-end BDS1 v1 encoder orchestration.
//!
//! The API writes the existing .bds container. DSP coefficients are still
//! experimental; callers must not interpret successful encoding as quality
//! certification.

use crate::dsp::{DspError, StereoEncoder};
use crate::dsd::{
    dsd_conversion_metadata, dsd_rate_mapping, DsdError, DsfToPcm,
    FractionalDelayStream, StereoDsdToPcm,
};
use crate::modulator::{ModulatorStats, TernaryPacker};
use crate::{BdsWriter, Error as ContainerError, Profile, WriterConfig};
use serde_json::Value;
use std::io::{Cursor, Read};

#[derive(Debug, Clone, PartialEq)]
pub enum EncoderError {
    Dsp(DspError),
    Dsd(DsdError),
    Container(ContainerError),
    InvalidMetadata,
    FrameCountMismatch,
    TooManyFrames,
    AlreadyFinalized,
}
impl std::fmt::Display for EncoderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dsp(e) => write!(f, "DSP error: {e}"),
            Self::Dsd(e) => write!(f, "DSD error: {e}"),
            Self::Container(e) => write!(f, "container error: {e}"),
            Self::InvalidMetadata => write!(f, "metadata must be an object with matching BDS identity"),
            Self::FrameCountMismatch => write!(f, "processed frame count does not match declared frame count"),
            Self::TooManyFrames => write!(f, "input exceeds declared frame count"),
            Self::AlreadyFinalized => write!(f, "encoder has already been finalized"),
        }
    }
}
impl std::error::Error for EncoderError {}
impl From<DspError> for EncoderError {
    fn from(value: DspError) -> Self { Self::Dsp(value) }
}
impl From<DsdError> for EncoderError {
    fn from(value: DsdError) -> Self { Self::Dsd(value) }
}
impl From<ContainerError> for EncoderError {
    fn from(value: ContainerError) -> Self { Self::Container(value) }
}

fn prepare_metadata(profile: Profile, mut metadata: Value, dsp: &StereoEncoder) -> Result<Value, EncoderError> {
    let profile_name = match profile { Profile::Bds4 => "BDS4", Profile::Bds8 => "BDS8" };
    let object = metadata.as_object_mut().ok_or(EncoderError::InvalidMetadata)?;
    for (key, expected) in [
        ("codec", Value::String("BDS".to_owned())),
        ("profile", Value::String(profile_name.to_owned())),
        ("osr", Value::from(profile.osr())),
    ] {
        if let Some(existing) = object.get(key) {
            if existing != &expected { return Err(EncoderError::InvalidMetadata); }
        } else {
            object.insert(key.to_owned(), expected);
        }
    }
    let latency = serde_json::json!({
        "interpolator_group_delay_input_samples": dsp.interpolation_delay_input_samples(),
        "interpolator_advance_frames": dsp.interpolation_drop_frames(),
        "interpolator_residual_delay_input_samples": dsp.interpolation_residual_delay_samples(),
    });
    let design = dsp.interpolator_design();
    let filter = serde_json::json!({
        "design": "kaiser-windowed-sinc",
        "revision": 2,
        "source_cutoff_hz": design.source_cutoff_hz,
        "transition_hz": design.transition_hz,
        "attenuation_target_db": design.attenuation_target_db,
        "tap_count": design.taps.len(),
        "group_delay_output_samples": design.group_delay_output_samples
    });
    let pre_roll_symbols = dsp.interpolation_delay_output_symbols();
    let packed_hex_len = pre_roll_symbols.div_ceil(5) * 2;
    let pre_roll = serde_json::json!({
        "encoding": "radix3-5-trits-per-byte-hex",
        "symbols_per_channel": pre_roll_symbols,
        "left": "0".repeat(packed_hex_len),
        "right": "0".repeat(packed_hex_len)
    });
    let post_roll = serde_json::json!({
        "encoding": "radix3-5-trits-per-byte-hex",
        "symbols_per_channel": pre_roll_symbols,
        "left": "0".repeat(packed_hex_len),
        "right": "0".repeat(packed_hex_len)
    });
    if let Some(existing) = object.get("latency") {
        if existing != &latency { return Err(EncoderError::InvalidMetadata); }
    } else {
        object.insert("latency".to_owned(), latency);
    }
    if let Some(existing) = object.get("interpolator_filter") {
        if existing != &filter { return Err(EncoderError::InvalidMetadata); }
    } else {
        object.insert("interpolator_filter".to_owned(), filter);
    }
    if let Some(existing) = object.get("pre_roll") {
        if existing != &pre_roll { return Err(EncoderError::InvalidMetadata); }
    } else {
        object.insert("pre_roll".to_owned(), pre_roll);
    }
    if let Some(existing) = object.get("post_roll") {
        if existing != &post_roll { return Err(EncoderError::InvalidMetadata); }
    } else {
        object.insert("post_roll".to_owned(), post_roll);
    }
    Ok(metadata)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn pack_symbols_hex(symbols: &[i8]) -> Result<String, EncoderError> {
    let mut packer = TernaryPacker::new();
    let mut bytes = packer.push(symbols)
        .map_err(|error| EncoderError::Dsp(DspError::Modulator(error)))?;
    let tail = packer.finish()
        .map_err(|error| EncoderError::Dsp(DspError::Modulator(error)))?;
    bytes.extend_from_slice(&tail.bytes);
    Ok(hex_encode(&bytes))
}

fn update_pre_roll_metadata(
    metadata: &mut Value, dsp: &StereoEncoder,
) -> Result<(), EncoderError> {
    let (left, right) = dsp.pre_roll_symbols();
    let (post_left, post_right) = dsp.post_roll_symbols();
    let expected = dsp.interpolation_delay_output_symbols();
    if left.len() != expected || right.len() != expected
        || post_left.len() != expected || post_right.len() != expected {
        return Err(EncoderError::FrameCountMismatch);
    }
    let left_hex = pack_symbols_hex(left)?;
    let right_hex = pack_symbols_hex(right)?;
    let post_left_hex = pack_symbols_hex(post_left)?;
    let post_right_hex = pack_symbols_hex(post_right)?;
    let object = metadata.as_object_mut().ok_or(EncoderError::InvalidMetadata)?;
    let pre_roll = object.get_mut("pre_roll").and_then(Value::as_object_mut)
        .ok_or(EncoderError::InvalidMetadata)?;
    if pre_roll.get("encoding").and_then(Value::as_str)
            != Some("radix3-5-trits-per-byte-hex")
        || pre_roll.get("symbols_per_channel").and_then(Value::as_u64)
            != Some(expected as u64)
        || pre_roll.get("left").and_then(Value::as_str).map(str::len)
            != Some(left_hex.len())
        || pre_roll.get("right").and_then(Value::as_str).map(str::len)
            != Some(right_hex.len()) {
        return Err(EncoderError::InvalidMetadata);
    }
    pre_roll.insert("left".to_owned(), Value::String(left_hex));
    pre_roll.insert("right".to_owned(), Value::String(right_hex));
    let post_roll = object.get_mut("post_roll").and_then(Value::as_object_mut)
        .ok_or(EncoderError::InvalidMetadata)?;
    if post_roll.get("encoding").and_then(Value::as_str)
            != Some("radix3-5-trits-per-byte-hex")
        || post_roll.get("symbols_per_channel").and_then(Value::as_u64)
            != Some(expected as u64)
        || post_roll.get("left").and_then(Value::as_str).map(str::len)
            != Some(post_left_hex.len())
        || post_roll.get("right").and_then(Value::as_str).map(str::len)
            != Some(post_right_hex.len()) {
        return Err(EncoderError::InvalidMetadata);
    }
    post_roll.insert("left".to_owned(), Value::String(post_left_hex));
    post_roll.insert("right".to_owned(), Value::String(post_right_hex));
    Ok(())
}

pub struct BdsEncoder {
    dsp: StereoEncoder,
    packer: TernaryPacker,
    writer: Option<BdsWriter<Cursor<Vec<u8>>>>,
    declared_frames: u64,
    processed_frames: u64,
    profile: Profile,
    metadata: Value,
}
impl BdsEncoder {
    pub fn new(
        profile: Profile,
        sample_rate: u32,
        bit_depth: u8,
        frame_count: u64,
        mut metadata: Value,
    ) -> Result<Self, EncoderError> {
        if frame_count == 0 || !metadata.is_object() {
            return Err(EncoderError::InvalidMetadata);
        }
        // Validate the selected DSP profile/rate before opening the output writer.
        let dsp = StereoEncoder::new(profile, sample_rate, None, None)?;
        metadata = prepare_metadata(profile, metadata, &dsp)?;
        let writer = BdsWriter::new(
            Cursor::new(Vec::new()),
            WriterConfig {
                sample_rate, bit_depth, channels: 2, profile, frame_count,
            },
            &metadata,
        )?;
        Ok(Self {
            dsp, packer: TernaryPacker::new(), writer: Some(writer),
            declared_frames: frame_count, processed_frames: 0, profile, metadata,
        })
    }

    pub fn profile(&self) -> Profile { self.profile }
    pub fn processed_frames(&self) -> u64 { self.processed_frames }
    pub fn declared_frames(&self) -> u64 { self.declared_frames }
    pub fn left_stats(&self) -> &ModulatorStats { self.dsp.left_stats() }
    pub fn right_stats(&self) -> &ModulatorStats { self.dsp.right_stats() }

    /// Process one stereo PCM block and append complete radix-3 payload bytes.
    pub fn process(&mut self, left: &[f64], right: &[f64]) -> Result<(), EncoderError> {
        if self.writer.is_none() { return Err(EncoderError::AlreadyFinalized); }
        if left.len() != right.len() { return Err(EncoderError::Dsp(DspError::StereoLengthMismatch)); }
        let next = self.processed_frames.checked_add(left.len() as u64)
            .ok_or(EncoderError::TooManyFrames)?;
        if next > self.declared_frames { return Err(EncoderError::TooManyFrames); }
        let symbols = self.dsp.process(left, right)?;
        let bytes = self.packer.push(&symbols)
            .map_err(|e| EncoderError::Dsp(DspError::Modulator(e)))?;
        self.writer.as_mut().ok_or(EncoderError::AlreadyFinalized)?.write_payload(&bytes)?;
        self.processed_frames = next;
        Ok(())
    }

    /// Finalize the single contiguous BDS1 payload and patch its 44-byte header.
    pub fn finalize(mut self) -> Result<Vec<u8>, EncoderError> {
        if self.processed_frames != self.declared_frames {
            return Err(EncoderError::FrameCountMismatch);
        }
        let drain_symbols = self.dsp.flush()?;
        update_pre_roll_metadata(&mut self.metadata, &self.dsp)?;
        let drain_bytes = self.packer.push(&drain_symbols)
            .map_err(|e| EncoderError::Dsp(DspError::Modulator(e)))?;
        let writer = self.writer.as_mut().ok_or(EncoderError::AlreadyFinalized)?;
        writer.write_payload(&drain_bytes)?;
        let tail = self.packer.finish()
            .map_err(|e| EncoderError::Dsp(DspError::Modulator(e)))?;
        writer.write_payload(&tail.bytes)?;
        writer.replace_metadata(&self.metadata)?;
        let writer = self.writer.take().ok_or(EncoderError::AlreadyFinalized)?;
        Ok(writer.finalize()?.into_inner())
    }
}

/// Encoder variant for browser/file-system streaming. It returns bounded payload
/// blocks and a final header instead of retaining the complete .bds file in RAM.
pub struct BdsStreamEncoder {
    dsp: StereoEncoder,
    packer: TernaryPacker,
    writer: crate::BdsStreamWriter,
    declared_frames: u64,
    processed_frames: u64,
    profile: Profile,
    dsp_flushed: bool,
    metadata: Value,
}
impl BdsStreamEncoder {
    pub fn new(
        profile: Profile,
        sample_rate: u32,
        bit_depth: u8,
        frame_count: u64,
        metadata: Value,
    ) -> Result<Self, EncoderError> {
        if frame_count == 0 || !metadata.is_object() {
            return Err(EncoderError::InvalidMetadata);
        }
        let dsp = StereoEncoder::new(profile, sample_rate, None, None)?;
        let metadata = prepare_metadata(profile, metadata, &dsp)?;
        let writer = crate::BdsStreamWriter::new(
            WriterConfig { sample_rate, bit_depth, channels: 2, profile, frame_count },
            &metadata,
        )?;
        Ok(Self {
            dsp, packer: TernaryPacker::new(), writer,
            declared_frames: frame_count, processed_frames: 0,
            profile, dsp_flushed: false, metadata,
        })
    }

    pub fn profile(&self) -> Profile { self.profile }
    pub fn processed_frames(&self) -> u64 { self.processed_frames }
    pub fn declared_frames(&self) -> u64 { self.declared_frames }
    pub fn prefix(&self) -> Vec<u8> { self.writer.prefix() }
    pub fn left_stats(&self) -> &ModulatorStats { self.dsp.left_stats() }
    pub fn right_stats(&self) -> &ModulatorStats { self.dsp.right_stats() }

    /// Process a stereo PCM block and return only newly completed payload bytes.
    pub fn process(&mut self, left: &[f64], right: &[f64]) -> Result<Vec<u8>, EncoderError> {
        if left.len() != right.len() {
            return Err(EncoderError::Dsp(DspError::StereoLengthMismatch));
        }
        let next = self.processed_frames.checked_add(left.len() as u64)
            .ok_or(EncoderError::TooManyFrames)?;
        if next > self.declared_frames { return Err(EncoderError::TooManyFrames); }
        let symbols = self.dsp.process(left, right)?;
        let bytes = self.packer.push(&symbols)
            .map_err(|e| EncoderError::Dsp(DspError::Modulator(e)))?;
        self.writer.write_payload(&bytes)?;
        self.processed_frames = next;
        Ok(bytes)
    }

    /// Drain interpolation latency and append the matching FIR tail. Call before
    /// stats_json() in browser workflows so telemetry includes the final symbols.
    pub fn flush_dsp(&mut self) -> Result<Vec<u8>, EncoderError> {
        if self.processed_frames != self.declared_frames {
            return Err(EncoderError::FrameCountMismatch);
        }
        if self.dsp_flushed { return Ok(Vec::new()); }
        let symbols = self.dsp.flush()?;
        update_pre_roll_metadata(&mut self.metadata, &self.dsp)?;
        self.writer.replace_metadata(&self.metadata)?;
        let bytes = self.packer.push(&symbols)
            .map_err(|e| EncoderError::Dsp(DspError::Modulator(e)))?;
        self.writer.write_payload(&bytes)?;
        self.dsp_flushed = true;
        Ok(bytes)
    }

    /// Return the final header followed by any not-yet-emitted drain/padding bytes.
    /// The caller appends these bytes and patches the header at offset zero.
    pub fn finalize(mut self) -> Result<Vec<u8>, EncoderError> {
        if self.processed_frames != self.declared_frames {
            return Err(EncoderError::FrameCountMismatch);
        }
        let drain_bytes = if self.dsp_flushed { Vec::new() } else { self.flush_dsp()? };
        let tail = self.packer.finish()
            .map_err(|e| EncoderError::Dsp(DspError::Modulator(e)))?;
        self.writer.write_payload(&tail.bytes)?;
        let metadata = self.writer.metadata_bytes().to_vec();
        let header = self.writer.finalize()?;
        let mut result = Vec::with_capacity(
            header.len() + metadata.len() + drain_bytes.len() + tail.bytes.len(),
        );
        result.extend_from_slice(&header);
        result.extend_from_slice(&metadata);
        result.extend_from_slice(&drain_bytes);
        result.extend_from_slice(&tail.bytes);
        Ok(result)
    }
}


/// High-level bounded-memory DSF → PCM → BDS8 stream encoder.
/// It preserves the existing BDS1 v1 container and emits source/conversion
/// provenance in JSON metadata. The caller reads all DSF blocks, flushes the
/// DSD aligner, then optionally drains BDS interpolation before finalization.
pub struct DsfBdsStreamEncoder<R: Read> {
    dsf: DsfToPcm<R>,
    bds: BdsStreamEncoder,
    dsd_flushed: bool,
}
impl<R: Read> DsfBdsStreamEncoder<R> {
    pub fn new(input: R, bit_depth: u8, mut metadata: Value) -> Result<Self, EncoderError> {
        let dsf = DsfToPcm::new(input)?;
        let info = dsf.reader.info;
        let mapping = dsd_rate_mapping(info.sample_rate_hz)?;
        let dsd_metadata = dsf.conversion_metadata()?;
        let object = metadata.as_object_mut().ok_or(EncoderError::InvalidMetadata)?;
        for key in ["source", "conversion"] {
            let value = dsd_metadata.get(key).cloned().ok_or(EncoderError::InvalidMetadata)?;
            if let Some(existing) = object.get(key) {
                if existing != &value { return Err(EncoderError::InvalidMetadata); }
            } else {
                object.insert(key.to_owned(), value);
            }
        }
        let bds = BdsStreamEncoder::new(
            Profile::Bds8, mapping.pcm_rate_hz, bit_depth,
            info.nominal_pcm_frames, metadata,
        )?;
        Ok(Self { dsf, bds, dsd_flushed: false })
    }

    pub fn prefix(&self) -> Vec<u8> { self.bds.prefix() }
    pub fn source_dsd_rate_hz(&self) -> u32 { self.dsf.reader.info.sample_rate_hz }
    pub fn target_pcm_rate_hz(&self) -> Result<u32, EncoderError> {
        Ok(dsd_rate_mapping(self.source_dsd_rate_hz())?.pcm_rate_hz)
    }
    pub fn declared_frames(&self) -> u64 { self.bds.declared_frames() }
    pub fn processed_frames(&self) -> u64 { self.bds.processed_frames() }
    pub fn left_stats(&self) -> &ModulatorStats { self.bds.left_stats() }
    pub fn right_stats(&self) -> &ModulatorStats { self.bds.right_stats() }

    /// Read and encode one DSF channel-block pair. Some blocks legitimately
    /// produce no aligned PCM until the finite-stream look-ahead is available.
    pub fn process_next_block(&mut self) -> Result<Option<Vec<u8>>, EncoderError> {
        if self.dsd_flushed { return Err(EncoderError::Dsd(DsdError::ProcessAfterFlush)); }
        match self.dsf.process_next_aligned_block()? {
            Some(block) => Ok(Some(self.bds.process(&block.left, &block.right)?)),
            None => Ok(None),
        }
    }

    /// Complete DSD FIR delay compensation and feed the remaining nominal PCM.
    /// All DSF channel blocks must have been consumed before this call.
    pub fn flush_dsd(&mut self) -> Result<Vec<u8>, EncoderError> {
        if self.dsd_flushed { return Ok(Vec::new()); }
        let block = self.dsf.flush_aligned()?;
        let bytes = self.bds.process(&block.left, &block.right)?;
        self.dsd_flushed = true;
        Ok(bytes)
    }

    /// Drain BDS interpolation after all aligned DSD-derived PCM has been fed.
    pub fn flush_dsp(&mut self) -> Result<Vec<u8>, EncoderError> {
        if !self.dsd_flushed { return Err(EncoderError::Dsd(DsdError::InputNotExhausted)); }
        self.bds.flush_dsp()
    }

    pub fn finalize(self) -> Result<Vec<u8>, EncoderError> {
        if !self.dsd_flushed { return Err(EncoderError::Dsd(DsdError::InputNotExhausted)); }
        self.bds.finalize()
    }
}


/// Browser-facing DSD block encoder. DSF container parsing/deinterleaving stays
/// in the worker; this stateful core accepts one left/right channel block pair
/// at a time and never buffers the complete source or converted PCM file.
pub struct DsdBdsBlockEncoder {
    converter: StereoDsdToPcm,
    left_aligner: FractionalDelayStream,
    right_aligner: FractionalDelayStream,
    bds: BdsStreamEncoder,
    expected_bits: u64,
    processed_bits: u64,
    expected_pcm_frames: u64,
    aligned_pcm_frames: u64,
    dsd_flushed: bool,
}
impl DsdBdsBlockEncoder {
    pub fn new(
        native_rate_hz: u32,
        sample_count_per_channel: u64,
        bit_depth: u8,
        mut metadata: Value,
    ) -> Result<Self, EncoderError> {
        if sample_count_per_channel == 0 || !metadata.is_object() {
            return Err(EncoderError::InvalidMetadata);
        }
        let mapping = dsd_rate_mapping(native_rate_hz)?;
        let expected_pcm_frames = sample_count_per_channel.checked_mul(10)
            .ok_or(EncoderError::TooManyFrames)?.div_ceil(147);
        let converter = StereoDsdToPcm::default_for_rate(native_rate_hz)?;
        let delay = converter.left.group_delay_output_frames();
        let left_aligner = FractionalDelayStream::new(delay, expected_pcm_frames)?;
        let right_aligner = FractionalDelayStream::new(delay, expected_pcm_frames)?;
        let dsd_metadata = dsd_conversion_metadata(native_rate_hz, sample_count_per_channel)?;
        let object = metadata.as_object_mut().ok_or(EncoderError::InvalidMetadata)?;
        for key in ["source", "conversion"] {
            let value = dsd_metadata.get(key).cloned().ok_or(EncoderError::InvalidMetadata)?;
            if let Some(existing) = object.get(key) {
                if existing != &value { return Err(EncoderError::InvalidMetadata); }
            } else {
                object.insert(key.to_owned(), value);
            }
        }
        let bds = BdsStreamEncoder::new(
            Profile::Bds8, mapping.pcm_rate_hz, bit_depth,
            expected_pcm_frames, metadata,
        )?;
        Ok(Self {
            converter, left_aligner, right_aligner, bds,
            expected_bits: sample_count_per_channel, processed_bits: 0,
            expected_pcm_frames, aligned_pcm_frames: 0, dsd_flushed: false,
        })
    }

    pub fn prefix(&self) -> Vec<u8> { self.bds.prefix() }
    pub fn processed_bits(&self) -> u64 { self.processed_bits }
    pub fn expected_bits(&self) -> u64 { self.expected_bits }
    pub fn processed_pcm_frames(&self) -> u64 { self.bds.processed_frames() }
    pub fn declared_pcm_frames(&self) -> u64 { self.expected_pcm_frames }
    pub fn left_stats(&self) -> &ModulatorStats { self.bds.left_stats() }
    pub fn right_stats(&self) -> &ModulatorStats { self.bds.right_stats() }

    /// Process a DSF left/right byte block. valid_bits excludes DSF padding in
    /// the final channel block; bit order is least-significant bit first.
    pub fn process_dsf_block(
        &mut self, left_bytes: &[u8], right_bytes: &[u8], valid_bits: u32,
    ) -> Result<Vec<u8>, EncoderError> {
        if self.dsd_flushed { return Err(EncoderError::Dsd(DsdError::ProcessAfterFlush)); }
        if left_bytes.len() != right_bytes.len() || valid_bits == 0
            || valid_bits as usize > left_bytes.len().checked_mul(8).ok_or(EncoderError::TooManyFrames)? {
            return Err(EncoderError::Dsd(DsdError::InvalidBits));
        }
        let next_bits = self.processed_bits.checked_add(valid_bits as u64)
            .ok_or(EncoderError::TooManyFrames)?;
        if next_bits > self.expected_bits { return Err(EncoderError::Dsd(DsdError::InvalidBits)); }
        let mut left_bits = Vec::with_capacity(valid_bits as usize);
        let mut right_bits = Vec::with_capacity(valid_bits as usize);
        for bit in 0..valid_bits as usize {
            let byte = bit / 8;
            let shift = bit % 8;
            left_bits.push(if (left_bytes[byte] >> shift) & 1 == 1 { 1 } else { -1 });
            right_bits.push(if (right_bytes[byte] >> shift) & 1 == 1 { 1 } else { -1 });
        }
        let causal = self.converter.process_bits(&left_bits, &right_bits)?;
        let left = self.left_aligner.process(&causal.left)?;
        let right = self.right_aligner.process(&causal.right)?;
        if left.len() != right.len() { return Err(EncoderError::Dsd(DsdError::CounterOverflow)); }
        self.aligned_pcm_frames = self.aligned_pcm_frames.checked_add(left.len() as u64)
            .ok_or(EncoderError::TooManyFrames)?;
        if self.aligned_pcm_frames > self.expected_pcm_frames {
            return Err(EncoderError::Dsd(DsdError::CounterOverflow));
        }
        let bytes = self.bds.process(&left, &right)?;
        self.processed_bits = next_bits;
        Ok(bytes)
    }

    pub fn flush_dsd(&mut self) -> Result<Vec<u8>, EncoderError> {
        if self.dsd_flushed { return Ok(Vec::new()); }
        if self.processed_bits != self.expected_bits {
            return Err(EncoderError::Dsd(DsdError::InputNotExhausted));
        }
        let causal_tail = self.converter.flush()?;
        let mut left = self.left_aligner.process(&causal_tail.left)?;
        let mut right = self.right_aligner.process(&causal_tail.right)?;
        left.extend(self.left_aligner.finish()?);
        right.extend(self.right_aligner.finish()?);
        if left.len() != right.len() { return Err(EncoderError::Dsd(DsdError::CounterOverflow)); }
        self.aligned_pcm_frames = self.aligned_pcm_frames.checked_add(left.len() as u64)
            .ok_or(EncoderError::TooManyFrames)?;
        if self.aligned_pcm_frames != self.expected_pcm_frames {
            return Err(EncoderError::Dsd(DsdError::InsufficientTail));
        }
        let bytes = self.bds.process(&left, &right)?;
        self.dsd_flushed = true;
        Ok(bytes)
    }

    pub fn flush_dsp(&mut self) -> Result<Vec<u8>, EncoderError> {
        if !self.dsd_flushed { return Err(EncoderError::Dsd(DsdError::InputNotExhausted)); }
        self.bds.flush_dsp()
    }

    pub fn finalize(self) -> Result<Vec<u8>, EncoderError> {
        if !self.dsd_flushed { return Err(EncoderError::Dsd(DsdError::InputNotExhausted)); }
        self.bds.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_bds, BdsStreamReader};
    use std::io::Cursor;

    /// Apply the final BDS1 header and equal-length metadata patch in place,
    /// then append only the final partial payload byte(s).
    fn apply_stream_final_parts(file: &mut Vec<u8>, final_parts: &[u8]) {
        assert!(final_parts.len() >= crate::HEADER_SIZE);
        let metadata_size = u32::from_le_bytes(final_parts[40..44].try_into().unwrap()) as usize;
        let metadata_end = crate::HEADER_SIZE + metadata_size;
        assert!(final_parts.len() >= metadata_end);
        assert!(file.len() >= metadata_end);
        file[..crate::HEADER_SIZE].copy_from_slice(&final_parts[..crate::HEADER_SIZE]);
        file[crate::HEADER_SIZE..metadata_end]
            .copy_from_slice(&final_parts[crate::HEADER_SIZE..metadata_end]);
        file.extend_from_slice(&final_parts[metadata_end..]);
    }

    fn tone(frames: usize, amplitude: f64, bin: usize) -> Vec<f64> {
        (0..frames).map(|n| amplitude * (2.0 * std::f64::consts::PI
            * bin as f64 * n as f64 / frames as f64).sin()).collect()
    }

    #[test]
    fn chunked_stereo_encode_writes_parseable_legacy_bds() {
        let frames = 256;
        let left = tone(frames, 0.12, 7);
        let right = tone(frames, 0.08, 5);
        let metadata = serde_json::json!({"source":{"kind":"pcm","sample_rate":44_100}});
        let mut encoder = BdsEncoder::new(Profile::Bds4, 44_100, 24, frames as u64, metadata).unwrap();
        encoder.process(&left[..1], &right[..1]).unwrap();
        encoder.process(&left[1..79], &right[1..79]).unwrap();
        encoder.process(&left[79..], &right[79..]).unwrap();
        assert_eq!(encoder.processed_frames(), frames as u64);
        let bytes = encoder.finalize().unwrap();
        let parsed = parse_bds(&bytes).unwrap();
        assert_eq!(parsed.header.sample_rate, 44_100);
        assert_eq!(parsed.header.bit_depth, 24);
        assert_eq!(parsed.header.channels, 2);
        assert_eq!(parsed.header.osr, 32);
        assert_eq!(parsed.header.frame_count, frames as u64);
        assert_eq!(parsed.metadata["codec"], "BDS");
        assert_eq!(parsed.metadata["profile"], "BDS4");
        assert_eq!(parsed.metadata["osr"], 32);
        assert_eq!(parsed.payload.len() as u64, parsed.header.payload_size);

        let mut whole_encoder = BdsEncoder::new(
            Profile::Bds4, 44_100, 24, frames as u64,
            serde_json::json!({"source":{"kind":"pcm","sample_rate":44_100}}),
        ).unwrap();
        whole_encoder.process(&left, &right).unwrap();
        assert_eq!(whole_encoder.finalize().unwrap(), bytes);

        let mut reader = BdsStreamReader::new(Cursor::new(bytes)).unwrap();
        let mut chunk = [0u8; 257];
        while reader.read_payload_chunk(&mut chunk).unwrap() > 0 {}
        reader.finish().unwrap();
    }

    #[test]
    fn streaming_encoder_matches_in_memory_bds_byte_for_byte() {
        let frames = 257;
        let left = tone(frames, 0.19, 11);
        let right = tone(frames, 0.13, 7);
        let metadata = serde_json::json!({"source":{"kind":"pcm","sample_rate":44_100}});
        let mut buffered = BdsEncoder::new(
            Profile::Bds4, 44_100, 24, frames as u64, metadata.clone(),
        ).unwrap();
        let mut streaming = BdsStreamEncoder::new(
            Profile::Bds4, 44_100, 24, frames as u64, metadata,
        ).unwrap();
        let mut assembled = streaming.prefix();
        for (start, end) in [(0, 1), (1, 73), (73, 129), (129, 256), (256, 257)] {
            buffered.process(&left[start..end], &right[start..end]).unwrap();
            assembled.extend(streaming.process(&left[start..end], &right[start..end]).unwrap());
        }
        let final_parts = streaming.finalize().unwrap();
        apply_stream_final_parts(&mut assembled, &final_parts);
        assert_eq!(assembled, buffered.finalize().unwrap());
    }

    #[test]
    fn encoder_rejects_excess_frames_and_incomplete_finalize() {
        let metadata = serde_json::json!({});
        let mut encoder = BdsEncoder::new(Profile::Bds8, 32_000, 16, 2, metadata.clone()).unwrap();
        assert_eq!(encoder.process(&[0.0, 0.0, 0.0], &[0.0, 0.0, 0.0]), Err(EncoderError::TooManyFrames));
        assert_eq!(encoder.process(&[0.0], &[0.0]), Ok(()));
        assert_eq!(encoder.finalize(), Err(EncoderError::FrameCountMismatch));
        assert!(matches!(
            BdsEncoder::new(Profile::Bds4, 192_000, 16, 2, metadata),
            Err(EncoderError::Dsp(DspError::InvalidProfileRate))
        ));
    }
    #[test]
    fn short_finite_files_keep_exact_bds1_payload_geometry_for_both_profiles() {
        for (profile, rate) in [(Profile::Bds4, 44_100), (Profile::Bds8, 48_000)] {
            let frames = 3usize;
            let left = tone(frames, 0.12, 1);
            let right = tone(frames, 0.08, 1);
            let metadata = serde_json::json!({"source":{"kind":"pcm","sample_rate":rate}});
            let mut buffered = BdsEncoder::new(profile, rate, 24, frames as u64, metadata.clone()).unwrap();
            buffered.process(&left, &right).unwrap();
            let expected = buffered.finalize().unwrap();
            let parsed = parse_bds(&expected).unwrap();
            assert_eq!(parsed.header.frame_count, frames as u64);
            assert_eq!(parsed.header.payload_size, (frames as u64 * 2 * profile.osr() as u64).div_ceil(5));

            let mut stream = BdsStreamEncoder::new(profile, rate, 24, frames as u64, metadata).unwrap();
            let mut assembled = stream.prefix();
            assembled.extend(stream.process(&left, &right).unwrap());
            let drain = stream.flush_dsp().unwrap();
            assembled.extend(drain);
            let final_parts = stream.finalize().unwrap();
            apply_stream_final_parts(&mut assembled, &final_parts);
            assert_eq!(assembled, expected);
        }
    }

    fn push_u32le(out: &mut Vec<u8>, value: u32) { out.extend_from_slice(&value.to_le_bytes()); }
    fn push_u64le(out: &mut Vec<u8>, value: u64) { out.extend_from_slice(&value.to_le_bytes()); }

    fn tiny_stereo_dsf() -> Vec<u8> {
        let block_size = 4u32;
        let sample_count = 65u64;
        let blocks = sample_count.div_ceil((block_size * 8) as u64);
        let data_bytes = blocks * block_size as u64 * 2;
        let data_chunk_size = 12 + data_bytes;
        let file_size = 28 + 52 + data_chunk_size;
        let mut out = Vec::new();
        out.extend_from_slice(b"DSD ");
        push_u64le(&mut out, 28);
        push_u64le(&mut out, file_size);
        push_u64le(&mut out, 0);
        out.extend_from_slice(b"fmt ");
        push_u64le(&mut out, 52);
        push_u32le(&mut out, 1);
        push_u32le(&mut out, 0);
        push_u32le(&mut out, 2);
        push_u32le(&mut out, 2);
        push_u32le(&mut out, 2_822_400);
        push_u32le(&mut out, 1);
        push_u64le(&mut out, sample_count);
        push_u32le(&mut out, block_size);
        push_u32le(&mut out, 0);
        out.extend_from_slice(b"data");
        push_u64le(&mut out, data_chunk_size);
        for block in 0..blocks {
            out.extend_from_slice(&[0x55 ^ block as u8, 0xaa, 0x0f, 0xf0]);
            out.extend_from_slice(&[0xaa ^ block as u8, 0x55, 0xf0, 0x0f]);
        }
        out
    }

    #[test]
    fn dsf_stream_encoder_converts_to_bds8_without_whole_pcm_buffering() {
        let mut encoder = DsfBdsStreamEncoder::new(
            Cursor::new(tiny_stereo_dsf()), 24, serde_json::json!({"tag":"dsf-stream-test"}),
        ).unwrap();
        assert_eq!(encoder.source_dsd_rate_hz(), 2_822_400);
        assert_eq!(encoder.target_pcm_rate_hz().unwrap(), 192_000);
        let mut assembled = encoder.prefix();
        while let Some(bytes) = encoder.process_next_block().unwrap() {
            assembled.extend(bytes);
        }
        assembled.extend(encoder.flush_dsd().unwrap());
        assembled.extend(encoder.flush_dsp().unwrap());
        let final_parts = encoder.finalize().unwrap();
        apply_stream_final_parts(&mut assembled, &final_parts);
        let parsed = parse_bds(&assembled).unwrap();
        assert_eq!(parsed.header.sample_rate, 192_000);
        assert_eq!(parsed.header.bit_depth, 24);
        assert_eq!(parsed.header.channels, 2);
        assert_eq!(parsed.header.osr, 64);
        assert_eq!(parsed.header.frame_count, 5);
        assert_eq!(parsed.metadata["source"]["container"], "DSF");
        assert_eq!(parsed.metadata["conversion"]["ratio_up"], 10);
        assert_eq!(parsed.metadata["conversion"]["ratio_down"], 147);
        assert_eq!(parsed.metadata["latency"]["interpolator_advance_frames"], 51);
    }

    #[test]
    fn direct_dsd_blocks_match_streaming_dsf_reader_output() {
        let dsf = tiny_stereo_dsf();
        let mut file_encoder = DsfBdsStreamEncoder::new(
            Cursor::new(dsf), 24, serde_json::json!({"source_name":"fixture.dsf"}),
        ).unwrap();
        let mut file_output = file_encoder.prefix();
        while let Some(bytes) = file_encoder.process_next_block().unwrap() {
            file_output.extend(bytes);
        }
        file_output.extend(file_encoder.flush_dsd().unwrap());
        file_output.extend(file_encoder.flush_dsp().unwrap());
        let file_final = file_encoder.finalize().unwrap();
        apply_stream_final_parts(&mut file_output, &file_final);

        let mut block_encoder = DsdBdsBlockEncoder::new(
            2_822_400, 65, 24, serde_json::json!({"source_name":"fixture.dsf"}),
        ).unwrap();
        let mut block_output = block_encoder.prefix();
        let left = [[0x55, 0xaa, 0x0f, 0xf0], [0x54, 0xaa, 0x0f, 0xf0], [0x57, 0xaa, 0x0f, 0xf0]];
        let right = [[0xaa, 0x55, 0xf0, 0x0f], [0xab, 0x55, 0xf0, 0x0f], [0xa8, 0x55, 0xf0, 0x0f]];
        for (index, valid_bits) in [32u32, 32, 1].into_iter().enumerate() {
            block_output.extend(block_encoder.process_dsf_block(&left[index], &right[index], valid_bits).unwrap());
        }
        block_output.extend(block_encoder.flush_dsd().unwrap());
        block_output.extend(block_encoder.flush_dsp().unwrap());
        let block_final = block_encoder.finalize().unwrap();
        apply_stream_final_parts(&mut block_output, &block_final);
        assert_eq!(block_output, file_output);
        let parsed = parse_bds(&block_output).unwrap();
        assert_eq!(parsed.header.osr, 64);
        assert_eq!(parsed.header.sample_rate, 192_000);
        assert_eq!(parsed.header.frame_count, 5);
    }

    #[test]
    fn dsd_bds_block_encoder_is_chunk_boundary_invariant() {
        let sample_count = 8_193u64;
        let byte_count = sample_count.div_ceil(8) as usize;
        let left: Vec<u8> = (0..byte_count)
            .map(|index| ((index as u32).wrapping_mul(73).wrapping_add(0x55) ^ (index as u32 >> 1)) as u8)
            .collect();
        let right: Vec<u8> = (0..byte_count)
            .map(|index| ((index as u32).wrapping_mul(41).wrapping_add(0xaa) ^ (index as u32 >> 2)) as u8)
            .collect();

        let encode = |chunk_sizes: &[usize]| {
            let mut encoder = DsdBdsBlockEncoder::new(
                2_822_400, sample_count, 24,
                serde_json::json!({"source_name":"chunk-invariance-fixture.dsf"}),
            ).unwrap();
            let mut output = encoder.prefix();
            let mut offset = 0usize;
            let mut size_index = 0usize;
            while offset < byte_count {
                let size = chunk_sizes[size_index % chunk_sizes.len()].max(1);
                let end = (offset + size).min(byte_count);
                let valid_bits = ((end - offset) * 8)
                    .min((sample_count as usize) - offset * 8) as u32;
                output.extend(encoder.process_dsf_block(
                    &left[offset..end], &right[offset..end], valid_bits,
                ).unwrap());
                offset = end;
                size_index += 1;
            }
            output.extend(encoder.flush_dsd().unwrap());
            output.extend(encoder.flush_dsp().unwrap());
            let final_parts = encoder.finalize().unwrap();
            apply_stream_final_parts(&mut output, &final_parts);
            output
        };

        let one_block = encode(&[byte_count]);
        let irregular_blocks = encode(&[1, 7, 13, 64, 255]);
        assert_eq!(irregular_blocks, one_block);

        let parsed = parse_bds(&one_block).unwrap();
        let expected_frames = sample_count.checked_mul(10).unwrap().div_ceil(147);
        assert_eq!(parsed.header.sample_rate, 192_000);
        assert_eq!(parsed.header.osr, 64);
        assert_eq!(parsed.header.frame_count, expected_frames);
        assert_eq!(
            parsed.header.payload_size,
            (expected_frames * 2 * 64).div_ceil(5),
        );
    }

    #[test]
    fn dsd_bds_block_encoder_supports_all_mapped_dsd_rates_and_preserves_geometry() {
        let mappings = [
            (2_822_400u32, 192_000u32),
            (5_644_800, 384_000),
            (11_289_600, 768_000),
            (22_579_200, 1_536_000),
        ];
        let sample_count = 65u64;
        let left = [0x55u8, 0xaa, 0x0f, 0xf0, 0x33, 0xcc, 0x5a, 0xa5, 0xff];
        let right = [0xaau8, 0x55, 0xf0, 0x0f, 0xcc, 0x33, 0xa5, 0x5a, 0x00];

        for (native_rate, expected_pcm_rate) in mappings {
            let mut encoder = DsdBdsBlockEncoder::new(
                native_rate, sample_count, 24,
                serde_json::json!({"source_name":"multi-rate-dsd-fixture.dsf"}),
            ).unwrap();
            let mut output = encoder.prefix();
            output.extend(encoder.process_dsf_block(&left[..4], &right[..4], 32).unwrap());
            output.extend(encoder.process_dsf_block(&left[4..8], &right[4..8], 32).unwrap());
            output.extend(encoder.process_dsf_block(&left[8..], &right[8..], 1).unwrap());
            output.extend(encoder.flush_dsd().unwrap());
            output.extend(encoder.flush_dsp().unwrap());
            let final_parts = encoder.finalize().unwrap();
            apply_stream_final_parts(&mut output, &final_parts);

            let parsed = parse_bds(&output).unwrap();
            assert_eq!(parsed.header.sample_rate, expected_pcm_rate);
            assert_eq!(parsed.header.osr, 64);
            assert_eq!(parsed.header.bit_depth, 24);
            assert_eq!(parsed.header.frame_count, 5);
            assert_eq!(parsed.header.payload_size, (5u64 * 2 * 64).div_ceil(5));
            assert_eq!(parsed.metadata["source"]["sample_rate_hz"], native_rate);
        }
    }

}
