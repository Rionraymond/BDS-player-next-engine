use crate::{crc32, Error};

pub const HEADER_SIZE: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile { Bds4, Bds8 }

impl Profile {
    pub fn osr(self) -> u64 { match self { Profile::Bds4 => 32, Profile::Bds8 => 64 } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind { Pcm, DsdDerivedPcm }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub major_version: u16,
    pub minor_version: u16,
    pub header_size: u32,
    pub flags: u32,
    pub profile: Profile,
    pub source_kind: SourceKind,
    pub pcm_encoding: u8,
    pub channel_count: u8,
    pub source_bit_depth: u16,
    pub encoded_bit_depth: u16,
    pub source_rate: u64,
    pub encoded_pcm_rate: u64,
    pub total_frames: u64,
    pub metadata_bytes: u64,
    pub chunk_count: u64,
    pub index_offset: u64,
    pub data_offset: u64,
    pub file_size: u64,
    pub channel_mask: u64,
    pub stream_id: [u8; 16],
}

impl Header {
    pub fn osr(&self) -> u64 { self.profile.osr() }

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> { Self::parse_with_file_size(data, data.len() as u64) }

    pub(crate) fn parse_with_file_size(data: &[u8], actual_file_size: u64) -> Result<Self, Error> {
        if data.len() < HEADER_SIZE { return Err(Error::Truncated("BDSN file header")); }
        let h = &data[..HEADER_SIZE];
        if &h[0..4] != b"BDSN" { return Err(Error::Invalid("BDSN magic")); }
        let major = u16le(h, 4);
        let minor = u16le(h, 6);
        if major != 1 { return Err(Error::Unsupported("BDSN major version")); }
        if minor != 0 { return Err(Error::Unsupported("BDSN minor version")); }
        if u32le(h, 8) != HEADER_SIZE as u32 { return Err(Error::Invalid("header_size")); }
        let flags = u32le(h, 12);
        if flags & !1 != 0 { return Err(Error::Unsupported("header flags")); }
        let profile = match h[16] { 4 => Profile::Bds4, 8 => Profile::Bds8, _ => return Err(Error::Invalid("profile")) };
        let source_kind = match h[17] { 1 => SourceKind::Pcm, 2 => SourceKind::DsdDerivedPcm, _ => return Err(Error::Invalid("source_kind")) };
        if !matches!(h[18], 1 | 2) { return Err(Error::Unsupported("PCM encoding")); }
        let channel_count = h[19];
        if !(1..=8).contains(&channel_count) { return Err(Error::Invalid("channel_count")); }
        let source_bit_depth = u16le(h, 20);
        let encoded_bit_depth = u16le(h, 22);
        if u32le(h, 24) != 0 || h[124..160].iter().any(|&b| b != 0) {
            return Err(Error::Invalid("reserved header fields"));
        }
        let source_rate = u64le(h, 28);
        let encoded_pcm_rate = u64le(h, 36);
        let total_frames = u64le(h, 44);
        let metadata_bytes = u64le(h, 52);
        let chunk_count = u64le(h, 60);
        let index_offset = u64le(h, 68);
        let data_offset = u64le(h, 76);
        let file_size = u64le(h, 84);
        let channel_mask = u64le(h, 92);
        if source_rate == 0 || encoded_pcm_rate == 0 || total_frames == 0 || chunk_count == 0 {
            return Err(Error::Invalid("zero rate/frame/chunk field"));
        }
        if metadata_bytes > 16 * 1024 * 1024 { return Err(Error::Invalid("metadata size limit")); }
        let expected_data_offset = (HEADER_SIZE as u64).checked_add(metadata_bytes).ok_or(Error::Overflow("data_offset"))?;
        if data_offset != expected_data_offset || metadata_bytes % 8 != 0 {
            return Err(Error::Invalid("metadata/data offset alignment"));
        }
        if file_size != actual_file_size { return Err(Error::Invalid("file_size")); }
        if file_size < data_offset { return Err(Error::Invalid("file shorter than header and metadata")); }
        if (flags & 1 != 0) != (index_offset != 0) { return Err(Error::Invalid("index flag/offset mismatch")); }
        if index_offset != 0 && (index_offset < data_offset || index_offset >= file_size) {
            return Err(Error::Invalid("index_offset range"));
        }
        if source_kind == SourceKind::DsdDerivedPcm {
            if source_bit_depth != 0 || profile != Profile::Bds8 {
                return Err(Error::Invalid("DSD source header semantics"));
            }
        } else {
            if source_bit_depth == 0 { return Err(Error::Invalid("PCM source bit depth")); }
            if profile == Profile::Bds4 && !(44_100..=96_000).contains(&encoded_pcm_rate) {
                return Err(Error::Invalid("BDS4 PCM sample rate must be 44.1–96 kHz"));
            }
            // BDS8 is valid at every non-zero PCM rate; this intentionally
            // overlaps BDS4 in the 44.1–96 kHz range.
        }
        let mut crc_header = [0u8; HEADER_SIZE];
        crc_header.copy_from_slice(h);
        crc_header[104..108].fill(0);
        if crc32::checksum(&crc_header) != u32le(h, 104) {
            return Err(Error::Checksum("file header"));
        }
        let metadata_end = usize::try_from(data_offset).map_err(|_| Error::Overflow("data_offset usize"))?;
        if metadata_end > data.len() { return Err(Error::Truncated("metadata area")); }
        if crc32::checksum(&data[HEADER_SIZE..metadata_end]) != u32le(h, 100) {
            return Err(Error::Checksum("metadata"));
        }
        let mut stream_id = [0u8; 16];
        stream_id.copy_from_slice(&h[108..124]);
        Ok(Self {
            major_version: major, minor_version: minor, header_size: HEADER_SIZE as u32,
            flags, profile, source_kind, pcm_encoding: h[18], channel_count,
            source_bit_depth, encoded_bit_depth, source_rate, encoded_pcm_rate,
            total_frames, metadata_bytes, chunk_count, index_offset, data_offset,
            file_size, channel_mask, stream_id,
        })
    }
}

fn u16le(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o+1]]) }
fn u32le(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o+1], b[o+2], b[o+3]]) }
fn u64le(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(b[o..o+8].try_into().unwrap()) }
