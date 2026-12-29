//! Bounded-memory BDS1 v1 stereo PCM decoder.
use crate::dsp::{design_interpolator_for_rate, DspError, TernaryReconstructor};
use crate::modulator::{ModulatorError, TernaryUnpacker};
use crate::{BdsStreamReader, Error as ContainerError, Header};
use serde_json::Value;
use std::io::{Read, Seek};

type PreRollChannels = (Vec<i8>, Vec<i8>);

#[derive(Debug, Clone, PartialEq)]
pub enum DecoderError {
    Container(ContainerError),
    Dsp(DspError),
    Modulator(ModulatorError),
    InvalidChunkSize,
    DelayNotFrameAligned,
    SymbolFrameMismatch,
    FrameCountMismatch,
    AlreadyFinished,
    FilterMetadataMismatch,
    PreRollMetadataMismatch,
    PayloadSizeMismatch,
}
impl std::fmt::Display for DecoderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Container(e) => write!(f, "BDS1 container error: {e}"),
            Self::Dsp(e) => write!(f, "BDS reconstruction error: {e}"),
            Self::Modulator(e) => write!(f, "BDS Radix-3 error: {e}"),
            Self::InvalidChunkSize => write!(f, "decoder payload chunk size must be non-zero"),
            Self::DelayNotFrameAligned => write!(f, "BDS reconstruction FIR delay is not PCM-frame aligned"),
            Self::SymbolFrameMismatch => write!(f, "BDS symbol stream ended inside a stereo PCM frame"),
            Self::FrameCountMismatch => write!(f, "BDS decoder did not emit the declared PCM frame count"),
            Self::AlreadyFinished => write!(f, "BDS decoder input is already finalized"),
            Self::FilterMetadataMismatch => write!(f, "BDS interpolator filter metadata is missing or inconsistent"),
            Self::PreRollMetadataMismatch => write!(f, "BDS interpolation pre-roll metadata is missing or inconsistent"),
            Self::PayloadSizeMismatch => write!(f, "BDS payload byte count does not match the declared header size"),
        }
    }
}
impl std::error::Error for DecoderError {}
impl From<ContainerError> for DecoderError { fn from(value: ContainerError) -> Self { Self::Container(value) } }
impl From<DspError> for DecoderError { fn from(value: DspError) -> Self { Self::Dsp(value) } }
impl From<ModulatorError> for DecoderError { fn from(value: ModulatorError) -> Self { Self::Modulator(value) } }

#[derive(Debug, Clone, PartialEq)]
pub struct StereoPcmBlock {
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StereoPcmFile {
    pub sample_rate: u32,
    pub bit_depth: u8,
    pub frame_count: u64,
    pub metadata: Value,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

/// Incremental decoder core for environments (such as WebAssembly workers) that
/// supply BDS1 header, metadata, and payload blocks separately.
pub struct BdsBlockDecoder {
    pub header: Header,
    pub metadata: Value,
    unpacker: TernaryUnpacker,
    left_reconstructor: TernaryReconstructor,
    right_reconstructor: TernaryReconstructor,
    symbol_buffer: Vec<i8>,
    frame_symbols: usize,
    delay_remaining: usize,
    post_roll: Option<PreRollChannels>,
    frames_emitted: u64,
    payload_bytes_received: u64,
    crc_state: u32,
    finished: bool,
}
impl BdsBlockDecoder {
    pub fn new(header_bytes: &[u8], metadata_bytes: &[u8]) -> Result<Self, DecoderError> {
        if header_bytes.len() != crate::HEADER_SIZE {
            return Err(DecoderError::Container(ContainerError::Truncated("BDS1 header")));
        }
        let metadata_size = u32::from_le_bytes(header_bytes[40..44].try_into()
            .map_err(|_| DecoderError::Container(ContainerError::Truncated("BDS1 metadata size")))?);
        let payload_size = u64::from_le_bytes(header_bytes[28..36].try_into()
            .map_err(|_| DecoderError::Container(ContainerError::Truncated("BDS1 payload size")))?);
        if metadata_bytes.len() != metadata_size as usize {
            return Err(DecoderError::Container(ContainerError::Invalid("BDS1 metadata byte count")));
        }
        let total_size = (crate::HEADER_SIZE as u64)
            .checked_add(metadata_size as u64)
            .and_then(|value| value.checked_add(payload_size))
            .ok_or(DecoderError::FrameCountMismatch)?;
        let total_size = usize::try_from(total_size).map_err(|_| DecoderError::FrameCountMismatch)?;
        let header = Header::parse(header_bytes, total_size)?;
        let metadata: Value = serde_json::from_slice(metadata_bytes)
            .map_err(|_| DecoderError::Container(ContainerError::Invalid("BDS1 JSON metadata")))?;
        crate::validate_metadata(&header, &metadata)?;
        let osr = header.osr as usize;
        let design = decoder_filter_design(osr, header.sample_rate, &metadata)?;
        let (left_reconstructor, right_reconstructor, delay_remaining, post_roll) =
            make_reconstructors(&design, &metadata, osr)?;
        Ok(Self {
            unpacker: TernaryUnpacker::new(header.symbol_count())?,
            left_reconstructor,
            right_reconstructor,
            symbol_buffer: Vec::new(),
            frame_symbols: osr.checked_mul(2).ok_or(DecoderError::FrameCountMismatch)?,
            delay_remaining,
            post_roll,
            frames_emitted: 0,
            payload_bytes_received: 0,
            crc_state: 0xffff_ffff,
            finished: false,
            header, metadata,
        })
    }

    pub fn payload_bytes_received(&self) -> u64 { self.payload_bytes_received }
    pub fn frames_emitted(&self) -> u64 { self.frames_emitted }

    pub fn process_payload_chunk(&mut self, bytes: &[u8]) -> Result<StereoPcmBlock, DecoderError> {
        if self.finished { return Err(DecoderError::AlreadyFinished); }
        let next = self.payload_bytes_received.checked_add(bytes.len() as u64)
            .ok_or(DecoderError::PayloadSizeMismatch)?;
        if next > self.header.payload_size { return Err(DecoderError::PayloadSizeMismatch); }
        self.crc_state = crc32_update(self.crc_state, bytes);
        self.payload_bytes_received = next;
        let symbols = self.unpacker.push(bytes)?;
        self.process_symbols(symbols)
    }

    pub fn finish(&mut self) -> Result<StereoPcmBlock, DecoderError> {
        if self.finished { return Ok(StereoPcmBlock { left: Vec::new(), right: Vec::new() }); }
        if self.payload_bytes_received != self.header.payload_size {
            return Err(DecoderError::PayloadSizeMismatch);
        }
        self.unpacker.finish()?;
        if !self.symbol_buffer.is_empty() { return Err(DecoderError::SymbolFrameMismatch); }
        if !self.crc_state != self.header.payload_crc32 {
            return Err(DecoderError::Container(ContainerError::Checksum("BDS1 payload CRC32")));
        }
        let mut output = StereoPcmBlock { left: Vec::new(), right: Vec::new() };
        if let Some((left_symbols, right_symbols)) = self.post_roll.take() {
            let left = self.left_reconstructor.process(&left_symbols)?.samples;
            let right = self.right_reconstructor.process(&right_symbols)?.samples;
            output = self.emit_reconstructed(left, right)?;
        }
        let left_tail = self.left_reconstructor.flush()?.samples;
        let right_tail = self.right_reconstructor.flush()?.samples;
        let tail = self.emit_reconstructed(left_tail, right_tail)?;
        output.left.extend(tail.left);
        output.right.extend(tail.right);
        if self.frames_emitted != self.header.frame_count {
            return Err(DecoderError::FrameCountMismatch);
        }
        self.finished = true;
        Ok(output)
    }

    fn process_symbols(&mut self, symbols: Vec<i8>) -> Result<StereoPcmBlock, DecoderError> {
        self.symbol_buffer.extend(symbols);
        let complete_symbols = (self.symbol_buffer.len() / self.frame_symbols) * self.frame_symbols;
        if complete_symbols == 0 {
            return Ok(StereoPcmBlock { left: Vec::new(), right: Vec::new() });
        }
        let complete_frames = complete_symbols / self.frame_symbols;
        let channel_symbols = self.frame_symbols / 2;
        let mut left_symbols = Vec::with_capacity(complete_frames * channel_symbols);
        let mut right_symbols = Vec::with_capacity(complete_frames * channel_symbols);
        for frame in self.symbol_buffer[..complete_symbols].chunks_exact(self.frame_symbols) {
            left_symbols.extend_from_slice(&frame[..channel_symbols]);
            right_symbols.extend_from_slice(&frame[channel_symbols..]);
        }
        self.symbol_buffer.drain(..complete_symbols);
        let left = self.left_reconstructor.process(&left_symbols)?.samples;
        let right = self.right_reconstructor.process(&right_symbols)?.samples;
        self.emit_reconstructed(left, right)
    }

    fn emit_reconstructed(
        &mut self, left: Vec<f64>, right: Vec<f64>,
    ) -> Result<StereoPcmBlock, DecoderError> {
        if left.len() != right.len() { return Err(DecoderError::FrameCountMismatch); }
        let drop = self.delay_remaining.min(left.len());
        self.delay_remaining -= drop;
        let remaining = self.header.frame_count.checked_sub(self.frames_emitted)
            .ok_or(DecoderError::FrameCountMismatch)?;
        let remaining = usize::try_from(remaining).map_err(|_| DecoderError::FrameCountMismatch)?;
        let available = left.len() - drop;
        let take = available.min(remaining);
        let out_left = left[drop..drop + take].to_vec();
        let out_right = right[drop..drop + take].to_vec();
        self.frames_emitted = self.frames_emitted.checked_add(take as u64)
            .ok_or(DecoderError::FrameCountMismatch)?;
        Ok(StereoPcmBlock { left: out_left, right: out_right })
    }
}


/// Decode the optional encoder interpolation pre-roll stored in BDS1 JSON metadata.
/// The symbols are independent per-channel radix-3 streams, not part of the file payload.
fn decode_boundary_roll(
    metadata: &Value,
    key: &str,
    expected_symbols: usize,
) -> Result<Option<PreRollChannels>, DecoderError> {
    let Some(value) = metadata.get(key) else { return Ok(None); };
    if value.get("encoding").and_then(Value::as_str)
            != Some("radix3-5-trits-per-byte-hex")
        || value.get("symbols_per_channel").and_then(Value::as_u64)
            != Some(expected_symbols as u64) {
        return Err(DecoderError::PreRollMetadataMismatch);
    }
    fn hex_bytes(value: &Value) -> Result<Vec<u8>, DecoderError> {
        let text = value.as_str().ok_or(DecoderError::PreRollMetadataMismatch)?;
        if text.len() % 2 != 0 { return Err(DecoderError::PreRollMetadataMismatch); }
        let bytes = text.as_bytes();
        let mut output = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.as_chunks::<2>().0 {
            let digit = |c: u8| -> Option<u8> {
                match c {
                    b'0'..=b'9' => Some(c - b'0'),
                    b'a'..=b'f' => Some(c - b'a' + 10),
                    b'A'..=b'F' => Some(c - b'A' + 10),
                    _ => None,
                }
            };
            let high = digit(pair[0]).ok_or(DecoderError::PreRollMetadataMismatch)?;
            let low = digit(pair[1]).ok_or(DecoderError::PreRollMetadataMismatch)?;
            output.push((high << 4) | low);
        }
        Ok(output)
    }
    fn unpack(value: &Value, expected: usize) -> Result<Vec<i8>, DecoderError> {
        let bytes = hex_bytes(value)?;
        let expected_bytes = expected.checked_add(4)
            .ok_or(DecoderError::PreRollMetadataMismatch)? / 5;
        if bytes.len() != expected_bytes {
            return Err(DecoderError::PreRollMetadataMismatch);
        }
        let mut unpacker = TernaryUnpacker::new(expected as u64)?;
        let symbols = unpacker.push(&bytes)?;
        unpacker.finish()?;
        Ok(symbols)
    }
    let left = unpack(value.get("left").ok_or(DecoderError::PreRollMetadataMismatch)?, expected_symbols)?;
    let right = unpack(value.get("right").ok_or(DecoderError::PreRollMetadataMismatch)?, expected_symbols)?;
    Ok(Some((left, right)))
}

fn decode_pre_roll(metadata: &Value, expected: usize) -> Result<Option<PreRollChannels>, DecoderError> {
    decode_boundary_roll(metadata, "pre_roll", expected)
}
fn decode_post_roll(metadata: &Value, expected: usize) -> Result<Option<PreRollChannels>, DecoderError> {
    decode_boundary_roll(metadata, "post_roll", expected)
}

fn validate_guard_pair(
    metadata: &Value, expected: usize,
) -> Result<Option<PreRollChannels>, DecoderError> {
    let pre = decode_pre_roll(metadata, expected)?;
    let post = decode_post_roll(metadata, expected)?;
    if pre.is_some() != post.is_some() {
        return Err(DecoderError::PreRollMetadataMismatch);
    }
    Ok(post)
}

/// Construct independent reconstruction filters and prime them with the exact
/// encoder pre-roll when available. Legacy BDS1 files retain the prior delay trim.
fn make_reconstructors(
    design: &crate::dsp::FirDesign,
    metadata: &Value,
    osr: usize,
) -> Result<(TernaryReconstructor, TernaryReconstructor, usize, Option<PreRollChannels>), DecoderError> {
    let delay_f = design.group_delay_output_samples;
    if !delay_f.is_finite() || delay_f < 0.0 || delay_f.fract() != 0.0 {
        return Err(DecoderError::DelayNotFrameAligned);
    }
    let delay_symbols = delay_f as usize;
    if !delay_symbols.is_multiple_of(osr) {
        return Err(DecoderError::DelayNotFrameAligned);
    }
    let mut left = TernaryReconstructor::new(design)?;
    let mut right = TernaryReconstructor::new(design)?;
    let delay_frames = delay_symbols / osr;
    let post_roll = validate_guard_pair(metadata, delay_symbols)?;
    if let Some((pre_left, pre_right)) = decode_pre_roll(metadata, delay_symbols)? {
        let left_warmup = left.process(&pre_left)?.samples;
        let right_warmup = right.process(&pre_right)?.samples;
        if left_warmup.len() != delay_frames || right_warmup.len() != delay_frames {
            return Err(DecoderError::PreRollMetadataMismatch);
        }
        // Pre-roll supplies missing FIR history. The reconstruction group delay
        // is still trimmed across payload and tail to align source frame zero.
    }
    Ok((left, right, delay_frames, post_roll))
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    crc
}

fn decoder_filter_design(
    osr: usize, sample_rate: u32, metadata: &Value,
) -> Result<crate::dsp::FirDesign, DecoderError> {
    if let Some(filter) = metadata.get("interpolator_filter") {
        if filter.get("design").and_then(Value::as_str) != Some("kaiser-windowed-sinc")
            || filter.get("revision").and_then(Value::as_u64) != Some(2) {
            return Err(DecoderError::FilterMetadataMismatch);
        }
        let cutoff = filter.get("source_cutoff_hz").and_then(Value::as_f64)
            .ok_or(DecoderError::FilterMetadataMismatch)?;
        let transition = filter.get("transition_hz").and_then(Value::as_f64)
            .ok_or(DecoderError::FilterMetadataMismatch)?;
        let attenuation = filter.get("attenuation_target_db").and_then(Value::as_f64)
            .ok_or(DecoderError::FilterMetadataMismatch)?;
        let design = design_interpolator_for_rate(
            osr, sample_rate, Some(cutoff), Some(transition), attenuation,
        )?;
        let tap_count = filter.get("tap_count").and_then(Value::as_u64)
            .ok_or(DecoderError::FilterMetadataMismatch)?;
        let group_delay = filter.get("group_delay_output_samples").and_then(Value::as_f64)
            .ok_or(DecoderError::FilterMetadataMismatch)?;
        if tap_count != design.taps.len() as u64
            || (group_delay - design.group_delay_output_samples).abs() > 1e-9 {
            return Err(DecoderError::FilterMetadataMismatch);
        }
        Ok(design)
    } else {
        Ok(design_interpolator_for_rate(osr, sample_rate, None, None, 80.0)?)
    }
}

/// Reads a BDS1 payload incrementally, unpacks frame/channel/phase symbols,
/// reconstructs independent channels, flushes the FIR tail, and trims its
/// startup delay to return exactly the header's declared PCM frame count.
pub struct BdsStreamDecoder<R: Read + Seek> {
    reader: Option<BdsStreamReader<R>>,
    pub header: Header,
    pub metadata: Value,
    unpacker: TernaryUnpacker,
    left_reconstructor: TernaryReconstructor,
    right_reconstructor: TernaryReconstructor,
    symbol_buffer: Vec<i8>,
    frame_symbols: usize,
    delay_remaining: usize,
    post_roll: Option<PreRollChannels>,
    frames_emitted: u64,
    finished: bool,
}
impl<R: Read + Seek> BdsStreamDecoder<R> {
    pub fn new(input: R) -> Result<Self, DecoderError> {
        let reader = BdsStreamReader::new(input)?;
        let header = reader.header.clone();
        let metadata = reader.metadata.clone();
        let osr = header.osr as usize;
        let design = decoder_filter_design(osr, header.sample_rate, &metadata)?;
        let (left_reconstructor, right_reconstructor, delay_remaining, post_roll) =
            make_reconstructors(&design, &metadata, osr)?;
        let unpacker = TernaryUnpacker::new(header.symbol_count())?;
        Ok(Self {
            reader: Some(reader), header, metadata, unpacker,
            left_reconstructor, right_reconstructor, symbol_buffer: Vec::new(),
            frame_symbols: osr.checked_mul(2).ok_or(DecoderError::FrameCountMismatch)?,
            delay_remaining,
            post_roll,
            frames_emitted: 0, finished: false,
        })
    }

    pub fn sample_rate(&self) -> u32 { self.header.sample_rate }
    pub fn bit_depth(&self) -> u8 { self.header.bit_depth }
    pub fn declared_frames(&self) -> u64 { self.header.frame_count }
    pub fn frames_emitted(&self) -> u64 { self.frames_emitted }

    /// Return the next available reconstructed PCM block. The payload is read
    /// in bounded chunks; the decoder retains less than one stereo symbol frame.
    pub fn read_next_block(
        &mut self, payload_chunk_bytes: usize,
    ) -> Result<Option<StereoPcmBlock>, DecoderError> {
        if self.finished { return Ok(None); }
        if payload_chunk_bytes == 0 { return Err(DecoderError::InvalidChunkSize); }
        let mut buffer = vec![0u8; payload_chunk_bytes.min(16 * 1024 * 1024)];
        loop {
            let reader = self.reader.as_mut().ok_or(DecoderError::AlreadyFinished)?;
            let count = reader.read_payload_chunk(&mut buffer)?;
            if count == 0 {
                self.unpacker.finish()?;
                if !self.symbol_buffer.is_empty() {
                    return Err(DecoderError::SymbolFrameMismatch);
                }
                let reader = self.reader.take().ok_or(DecoderError::AlreadyFinished)?;
                let _source = reader.finish()?;
                let mut output = StereoPcmBlock { left: Vec::new(), right: Vec::new() };
                if let Some((left_symbols, right_symbols)) = self.post_roll.take() {
                    let left = self.left_reconstructor.process(&left_symbols)?.samples;
                    let right = self.right_reconstructor.process(&right_symbols)?.samples;
                    output = self.emit_reconstructed(left, right)?;
                }
                let left_tail = self.left_reconstructor.flush()?.samples;
                let right_tail = self.right_reconstructor.flush()?.samples;
                let tail = self.emit_reconstructed(left_tail, right_tail)?;
                output.left.extend(tail.left);
                output.right.extend(tail.right);
                if self.frames_emitted != self.header.frame_count {
                    return Err(DecoderError::FrameCountMismatch);
                }
                self.finished = true;
                return if output.left.is_empty() { Ok(None) } else { Ok(Some(output)) };
            }

            let symbols = self.unpacker.push(&buffer[..count])?;
            self.symbol_buffer.extend(symbols);
            let complete_symbols = (self.symbol_buffer.len() / self.frame_symbols) * self.frame_symbols;
            if complete_symbols == 0 { continue; }

            let complete_frames = complete_symbols / self.frame_symbols;
            let channel_symbols = self.frame_symbols / 2;
            let mut left_symbols = Vec::with_capacity(complete_frames * channel_symbols);
            let mut right_symbols = Vec::with_capacity(complete_frames * channel_symbols);
            for frame in self.symbol_buffer[..complete_symbols].chunks_exact(self.frame_symbols) {
                left_symbols.extend_from_slice(&frame[..channel_symbols]);
                right_symbols.extend_from_slice(&frame[channel_symbols..]);
            }
            self.symbol_buffer.drain(..complete_symbols);
            let left = self.left_reconstructor.process(&left_symbols)?.samples;
            let right = self.right_reconstructor.process(&right_symbols)?.samples;
            let block = self.emit_reconstructed(left, right)?;
            if !block.left.is_empty() { return Ok(Some(block)); }
        }
    }

    fn emit_reconstructed(
        &mut self, left: Vec<f64>, right: Vec<f64>,
    ) -> Result<StereoPcmBlock, DecoderError> {
        if left.len() != right.len() { return Err(DecoderError::FrameCountMismatch); }
        let drop = self.delay_remaining.min(left.len());
        self.delay_remaining -= drop;
        let remaining = self.header.frame_count.checked_sub(self.frames_emitted)
            .ok_or(DecoderError::FrameCountMismatch)?;
        let remaining = usize::try_from(remaining).map_err(|_| DecoderError::FrameCountMismatch)?;
        let available = left.len() - drop;
        let take = available.min(remaining);
        let out_left = left[drop..drop + take].to_vec();
        let out_right = right[drop..drop + take].to_vec();
        self.frames_emitted = self.frames_emitted.checked_add(take as u64)
            .ok_or(DecoderError::FrameCountMismatch)?;
        Ok(StereoPcmBlock { left: out_left, right: out_right })
    }

    /// Convenience whole-file decode, built on the same bounded streaming path.
    pub fn decode_all(mut self) -> Result<StereoPcmFile, DecoderError> {
        let mut left = Vec::new();
        let mut right = Vec::new();
        while let Some(block) = self.read_next_block(64 * 1024)? {
            left.extend(block.left);
            right.extend(block.right);
        }
        if left.len() as u64 != self.header.frame_count || right.len() as u64 != self.header.frame_count {
            return Err(DecoderError::FrameCountMismatch);
        }
        Ok(StereoPcmFile {
            sample_rate: self.header.sample_rate,
            bit_depth: self.header.bit_depth,
            frame_count: self.header.frame_count,
            metadata: self.metadata,
            left, right,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{design_interpolator_for_rate, ChannelEncoder, StereoDsp};
    use crate::encoder::BdsEncoder;
    use crate::Profile;
    use std::io::Cursor;

    fn encoded(profile: Profile, rate: u32, frames: usize) -> (Vec<u8>, Vec<f64>, Vec<f64>) {
        let left: Vec<f64> = (0..frames).map(|i| 0.23 * (2.0 * std::f64::consts::PI * 7.0 * i as f64 / frames as f64).sin()).collect();
        let right: Vec<f64> = (0..frames).map(|i| 0.17 * (2.0 * std::f64::consts::PI * 11.0 * i as f64 / frames as f64 + 0.2).sin()).collect();
        let metadata = serde_json::json!({"source":{"kind":"decoder-regression"}});
        let mut encoder = BdsEncoder::new(profile, rate, 24, frames as u64, metadata).unwrap();
        encoder.process(&left, &right).unwrap();
        (encoder.finalize().unwrap(), left, right)
    }

    #[test]
    fn decoder_emits_exact_frames_for_short_and_long_bds4_bds8_files() {
        for (profile, rate) in [(Profile::Bds4, 44_100), (Profile::Bds8, 48_000)] {
            for frames in [3usize, 257] {
                let (bytes, _, _) = encoded(profile, rate, frames);
                let mut decoder = BdsStreamDecoder::new(Cursor::new(bytes.clone())).unwrap();
                let mut left = Vec::new();
                let mut right = Vec::new();
                while let Some(block) = decoder.read_next_block(7).unwrap() {
                    left.extend(block.left);
                    right.extend(block.right);
                }
                assert_eq!(left.len(), frames);
                assert_eq!(right.len(), frames);
                assert!(left.iter().chain(&right).all(|value| value.is_finite()));
                assert!(left.iter().any(|value| value.abs() > 1e-4));
                assert!(right.iter().any(|value| value.abs() > 1e-4));

                let whole = BdsStreamDecoder::new(Cursor::new(bytes)).unwrap().decode_all().unwrap();
                assert_eq!(whole.left, left);
                assert_eq!(whole.right, right);
                assert_eq!(whole.frame_count, frames as u64);
                assert_eq!(whole.metadata["interpolator_filter"]["design"], "kaiser-windowed-sinc");
                assert_eq!(whole.metadata["interpolator_filter"]["revision"], 2);
            }
        }
    }

    #[test]
    fn decoder_validates_and_unpacks_per_channel_pre_roll_metadata() {
        for (profile, rate, osr) in [
            (Profile::Bds4, 44_100, 32usize),
            (Profile::Bds8, 48_000, 64usize),
        ] {
            let (bytes, pcm_left, pcm_right) = encoded(profile, rate, 257);
            let parsed = crate::parse_bds(&bytes).unwrap();
            let design = design_interpolator_for_rate(osr, rate, None, None, 80.0).unwrap();
            let metadata_design = decoder_filter_design(osr, rate, &parsed.metadata).unwrap();
            assert_eq!(metadata_design.taps, design.taps, "{profile:?} filter coefficients");
            let expected = design.group_delay_output_samples as usize;
            let (pre_left, pre_right) =
                decode_pre_roll(&parsed.metadata, expected).unwrap().unwrap();
            let (post_left, post_right) =
                decode_post_roll(&parsed.metadata, expected).unwrap().unwrap();
            let mut reference = StereoDsp::new(profile, rate, None, None).unwrap();
            let first = reference.process(&pcm_left, &pcm_right).unwrap();
            assert_eq!(pre_left, first.left_symbols[..expected]);
            assert_eq!(pre_right, first.right_symbols[..expected]);
            let mut left_encoder = ChannelEncoder::new(profile, rate, None, None).unwrap();
            let mut right_encoder = ChannelEncoder::new(profile, rate, None, None).unwrap();
            let _ = left_encoder.process(&pcm_left).unwrap();
            let _ = right_encoder.process(&pcm_right).unwrap();
            let drain_frames = left_encoder.history_len();
            let zeros = vec![0.0; drain_frames];
            let left_drain = left_encoder.process(&zeros).unwrap();
            let right_drain = right_encoder.process(&zeros).unwrap();
            assert_eq!(post_left, left_drain[expected..expected * 2]);
            assert_eq!(post_right, right_drain[expected..expected * 2]);
        }

        let (bytes, _, _) = encoded(Profile::Bds4, 44_100, 257);
        let mut invalid = crate::parse_bds(&bytes).unwrap().metadata;
        let expected = design_interpolator_for_rate(32, 44_100, None, None, 80.0)
            .unwrap().group_delay_output_samples as usize;
        invalid["pre_roll"]["left"] = Value::String("zz".to_owned());
        assert!(matches!(
            decode_pre_roll(&invalid, expected),
            Err(DecoderError::PreRollMetadataMismatch)
        ));
    }

    #[test]
    fn decoder_keeps_legacy_delay_trim_when_pre_roll_is_absent() {
        let design = design_interpolator_for_rate(32, 44_100, None, None, 80.0).unwrap();
        let (_, _, delay, post) = make_reconstructors(&design, &serde_json::json!({}), 32).unwrap();
        assert!(post.is_none());
        assert_eq!(delay, design.group_delay_output_samples as usize / 32);
        assert!(delay > 0);
    }

    #[test]
    fn decoder_rejects_crc_corruption() {
        let (mut bytes, _, _) = encoded(Profile::Bds4, 44_100, 257);
        let payload_offset = 44 + u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        bytes[payload_offset + 2] ^= 0x01;
        let mut decoder = BdsStreamDecoder::new(Cursor::new(bytes)).unwrap();
        let mut error = None;
        loop {
            match decoder.read_next_block(19) {
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(value) => { error = Some(value); break; }
            }
        }
        assert!(matches!(error, Some(DecoderError::Container(ContainerError::Checksum(_)))));
    }

    #[test]
    fn encoder_pre_roll_plus_payload_matches_full_channel_symbol_stream() {
        use crate::dsp::ChannelEncoder;
        for (profile, rate, osr) in [
            (Profile::Bds4, 44_100, 32usize),
            (Profile::Bds8, 48_000, 64usize),
        ] {
            let (bytes, left_pcm, right_pcm) = encoded(profile, rate, 257);
            let parsed = crate::parse_bds(&bytes).unwrap();
            let mut unpacker = TernaryUnpacker::new(parsed.header.symbol_count()).unwrap();
            let payload_symbols = unpacker.push(parsed.payload).unwrap();
            unpacker.finish().unwrap();
            let mut payload_left = Vec::with_capacity(257 * osr);
            let mut payload_right = Vec::with_capacity(257 * osr);
            for frame in payload_symbols.chunks_exact(osr * 2) {
                payload_left.extend_from_slice(&frame[..osr]);
                payload_right.extend_from_slice(&frame[osr..]);
            }
            let delay_symbols = design_interpolator_for_rate(osr, rate, None, None, 80.0)
                .unwrap().group_delay_output_samples as usize;
            let delay_frames = delay_symbols / osr;
            let mut left_encoder = ChannelEncoder::new(profile, rate, None, None).unwrap();
            let mut right_encoder = ChannelEncoder::new(profile, rate, None, None).unwrap();
            let mut expected_left = left_encoder.process(&left_pcm).unwrap();
            let mut expected_right = right_encoder.process(&right_pcm).unwrap();
            expected_left.extend(left_encoder.process(&vec![0.0; delay_frames]).unwrap());
            expected_right.extend(right_encoder.process(&vec![0.0; delay_frames]).unwrap());
            let (pre_left, pre_right) = decode_pre_roll(&parsed.metadata, delay_symbols).unwrap().unwrap();
            let mut actual_left = pre_left;
            let mut actual_right = pre_right;
            actual_left.extend(payload_left);
            actual_right.extend(payload_right);
            assert_eq!(actual_left, expected_left[..actual_left.len()], "{profile:?} left symbols");
            assert_eq!(actual_right, expected_right[..actual_right.len()], "{profile:?} right symbols");
        }
    }

    #[test]
    fn decoder_matches_full_dsp_reference_for_bds4_and_bds8() {
        for (profile, rate, osr) in [
            (Profile::Bds4, 44_100, 32usize),
            (Profile::Bds8, 48_000, 64usize),
        ] {
            let (bytes, left, right) = encoded(profile, rate, 257);
            let decoded = BdsStreamDecoder::new(Cursor::new(bytes)).unwrap().decode_all().unwrap();
            let mut reference = StereoDsp::new(profile, rate, None, None).unwrap();
            let first = reference.process(&left, &right).unwrap();
            let tail = reference.flush().unwrap();
            let design = design_interpolator_for_rate(osr, rate, None, None, 80.0).unwrap();
            let delay_frames = (design.group_delay_output_samples as usize) / osr;
            let mut expected_left = first.left_pcm;
            expected_left.extend(tail.left_pcm);
            let mut expected_right = first.right_pcm;
            expected_right.extend(tail.right_pcm);
            // Stored pre-roll primes reconstruction history; decoded frame zero
            // aligns with the full causal chain after both FIR group delays.
            let reference_start = delay_frames * 2;
            let compare_frames = left.len();
            assert!(expected_left.len() >= reference_start + compare_frames);
            assert!(expected_right.len() >= reference_start + compare_frames);
            let left_errors: Vec<f64> = decoded.left.iter()
                .zip(&expected_left[reference_start..reference_start + compare_frames])
                .map(|(a, b)| (a - b).abs()).collect();
            let (left_error_index, left_error) = left_errors.iter().copied().enumerate()
                .max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0));
            let body_error = left_errors[..left_errors.len().min(257 - delay_frames)]
                .iter().copied().fold(0.0_f64, f64::max);
            let tail_error = left_errors[left_errors.len().min(257 - delay_frames)..]
                .iter().copied().fold(0.0_f64, f64::max);
            let right_error = decoded.right.iter()
                .zip(&expected_right[reference_start..reference_start + compare_frames])
                .map(|(a, b)| (a - b).abs()).fold(0.0_f64, f64::max);
            let best_offset = |expected: &[f64]| {
                (reference_start.saturating_sub(4)..=reference_start + 4)
                    .filter(|offset| offset + compare_frames <= expected.len())
                    .map(|offset| {
                        let error = decoded.left.iter().zip(&expected[offset..offset + compare_frames])
                            .map(|(a, b)| (a - b).abs()).fold(0.0_f64, f64::max);
                        (error, offset)
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
            };
            assert!(left_error < 1e-12,
                "{profile:?} left max_error={left_error:e} at frame {left_error_index}, body={body_error:e}, tail={tail_error:e}, best_offset={:?}",
                best_offset(&expected_left));
            assert!(right_error < 1e-12,
                "{profile:?} right-channel alignment max_error={right_error:e}");
        }
    }
    #[test]
    fn block_decoder_matches_stream_reader_for_arbitrary_payload_chunks() {
        let (bytes, _, _) = encoded(Profile::Bds8, 48_000, 257);
        let metadata_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        let metadata_start = crate::HEADER_SIZE;
        let payload_start = metadata_start + metadata_size;
        let mut block_decoder = BdsBlockDecoder::new(
            &bytes[..crate::HEADER_SIZE], &bytes[metadata_start..payload_start],
        ).unwrap();
        let mut left = Vec::new();
        let mut right = Vec::new();
        for chunk in bytes[payload_start..].chunks(13) {
            let block = block_decoder.process_payload_chunk(chunk).unwrap();
            left.extend(block.left);
            right.extend(block.right);
        }
        let tail = block_decoder.finish().unwrap();
        left.extend(tail.left);
        right.extend(tail.right);
        let stream = BdsStreamDecoder::new(Cursor::new(bytes)).unwrap().decode_all().unwrap();
        assert_eq!(left, stream.left);
        assert_eq!(right, stream.right);
        assert_eq!(block_decoder.frames_emitted(), 257);
    }

    #[test]
    fn block_decoder_checks_payload_crc_and_declared_size() {
        let (bytes, _, _) = encoded(Profile::Bds4, 44_100, 257);
        let metadata_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        let metadata_start = crate::HEADER_SIZE;
        let payload_start = metadata_start + metadata_size;
        let mut bad_header = bytes[..crate::HEADER_SIZE].to_vec();
        bad_header[36] ^= 1;
        let mut decoder = BdsBlockDecoder::new(
            &bad_header, &bytes[metadata_start..payload_start],
        ).unwrap();
        for chunk in bytes[payload_start..].chunks(29) {
            decoder.process_payload_chunk(chunk).unwrap();
        }
        assert!(matches!(
            decoder.finish(),
            Err(DecoderError::Container(ContainerError::Checksum(_)))
        ));

        let mut short_decoder = BdsBlockDecoder::new(
            &bytes[..crate::HEADER_SIZE], &bytes[metadata_start..payload_start],
        ).unwrap();
        for chunk in bytes[payload_start..bytes.len() - 1].chunks(31) {
            short_decoder.process_payload_chunk(chunk).unwrap();
        }
        assert_eq!(short_decoder.finish(), Err(DecoderError::PayloadSizeMismatch));
    }

    #[test]
    fn bds_payload_symbols_match_the_delay_advanced_stereo_reference() {
        for (profile, rate, osr) in [
            (Profile::Bds4, 44_100, 32usize),
            (Profile::Bds8, 48_000, 64usize),
        ] {
            let (bytes, pcm_left, pcm_right) = encoded(profile, rate, 257);
            let parsed = crate::parse_bds(&bytes).unwrap();
            let design = design_interpolator_for_rate(osr, rate, None, None, 80.0).unwrap();
            let delay = design.group_delay_output_samples as usize;
            let mut unpacker = TernaryUnpacker::new(parsed.header.symbol_count()).unwrap();
            let actual = unpacker.push(parsed.payload).unwrap();
            unpacker.finish().unwrap();

            let mut left_encoder = ChannelEncoder::new(profile, rate, None, None).unwrap();
            let mut right_encoder = ChannelEncoder::new(profile, rate, None, None).unwrap();
            let mut left_symbols = left_encoder.process(&pcm_left).unwrap();
            let mut right_symbols = right_encoder.process(&pcm_right).unwrap();
            let zeros = vec![0.0; delay / osr];
            left_symbols.extend(left_encoder.process(&zeros).unwrap());
            right_symbols.extend(right_encoder.process(&zeros).unwrap());

            let mut expected = Vec::with_capacity(actual.len());
            for frame in 0..pcm_left.len() {
                let start = delay + frame * osr;
                expected.extend_from_slice(&left_symbols[start..start + osr]);
                expected.extend_from_slice(&right_symbols[start..start + osr]);
            }
            assert_eq!(actual, expected, "{profile:?} payload symbol sequence");
        }
    }

    #[test]
    fn decoder_reconstruction_matches_one_shot_fir_with_pre_and_post_roll() {
        for (profile, rate, osr) in [
            (Profile::Bds4, 44_100, 32usize),
            (Profile::Bds8, 48_000, 64usize),
        ] {
            let (bytes, _, _) = encoded(profile, rate, 257);
            let parsed = crate::parse_bds(&bytes).unwrap();
            let design = design_interpolator_for_rate(osr, rate, None, None, 80.0).unwrap();
            let delay_symbols = design.group_delay_output_samples as usize;
            let (pre_left, pre_right) =
                decode_pre_roll(&parsed.metadata, delay_symbols).unwrap().unwrap();
            let (post_left, post_right) =
                decode_post_roll(&parsed.metadata, delay_symbols).unwrap().unwrap();
            let mut unpacker = TernaryUnpacker::new(parsed.header.symbol_count()).unwrap();
            let symbols = unpacker.push(parsed.payload).unwrap();
            unpacker.finish().unwrap();
            let mut payload_left = Vec::new();
            let mut payload_right = Vec::new();
            for frame in symbols.chunks_exact(osr * 2) {
                payload_left.extend_from_slice(&frame[..osr]);
                payload_right.extend_from_slice(&frame[osr..]);
            }

            let mut one_shot_left = pre_left.clone();
            one_shot_left.extend_from_slice(&payload_left);
            one_shot_left.extend_from_slice(&post_left);
            let mut one_shot_right = pre_right.clone();
            one_shot_right.extend_from_slice(&payload_right);
            one_shot_right.extend_from_slice(&post_right);
            let mut one_shot_left_reconstructor = TernaryReconstructor::new(&design).unwrap();
            let mut one_shot_right_reconstructor = TernaryReconstructor::new(&design).unwrap();
            let expected_left = one_shot_left_reconstructor.process(&one_shot_left).unwrap().samples;
            let expected_right = one_shot_right_reconstructor.process(&one_shot_right).unwrap().samples;

            let decoded = BdsStreamDecoder::new(Cursor::new(bytes)).unwrap().decode_all().unwrap();
            let delay_frames = delay_symbols / osr;
            assert_eq!(decoded.left, expected_left[delay_frames * 2..delay_frames * 2 + 257]);
            assert_eq!(decoded.right, expected_right[delay_frames * 2..delay_frames * 2 + 257]);
        }
    }

    #[test]
    fn decoder_rejects_unpaired_pre_and_post_roll_metadata() {
        let (bytes, _, _) = encoded(Profile::Bds4, 44_100, 257);
        let mut metadata = crate::parse_bds(&bytes).unwrap().metadata;
        metadata.as_object_mut().unwrap().remove("post_roll");
        let expected = design_interpolator_for_rate(32, 44_100, None, None, 80.0)
            .unwrap().group_delay_output_samples as usize;
        assert!(matches!(
            validate_guard_pair(&metadata, expected),
            Err(DecoderError::PreRollMetadataMismatch)
        ));
    }

}
